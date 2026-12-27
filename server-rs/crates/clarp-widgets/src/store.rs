use std::collections::HashMap;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::fs;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use crate::{
    ActionRequest, Error, StateAction, WidgetDetail, WidgetIdentity, WidgetManifest, WidgetSpec,
    WidgetSummary, runner, valid_id,
};

const MANIFEST: &str = "widget.json";
const STATE: &str = "state.json";
// The route's JSON body is bounded by Axum. Keep reads bounded after Host scripts write state.
const MAX_STATE_BYTES: usize = 2 * 1024 * 1024;
// The manifest adds metadata and a cached template to the accepted request.
const MAX_RECORD_BYTES: usize = MAX_STATE_BYTES + 3 * crate::MAX_SPEC_BYTES;

#[derive(Default)]
struct Locks(Mutex<HashMap<String, Weak<AsyncMutex<()>>>>);

pub struct Widgets {
    root: PathBuf,
    locks: Locks,
}

pub struct Slot {
    id: String,
    dir: PathBuf,
    _lock: OwnedMutexGuard<()>,
}

#[derive(Deserialize, Serialize)]
pub struct Stored {
    manifest: WidgetManifest,
    updated_at: u64,
    pub maker: Option<String>,
    cached: Option<Generated>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Generated {
    spec: WidgetSpec,
    rendered: WidgetSpec,
    at: u64,
}

impl Widgets {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            locks: Locks::default(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Requests for distinct widgets can run independently. A widget's commands, state changes,
    /// deletion and manifest replacements take turns, including while they await a child process.
    pub async fn slot(&self, id: String) -> Result<Slot, Error> {
        if !valid_id(&id) {
            return Err(Error::Invalid("invalid widget id"));
        }
        let lock = {
            let mut locks = self
                .locks
                .0
                .lock()
                .map_err(|_| io::Error::other("widget locks unavailable"))?;
            locks.retain(|_, entry| entry.strong_count() > 0);
            if let Some(lock) = locks.get(&id).and_then(Weak::upgrade) {
                lock
            } else {
                let lock = Arc::new(AsyncMutex::new(()));
                locks.insert(id.clone(), Arc::downgrade(&lock));
                lock
            }
        };
        let guard = lock.lock_owned().await;
        let dir = self.root.join(&id);
        if let Ok(meta) = fs::symlink_metadata(&dir).await
            && !meta.is_dir()
        {
            return Err(Error::Invalid("widget location must be a directory"));
        }
        Ok(Slot {
            id,
            dir,
            _lock: guard,
        })
    }

    pub async fn list(&self) -> Result<Vec<WidgetSummary>, Error> {
        let mut folders = match fs::read_dir(&self.root).await {
            Ok(folders) => folders,
            Err(why) if why.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(why) => return Err(why.into()),
        };
        let mut summaries = Vec::new();
        while let Some(folder) = folders.next_entry().await? {
            let Some(id) = folder
                .file_name()
                .into_string()
                .ok()
                .filter(|id| valid_id(id))
            else {
                continue;
            };
            if !folder.file_type().await?.is_dir() {
                continue;
            }
            let Some(record) = read_record(&folder.path()).await? else {
                continue;
            };
            let spec = record.cached.as_ref().map(|saved| &saved.spec);
            let theme = match spec {
                Some(spec) => spec.theme.clone(),
                None => record.manifest.initial_spec()?.and_then(|spec| spec.theme),
            };
            summaries.push(WidgetSummary {
                identity: record.identity(&id),
                theme,
                maker: record.maker.clone(),
            });
        }
        summaries.sort_by(|a, b| {
            (a.identity.order, &a.identity.id).cmp(&(b.identity.order, &b.identity.id))
        });
        Ok(summaries)
    }
}

impl Stored {
    fn identity(&self, id: &str) -> WidgetIdentity {
        WidgetIdentity {
            id: id.to_string(),
            title: self.manifest.title.clone(),
            subtitle: self.manifest.subtitle.clone(),
            icon: self.manifest.icon.clone(),
            sizes: self.manifest.sizes.clone(),
            refresh_interval_sec: self.manifest.refresh_interval_sec,
            order: self.manifest.order,
            updated_at: self.updated_at,
            has_command: self.manifest.command.is_some(),
            has_action_command: self.manifest.action_command.is_some(),
        }
    }
}

impl Slot {
    pub async fn read(&self) -> Result<Option<Stored>, Error> {
        read_record(&self.dir).await
    }

