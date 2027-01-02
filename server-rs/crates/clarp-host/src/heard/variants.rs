//! Selection, loading and use of the one additional local speech worker.

use super::*;
use clarp_speech::listen::Deaf;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

/// How long a clip waits for the model it is to be heard with to be loaded. The load goes on
/// for as long as a load may take (a large model is first unpacked), and a later clip has it.
const LOAD_WAITS: Duration = Duration::from_secs(150);

type Cached = Option<(String, Arc<Whisper>)>;
pub(super) type Selection = OwnedMutexGuard<Cached>;

#[derive(Default)]
pub(super) struct Variants {
    loaded: Arc<AsyncMutex<Cached>>,
    inference: Arc<AsyncMutex<()>>,
}

impl Variants {
    pub(super) fn ready_model(&self) -> Option<String> {
        let slot = self.loaded.try_lock().ok()?;
        let (id, engine) = slot.as_ref()?;
        engine.ready().then(|| id.clone())
    }

    pub(super) async fn exclusive(&self) -> Selection {
        self.loaded.clone().lock_owned().await
    }

    /// Default and alternative workers share the same inference turn.
    pub(super) async fn inference(&self) -> Result<OwnedMutexGuard<()>, AttemptError> {
        tokio::time::timeout(WAITS, self.inference.clone().lock_owned())
            .await
            .map_err(|why| engine_failure(Failure::Busy, why))
    }

    /// The selection guard stays with the clip through inference, including if the HTTP
    /// request goes away while a blocking worker operation is still in progress.
    pub(super) async fn select(
        &self,
        default: &Arc<Whisper>,
        id: &str,
        inventory: &inventory::Inventory,
        has_fallback: bool,
    ) -> Result<(Arc<Whisper>, Selection), AttemptError> {
        let pending = self.loaded.clone().lock_owned();
        let mut slot = if has_fallback {
            tokio::time::timeout(WAITS, pending)
                .await
                .map_err(|why| engine_failure(Failure::Busy, why))?
        } else {
            tokio::time::timeout(LOAD_WAITS, pending)
                .await
                .map_err(|_| deaf(Deaf::Loading, id))?
        };
        let path = inventory
            .path(id)
            .ok_or_else(|| engine_failure(Failure::UnknownModel, id))?;
        if let Some((loaded, engine)) = slot.as_ref()
            && loaded == id
            && engine.ready()
        {
            return Ok((engine.clone(), slot));
        }
        let default = default.clone();
        let selected = id.to_owned();
        let load = tokio::task::spawn_blocking(move || {
            drop(slot.take());
            let model = selected.split_once(':').map_or("", |(_, model)| model);
            let language = languages::own_language(model).map(str::to_owned);
            let worker = default
                .installed_variant(&selected, &path, language)
                .map_err(|error| deaf(error, &selected))?;
            let worker = Arc::new(worker);
            *slot = Some((selected, worker.clone()));
            Ok((worker, slot))
        });
        tokio::time::timeout(LOAD_WAITS, load)
            .await
            .map_err(|_| deaf(Deaf::Loading, id))?
            .map_err(|why| engine_failure(Failure::Failed, why))?
    }
}

impl Ears {
    pub(super) fn warm_backup(self: &Arc<Self>, id: &str) {
        let Some((worker, _)) = &self.own else { return };
        if self.own_id().as_deref() == Some(id) {
            worker.warm();
            return;
        }
        // Do not queue another load behind an active selection or inference.
        if self.variants.loaded.try_lock().is_err() {
            return;
        }
        let ears = self.clone();
        let id = id.to_owned();
        tokio::spawn(async move {
            if let Some((worker, _)) = &ears.own
                && let Err(error) = ears
                    .variants
                    .select(worker, &id, &ears.inventory, true)
                    .await
            {
                let why = match &error {
                    AttemptError::Failed {
                        detail: Some(detail),
                        ..
                    } => detail.as_str(),
                    _ => error.word(),
                };
                eprintln!("clarp-host: could not warm local speech backup: {why}");
            }
        });
    }
}
