//! Host-scoped library. Only a finalized WAV is a queue entry. Its filename
//! carries the duration and stable retry key, so no journal can get out of sync.
use crate::Engine;
use clarp_core::{json::Object, modules::ClarpModule};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct Recordings {
    scope: Option<(u64, String)>,
    pub items: Vec<Value>,
    pub query: String,
    pub notice: String,
    /// Why the last recording could not be sent, in the machine's own words.
    pub upload_problem: String,
    pub pending: usize,
    pub uploading: Option<String>,
    retries: std::collections::HashMap<String, Instant>,
    rows_changed: std::cell::Cell<bool>,
    next_scan: Option<Instant>,
    refresh: bool,
    list_tag: String,
    /// The list was read at least once since this computer was chosen.
    pub loaded: bool,
    /// Why the newest read failed, "" after one that went well.
    pub list_error: String,
    /// The Host has more than the newest `LIST_LIMIT` it was asked for.
    pub more: bool,
}

/// How many recordings are read at once, newest first.
pub const LIST_LIMIT: usize = 200;

const SCAN_INTERVAL: Duration = Duration::from_secs(5);

impl Recordings {
    /// When the offline queue can next discover a finalized recording.
    pub fn until_scan(&self) -> Duration {
        self.next_scan
            .and_then(|at| at.checked_duration_since(Instant::now()))
            .unwrap_or(SCAN_INTERVAL)
    }

    pub fn take_rows_changed(&self) -> bool {
        self.rows_changed.replace(false)
    }
}

// Older Hosts can return matches outside the audio library fields.
const SEARCH_FIELDS: &[&str] = &["title", "notes", "filename", "original_filename"];

fn matches_search(item: &Value, query: &str) -> bool {
    query.is_empty()
        || SEARCH_FIELDS
            .iter()
            .map(|field| &item[*field])
            .chain(item["tags"].as_array().into_iter().flatten())
            .filter_map(Value::as_str)
            .any(|value| value.to_lowercase().contains(query))
}

fn library_item(item: &Value) -> Value {
    let fields = SEARCH_FIELDS.iter().copied().chain([
        "id",
        "tags",
        "file_path",
        "duration_ms",
        "recorded_at_ms",
    ]);
    Value::Object(
        fields
            .filter_map(|field| Some((field.to_owned(), item.get(field)?.clone())))
            .collect(),
    )
}

fn queued(dir: &Path) -> std::io::Result<Vec<(String, u64)>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name();
        if let Some((id, duration)) = name
            .to_str()
            .and_then(|s| s.strip_suffix(".wav"))
            .and_then(|s| s.split_once('_'))
            && uuid::Uuid::parse_str(id).is_ok()
            && let Ok(duration) = duration.parse()
        {
            entries.push((id.to_owned(), duration));
        }
    }
    entries.sort();
    Ok(entries)
}

impl Engine {
    pub fn recordings(&self) -> &Recordings {
        &self.recordings
    }

    pub fn recording_directory(&self) -> Result<PathBuf, String> {
        let id = self.server_id();
        if id.is_empty() {
            // i18n: Recordings, error when recording is started with no computer connected
            return Err(clarp_core::tr!("Connect to a computer before recording"));
        }
        let base = self
            .settings
            .path()
            .and_then(Path::parent)
            // i18n: Recordings, error when there is no folder to save them in
            .ok_or_else(|| clarp_core::tr!("No storage for recordings"))?;
        let key = id.as_bytes().iter().fold(String::new(), |mut s, b| {
            use std::fmt::Write;
            let _ = write!(s, "{b:02x}");
            s
        });
        Ok(base.join("recordings").join(key))
    }

