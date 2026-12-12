//! A pending repair locates queues. It cannot supply an endpoint or prove
//! identity. Both come from the current connection's server-info reply.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Weak;

use super::{Engine, FormEventStore, Object, lock};

#[derive(Clone)]
pub(super) struct Authority {
    pub origin: String,
    pub identity: Object,
    pub requested: Option<String>,
    client: Weak<dyn Send + Sync>,
    generation: u64,
}

impl Authority {
    pub fn new(engine: &Engine, info: &Object) -> Self {
        let identity = info
            .iter()
            .filter(|(key, _)| matches!(key.as_str(), "server_id" | "previous_server_ids"))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        Self {
            origin: engine.form_event_origin(),
            identity,
            requested: engine.repair_identity.clone(),
            client: engine.api.media_owner(),
            generation: engine.api.media_generation(),
        }
    }

    pub fn current(&self, engine: &Engine) -> bool {
        self.client.ptr_eq(&engine.api.media_owner())
            && self.generation == engine.api.media_generation()
            && self.origin == engine.form_event_origin()
    }

    pub fn verifies(&self, source: &str) -> bool {
        source.split_once('|').is_some_and(|(expected, url)| {
            !expected.trim().is_empty()
                && !url.is_empty()
                && !url.contains('|')
                && clarp_net::probe::same_host(&self.identity, expected)
        })
    }
}

// The exact recorded origin -> the exact accepted origin. Keep this tiny
// index beside the journals. Never rewrite a checkpoint, cursor or policy.
const FILE: &str = "pending-repairs.json";
type Moves = HashMap<String, String>;

fn read(root: &Path) -> io::Result<Moves> {
    match fs::read(root.join(FILE)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Moves::new()),
        Err(e) => Err(e),
    }
}

// Other desktop windows share the root. Serialize read-modify-rename on
// the directory itself so a rename cannot move the lock out from under us.
fn update(root: &Path, edit: impl FnOnce(&mut Moves) -> bool) -> io::Result<Moves> {
    let dir = File::open(root)?;
    dir.try_lock().map_err(io::Error::other)?;
    let mut moves = read(root)?;
    if !edit(&mut moves) {
        return Ok(moves);
    }
    let path = root.join(FILE);
    if moves.is_empty() {
        fs::remove_file(path)?;
    } else {
        let bytes = serde_json::to_vec(&moves).map_err(io::Error::other)?;
        let temp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
        let mut file = File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)?;
        let written = file
            .write_all(&bytes)
            .and_then(|()| file.sync_all())
            .and_then(|()| fs::rename(&temp, &path));
        if let Err(error) = written {
            let _ = fs::remove_file(temp);
            return Err(error);
        }
    }
    // The rename is already visible. A filesystem that cannot sync a
    // directory must not make the caller roll back an accepted repair.
    if let Err(error) = dir.sync_all() {
        eprintln!("Engine: cannot sync the form event repair directory: {error}");
    }
    Ok(moves)
}

pub(super) fn record(root: &Path, old: &str, new: &str) -> io::Result<()> {
    if !root.try_exists()? {
        return Ok(()); // No journals yet.
    }
    update(root, |moves| {
        moves.remove(new);
        for target in moves.values_mut() {
            if target.as_str() == old {
                *target = new.to_owned();
            }
        }
        moves.insert(old.to_owned(), new.to_owned());
        true
    })?;
    Ok(())
}

pub(super) fn sources(root: &Path, proof: &Authority) -> io::Result<Vec<String>> {
    if !proof.verifies(&proof.origin) {
        return Ok(Vec::new());
    }
    let mut moves = match read(root) {
        Ok(moves) => moves,
        Err(error) => {
            // Keep direct recovery working even if no move can be trusted.
            eprintln!("Engine: cannot read pending form event repairs: {error}");
            return Ok(Vec::new());
        }
    };
    // Returning to the original address cancels forwarding before new
    // events can join that origin's queue.
    if moves.contains_key(&proof.origin) {
        moves = update(root, |moves| moves.remove(&proof.origin).is_some())?;
    }
    Ok(moves
        .into_iter()
        .filter_map(|(old, target)| (target == proof.origin && proof.verifies(&old)).then_some(old))
        .collect())
}

pub(super) fn drained(
    root: &Path,
    store: &FormEventStore,
    generation: u64,
    target: &str,
) -> io::Result<()> {
    if !lock(store).logs.is_empty() {
        return Ok(());
    }
    update(root, |moves| {
        let owner = lock(store);
        if owner.generation == generation
            && owner.logs.is_empty()
            && owner.opening.is_empty()
            && moves
                .get(&owner.origin)
                .is_some_and(|saved| saved == target)
        {
            moves.remove(&owner.origin);
            return true;
        }
        false
    })?;
    Ok(())
}
