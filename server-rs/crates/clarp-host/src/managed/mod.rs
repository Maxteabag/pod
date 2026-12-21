//! Managed Pod runtime: confidential device-held vault key custody, short-lived per-user
//! Gateway bearer tokens, persistent `~/.pod/{bin,skills,state}` PODVAULT customization layer,
//! and declarative `connectors.toml` boot sync.
//!
//! Zero brand-specific branches: every Provider difference is declarative via
//! `PodProviderManifest` and environment/config.

pub mod connectors_sync;
pub mod vault_layer;

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use clarp_e2e::PodProviderManifest;
use clarp_e2e::hosting::VaultStore;
use clarp_e2e::vault::{Kek, read_bounded};
use serde::Serialize;
use zeroize::Zeroizing;

use crate::config::{Config, HostMode};

const DEFAULT_VAULT_ALIAS: &str = "pod-user-vault";
const MAX_GATEWAY_TOKEN_BYTES: usize = 4096;
const MAX_MANIFEST_BYTES: usize = 64 * 1024;

/// Non-secret status of the Managed Pod device-held vault key.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DeviceKeyStatus {
    pub managed: bool,
    pub unlocked: bool,
    pub alias: String,
    pub generation: u64,
    pub hydrated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unlocked_by_device: Option<String>,
}

#[derive(Default)]
struct KeyState {
    kek: Option<Kek>,
    generation: u64,
    etag: Option<String>,
    hydrated: bool,
    unlocked_by_device: Option<String>,
}

/// Runtime state for a Managed Pod Host.
pub struct ManagedRuntime {
    managed: bool,
    vault_alias: String,
    home_dir: PathBuf,
    staging_dir: PathBuf,
    vault_store: Option<Arc<dyn VaultStore>>,
    gateway_token_file: Option<PathBuf>,
    manifest: Option<PodProviderManifest>,
    connector_catalog_url_override: Option<String>,
    key_state: Mutex<KeyState>,
}