    pub fn recordings_tick(&mut self, visible: bool) {
        let generation = self.api.media_generation();
        if self
            .recordings
            .scope
            .as_ref()
            .is_none_or(|(g, id)| *g != generation || id != self.server_id())
        {
            self.recordings = Recordings {
                scope: Some((generation, self.server_id.clone())),
                rows_changed: std::cell::Cell::new(true),
                refresh: true,
                ..Default::default()
            };
        }
        if !self.module_enabled(ClarpModule::Recordings) {
            return;
        }
        if visible && self.recordings.refresh {
            self.search_recordings(self.recordings.query.clone());
        }
        if self.recordings.uploading.is_some()
            || self
                .recordings
                .next_scan
                .is_some_and(|t| t > Instant::now())
        {
            return;
        }
        self.recordings.next_scan = Some(Instant::now() + SCAN_INTERVAL);
        let Ok(dir) = self.recording_directory() else {
            return;
        };
        if !dir.exists() {
            return;
        }
        let entries = match queued(&dir) {
            Ok(entries) => entries,
            Err(e) => {
                self.recordings.notice = e.to_string();
                return;
            }
        };
        self.recordings.pending = entries.len();
        if self.confirmed_server_id().is_none() {
            return;
        }
        let now = Instant::now();
        self.recordings.retries.retain(|_, at| *at > now);
        let Some((id, duration)) = entries
            .iter()
            .find(|(id, _)| !self.recordings.retries.contains_key(id))
        else {
            return;
        };
        let name = format!("{id}_{duration}.wav");
        let file = match fs::File::open(dir.join(&name)) {
            Ok(file) => file,
            Err(e) => {
                self.recordings.notice = e.to_string();
                return;
            }
        };
        let Ok(metadata) = file.metadata() else {
            return;
        };
        // The Host uses the file stem as the initial title. Derive it from
        // the saved file, so an offline retry keeps the same display name.
        let filename = metadata
            .modified()
            .map(|time| {
                let saved = chrono::DateTime::<chrono::Local>::from(time);
                // i18n: Recordings, the title a new recording gets; {} is when it was made ("2026-12-24 18-40-21")
                let title = clarp_core::tr!("Recording {}", saved.format("%Y-%m-%d %H-%M-%S"));
                format!("{title}.wav")
            })
            .unwrap_or_else(|_| format!("{}.wav", clarp_core::tr!("Recording")));
        let upload = clarp_net::Upload {
            file,
            size: metadata.len(),
            name: filename,
            content_type: "audio/wav".into(),
            session: "recordings".into(),
            id: id.clone(),
            chunked: true,
        };
        self.recordings.uploading = Some(name.clone());
        self.api
            .save_recording(&format!("recordings:save:{name}"), upload, *duration);
    }

    pub fn recordings_saved(&mut self) {
        self.recordings.next_scan = None;

        self.recordings_tick(false);
    }

    pub fn search_recordings(&mut self, query: String) {
        let state = &mut self.recordings;
        state.query = query;
        state.refresh = false;
        state.list_tag = format!("recordings:list:{}", uuid::Uuid::new_v4());
        self.api.get(
            &state.list_tag,
            "/recordings",
            &[("q", &state.query), ("limit", &LIST_LIMIT.to_string())],
        );
    }

    pub fn edit_recording(&mut self, id: &str, patch: Value) {
        self.api
            .patch_recording("recordings:edit", &format!("/recordings/{id}"), patch);
    }

    pub fn delete_recording(&mut self, id: &str) {
        self.api
            .delete("recordings:edit", &format!("/recordings/{id}"));
    }

    pub fn recordings_changed(&mut self) {
        self.refresh_decision_recordings(true);
        self.recordings.refresh = true;
    }

