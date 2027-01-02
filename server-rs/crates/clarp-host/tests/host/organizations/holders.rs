//! Who shared something with an organization before that was written down is found by what the log
//! of each closed agent says. A computer may have thousands of them: nobody is opened for it.

use std::path::Path;

use super::super::archived_dormant::{
    deterministic_incompressible_text as noise, proc_metric, threads_named,
};
use super::*;

impl Computer {
    /// Where who shares something with this organization stands.
    fn holders(&self) -> PathBuf {
        let orgs = self.place.root.join("data/orgs");
        orgs.join(ALPHA).join("holders.json")
    }

    fn known(&self) -> Value {
        let known = std::fs::read(self.holders()).unwrap_or_default();
        serde_json::from_slice(&known).unwrap_or_default()
    }

    /// Whether its Host found out of this agent what it shared.
    fn looked_at(&self, agent_id: &str) -> bool {
        let known = self.known();
        let looked_at = known["looked_at"].as_array();
        looked_at.is_some_and(|all| all.iter().any(|one| one == agent_id))
    }

    /// Archives this agent: its log stays closed from the next start on. Answers the agent's id.
    fn archives(&self, session: &str) -> String {
        let agent_id = bound_privacy::agent_id(self.host(), session);
        let archive = ["pod-admin", "agent", "archive", "--session", session];
        self.types(&archive).done();
        agent_id
    }

    /// Its Host is stopped as it is for an update: it closes every log.
    fn shuts_down(&mut self) {
        use nix::sys::signal::{Signal, kill};
        let mut host = self.host.take().unwrap();
        let pid = i32::try_from(host.process.id()).unwrap();
        kill(nix::unistd::Pid::from_raw(pid), Signal::SIGTERM).unwrap();
        host.process.wait().unwrap();
    }

    fn agent_folder(&self, agent_id: &str) -> PathBuf {
        self.place.root.join("data/agents").join(agent_id)
    }

    /// What lies beside this agent's log, each with its size.
    fn beside_log(&self, agent_id: &str) -> Vec<(PathBuf, u64)> {
        let files = std::fs::read_dir(self.agent_folder(agent_id)).unwrap();
        let files = files.map(|file| file.unwrap().path());
        let beside = files.filter(|file| {
            let name = file.file_name().unwrap().to_str().unwrap();
            name.starts_with("log.db-")
        });
        beside
            .map(|file| (file.clone(), std::fs::metadata(&file).unwrap().len()))
            .collect()
    }
}

/// The first start after a Host that wrote down nobody. Whoever shared something is found, and what
/// waits at them goes on. The others lie as closed as before, with nothing beside their logs.
#[test]
fn who_shared_something_before_is_found_without_opening_the_others() {
    let mut both = Together::new("holders-first");
    let others = ["third", "fourth", "fifth"];
    let others = others.map(|session| {
        both.alice.agent(session, Some(ALPHA));
        both.alice.writes(session, "For nobody else.");
        (session, both.alice.archives(session))
    });
    let id = both.alice.writes("agent-alice", "One.");
    both.alice.shares("agent-alice", &id);
    both.alpha.away(true);
    both.alice.org(&["artifact", "unshare", &id]);
    let holder = both.alice.archives("agent-alice");
    both.alice.shuts_down();
    std::fs::remove_file(both.alice.holders()).unwrap();
    for (session, agent_id) in &others {
        // What was written last may lie beside the log still, where somebody read it as the Host
        // ended. It is brought into the log itself, and then these may go.
        let log = both.alice.agent_folder(agent_id).join("log.db");
        let log = rusqlite::Connection::open(log).unwrap();
        log.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .unwrap();
        drop(log);
        for (file, size) in both.alice.beside_log(agent_id) {
            assert!(size == 0 || file.ends_with("log.db-shm"), "{session}");
            std::fs::remove_file(file).unwrap();
        }
    }

    // The search index reads new agents too, some seconds later.
    both.alice.world = &[("CLARP_MODULES_SEARCH", "0")];
    both.alice.starts();
    both.alpha.away(false);
    wait_for("the end there", || both.alpha.artifacts().is_empty());
    assert_eq!(both.alice.known()["agents"], json!([holder]));
    for (session, agent_id) in &others {
        assert!(both.alice.looked_at(agent_id), "{session}");
        let thread = format!("agent-{session}");
        let pid = both.alice.host().process.id();
        assert_eq!(threads_named(pid, &thread), 0, "{session} was opened");
        let beside = both.alice.beside_log(agent_id);
        assert!(beside.is_empty(), "{session}: {beside:?}");
    }
}