    pub async fn put(
        &self,
        manifest: WidgetManifest,
        state: Option<Value>,
        maker: Option<String>,
        now: u64,
    ) -> Result<Stored, Error> {
        manifest.validate()?;
        // A manifest can switch generators while its last good output is still useful.
        // An explicit fallback or a different publisher supersedes the old cached output.
        let cached = if manifest.command.is_some() && manifest.spec.is_none() {
            self.read()
                .await?
                .filter(|old| old.maker == maker)
                .and_then(|old| old.cached)
        } else {
            None
        };
        let record = Stored {
            manifest,
            updated_at: now,
            maker,
            cached,
        };
        let previous = read_state(&self.dir).await?;
        let initial = state.as_ref().or(previous.as_ref());
        if let (Some(spec), Some(state)) = (record.manifest.initial_spec()?, initial) {
            spec.bind(state)?;
        }
        fs::create_dir_all(&self.dir).await?;
        let state = match state {
            Some(state) => Some(state),
            None if previous.is_none() => Some(json!({})),
            None => None,
        };
        if let Some(state) = &state {
            write_state(&self.dir, state).await?;
        }
        if let Err(error) = write_json(&self.dir, MANIFEST, &record, MAX_RECORD_BYTES).await {
            if state.is_some() {
                match previous {
                    Some(previous) => write_state(&self.dir, &previous).await?,
                    None => fs::remove_file(self.dir.join(STATE)).await?,
                }
            }
            return Err(error);
        }
        Ok(record)
    }

    pub async fn delete(&self) -> Result<(), Error> {
        fs::remove_dir_all(&self.dir).await?;
        Ok(())
    }

    pub async fn apply(
        &self,
        record: &mut Stored,
        action: StateAction<'_>,
        maker: Option<String>,
    ) -> Result<(), Error> {
        let next = action.apply(self.state().await?)?;
        // A failed binding must leave a zero-script widget's old state intact.
        if record.manifest.command.is_none() {
            if let Some(saved) = &record.cached {
                saved.spec.clone().bind(&next)?;
            } else if let Some(spec) = record.manifest.initial_spec()? {
                spec.bind(&next)?;
            }
        }
        self.attribute(record, maker).await?;
        write_state(&self.dir, &next).await
    }

    async fn attribute(&self, record: &mut Stored, maker: Option<String>) -> Result<(), Error> {
        if let Some(maker) = maker {
            record.maker = Some(maker);
            write_json(&self.dir, MANIFEST, record, MAX_RECORD_BYTES).await?;
        }
        Ok(())
    }

    pub async fn action(
        &self,
        record: &mut Stored,
        request: &ActionRequest,
        maker: Option<String>,
        now: u64,
    ) -> Result<WidgetDetail, Error> {
        if record.manifest.action_command.is_none() {
            return Err(Error::Invalid("unknown widget action"));
        }
        let input =
            serde_json::to_vec(request).map_err(|_| Error::Invalid("invalid widget action"))?;
        // A script can write private action input to state even if it exits unsuccessfully.
        self.attribute(record, maker).await?;
        let command = record
            .manifest
            .action_command
            .as_ref()
            .ok_or(Error::Invalid("unknown widget action"))?;
        let output = runner::run(&self.id, &self.dir, command, Some(input)).await?;
        if let Ok(spec) = WidgetSpec::parse(&output) {
            return self.generated(record, spec, now).await;
        }
        self.detail(record, now).await
    }

    pub async fn detail(&self, record: &mut Stored, now: u64) -> Result<WidgetDetail, Error> {
        let error = if let Some(command) = &record.manifest.command {
            let generated = runner::run(&self.id, &self.dir, command, None)
                .await
                .and_then(|output| WidgetSpec::parse(&output));
            match generated {
                Ok(spec) => match self.generated(record, spec, now).await {
                    Ok(detail) => return Ok(detail),
                    Err(why) => why,
                },
                Err(why) => why,
            }
        } else {
            return self.fallback(record, now, None).await;
        };
        self.fallback(record, now, Some(error.to_string())).await
    }