    pub(crate) fn recording_reply(&mut self, tag: &str, result: Result<&Object, &str>) -> bool {
        if !tag.starts_with("recordings:") {
            return false;
        }
        if self
            .recordings
            .scope
            .as_ref()
            .is_none_or(|(g, id)| *g != self.api.media_generation() || id != self.server_id())
        {
            return true;
        }
        let patched = tag.strip_prefix("recordings:metadata:");
        if let Some(name) = patched.or_else(|| tag.strip_prefix("recordings:save:")) {
            if self.recordings.uploading.as_deref() != Some(name) {
                return true;
            }
            self.recordings.uploading = None;
            let sidecar = self
                .recording_directory()
                .ok()
                .map(|dir| dir.join(name).with_extension("json"));
            let ack = result.and_then(|o| {
                if patched.is_some() {
                    return Ok("");
                }
                o.get("id")
                    .or_else(|| o.get("recording")?.get("id"))
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .ok_or("Missing recording ID")
            });
            // Reuse the stable upload key until both audio and meeting notes are acknowledged.
            let mut ack = ack;
            if patched.is_none()
                && let Ok(id) = ack
                && let Some(path) = &sidecar
                && path.exists()
            {
                match fs::read(path)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                {
                    Some(data)
                        if id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')) =>
                    {
                        self.recordings.uploading = Some(name.into());
                        self.api.patch_recording(
                            &format!("recordings:metadata:{name}"),
                            &format!("/recordings/{id}"),
                            data,
                        );
                        return true;
                    }
                    _ => ack = Err("Meeting metadata unavailable"),
                }
            }
            let removed = ack.map_err(str::to_owned).and_then(|_| {
                fs::remove_file(self.recording_directory()?.join(name)).map_err(|e| e.to_string())
            });
            if let Err(e) = removed {
                // i18n: Recordings, a recording could not be sent yet; it is tried again by itself
                self.recordings.notice = clarp_core::tr!("Saved on this computer. It will be sent when the connection is back.");
                // The technical reason is only for Copy diagnostics.
                self.recordings.upload_problem = e;
                if let Some((id, _)) = name.split_once('_') {
                    self.recordings
                        .retries
                        .insert(id.into(), Instant::now() + Duration::from_secs(15));
                }
                self.recordings.next_scan = None;
            } else {
                if let Some(path) = sidecar {
                    let _ = fs::remove_file(path);
                }
                self.recordings.notice.clear();
                self.recordings.upload_problem.clear();
                self.recordings.next_scan = None;
                self.recordings.refresh = true;
            }
        } else if tag == self.recordings.list_tag {
            match result {
                Ok(o) => {
                    self.recordings.rows_changed.set(true);
                    self.recordings.loaded = true;
                    self.recordings.list_error.clear();
                    let query = self.recordings.query.trim().to_lowercase();
                    let read = o.get("recordings").or_else(|| o.get("items")).and_then(Value::as_array);
                    let count = read.map_or(0, Vec::len);
                    // A Host that does not count them filled what was asked for.
                    self.recordings.more = o
                        .get("total")
                        .and_then(Value::as_u64)
                        .map_or(count >= LIST_LIMIT, |total| total > count as u64);
                    self.recordings.items = read
                        .into_iter()
                        .flatten()
                        .filter(|item| matches_search(item, &query))
                        .map(library_item)
                        .collect()
                }
                Err(e) => {
                    self.recordings.list_error = if clarp_core::ui_text::is_sentence(e) {
                        e.into()
                    } else {
                        // i18n: Recordings and Meetings, the list could not be loaded
                        clarp_core::tr!("This list couldn’t be loaded.")
                    }
                }
            }
        } else if tag == "recordings:edit" {
            match result {
                Ok(_) => {
                    self.recordings.notice.clear();
                    self.recordings.refresh = true;
                }
                Err(e) => {
                    self.recordings.notice = if clarp_core::ui_text::is_sentence(e) {
                        e.into()
                    } else {
                        // i18n: Recordings, a new title, note or tag could not be saved
                        clarp_core::tr!("The change couldn’t be saved. Try again.")
                    }
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Config;
    use clarp_core::settings::Settings;
    use serde_json::json;

    #[test]
    fn a_list_that_stops_early_says_so() {
        let mut e = crate::connection::forget_order::idle_engine("https://host.test");
        e.server_id = "host-a".into();
        e.recordings.scope = Some((e.api.media_generation(), "host-a".into()));
        e.recordings.list_tag = "recordings:list:1".into();
        let clips = |n: usize| (0..n).map(|i| json!({"id": format!("rec_{i}")})).collect::<Vec<_>>();
        for (answer, more) in [
            (json!({"recordings": clips(LIST_LIMIT), "total": 231}), true),
            (json!({"recordings": clips(LIST_LIMIT), "total": LIST_LIMIT}), false),
            (json!({"recordings": clips(3), "total": 3}), false),
            (json!({"recordings": clips(LIST_LIMIT)}), true),
            (json!({"recordings": clips(3)}), false),
        ] {
            assert!(e.recording_reply("recordings:list:1", Ok(answer.as_object().unwrap())));
            assert_eq!(e.recordings.more, more, "{} read, {}", e.recordings.items.len(), answer["total"]);
        }
    }

    #[test]
    fn search_and_library_expose_only_clip_metadata() {
        let item = json!({"title":"Dawn","notes":"Birdsong","tags":["Nature"],"filename":"rec_1.wav","original_filename":"Riverside.wav","other":"hidden"});
        for query in ["dawn", "bird", "nature", "rec_1", "riverside"] {
            assert!(matches_search(&item, query));
        }
        assert!(!matches_search(&item, "hidden"));
        assert!(library_item(&item).get("other").is_none());
    }

    #[test]
    fn only_finalized_clips_for_the_confirmed_host_are_acknowledged() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let mut e = Engine::new(
            Config {
                base_url: "http://127.0.0.1:1".into(),
                token: String::new(),
                settings: Settings::at(root.join("settings.json")),
                workspace_store: None,
                keyring: false,
                transcript_cache: None,
                form_events: None,
            },
            || {},
        )
        .unwrap();
        assert!(e.recording_directory().is_err());
        e.server_id = "host-a".into();
        let dir = e.recording_directory().unwrap();
        fs::create_dir_all(&dir).unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        let name = format!("{id}_450.wav");
        let tag = format!("recordings:save:{name}");
        fs::write(dir.join(&name), b"saved").unwrap();
        fs::write(dir.join(format!("{id}.part")), b"in progress").unwrap();
        fs::write(dir.join("unknown.wav"), b"ignored").unwrap();
        assert_eq!(queued(&dir).unwrap(), vec![(id, 450)]);
        e.recordings_tick(false);
        e.recordings.uploading = Some(name.clone());
        let ack = json!({"id":"rec_1"});
        e.server_id = "host-b".into();
        assert_ne!(dir, e.recording_directory().unwrap());
        e.recording_reply(&tag, Ok(ack.as_object().unwrap()));
        assert!(dir.join(&name).exists());
        e.server_id = "host-a".into();
        e.recording_reply(&tag, Ok(&Object::new()));
        assert!(dir.join(&name).exists());
        e.recordings.uploading = Some(name.clone());
        e.recording_reply(&tag, Ok(ack.as_object().unwrap()));
        assert!(!dir.join(&name).exists());
        let audio = dir.join(&name);
        let sidecar = audio.with_extension("json");
        fs::write(&audio, b"meeting").unwrap();
        fs::write(&sidecar, br#"{"title":"Meeting","tags":["meeting"]}"#).unwrap();
        e.recordings.uploading = Some(name.clone());
        e.recording_reply(&tag, Ok(ack.as_object().unwrap()));
        assert!(audio.exists() && sidecar.exists());
        let patch = format!("recordings:metadata:{name}");
        e.recording_reply(&patch, Err("offline"));
        assert!(audio.exists() && sidecar.exists());
        e.recordings.uploading = Some(name.clone());
        e.recording_reply(&tag, Ok(ack.as_object().unwrap()));
        e.recording_reply(&patch, Ok(&Object::new()));
        assert!(!audio.exists() && !sidecar.exists());
        fs::remove_dir_all(root).unwrap();
    }
}
