//! Synchronous adapter contracts. Run blocking cloud calls on a worker.
use std::{collections::HashMap, sync::Mutex, time::Duration};

/// Compute backend selected by the runtime, independent of the Pod Provider identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderKind {
    AzureConfidentialAci,
    GcpConfidentialVm,
    BareMetalSevSnp,
    LocalSelfHosted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceTier {
    /// 1 vCPU and 2 GiB.
    Standard,
    /// 4 vCPUs and 8 GiB.
    Power,
}

#[derive(Debug, Clone, Copy)]
pub struct WakePolicy {
    pub idle_cooldown: Duration,
    pub drain_grace: Duration,
    pub tier: ResourceTier,
}

pub struct PodSpec {
    pub pod_id: String,
    pub provider: ProviderKind,
    pub image_digest: [u8; 32],
    pub vault_alias: String,
    pub wake_policy: WakePolicy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PodStatus {
    Provisioning,
    Sleeping,
    Waking,
    Running,
    Draining,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeError {
    Missing,
    Conflict,
    Unsupported,
    Denied,
    Unavailable,
}

pub trait PodRuntime: Send + Sync {
    fn provision(&self, spec: &PodSpec) -> Result<(), RuntimeError>;
    fn wake(&self, pod_id: &str) -> Result<(), RuntimeError>;
    /// Drain and commit the checkpoint before stopping compute.
    fn sleep(&self, pod_id: &str) -> Result<(), RuntimeError>;
    fn status(&self, pod_id: &str) -> Result<PodStatus, RuntimeError>;
    /// Remove compute only. Vault deletion is an independent operation.
    fn destroy(&self, pod_id: &str) -> Result<(), RuntimeError>;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VaultObject {
    pub etag: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreError {
    Conflict,
    Denied,
    Unavailable,
    InvalidAlias,
}

pub trait VaultStore: Send + Sync {
    fn get(&self, alias: &str) -> Result<Option<VaultObject>, StoreError>;
    /// None means create only. Some requires the current opaque revision of this alias.
    fn put_if_match(
        &self,
        alias: &str,
        expected_etag: Option<&str>,
        bytes: &[u8],
    ) -> Result<String, StoreError>;
    /// Idempotent, unconditional removal. Serialize with lifecycle operations.
    fn delete(&self, alias: &str) -> Result<(), StoreError>;
}

#[derive(Default)]
pub struct MemoryVaultStore(Mutex<State>);

#[derive(Default)]
struct State {
    revision: u64,
    entries: HashMap<String, VaultObject>,
}

impl MemoryVaultStore {
    fn state(&self, alias: &str) -> Result<std::sync::MutexGuard<'_, State>, StoreError> {
        if alias.is_empty() || alias.len() > 512 {
            return Err(StoreError::InvalidAlias);
        }
        self.0.lock().map_err(|_| StoreError::Unavailable)
    }
}

impl VaultStore for MemoryVaultStore {
    fn get(&self, alias: &str) -> Result<Option<VaultObject>, StoreError> {
        Ok(self.state(alias)?.entries.get(alias).cloned())
    }

    fn put_if_match(
        &self,
        alias: &str,
        expected_etag: Option<&str>,
        bytes: &[u8],
    ) -> Result<String, StoreError> {
        let mut state = self.state(alias)?;
        if state.entries.get(alias).map(|o| o.etag.as_str()) != expected_etag {
            return Err(StoreError::Conflict);
        }
        // Monotonic across aliases, identical payloads and delete/recreate.
        state.revision = state
            .revision
            .checked_add(1)
            .ok_or(StoreError::Unavailable)?;
        let etag = state.revision.to_string();
        state.entries.insert(
            alias.to_owned(),
            VaultObject {
                etag: etag.clone(),
                bytes: bytes.to_vec(),
            },
        );
        Ok(etag)
    }

    fn delete(&self, alias: &str) -> Result<(), StoreError> {
        self.state(alias)?.entries.remove(alias);
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn stale_writes_never_replace_a_new_revision() {
        let store = MemoryVaultStore::default();
        assert_eq!(store.get(""), Err(StoreError::InvalidAlias));
        assert_eq!(store.get("a"), Ok(None));
        let first = store.put_if_match("a", None, b"x").unwrap();
        let other = store.put_if_match("b", None, b"x").unwrap();
        let second = store.put_if_match("a", Some(&first), b"x").unwrap();
        for expected in [Some(first.as_str()), Some(other.as_str()), None] {
            assert_eq!(
                store.put_if_match("a", expected, b"bad"),
                Err(StoreError::Conflict)
            );
        }
        let object = store.get("a").unwrap().unwrap();
        assert_eq!(object.etag, second);
        assert_eq!(object.bytes, b"x");
        store.delete("a").unwrap();
        store.delete("a").unwrap();
        assert_eq!(
            store.put_if_match("a", Some(&second), b"bad"),
            Err(StoreError::Conflict)
        );
        store.put_if_match("a", None, b"x").unwrap();
        assert_eq!(
            store.put_if_match("a", Some(&second), b"bad"),
            Err(StoreError::Conflict)
        );
        assert_eq!(store.get("b").unwrap().unwrap().etag, other);
    }

    #[test]
    fn one_winner_per_revision_including_initial_creation() {
        let store = &MemoryVaultStore::default();
        let mut revision = None::<String>;
        for _ in 0..4 {
            let gate = &std::sync::Barrier::new(8);
            let expected = revision.as_deref();
            let winners = std::thread::scope(|scope| {
                let joins: Vec<_> = (0..8)
                    .map(|n| {
                        scope.spawn(move || {
                            gate.wait();
                            (n, store.put_if_match("a", expected, &[n]))
                        })
                    })
                    .collect();
                joins
                    .into_iter()
                    .filter_map(|join| match join.join().unwrap() {
                        (n, Ok(etag)) => Some(VaultObject {
                            etag,
                            bytes: vec![n],
                        }),
                        (_, Err(StoreError::Conflict)) => None,
                        (_, Err(other)) => panic!("{other:?}"),
                    })
                    .collect::<Vec<_>>()
            });
            assert_eq!(winners.len(), 1);
            let winner = store.get("a").unwrap().unwrap();
            assert_eq!(winner, winners[0]);
            revision = Some(winner.etag);
        }
    }
}
