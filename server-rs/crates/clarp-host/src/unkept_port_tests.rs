use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use clarp_ports::blobs::{BlobEngine, Blobs};
use clarp_ports::clock::SystemClock;
use clarp_ports::codec::CodecSet;
use clarp_ports::kv::{KeyValue, KeyValueEngine, StoreError, Write};
use clarp_ports::log::{AgentLog, Item, Kinds, LogEngine, LogError, NewItem, Seq};
use clarp_store_mem::{MemBlobs, MemEngine, MemKeyValue};

use super::Log;
use crate::config::Config;
use crate::edge::{ApiError, not_to_stay};
use crate::fleet::{self, AgentRecord, FleetHandle};
use crate::hub::Hub;
use crate::launcher::Launcher;
use crate::owner::OwnerFile;
use crate::telling::Telling;

type Refused = Arc<Mutex<Option<String>>>;

/// What the launcher starts for a turn, in the folder of its place.
const SHIM: &str = "unused-shim";

/// The agents' logs, none of which takes an item while a test holds them.
struct Holding {
    inner: Arc<MemEngine>,
    held: Arc<Mutex<()>>,
    /// Not one of them can be opened.
    breaks: bool,
}

impl Holding {
    fn opens(&self) -> Result<(), LogError> {
        if self.breaks {
            return Err(LogError::Storage("it cannot be read now".to_string()));
        }
        Ok(())
    }
}

struct HeldLog {
    inner: Box<dyn AgentLog>,
    held: Arc<Mutex<()>>,
}

impl LogEngine for Holding {
    fn name(&self) -> &'static str {
        self.inner.name()
    }
    fn open(&self, dir: &Path, codecs: CodecSet) -> Result<Box<dyn AgentLog>, LogError> {
        self.opens()?;
        Ok(Box::new(HeldLog {
            inner: self.inner.open(dir, codecs)?,
            held: self.held.clone(),
        }))
    }
    fn read_committed(&self, dir: &Path, codecs: CodecSet) -> Result<Box<dyn AgentLog>, LogError> {
        self.opens()?;
        self.inner.read_committed(dir, codecs)
    }
}

impl AgentLog for HeldLog {
    fn append(&mut self, items: &[NewItem]) -> Result<Seq, LogError> {
        // A test that failed while it held them says so itself.
        let _free = self.held.lock().unwrap_or_else(|held| held.into_inner());
        self.inner.append(items)
    }
    fn last_seq(&self) -> Result<Seq, LogError> {
        self.inner.last_seq()
    }
    fn read_after(&self, after: Seq, kinds: Kinds, limit: usize) -> Result<Vec<Item>, LogError> {
        self.inner.read_after(after, kinds, limit)
    }
    fn read_before(&self, before: Seq, kinds: Kinds, limit: usize) -> Result<Vec<Item>, LogError> {
        self.inner.read_before(before, kinds, limit)
    }
    fn find(&self, key: &str) -> Result<Option<Item>, LogError> {
        self.inner.find(key)
    }
}

/// The store, which refuses every write to the table it is told.
struct Refusing {
    inner: Box<dyn KeyValue>,
    refused: Refused,
    refused_read: Refused,
}

impl Refusing {
    fn reads(&self, table: &str) -> Result<(), StoreError> {
        if self.refused_read.lock().unwrap().as_deref() == Some(table) {
            return Err(StoreError("read refused here".into()));
        }
        Ok(())
    }

    fn refuses(&self, table: &str) -> Result<(), StoreError> {
        if self.refused.lock().unwrap().as_deref() == Some(table) {
            return Err(StoreError("refused here".into()));
        }
        Ok(())
    }
}

impl KeyValue for Refusing {
    fn get(&self, table: &str, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
        self.refuses(&format!("read:{table}"))?;
        self.reads(table)?;
        self.inner.get(table, key)
    }
    fn put(&mut self, table: &str, key: &str, value: &[u8]) -> Result<(), StoreError> {
        self.refuses(table)?;
        self.inner.put(table, key, value)
    }
    fn put_together(&mut self, writes: &[Write]) -> Result<(), StoreError> {
        for (table, _, _) in writes {
            self.refuses(table)?;
        }
        self.inner.put_together(writes)
    }
    fn delete(&mut self, table: &str, key: &str) -> Result<bool, StoreError> {
        self.refuses(table)?;
        self.inner.delete(table, key)
    }
    fn list(&self, table: &str) -> Result<Vec<(String, Vec<u8>)>, StoreError> {
        self.refuses(&format!("list:{table}"))?;
        self.reads(table)?;
        self.inner.list(table)
    }
}