/// Where the Host ended while it looked it goes on with whoever is left. One whose log cannot be
/// read is not taken for somebody who shared nothing: the next start looks again.
#[test]
fn a_look_that_was_cut_short_goes_on_and_an_unreadable_log_is_looked_at_again() {
    let mut both = Together::new("holders-cut");
    let sessions = ["agent-alice", "agent-second", "agent-third"];
    for session in &sessions[1..] {
        both.alice.agent(session, Some(ALPHA));
    }
    let [done, unreadable, left] = sessions.map(|session| {
        let id = both.alice.writes(session, "One.");
        both.alice.shares(session, &id);
        both.alice.archives(session)
    });
    both.alice.shuts_down();
    let so_far = json!({ "agents": [], "looked_at": [done] });
    std::fs::write(both.alice.holders(), so_far.to_string()).unwrap();
    let log = both.alice.agent_folder(&unreadable).join("log.db");
    // What was written last may still lie beside it, and a log is read from there as well.
    let beside = both.alice.beside_log(&unreadable).into_iter();
    let kept = beside.map(|(file, _)| file).chain([log.clone()]);
    let kept: Vec<_> = kept
        .map(|file| (std::fs::read(&file).unwrap(), file))
        .collect();
    for (_, file) in &kept {
        std::fs::remove_file(file).unwrap();
    }
    std::fs::write(&log, "not a log").unwrap();

    both.alice.starts();
    wait_for("whoever is left", || both.alice.looked_at(&left));
    let known = both.alice.known();
    assert_eq!(known["agents"], json!([left]), "{known}");
    assert!(!both.alice.looked_at(&unreadable), "{known}");

    both.alice.shuts_down();
    for (bytes, file) in kept {
        std::fs::write(file, bytes).unwrap();
    }
    both.alice.starts();
    wait_for("the other one", || both.alice.looked_at(&unreadable));
    let mut all = [left, unreadable];
    all.sort();
    assert_eq!(both.alice.known()["agents"], json!(all));
}

/// The most that a Host took of its computer until something had come about, and how long that was.
#[derive(Debug, Default)]
struct Took {
    after_ms: u128,
    threads: usize,
    files: usize,
    mb: usize,
}

