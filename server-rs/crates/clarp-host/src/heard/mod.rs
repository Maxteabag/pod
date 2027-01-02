//! Speech in at the Host's edge: `POST /transcribe`, and what the apps are told about the
//! engines that listen.
//!
//! A person speaks, the app records a clip and hands it over; the Host has an engine turn it
//! into text and answers with the text and the trace the message will travel under. The app
//! then sends that text as the user's message: nothing is sent to an agent from here.
//!
//! The rules are the kernel's ([`clarp_kernel::heard`], the Python Host's); the engines are
//! behind one port ([`clarp_speech::listen`]). What is here is the request and its answer,
//! which engine a clip goes to on this Host, and what is kept so that a request that comes
//! twice is answered once: an answer is kept under the name of its job for thirty days,
//! beside the Host's data, and nothing of a clip is kept at all.
//!
//! A clip is for the agent its user is looking at, and one that an agent sends for that
//! agent itself ([`routes`], `whose.rs`). That agent can have a language and
//! engines of its own ([`clarp_kernel::languages`]): its first engine hears the clip, and
//! the next one only when the one before failed, so that one provider's outage does not
//! lose what was said. Only the last one's failure is the answer. These are settings the
//! owner makes from an app (`POST /transcription-providers`), kept with the fleet.

pub(crate) mod call;
pub(crate) mod discover;
mod download;
mod errors;
pub(crate) mod guidance;
pub(crate) mod hearing;
pub(crate) mod install;
pub(crate) mod inventory;
pub(crate) mod live;
mod managed;
mod port;
mod problems;
mod routes;
mod staging;
mod variants;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use clarp_kernel::heard::{self, Failure, OWN_PROVIDER, PROVIDERS, engine_order, language_set};
use clarp_kernel::languages;
use clarp_kernel::said::Who;
use clarp_speech::chirp::Chirp;
use clarp_speech::listen::{Asked, Clip, Heard, Listener, Observation};
use clarp_speech::nova::Nova;
use clarp_speech::openai_compat::OpenAiCompatibleListener;
use clarp_speech::scribe::Scribe;
use clarp_speech::whisper::{self, Whisper, Worker};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::config::Config;
use crate::edge::{ApiError, App};
use crate::fleet::Directory;
use crate::ids;
use crate::media::header_text;
use crate::owner::{self, OwnerFile};

/// How long an answer is kept for a request that may come again.
const KEPT_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// How long a clip waits for an engine that hears one at a time. What an app sends here is
/// the whole of what was said, not a guess along the way: it waits rather than be dropped.
const WAITS: Duration = Duration::from_secs(10);