pub(crate) struct Place {
    org: crate::org::Orgs,
    config: Arc<Config>,
    pub(crate) clock: Arc<clarp_ports::clock::ManualClock>,
    pub(crate) notice: Arc<tokio::sync::Notify>,
    refused_read: Refused,
    dir: PathBuf,
    pub(crate) fleet: FleetHandle,
    hub: Arc<Hub>,
    refused: Refused,
    logs_held: Arc<Mutex<()>>,
    logs: Arc<MemEngine>,
    /// The numbers of the changes: one count for the fleet and the edge, as on a Host.
    revisions: Arc<crate::revisions::Revisions>,
    pub(crate) said: Arc<Mutex<Vec<String>>>,
    /// The engine the fleet's store was opened from: a second handle on the same tables, to
    /// read what no desk reads (a copy set aside).
    engine: MemKeyValue,
    /// Where the agents and the app keep files: one store, as on a Host.
    blobs: Arc<dyn Blobs>,
    features: Arc<crate::features::HostFeatureRegistry>,
}

impl Place {
    /// The turns that begin from now on run until [`Self::turns_end`]. In the place of the shim,
    /// which is not there otherwise, is a program that takes its time and never says that it is up.
    pub(crate) fn turns_run(&self) {
        let (shim, new) = (self.dir.join(SHIM), self.dir.join("new-shim"));
        // Written by a process of its own: what this one has open to write, a child that another
        // test starts just then has open too, and then it cannot be run.
        let writes = "printf '#!/bin/sh\\nwhile [ -e \"$0\" ]; do sleep 0.1; done\\n' > \"$1\" && \
                      chmod 755 \"$1\" && mv \"$1\" \"$2\"";
        let mut writer = crate::child::command("/bin/sh");
        writer.args(["-c", writes, "sh"]).args([&new, &shim]);
        assert!(writer.status().unwrap().success());
    }

    /// The turns that run are over soon, and each that begins is over at once.
    pub(crate) fn turns_end(&self) {
        std::fs::remove_file(self.dir.join(SHIM)).unwrap();
    }

    /// Whether a turn that begins now runs.
    pub(crate) fn do_turns_run(&self) -> bool {
        self.dir.join(SHIM).exists()
    }

    pub(crate) fn refuse_writes(&self, kind: Option<&str>) {
        *self.refused.lock().unwrap() = kind.map(fleet::shelf);
    }

    /// The store does nothing that is asked of it until this is let go.
    pub(crate) fn hold_store(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        self.refused.lock().unwrap()
    }