    async fn state(&self) -> Result<Value, Error> {
        Ok(read_state(&self.dir).await?.unwrap_or_else(|| json!({})))
    }

    async fn generated(
        &self,
        record: &mut Stored,
        spec: WidgetSpec,
        now: u64,
    ) -> Result<WidgetDetail, Error> {
        let rendered = spec.clone().bind(&self.state().await?)?;
        let previous = record.cached.replace(Generated {
            spec,
            rendered: rendered.clone(),
            at: now,
        });
        if let Err(why) = write_json(&self.dir, MANIFEST, record, MAX_RECORD_BYTES).await {
            record.cached = previous;
            return Err(why);
        }
        Ok(self.answer(record, now, None, Some(rendered)))
    }

    async fn fallback(
        &self,
        record: &Stored,
        now: u64,
        error: Option<String>,
    ) -> Result<WidgetDetail, Error> {
        if let Some(saved) = &record.cached {
            let bound = self
                .state()
                .await
                .and_then(|state| saved.spec.clone().bind(&state));
            let (spec, error) = match bound {
                Ok(bound) => (bound, error),
                Err(why) => (
                    saved.rendered.clone(),
                    error.or_else(|| Some(why.to_string())),
                ),
            };
            let at = if error.is_some() { saved.at } else { now };
            return Ok(self.answer(record, at, error, Some(spec)));
        }
        let at = if error.is_some() {
            record.updated_at
        } else {
            now
        };
        let spec = match record.manifest.initial_spec()? {
            Some(spec) => {
                let state = self.state().await;
                let rendered = state.and_then(|state| spec.clone().bind(&state));
                Some(match rendered {
                    Ok(rendered) => rendered,
                    Err(_) if error.is_some() => spec.bind(&Value::Null)?,
                    Err(why) => return Err(why),
                })
            }
            None => None,
        };
        Ok(self.answer(record, at, error, spec))
    }

    fn answer(
        &self,
        record: &Stored,
        generated_at: u64,
        error: Option<String>,
        spec: Option<WidgetSpec>,
    ) -> WidgetDetail {
        WidgetDetail {
            identity: record.identity(&self.id),
            generated_at,
            stale: error.is_some(),
            error,
            spec,
        }
    }
}

async fn read_record(dir: &Path) -> Result<Option<Stored>, Error> {
    read_json(&dir.join(MANIFEST), MAX_RECORD_BYTES).await
}

async fn read_state(dir: &Path) -> Result<Option<Value>, Error> {
    read_json(&dir.join(STATE), MAX_STATE_BYTES).await
}

async fn read_json<T: DeserializeOwned>(path: &Path, limit: usize) -> Result<Option<T>, Error> {
    match fs::symlink_metadata(path).await {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Err(io::Error::other("widget data must be a regular file").into()),
        Err(why) if why.kind() == ErrorKind::NotFound => return Ok(None),
        Err(why) => return Err(why.into()),
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .await?
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > limit {
        return Err(io::Error::other("widget data exceeds its storage limit").into());
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|why| io::Error::new(ErrorKind::InvalidData, why).into())
}

async fn write_state(dir: &Path, state: &Value) -> Result<(), Error> {
    write_json(dir, STATE, state, MAX_STATE_BYTES).await
}

async fn write_json<T: Serialize>(
    dir: &Path,
    name: &str,
    item: &T,
    limit: usize,
) -> Result<(), Error> {
    let bytes = serde_json::to_vec(item).map_err(io::Error::other)?;
    if bytes.len() > limit {
        return Err(Error::Invalid("widget data exceeds its storage limit"));
    }
    let temporary = dir.join(format!(".{name}.new"));
    // A stopped Host may leave a staging file. Start clean and never follow a symlink.
    match fs::remove_file(&temporary).await {
        Ok(()) => {}
        Err(why) if why.kind() == ErrorKind::NotFound => {}
        Err(why) => return Err(why.into()),
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .await?;
    file.write_all(&bytes).await?;
    file.sync_all().await?;
    fs::rename(&temporary, dir.join(name)).await?;
    Ok(())
}