impl ManagedRuntime {
    /// Default inactive runtime for self-hosted Hosts and test fixtures.
    pub fn disabled(data_dir: &Path) -> Self {
        let home_dir = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| data_dir.to_path_buf());
        Self {
            managed: false,
            vault_alias: DEFAULT_VAULT_ALIAS.to_owned(),
            home_dir,
            staging_dir: data_dir.join("managed-vault-stage"),
            vault_store: None,
            gateway_token_file: None,
            manifest: None,
            connector_catalog_url_override: None,
            key_state: Mutex::new(KeyState::default()),
        }
    }

    /// Builds a `ManagedRuntime` from Host config and environment variables without brand branches.
    pub fn from_environment(config: &Config) -> Result<Self, String> {
        let managed = config.gateway.managed_mode
            || std::env::var("POD_HOST_MODE").as_deref() == Ok("managed");
        let home_dir = std::env::var_os("POD_HOME_DIR")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from)
            .unwrap_or_else(|| config.data_dir.clone());
        let vault_alias = std::env::var("POD_VAULT_ALIAS")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_VAULT_ALIAS.to_owned());

        let gateway_token_file = std::env::var_os("POD_GATEWAY_TOKEN_FILE")
            .map(PathBuf::from)
            .or_else(|| {
                let default_path = PathBuf::from("/run/pod/token");
                (managed && default_path.is_file()).then_some(default_path)
            });

        let vault_store: Option<Arc<dyn VaultStore>> =
            if let Some(dir) = std::env::var_os("POD_VAULT_STORE_DIR") {
                Some(Arc::new(vault_layer::FileVaultStore::open(PathBuf::from(
                    dir,
                ))?))
            } else {
                None
            };

        let manifest = if let Some(path) = std::env::var_os("POD_PROVIDER_MANIFEST_FILE") {
            let raw = read_bounded(Path::new(&path), MAX_MANIFEST_BYTES)
                .map_err(|e| format!("failed to read POD_PROVIDER_MANIFEST_FILE: {e}"))?;
            let parsed: PodProviderManifest = serde_json::from_slice(&raw)
                .map_err(|e| format!("invalid PodProviderManifest: {e}"))?;
            parsed
                .validate()
                .map_err(|e| format!("PodProviderManifest validation failed: {e}"))?;
            Some(parsed)
        } else {
            None
        };

        let connector_catalog_url_override = std::env::var("POD_CONNECTOR_CATALOG_URL")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());

        Ok(Self {
            managed,
            vault_alias,
            home_dir,
            staging_dir: config.data_dir.join("managed-vault-stage"),
            vault_store,
            gateway_token_file,
            manifest,
            connector_catalog_url_override,
            key_state: Mutex::new(KeyState::default()),
        })
    }

    /// Programmatic constructor for tests and embedded Managed Mode wiring.
    pub fn with_store(
        managed: bool,
        home_dir: PathBuf,
        staging_dir: PathBuf,
        vault_alias: String,
        vault_store: Option<Arc<dyn VaultStore>>,
        gateway_token_file: Option<PathBuf>,
        manifest: Option<PodProviderManifest>,
    ) -> Self {
        Self {
            managed,
            vault_alias,
            home_dir,
            staging_dir,
            vault_store,
            gateway_token_file,
            manifest,
            connector_catalog_url_override: None,
            key_state: Mutex::new(KeyState::default()),
        }
    }

    pub fn is_managed(&self) -> bool {
        self.managed
    }

    pub fn vault_alias(&self) -> &str {
        &self.vault_alias
    }

    pub fn home_dir(&self) -> &Path {
        &self.home_dir
    }

    pub fn manifest(&self) -> Option<&PodProviderManifest> {
        self.manifest.as_ref()
    }

    /// Returns the declarative `connectors.toml` URL from `PodProviderManifest` or explicit config.
    pub fn connector_catalog_url(&self) -> Option<String> {
        self.manifest
            .as_ref()
            .and_then(|m| m.connector_catalog_url.clone())
            .or_else(|| self.connector_catalog_url_override.clone())
    }

    /// Reads the current short-lived per-user Gateway bearer token from the mounted token file
    /// (supporting live rotation without Host restart) or `POD_GATEWAY_TOKEN`.
    /// Never holds or exposes master provider keys.
    pub fn gateway_bearer_token(&self) -> Option<Zeroizing<String>> {
        if let Some(path) = &self.gateway_token_file
            && let Ok(bytes) = read_bounded(path, MAX_GATEWAY_TOKEN_BYTES)
        {
            let text = String::from_utf8_lossy(&bytes).trim().to_owned();
            if !text.is_empty() {
                return Some(Zeroizing::new(text));
            }
        }
        if self.managed
            && let Ok(raw) = std::env::var("POD_GATEWAY_TOKEN")
        {
            let trimmed = raw.trim().to_owned();
            if !trimmed.is_empty() {
                return Some(Zeroizing::new(trimmed));
            }
        }
        None
    }

    /// Runs Managed Mode boot initialization: ensures `~/.pod/{bin,skills,state}` exist and
    /// registers `~/.pod/bin` ahead of `PATH` for all spawned child processes.
    pub fn prepare_customization_paths(&self) -> Result<PathBuf, String> {
        let bin_dir = vault_layer::ensure_pod_dirs(&self.home_dir)?;
        clarp_child::register_prepend_path(bin_dir.clone());
        Ok(bin_dir)
    }

    /// Installs the device-released 32-byte checkpoint KEK in confidential memory only.
    /// If a `VaultStore` is attached and customization has not been hydrated yet, hydrates
    /// `~/.pod/{bin,skills,state}` immediately and registers `~/.pod/bin` on child `PATH`.
    pub fn install_device_key(
        &self,
        device_id: &str,
        raw_key: Zeroizing<[u8; 32]>,
    ) -> Result<DeviceKeyStatus, String> {
        let kek = Kek::from_bytes(raw_key);
        let mut guard = self
            .key_state
            .lock()
            .map_err(|_| "managed key state poisoned".to_string())?;

        if let Some(store) = &self.vault_store
            && !guard.hydrated
        {
            let min_gen = (guard.generation > 0).then_some(guard.generation);
            let etag = vault_layer::hydrate_from_store(
                &self.home_dir,
                &self.staging_dir,
                store.as_ref(),
                &self.vault_alias,
                &kek,
                min_gen,
            )?;
            guard.etag = etag;
            guard.hydrated = true;
            let bin_dir = self.home_dir.join(".pod").join("bin");
            clarp_child::register_prepend_path(bin_dir);
        }

        guard.kek = Some(kek);
        guard.unlocked_by_device = Some(device_id.to_owned());
        Ok(DeviceKeyStatus {
            managed: self.managed,
            unlocked: true,
            alias: self.vault_alias.clone(),
            generation: guard.generation,
            hydrated: guard.hydrated,
            unlocked_by_device: guard.unlocked_by_device.clone(),
        })
    }

    /// Persists `~/.pod/{bin,skills,state}` to the configured `VaultStore` inside `PODVAULT`.
    pub fn persist_customization(&self) -> Result<u64, String> {
        let Some(store) = &self.vault_store else {
            return Ok(0);
        };
        let mut guard = self
            .key_state
            .lock()
            .map_err(|_| "managed key state poisoned".to_string())?;
        let Some(kek) = guard.kek.as_ref() else {
            return Err("cannot persist customization without unlocked device key".into());
        };
        let next_gen = guard
            .generation
            .checked_add(1)
            .ok_or_else(|| "checkpoint generation overflow".to_string())?;
        let new_etag = vault_layer::seal_to_store(
            &self.home_dir,
            &self.staging_dir,
            store.as_ref(),
            &self.vault_alias,
            kek,
            next_gen,
            guard.etag.as_deref(),
        )?;
        guard.generation = next_gen;
        guard.etag = Some(new_etag);
        Ok(next_gen)
    }

    /// Persists customization (if unlocked) and erases the in-memory `Kek` on sleep/shutdown.
    pub fn sleep_and_erase(&self) -> Result<(), String> {
        let has_key = self
            .key_state
            .lock()
            .map(|g| g.kek.is_some())
            .unwrap_or(false);
        let persist_res = if has_key && self.vault_store.is_some() {
            self.persist_customization().map(|_| ())
        } else {
            Ok(())
        };
        self.erase_device_key();
        persist_res
    }

    /// Erases the in-memory checkpoint KEK immediately.
    pub fn erase_device_key(&self) {
        if let Ok(mut guard) = self.key_state.lock() {
            guard.kek = None;
            guard.unlocked_by_device = None;
        }
    }

    /// Non-secret status report for `GET /e2e/device-key`.
    pub fn status(&self) -> DeviceKeyStatus {
        let Ok(guard) = self.key_state.lock() else {
            return DeviceKeyStatus {
                managed: self.managed,
                unlocked: false,
                alias: self.vault_alias.clone(),
                generation: 0,
                hydrated: false,
                unlocked_by_device: None,
            };
        };
        DeviceKeyStatus {
            managed: self.managed,
            unlocked: guard.kek.is_some(),
            alias: self.vault_alias.clone(),
            generation: guard.generation,
            hydrated: guard.hydrated,
            unlocked_by_device: guard.unlocked_by_device.clone(),
        }
    }

    /// Helper for `EffectiveGateway`: returns `HostMode::Managed` when managed mode is active.
    pub fn effective_host_mode(&self, base: HostMode) -> HostMode {
        if self.managed {
            HostMode::Managed
        } else {
            base
        }
    }
}