    /// No agent's log takes an item until this is let go.
    pub(crate) fn hold_logs(&self) -> std::sync::MutexGuard<'_, ()> {
        self.logs_held.lock().unwrap()
    }

    /// One record is read as ever; whoever reads the kind whole is refused.
    pub(crate) fn refuse_lists(&self, kind: &str) {
        *self.refused.lock().unwrap() = Some(format!("list:{}", fleet::shelf(kind)));
    }

    pub(crate) fn allow_reads(&self) {
        *self.refused_read.lock().unwrap() = None;
    }

    pub(crate) fn refuse_reads(&self, kind: &str) {
        *self.refused_read.lock().unwrap() = Some(fleet::shelf(kind));
    }

    /// The fleet as the next start of this Host reads it. Its agents are still to be opened, and
    /// where it `breaks`, none of them can be.
    pub(crate) fn again(&self, breaks: bool) -> (FleetHandle, fleet::Unopened) {
        let logs = Holding {
            inner: self.logs.clone(),
            held: self.logs_held.clone(),
            breaks,
        };
        let works = works(
            &self.dir,
            &self.config,
            &self.clock,
            &self.revisions,
            &self.blobs,
            &self.org,
            logs,
        );
        let store = Refusing {
            refused_read: self.refused_read.clone(),
            inner: self.engine.open(&self.dir).unwrap(),
            refused: self.refused.clone(),
        };
        fleet::read(works, Box::new(store)).unwrap()
    }

    /// A desk can use the real fleet and its refusing port without starting any timers.
    pub(crate) async fn app(&self) -> crate::edge::App {
        let config = self.config.clone();
        let clock = self.clock.clone();
        let fleet = self.fleet.clone();
        let hub = self.hub.clone();
        let keys = || OwnerFile::new(Some(self.dir.join("absent.toml")));
        let direct = Arc::new(crate::direct::Direct::new(keys(), "", clock.clone()));
        let mouth = crate::voice::mouth().1.run(crate::voice::Works {
            config: config.clone(),
            fleet: fleet.clone(),
            hub: hub.clone(),
            clock: clock.clone(),
        });
        let blobs = self.blobs.clone();
        let table = self.engine.open(&self.dir.join("gallery.db")).unwrap();
        let gallery = crate::gallery::Store::open(table, blobs.clone()).unwrap();
        let gallery = crate::gallery::Writer::start(gallery).unwrap();
        crate::edge::App::from(crate::edge::Parts {
            e2e_identity: None,
            managed: Arc::new(crate::managed::ManagedRuntime::disabled(&self.dir)),
            local_bridge: Arc::default(),
            client_events: crate::client_events::Desk::new(self.dir.join("client-events.sqlite")),
            listening: crate::library::ListeningDesk::new(self.dir.join("listening.sqlite")),
            lockdown: crate::lockdown::Desk::open(self.dir.join("lockdown.sqlite")).unwrap(),
            capture: crate::diagnostics::Capture::start(
                Box::new(clarp_store_files::diagnostics::HourFiles::new(
                    self.dir.join("diagnostics"),
                    crate::diagnostics::CAP,
                )),
                clock.clone(),
                Default::default(),
                self.dir.clone(),
            ),
            controller_actions: Arc::default(),
            share_links: Arc::default(),
            casual_director: Arc::default(),
            connector: Arc::new(crate::connector::Connector::told(&config)),
            search: Arc::new(crate::search::Desk::new(
                self.dir.join(crate::search::SEARCH_DB),
            )),
            terminals: Arc::default(),
            handoffs: Arc::default(),
            ears: Arc::new(crate::heard::Ears::new(&config, &fleet).await.unwrap()),
            seats: Arc::new(crate::seats::Desk::new("", false)),
            faces: Arc::new(crate::faces::Faces::new(None)),
            android: Arc::new(crate::fcm::Sender::new(
                keys(),
                Arc::new(crate::fcm::Http::new(None)),
                clock.clone(),
            )),
            chip: Arc::new(crate::chip::Chip::new(
                None,
                direct,
                tokio::sync::mpsc::unbounded_channel().0,
            )),
            features: self.features.clone(),
            config,
            clock,
            fleet,
            hub,
            mouth,
            pusher: crate::pusher::pusher().0,
            blobs,
            gallery,
            form_event_writer: Arc::default(),
            client_control: Arc::default(),
            notification_writer: Arc::default(),
            skill_links: Arc::default(),
            turns: Arc::default(),
            server_id: "test-host".into(),
            previous_server_ids: Vec::new(),
            revisions: self.revisions.clone(),
            android_chip: Arc::default(),
            desks: Arc::default(),
            activity: Arc::default(),
            calls: Arc::default(),
            schedules: Arc::default(),
            heartbeat: Arc::default(),
            fallbacks: Arc::default(),
            janitors: Arc::default(),
            router: Arc::default(),
            experience: Arc::default(),
            oracle: Arc::default(),
            keeper: Arc::default(),
            cold_starts: crate::cold_starts::shared(),
            start: std::sync::Arc::default(),
            audio: Arc::default(),
            limits: Arc::default(),
            pools: Vec::new(),
            models: Arc::default(),
            sign_ins: Arc::default(),
            door: Arc::default(),
            calendar_receipts: Arc::default(),
            oauth_connectors: Arc::default(),
            snapshot_cache: Arc::default(),
            library_cache: Arc::default(),
            log_cache: Arc::default(),
            helper_use: Arc::default(),
            pair_cache: Arc::default(),
            tool_calls: Arc::default(),
            server_updates: Arc::default(),
            toolchain_updates: Arc::default(),
            org: self.org.clone(),
        })
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub(crate) fn place(name: &str) -> Place {
    seeded_place(name, |_| {}, None).unwrap()
}

pub(crate) fn place_with_shim(name: &str, shim: PathBuf) -> Place {
    open_place(name, |_| {}, None, Some(shim)).unwrap()
}

fn seeded_place(
    name: &str,
    seed: impl FnOnce(&mut dyn KeyValue),
    refuse: Option<String>,
) -> Result<Place, String> {
    open_place(name, seed, refuse, None)
}

/// What a start of the Host in this folder gives its fleet.
fn works(
    dir: &Path,
    config: &Arc<Config>,
    clock: &Arc<clarp_ports::clock::ManualClock>,
    revisions: &Arc<crate::revisions::Revisions>,
    blobs: &Arc<dyn Blobs>,
    org: &crate::org::Orgs,
    logs: Holding,
) -> fleet::Works {
    fleet::Works {
        runtime: tokio::runtime::Handle::current(),
        opening_gate: crate::calls::opening_launch::channel().0,
        config: config.clone(),
        engine: Arc::new(logs),
        codecs: clarp_codec::standard_set("zstd").unwrap(),
        launcher: Arc::new(Launcher::by_name("direct", dir.join(SHIM)).unwrap()),
        clock: clock.clone(),
        hub: Arc::new(Hub::new(0)),
        revisions: revisions.clone(),
        tool_env: Vec::new(),
        pusher: crate::pusher::pusher().0,
        blobs: blobs.clone(),
        portrait_hints: None,
        speaks: crate::voice::mouth().0,
        telling: Telling::new(OwnerFile::new(Some(dir.join("absent.toml")))).with_orgs(org.clone()),
        tally: crate::usage::tally().0,
        turns: Arc::default(),
        pools: Vec::new(),
        log: Log::to(|_| {}, clock.clone()),
        left_out: Arc::default(),
        org: org.clone(),
    }
}

fn open_place(
    name: &str,
    seed: impl FnOnce(&mut dyn KeyValue),
    refuse: Option<String>,
    shim: Option<PathBuf>,
) -> Result<Place, String> {
    let dir = std::env::temp_dir().join(format!("clarp-unkept-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let at = dir.to_str().unwrap();
    let config = ["--data", at, "--run", at, "--cwd", at].map(String::from);
    let mut config = Config::from_args(config.into_iter()).unwrap();
    config.whisper_python.clear();
    config.speech_keys = Some(dir.join("absent.toml"));
    config.stalled_turn_ms = 600_000;
    if let Some(shim) = &shim {
        config.shim.clone_from(shim);
    }
    let config = Arc::new(config);
    let clock = Arc::new(clarp_ports::clock::ManualClock::starting_at(
        1_795_000_000_000,
    ));
    let notice = Arc::new(tokio::sync::Notify::new());
    let notify = notice.clone();
    let said: Arc<Mutex<Vec<String>>> = Arc::default();
    let heard = said.clone();
    let hub = Arc::new(Hub::new(0));
    let engine = MemKeyValue::new();
    // The features of the full profile, composed as the Host composes them.
    let features = Arc::new(
        crate::features::HostFeatureRegistry::compose(&crate::features::FeatureBuild {
            config: &config,
            tables: &engine,
        })
        .unwrap(),
    );
    let org = crate::org::Orgs::new();
    let blobs = MemBlobs::new().open(&dir).unwrap();
    let logs_held: Arc<Mutex<()>> = Arc::default();
    let revisions: Arc<crate::revisions::Revisions> = Arc::default();
    let logs = Arc::new(MemEngine::new());
    let held = Holding {
        inner: logs.clone(),
        held: logs_held.clone(),
        breaks: false,
    };
    let mut works = works(&dir, &config, &clock, &revisions, &blobs, &org, held);
    works.hub = hub.clone();
    works.log = Log::to(
        move |line| {
            heard.lock().unwrap().push(line.to_string());
            notify.notify_one();
        },
        clock.clone(),
    );
    if let Some(shim) = shim {
        works.launcher = Arc::new(Launcher::by_name("direct", shim).unwrap());
    }
    let refused: Refused = Arc::default();
    let refused_read: Refused = Arc::default();
    let mut store = Refusing {
        refused_read: refused_read.clone(),
        inner: engine.open(Path::new(&dir)).unwrap(),
        refused: refused.clone(),
    };
    store
        .put("setting", "server_id", b"fixture-computer")
        .unwrap();
    seed(&mut store);
    *refused.lock().unwrap() = refuse;
    let fleet = fleet::start(works, Box::new(store))?;
    Ok(Place {
        org,
        refused_read,
        config,
        clock,
        notice,
        dir,
        fleet,
        hub,
        refused,
        logs_held,
        logs,
        revisions,
        said,
        engine,
        blobs,
        features,
    })
}

#[path = "unkept_job_tests.rs"]
mod job_tests;

#[tokio::test]
async fn unreadable_inventory_requires_a_working_store_and_a_durable_backup() {
    let place = place("transcription-backup");
    let at = place.dir.to_str().unwrap();
    let config = Config::from_args(
        ["--data", at, "--run", at, "--cwd", at]
            .map(String::from)
            .into_iter(),
    )
    .unwrap();
    let key = "transcription-models";
    let original = vec![0xff, b'!', 0, b'}'];
    place
        .fleet
        .keep(key, "records".into(), Some(original.clone()))
        .await
        .unwrap();
    for refusal in [
        "read:kept.transcription-models",
        "kept.transcription-models",
    ] {
        *place.refused.lock().unwrap() = Some(refusal.to_string());
        assert!(
            crate::heard::Ears::new(&config, &place.fleet)
                .await
                .is_err()
        );
    }
    *place.refused.lock().unwrap() = None;
    assert_eq!(
        place.fleet.kept(key, "records".into()).await.unwrap(),
        Some(original.clone())
    );
    assert_eq!(
        place
            .fleet
            .kept(key, "records.unreadable".into())
            .await
            .unwrap(),
        None
    );
    assert!(crate::heard::Ears::new(&config, &place.fleet).await.is_ok());
    // Moved aside whole (`kept.rs`): the key is free, the copy stands and is counted, and no
    // desk reads it.
    assert_eq!(place.fleet.kept(key, "records".into()).await.unwrap(), None);
    let counted = place.fleet.left_out().counts();
    assert_eq!(counted.get("transcription-models"), Some(&1));
    // The copy holds the bytes that were stored, whole.
    let raw = place.engine.open(&place.dir).unwrap();
    assert_eq!(
        raw.get(&fleet::shelf(key), "records.unreadable").unwrap(),
        Some(original)
    );
}

#[tokio::test]
async fn a_model_is_registered_only_with_its_successful_job_generation() {
    use clarp_kernel::jobs::{JobCommand, Worker};
    let place = place("install-commit");
    let fleet = &place.fleet;
    let key = "install-model";
    let register = JobCommand::Register {
        id: key.into(),
        kind: "transcription-model-install".into(),
        queued: false,
        title: "model".into(),
        detail: String::new(),
        metadata: serde_json::json!({}),
        worker: Worker::none(),
        restart_cancelled: true,
        heartbeat_timeout_ms: None,
        started_trace_id: String::new(),
    };
    let writes = || {
        vec![
            (
                "transcription-models",
                "records".into(),
                Some(b"new".to_vec()),
            ),
            ("model-publication", "model".into(), None),
        ]
    };
    fleet
        .keep(
            "transcription-models",
            "records".into(),
            Some(b"prior".to_vec()),
        )
        .await
        .unwrap();
    fleet
        .keep(
            "model-publication",
            "model".into(),
            Some(b"pending".to_vec()),
        )
        .await
        .unwrap();
    fleet
        .change_computer_job(register.clone())
        .await
        .unwrap()
        .unwrap();
    *place.refused.lock().unwrap() = Some(fleet::shelf("computer-jobs"));
    assert!(
        fleet
            .finish_computer_job_with(key.into(), 1, writes())
            .await
            .is_err()
    );
    assert!(
        fleet
            .computer_job(key.into())
            .await
            .unwrap()
            .unwrap()
            .job
            .status
            .is_active()
    );
    *place.refused.lock().unwrap() = None;
    fleet
        .change_computer_job(JobCommand::Cancel {
            id: key.into(),
            expected_generation: Some(1),
            reason: "user_cancelled".into(),
        })
        .await
        .unwrap()
        .unwrap();
    assert!(
        fleet
            .finish_computer_job_with(key.into(), 1, writes())
            .await
            .unwrap()
            .unwrap()
            .record
            .is_none()
    );
    fleet.change_computer_job(register).await.unwrap().unwrap();
    assert!(
        fleet
            .finish_computer_job_with(key.into(), 1, writes())
            .await
            .unwrap()
            .unwrap()
            .record
            .is_none()
    );
    assert_eq!(
        fleet
            .kept("transcription-models", "records".into())
            .await
            .unwrap()
            .as_deref(),
        Some(b"prior".as_slice())
    );
    assert_eq!(
        fleet
            .kept("model-publication", "model".into())
            .await
            .unwrap()
            .as_deref(),
        Some(b"pending".as_slice())
    );
    assert!(
        fleet
            .finish_computer_job_with(key.into(), 2, writes())
            .await
            .unwrap()
            .unwrap()
            .record
            .is_some()
    );
    assert_eq!(
        fleet
            .kept("transcription-models", "records".into())
            .await
            .unwrap()
            .as_deref(),
        Some(b"new".as_slice())
    );
    assert!(
        fleet
            .kept("model-publication", "model".into())
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn an_install_in_the_job_book_never_starts_the_download_port_at_host_start() {
    use clarp_kernel::jobs::{JobCommand, Worker};
    use clarp_ports::model_download::{DownloadRequest, DownloadRun, ModelDownloader};
    struct NoDownload;
    impl ModelDownloader for NoDownload {
        fn start(&self, _: DownloadRequest) -> std::io::Result<Box<dyn DownloadRun>> {
            panic!("recovery reached the download port");
        }
    }
    let place = place("recover-offline");
    let at = place.dir.to_str().unwrap();
    let config = Config::from_args(
        ["--data", at, "--run", at, "--cwd", at]
            .map(String::from)
            .into_iter(),
    )
    .unwrap();
    let id = "transcription-model-install-344af2724f588da1";
    place
        .fleet
        .change_computer_job(JobCommand::Register {
            id: id.into(),
            kind: "transcription-model-install".into(),
            queued: true,
            title: "Download".into(),
            detail: "Preparing model download".into(),
            worker: Worker::none(),
            restart_cancelled: true,
            started_trace_id: String::new(),
            heartbeat_timeout_ms: Some(120000),
            metadata: serde_json::json!({"model_id":"faster-whisper:base.en","expire_queued":true}),
        })
        .await
        .unwrap()
        .unwrap();
    assert!(
        crate::heard::Ears::with_downloader(&config, &place.fleet, Box::new(NoDownload))
            .await
            .is_ok()
    );
    assert_eq!(
        place
            .fleet
            .computer_job(id.into())
            .await
            .unwrap()
            .unwrap()
            .job
            .terminal_reason,
        "worker_never_started"
    );
}

#[tokio::test]
async fn failed_voice_timeline_writes_are_private_and_consume_no_ids() {
    let place = place("voice-timeline");
    let fleet = &place.fleet;
    let row = serde_json::json!({"event":"fixture","ts":1,"text":"synthetic-secret"});
    *place.refused.lock().unwrap() = Some(fleet::shelf("voice-events"));
    assert!(
        fleet
            .append_voice(vec![row.clone(), row.clone()])
            .await
            .is_err()
    );
    for _ in 0..3 {
        fleet.record_voice(row.clone());
    }
    assert!(fleet.kept_all("voice-events").await.unwrap().is_empty());
    let lines = place.said.lock().unwrap().clone();
    assert_eq!(lines.len(), 1);
    assert!(lines[0].contains("voice-events") && lines[0].contains("refused here"));
    assert!(!lines[0].contains("synthetic-secret"));
    *place.refused.lock().unwrap() = Some(fleet::shelf("voice-event-sequence"));
    assert!(fleet.append_voice(vec![row.clone()]).await.is_err());
    assert!(fleet.kept_all("voice-events").await.unwrap().is_empty());
    *place.refused.lock().unwrap() = None;
    assert_eq!(fleet.append_voice(vec![row.clone(), row]).await.unwrap(), 2);
    let saved = fleet.kept_all("voice-events").await.unwrap();
    assert_eq!(saved.len(), 2);
    for (index, (key, data)) in saved.iter().enumerate() {
        let id = index + 1;
        assert_eq!(key, &format!("{id:020}"));
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(data).unwrap()["event_id"],
            id
        );
    }
}

fn here(fleet: &FleetHandle, session: &str) -> bool {
    let directory = fleet.directory();
    directory
        .members
        .iter()
        .any(|member| member.record.session == session)
}

/// Of kind (a): the edge's agent that is not to stay, whose removal its caller depends on.
#[tokio::test]
async fn an_agent_that_is_not_to_stay_and_cannot_be_let_go_is_what_the_caller_is_told() {
    let place = place("not-to-stay");
    let record = AgentRecord {
        agent_id: "agent-moved".into(),
        session: "moved-1a2b".into(),
        persona: "Moved".into(),
        backend: "claude".into(),
        cwd: place.dir.to_str().unwrap().into(),
        ..AgentRecord::default()
    };
    place.fleet.adopt(record).await.unwrap().unwrap();
    let first = || ApiError::new(StatusCode::CONFLICT, "the move failed");

    *place.refused.lock().unwrap() = Some("agent".into());
    let told = not_to_stay(&place.fleet, "moved-1a2b".into(), first(), ApiError::from).await;
    assert_eq!(
        (told.status(), told.message()),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "storage failed: refused here"
        )
    );
    assert!(here(&place.fleet, "moved-1a2b"));

    *place.refused.lock().unwrap() = None;
    let told = not_to_stay(&place.fleet, "moved-1a2b".into(), first(), ApiError::from).await;
    assert_eq!(
        (told.status(), told.message()),
        (StatusCode::CONFLICT, "the move failed")
    );
    assert!(!here(&place.fleet, "moved-1a2b"));
    // A caller is told it: nothing of it is said in the log as well.
    assert!(place.said.lock().unwrap().is_empty());
}

/// Of kind (b): a turn's use, which nothing waits on: said once, by its kind.
#[tokio::test]
async fn a_turns_use_the_store_will_not_keep_is_said_once_by_its_kind_and_never_its_value() {
    let place = place("use");
    *place.refused.lock().unwrap() = Some(fleet::shelf("used"));
    let (tell, told) = tokio::sync::mpsc::unbounded_channel();
    let used = clarp_kernel::usage::Used {
        tool: "claude".into(),
        at_ms: 1_795_000_000_000,
        tokens_in: 4321,
        tokens_out: 8765,
        cost_usd: Some(0.125),
        providers: Vec::new(),
        agent_id: None,
        turn_id: None,
        parent_agent_id: None,
        parent_turn_id: None,
    };
    let name = "1795000000000-agent-quiet-turn-7".to_string();
    tell.send(crate::usage::Told::Used(name, used)).unwrap();
    drop(tell);
    let works = crate::usage::Works {
        clock: Arc::new(SystemClock),
        hub: Arc::new(Hub::new(0)),
        limits: Arc::default(),
        helpers: Arc::default(),
        server_id: "host".into(),
    };
    crate::usage::keep(place.fleet.clone(), told, works).await;
    let said = place.said.lock().unwrap().clone();
    assert_eq!(
        said,
        ["clarp-host: a record of the kind used was not kept: storage failed: refused here"]
    );
    for value in ["4321", "8765", "0.125", "quiet", "claude"] {
        assert!(!said[0].contains(value), "{value}");
    }
    assert!(place.fleet.kept_all("used").await.unwrap().is_empty());
}