fn took(pid: u32, began: Instant, mut is_over: impl FnMut() -> bool) -> Took {
    let mut most = Took::default();
    loop {
        let files = std::fs::read_dir(format!("/proc/{pid}/fd")).unwrap();
        most.files = most.files.max(files.count());
        most.threads = most.threads.max(proc_metric(pid, "Threads:"));
        most.mb = proc_metric(pid, "VmHWM:") / 1_024;
        most.after_ms = began.elapsed().as_millis();
        if is_over() {
            return most;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Has the computer keep nothing of these files in memory.
const FORGETS: &str = r"
import os, sys
for at, _, names in os.walk(sys.argv[1]):
    for name in names:
        file = os.open(os.path.join(at, name), os.O_RDONLY)
        os.fsync(file)
        os.posix_fadvise(file, 0, 0, os.POSIX_FADV_DONTNEED)
        os.close(file)
";

fn forgets(place: &Place, folder: &Path) {
    let mut command = place.command("python3");
    let ended = command.args(["-c", FORGETS]).arg(folder).ended();
    assert!(ended.status.success(), "{ended:?}");
}

/// A log as a Host left it that had no index by what an item is.
fn as_it_was_before(log: &Path) {
    let conn = rusqlite::Connection::open(log).unwrap();
    conn.execute_batch(
        "DROP INDEX item_kind_seq; DROP INDEX item_rows_seq; DROP INDEX item_conv_seq;
         PRAGMA user_version=1;",
    )
    .unwrap();
}

/// What the first start takes where thousands of agents lie closed. Most of their logs are small,
/// some are large, and a quarter is without an index. With `CLARP_TEST_OLDER_HOST` the same is asked
/// of that program.
#[test]
#[ignore = "a measurement: run it with --nocapture, and TMPDIR on a disk"]
fn what_the_first_start_takes_with_thousands_of_closed_agents() {
    use clarp_ports::kv::KeyValueEngine as _;
    let many: usize =
        std::env::var("CLARP_TEST_AGENTS").map_or(4_000, |many| many.parse().unwrap());
    let alpha = OrgServer::start(ALPHA);
    let mut alice = Computer::new("holders-many");
    joins(&alice, &alpha, &alpha.person("alice", "admin"));
    alice.agent("agent-alice", Some(ALPHA));
    let id = alice.writes("agent-alice", "One.");
    alice.shares("agent-alice", &id);
    let holder = alice.archives("agent-alice");
    let kinds = [
        ("small", 1, 20_000),
        ("middle", 5, 40_000),
        ("large", 12, 100_000),
    ];
    let logs = kinds.map(|(session, documents, characters)| {
        alice.agent(session, None);
        for nth in 0..documents {
            alice.writes(session, &noise(nth, characters));
        }
        let agent_id = alice.archives(session);
        alice.agent_folder(&agent_id).join("log.db")
    });
    alice.shuts_down();
    // On a computer with so many the search index has read them long ago.
    alice.world = &[("CLARP_MODULES_SEARCH", "0")];
    let without_index = logs.clone().map(|log| {
        let before = log.with_file_name("before.db");
        std::fs::copy(&log, &before).unwrap();
        as_it_was_before(&before);
        before
    });

    let (mut records, mut bytes) = (Vec::new(), 0);
    for nth in 0..many {
        let agent_id = format!("closed-{nth:05}");
        let logs = if nth % 4 == 0 { &without_index } else { &logs };
        let log = match nth % 10 {
            0 => &logs[2],
            1..=5 => &logs[1],
            _ => &logs[0],
        };
        let folder = alice.agent_folder(&agent_id);
        std::fs::create_dir_all(&folder).unwrap();
        bytes += std::fs::copy(log, folder.join("log.db")).unwrap();
        let record = json!({
            "agent_id": agent_id,
            "session": agent_id,
            "persona": format!("Closed {nth}"),
            "backend": "scripted",
            "cwd": alice.place.root.join("work"),
            "conversation_id": format!("conv-{nth}"),
            "created_at_ms": 1_000,
            "archived_at_ms": 2_000,
        });
        let record = Some(record.to_string().into_bytes());
        records.push(("agent".to_owned(), agent_id, record));
    }
    clarp_store_sqlite::SqliteKeyValue
        .open(&alice.place.root.join("data/fleet.db"))
        .unwrap()
        .put_together(&records)
        .unwrap();
    println!("{many} closed agents, {} MB of logs", bytes / 1_000_000);

    let older = std::env::var_os("CLARP_TEST_OLDER_HOST").map(PathBuf::from);
    let everybody: Vec<&String> = records
        .iter()
        .map(|(_, id, _)| id)
        .chain([&holder])
        .collect();
    let nobody_left = match &older {
        None => json!({ "agents": [holder], "looked_at": everybody }),
        Some(_) => json!([holder]),
    };
    if let Some(older) = older {
        alice.place.host = older;
    }
    for (what, known, is_warm) in [
        ("nobody left to look at", Some(nobody_left), true),
        ("everybody, in memory", None, true),
        ("everybody, from the disk", None, false),
    ] {
        match &known {
            Some(known) => std::fs::write(alice.holders(), known.to_string()).unwrap(),
            None => std::fs::remove_file(alice.holders()).unwrap(),
        }
        if !is_warm {
            forgets(&alice.place, &alice.place.root.join("data/agents"));
        }
        let began = Instant::now();
        alice.starts();
        let listens = began.elapsed().as_millis();
        let pid = alice.host().process.id();
        let took = took(pid, began, || {
            let found = alice.known();
            match &known {
                Some(_) => began.elapsed() > Duration::from_secs(4),
                None => found["looked_at"]
                    .as_array()
                    .map_or(found.is_array(), |all| all.len() >= many),
            }
        });
        let asked = Instant::now();
        alice.host().get("/agents/snapshot");
        let list = asked.elapsed().as_millis();
        println!("{what}: listens after {listens} ms, then {took:?}, the list in {list} ms");
        std::thread::sleep(Duration::from_secs(2));
        let rests = self::took(pid, began, || true);
        println!("   2 s later: {rests:?}");
        alice.shuts_down();
    }
    let beside = |ending: &str| {
        let folders = records.iter().map(|(_, id, _)| alice.agent_folder(id));
        folders
            .filter(|folder| folder.join(ending).exists())
            .count()
    };
    println!("{} have a -wal beside their log", beside("log.db-wal"));
}