/// The Host's engines that listen, and what it keeps for them.
pub struct Ears {
    pub(crate) installs: install::Desk,
    pub(crate) vocab: crate::vocabulary::Desk,
    pub(crate) workspace: Arc<crate::vocabulary::workspace::Cache>,
    pub(crate) curated: Arc<clarp_vocabulary::curator::Cache>,
    /// The Host's own engine, and the model it runs (`small.en`). `None`: this Host has
    /// none of its own.
    own: Option<(Arc<Whisper>, String)>,
    inventory: inventory::Inventory,
    variants: variants::Variants,
    settings_lock: tokio::sync::Mutex<()>,
    problems: problems::Problems,
    /// ElevenLabs Scribe v2 and v3, which are there when their key is.
    scribe: Arc<dyn Listener>,
    scribe_v3: Arc<dyn Listener>,
    /// OpenRouter's engines, under the names a client asks for them by, which are there when
    /// its key is.
    openrouter: Vec<(&'static str, Arc<dyn Listener>)>,
    /// Deepgram Nova, which is there when its key is.
    nova: Arc<dyn Listener>,
    ink: Arc<dyn Listener>,
    ink_whisper: Arc<dyn Listener>,
    /// Google's Chirp, which is there when the owner's file names a project and his
    /// account's file can be read.
    chirp: Arc<dyn Listener>,
    /// Gemini Transcribe 1 batch listeners (verbatim and smart), available when a Gemini API key is configured.
    gemini_transcribe: Arc<dyn Listener>,
    gemini_transcribe_smart: Arc<dyn Listener>,
    /// Where keys are read: the owner's own file, then this Host's environment.
    keys: OwnerFile,
    /// The engine that hears a clip nobody named one for, unless the owner set another
    /// from an app: `local`, or a cloud engine's name.
    engine: String,
    /// The language that is spoken to this Host's agents, unless the owner set another.
    language: String,
    /// Where answers are kept for requests that come again.
    kept: PathBuf,
    /// The jobs that are being answered now, so that the same job is answered once at a time.
    jobs: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

/// The names a client gives the engines over the network that this Host has.
use clarp_heard::{
    CARTESIA_INK_2, CARTESIA_INK_WHISPER, CHIRP, ENGINE_KEY, GEMINI_TRANSCRIBE,
    GEMINI_TRANSCRIBE_SMART, LIVE_ENGINE_KEY, LIVE_ENGINES, LIVE_STREAMING_KEY,
    LIVE_STREAMING_PATH, LONG_FORM_MODEL_KEY, LONG_FORM_THRESHOLD_KEY, NOVA, SCRIBE, SCRIBE_V3,
    TURN_TAKING_KEY,
};

/// An engine that was chosen for a clip.
struct Chosen {
    engine: Arc<dyn Listener>,
    /// The provider of an engine over the network. `None`: the Host's own.
    provider: Option<&'static str>,
}

use errors::{AttemptError, DisabledReason, deaf, disabled_response, engine_failure};

/// The upload's ordinary order and the Host choice retained if a language set is refused.
struct ChatPlan {
    explicit_model: bool,
    language_chosen: bool,
    /// Whether its chat is not told that another engine had to hear it.
    quiet: bool,
    order: heard::Plan,
    selected: String,
}

const ENGINE_ORDER: &str = "transcription.engines";

impl Ears {
    fn defaults(&self, directory: &Directory) -> Vec<String> {
        let primary = self.default_engine(directory);
        let list = languages::engines(directory.setting(ENGINE_ORDER).unwrap_or(""));
        if list.first() == Some(&primary) {
            list
        } else {
            vec![primary]
        }
    }

    pub(crate) fn ready(&self) -> bool {
        self.own.as_ref().is_some_and(|(engine, _)| engine.ready())
    }
    pub(crate) fn available(&self) -> bool {
        self.own.is_some() || self.has_gemini() || PROVIDERS.iter().any(|p| self.has(p.id))
    }

    /// The engines this Host was configured with. The Host's own Whisper worker starts
    /// lazily on the first transcription request and unloads automatically after idle timeout.
    pub async fn new(config: &Config, fleet: &crate::fleet::FleetHandle) -> Result<Self, String> {
        let downloader = download::SpeechDownloader {
            python: PathBuf::from(&config.whisper_python),
            script: config
                .whisper_worker
                .with_file_name("transcription-download.py"),
        };
        Self::with_downloader(config, fleet, Box::new(downloader)).await
    }

    pub(crate) async fn with_downloader(
        config: &Config,
        fleet: &crate::fleet::FleetHandle,
        downloader: Box<dyn clarp_ports::model_download::ModelDownloader>,
    ) -> Result<Self, String> {
        let inventory = inventory::Inventory::open(fleet).await?;
        let installs = install::Desk::new(config.data_dir.join("models"), downloader);
        installs
            .recover(fleet, &inventory)
            .await
            .map_err(|e| format!("reconciling model installs: {e:?}"))?;
        // Only a Host with a feature that speaks (Voice, Calls, Meetings) runs its own worker.
        let speech_modules_enabled =
            crate::features::wants_shared(config, crate::features::speech::SPEECH_KEY);
        let own = (speech_modules_enabled && !config.whisper_python.is_empty()).then(|| {
            let worker = Worker {
                args: vec![config.whisper_worker.to_string_lossy().to_string()],
                compute_type: config.whisper_compute.clone(),
                // Half the cores, as the Python Host gives its own: 4 where the count is not known.
                cpu_threads: whisper::threads_for(
                    std::thread::available_parallelism().map_or(4, std::num::NonZero::get),
                ),
                language: languages::own_language(&config.whisper_model).map(str::to_string),
                scratch: config.run_dir.join("heard"),
                ..Worker::new(&config.whisper_python, &config.whisper_source)
            };
            let engine = Arc::new(Whisper::new(worker));
            (engine, config.whisper_model.clone())
        });
        let active = own
            .as_ref()
            .map(|(_, model)| format!("{OWN_PROVIDER}:{model}"));
        inventory
            .recover(fleet, &config.data_dir.join("models"), active.as_deref())
            .await?;
        let keys = OwnerFile::new(config.speech_keys.clone());
        let scribe = |model: &str| -> Arc<dyn Listener> {
            let read = keys.clone();
            let mut scribe = Scribe::new(model, Box::new(move || read.key("elevenlabs")));
            if !config.scribe_endpoint.is_empty() {
                scribe = scribe.at(config.scribe_endpoint.clone());
            }
            Arc::new(scribe)
        };
        let openrouter = PROVIDERS
            .iter()
            .filter(|provider| provider.id == "openrouter")
            .flat_map(|provider| provider.models)
            .map(|model| -> (&'static str, Arc<dyn Listener>) {
                let read = keys.clone();
                let mut engine = OpenAiCompatibleListener::openrouter()
                    .with_model(model.model)
                    .with_key(Box::new(move || openrouter_key(&read)));
                if !config.openrouter_stt_endpoint.is_empty() {
                    engine = engine.at(config.openrouter_stt_endpoint.clone());
                }
                (model.id, Arc::new(engine))
            })
            .collect();
        let read = keys.clone();
        let mut nova = Nova::new("nova-3", Box::new(move || read.key("deepgram")));
        if !config.nova_endpoint.is_empty() {
            nova = nova.at(config.nova_endpoint.clone());
        }
        // The owner's account at Google is read where he keeps it, each time it is needed.
        let read = keys.clone();
        let account = move || read.read().and_then(|file| owner::google_speech(&file));
        let mut chirp = Chirp::new("chirp_3", Box::new(account));
        if !config.google_speech_endpoint.is_empty() {
            chirp = chirp.at(
                config.google_token_endpoint.clone(),
                config.google_speech_endpoint.clone(),
            );
        }
        if !config.chirp_decoder.is_empty() {
            chirp = chirp.decoded_by(vec![config.chirp_decoder.clone()]);
        }
        let ink = |model| -> Arc<dyn Listener> {
            let owner = keys.clone();
            Arc::new(clarp_speech::ink::Ink::new(
                model,
                Box::new(move || owner.key("cartesia")),
                config.ink_endpoint.clone(),
                &config.chirp_decoder,
            ))
        };
        let gemini_listener = |mode| -> Arc<dyn Listener> {
            let owner = keys.clone();
            let mut engine = clarp_speech::gemini_transcribe::GeminiTranscribe::new(
                mode,
                Box::new(move || owner.key("gemini")),
            );
            if !config.chirp_decoder.is_empty() {
                engine = engine.decoded_by(vec![config.chirp_decoder.clone()]);
            }
            Arc::new(engine)
        };
        Ok(Self {
            own,
            inventory,
            installs,
            variants: Default::default(),
            vocab: Default::default(),
            workspace: Default::default(),
            curated: Default::default(),
            settings_lock: Default::default(),
            problems: Default::default(),
            scribe: scribe("scribe_v2"),
            scribe_v3: scribe("scribe_v3"),
            openrouter,
            nova: Arc::new(nova),
            ink: ink("ink-2"),
            ink_whisper: ink("ink-whisper"),
            chirp: Arc::new(chirp),
            gemini_transcribe: gemini_listener(clarp_speech::gemini_transcribe::Mode::Verbatim),
            gemini_transcribe_smart: gemini_listener(clarp_speech::gemini_transcribe::Mode::Smart),
            keys,
            engine: config.transcription_engine.clone(),
            language: config.speech_language.clone(),
            kept: config.data_dir.join("transcriptions"),
            jobs: Mutex::default(),
        })
    }

    /// Sweep staging periodically without ever starting a download.
    pub async fn sweep_model_staging(
        &self,
        fleet: &crate::fleet::FleetHandle,
    ) -> Result<(), ApiError> {
        self.installs.sweep_orphans(fleet).await
    }

    /// The key of a provider of engines, where the owner has one for it: read now, kept
    /// nowhere.
    pub(crate) fn key(&self, provider: &str) -> Option<String> {
        self.keys.key(provider)
    }

    /// The name a client gives the Host's own engine.
    fn own_id(&self) -> Option<String> {
        let (_, model) = self.own.as_ref()?;
        Some(format!("{OWN_PROVIDER}:{model}"))
    }

    /// Whether a Gemini API key is configured for Gemini Transcribe 1 and Live streaming.
    pub(crate) fn has_gemini(&self) -> bool {
        self.keys.key("gemini").is_some()
    }

    /// The engines `/transcribe/live` tries, in order: the owner's choice where it has its
    /// key, else Gemini, else Scribe, then the other as the fallback. Empty: none has a key.
    pub(crate) fn live_engines(&self, directory: &Directory) -> Vec<&'static str> {
        clarp_heard::live_engine_order(directory.setting(LIVE_ENGINE_KEY), |provider| {
            self.keys.key(provider).is_some()
        })
    }

    /// Whether live streaming transcription is enabled on this Host: some live engine has its
    /// key, and the owner did not turn it off.
    pub(crate) fn live_streaming_enabled(&self, directory: &Directory) -> bool {
        clarp_heard::resolve_live_streaming(
            directory.setting(LIVE_STREAMING_KEY),
            !self.live_engines(directory).is_empty(),
        )
    }

    /// Whether a provider's engines can be used on this Host: it is built here and has
    /// what it needs: its key, or for Google the owner's project and account.
    fn has(&self, provider: &str) -> bool {
        match provider {
            "elevenlabs" | "deepgram" | "cartesia" => self.keys.key(provider).is_some(),
            "openrouter" => openrouter_key(&self.keys).is_some(),
            "google" => {
                let file = self.keys.read();
                file.is_some_and(|file| owner::google_speech(&file).is_some())
            }
            _ => false,
        }
    }

    /// How this Host hears an agent that names no engine of its own, as an agent's profile
    /// shows it (`clarp_kernel::voice_profile::hearing`): the engine that stands in for the
    /// Host's own when nothing is asked for by name (empty: none does), the Host's own engine
    /// (empty: it has none), and the Host's language. The same rules as [`Self::order`] and
    /// `spoken_to`.
    pub(crate) fn as_profiled(&self, directory: &Directory) -> (String, String, String) {
        let default_engine = self.default_engine(directory);
        let cloud = if self.stands_in(&default_engine) {
            default_engine
        } else {
            String::new()
        };
        let own = self.own_id().unwrap_or_default();
        let language =
            languages::selected(directory.setting(languages::LANGUAGE_KEY), &self.language);
        (cloud, own, language)
    }

    /// The engine that hears a clip nobody named one for: what the owner set from an app,
    /// else what this Host was started with.
    pub(crate) fn default_engine(&self, directory: &Directory) -> String {
        clarp_heard::resolve_default_engine(directory.setting(ENGINE_KEY), &self.engine)
    }

    async fn long_model<'a>(
        &self,
        directory: &'a Directory,
        audio: &axum::body::Bytes,
        kind: &str,
    ) -> &'a str {
        let model = directory.setting(LONG_FORM_MODEL_KEY).unwrap_or("").trim();
        if model.is_empty() {
            return "";
        }
        let seconds = match heard::duration::wav_seconds(audio) {
            Some(s) => Some(s),
            None => match &self.own {
                Some((worker, _)) => {
                    let (worker, audio, kind) = (worker.clone(), audio.clone(), kind.to_string());
                    tokio::task::spawn_blocking(move || {
                        worker.probe(Clip {
                            audio: &audio,
                            content_type: &kind,
                        })
                    })
                    .await
                    .ok()
                    .flatten()
                }
                None => None,
            },
        };
        heard::duration::long_model(model, long_form_threshold(directory), seconds)
    }

    /// The engines a clip is tried on, in order: the first hears it, and each next one only
    /// when the one before failed. `requested` is what the app asked for by name (nothing:
    /// whatever this Host hears with), `own` are the engines of the agent the clip is for,
    /// which come before what an app asks for.
    fn order(
        &self,
        requested: &str,
        own: &[String],
        directory: &Directory,
        long_model: &str,
    ) -> ChatPlan {
        let selected = self.default_engine(directory);
        let stands_in =
            heard::wants_cloud_engine(requested, own, false) && self.stands_in(&selected);
        let cloud = if stands_in { &selected } else { "" };
        let mut order = heard::plan(requested, own, cloud, long_model, false);
        // An explicitly requested engine and a long-form override each
        // have their own scope. Neither authorizes a new cloud route.
        if own.is_empty()
            && requested.is_empty()
            && long_model.is_empty()
            && (order.model == selected
                || (order.model.is_empty()
                    && clarp_heard::is_own_engine_alias(&selected, self.own_id().as_deref())))
        {
            order.fallbacks = self.defaults(directory).into_iter().skip(1).collect();
        }
        ChatPlan {
            language_chosen: false,
            quiet: false,
            explicit_model: !requested.is_empty() && own.is_empty(),
            order,
            selected,
        }
    }

    fn stands_in(&self, model: &str) -> bool {
        heard::is_cloud(model) || self.inventory.path(model).is_some()
    }

    /// The engine a name stands for on this Host.
    fn engine_of(&self, model: &str) -> Result<Chosen, AttemptError> {
        if !self.available() {
            return Err(AttemptError::Disabled(DisabledReason::NoEnginesConfigured));
        }
        let own_id = self.own_id();
        if clarp_heard::is_own_engine_alias(model, own_id.as_deref()) {
            let Some((engine, _)) = &self.own else {
                return Err(AttemptError::Disabled(
                    DisabledReason::LocalEngineUnavailable,
                ));
            };
            return Ok(Chosen {
                engine: engine.clone(),
                provider: None,
            });
        }
        if !heard::is_cloud(model) {
            return Err(engine_failure(Failure::UnknownModel, model));
        }
        let Some((provider, _)) = heard::cloud_model(model) else {
            let unknown = format!("unknown transcription engine: {model}");
            return Err(engine_failure(Failure::Failed, unknown));
        };
        let engine = match model {
            SCRIBE => &self.scribe,
            SCRIBE_V3 => &self.scribe_v3,
            NOVA => &self.nova,
            CARTESIA_INK_2 => &self.ink,
            CARTESIA_INK_WHISPER => &self.ink_whisper,
            CHIRP => &self.chirp,
            GEMINI_TRANSCRIBE => &self.gemini_transcribe,
            GEMINI_TRANSCRIBE_SMART => &self.gemini_transcribe_smart,
            _ => match self.openrouter.iter().find(|(id, _)| *id == model) {
                Some((_, engine)) => engine,
                // An engine the contract lists and this Host does not have.
                None => return Err(engine_failure(Failure::UnknownModel, model)),
            },
        };
        let available = if clarp_heard::is_gemini_transcribe_model(model) {
            self.has_gemini()
        } else {
            self.has(provider.id)
        };
        if !available {
            let label = if clarp_heard::is_gemini_transcribe_model(model) {
                "gemini"
            } else {
                provider.id
            };
            let no_key = format!("{label} API key is not configured");
            return Err(engine_failure(Failure::Failed, no_key));
        }
        Ok(Chosen {
            engine: engine.clone(),
            provider: Some(provider.id),
        })
    }

    /// Has one engine hear a clip. `language` is the language of the agent the clip is
    /// for: an engine over the network is handed it as that engine takes it, and the
    /// Host's own is told what its model knows.
    async fn try_hearing(
        self: &Arc<Self>,
        model: &str,
        language: &str,
        listen_for: &str,
        clip: (&axum::body::Bytes, &str),
        observed: &mut Observation,
        has_fallback: bool,
    ) -> Result<Heard, AttemptError> {
        let variant =
            heard::inventory::is_local_model(model) && self.own_id().as_deref() != Some(model);
        let (chosen, selection) = if variant && let Some((default, _)) = &self.own {
            let (engine, guard) = self
                .variants
                .select(default, model, &self.inventory, has_fallback)
                .await?;
            (
                Chosen {
                    engine,
                    provider: None,
                },
                Some(guard),
            )
        } else {
            (self.engine_of(model)?, None)
        };
        let handed = match chosen.provider {
            Some(provider) => {
                languages::handed(language, provider).map_err(|_| AttemptError::LanguageSet)?
            }
            None => {
                if model.starts_with("cohere-transcribe:") {
                    heard::inventory::cohere_language(language).map(str::to_string)
                } else {
                    let own = if variant {
                        model.strip_prefix("faster-whisper:")
                    } else {
                        self.own.as_ref().map(|(_, model)| model.as_str())
                    };
                    let knows = own.and_then(languages::own_language);
                    knows.map(str::to_string)
                }
            }
        };
        let inference = if chosen.provider.is_none() {
            Some(self.variants.inference().await?)
        } else {
            None
        };
        let credential = chosen
            .provider
            .map(|provider| self.credential_stamp(provider, model));
        let (engine, listen_for) = (chosen.engine, listen_for.to_string());
        let (audio, kind) = (clip.0.clone(), clip.1.to_string());
        let mut captured = std::mem::take(observed);
        let said = tokio::task::spawn_blocking(move || {
            let clip = Clip {
                audio: &audio,
                content_type: &kind,
            };
            let asked = Asked {
                listen_for: &listen_for,
                language: handed.as_deref(),
                wait: WAITS,
            };
            let result = engine.hear_observed(clip, asked, &mut captured);
            let mut selection = selection;
            if let Some(slot) = selection.as_mut()
                && !engine.ready()
            {
                slot.take();
            }
            drop(engine);
            drop(inference);
            drop(selection);
            (result, captured)
        })
        .await;
        let (result, captured) = said.map_err(|why| engine_failure(Failure::Failed, why))?;
        *observed = captured;
        let result = result.map_err(|error| deaf(error, model));
        if let Some(stamp) = credential {
            self.problems.record(model, stamp, result.as_ref().err());
        }
        result
    }

    /// The one who may answer this job now. A job without a name is nobody's twice.
    fn turn_for(&self, job: &str) -> Option<Arc<tokio::sync::Mutex<()>>> {
        if job.is_empty() {
            return None;
        }
        let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        // Jobs nobody waits for any more are forgotten here, where the list is held anyway.
        jobs.retain(|_, turn| Arc::strong_count(turn) > 1);
        Some(jobs.entry(job.to_string()).or_default().clone())
    }

    fn file_of(&self, job: &str) -> PathBuf {
        let name: String = Sha256::digest(job.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        self.kept.join(format!("{name}.json"))
    }

    /// What was answered to this job before, when it was: `Err` when it was another clip.
    fn answered(&self, job: &str, fingerprint: &str) -> Result<Option<Value>, &'static str> {
        let Ok(text) = std::fs::read_to_string(self.file_of(job)) else {
            return Ok(None);
        };
        let Ok(kept) = serde_json::from_str::<Value>(&text) else {
            return Ok(None); // half written by a Host that was cut off: as good as not there
        };
        clarp_heard::match_kept_job_record(&kept, fingerprint).map_err(|_| heard::REUSED_ID)
    }

    /// Keeps the answer to a job, whole or not at all.
    fn keep(&self, job: &str, fingerprint: &str, answer: &Value) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.kept)?;
        let file = self.file_of(job);
        let being_written = file.with_extension(format!("{}.part", ids::hex(4)));
        let kept = clarp_heard::build_kept_job_record(fingerprint, answer);
        let saved = std::fs::write(&being_written, kept.to_string())
            .and_then(|()| std::fs::rename(&being_written, &file));
        if saved.is_err() {
            let _ = std::fs::remove_file(being_written);
        }
        saved
    }

    /// Forgets the answer to a job: the app has what it asked for and will not ask again.
    fn forget(&self, job: &str) {
        let _ = std::fs::remove_file(self.file_of(job));
    }

    /// Forgets the answers nobody will ask for again.
    pub fn forget_old(&self) {
        let Ok(files) = std::fs::read_dir(&self.kept) else {
            return;
        };
        let now = SystemTime::now();
        for file in files.flatten() {
            let written = file.metadata().and_then(|about| about.modified());
            let old =
                written.is_ok_and(|at| now.duration_since(at).is_ok_and(|age| age > KEPT_FOR));
            if old {
                let _ = std::fs::remove_file(file.path());
            }
        }
    }
}

/// OpenRouter's key: the owner's file (`[openrouter].api_key`), else this Host's environment
/// (`OPENROUTER_API_KEY`), else the key the Host's OpenCode agents already reach OpenRouter
/// with. Read when a clip is to be heard, kept nowhere.
fn openrouter_key(keys: &OwnerFile) -> Option<String> {
    keys.key("openrouter").or_else(|| {
        let home = std::env::var_os("HOME").map(PathBuf::from)?;
        crate::logins::opencode::openrouter_key(&home)
    })
}

/// What an app is told when a clip was not turned into text: a status, and a body that
/// says why under `error`, as every refusal of the Host does.
type Told = (StatusCode, Value);

pub use port::{HeardSettingsPort, settings_routes_for};
pub use routes::routes;
pub(crate) use routes::{
    CLOUD_EARS_OFF, JanitorTranscript, RecordingUpload, hears_locally_only, split_for_janitor,
    transcribe_for_janitor,
};
use routes::{long_form_threshold, set_providers};
