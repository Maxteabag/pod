//! One internal bridge per Pod. Only provider-written files are mounted.
//! The image's checkpoint command drains and emits a sealed blob on stdout.
use crate::vault::atomic;
use clarp_e2e::hosting::{
    PodRuntime, PodSpec, PodStatus, ProviderKind, ResourceTier, RuntimeError as E, VaultStore,
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

type Result<T> = std::result::Result<T, E>;
#[derive(Serialize, Deserialize)]
struct Metadata {
    container: String,
    alias: String,
    grace: u64,
    etag: Option<String>,
}
pub struct DockerRuntime {
    root: PathBuf,
    vault: Arc<dyn VaultStore>,
    command: Vec<String>,
    checkpoint: Vec<String>,
}
fn docker(args: &[&str]) -> Result<Vec<u8>> {
    let mut command = Command::new("docker");
    command.env_clear();
    for name in ["HOME", "PATH", "XDG_RUNTIME_DIR"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    let out = command.args(args).output().map_err(|_| E::Unavailable)?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(E::Unavailable)
    }
}
fn output(args: &[&str]) -> Result<String> {
    Ok(String::from_utf8(docker(args)?)
        .map_err(|_| E::Unavailable)?
        .trim()
        .to_owned())
}
fn save(dir: &Path, info: &Metadata) -> Result<()> {
    atomic(
        &dir.join("metadata"),
        &serde_json::to_vec(info).map_err(|_| E::Unavailable)?,
    )
    .map_err(|_| E::Unavailable)
}
fn status(info: &Metadata) -> Result<PodStatus> {
    match output(&[
        "inspect",
        "--type",
        "container",
        "--format",
        "{{.State.Status}}",
        &info.container,
    ])?
    .as_str()
    {
        "running" => Ok(PodStatus::Running),
        "created" | "exited" => Ok(PodStatus::Sleeping),
        _ => Ok(PodStatus::Failed),
    }
}

impl DockerRuntime {
    pub fn new(
        root: impl AsRef<Path>,
        vault: Arc<dyn VaultStore>,
        command: Vec<String>,
        checkpoint: Vec<String>,
    ) -> Result<Self> {
        if checkpoint.is_empty() {
            return Err(E::Denied);
        }
        fs::create_dir_all(&root).map_err(|_| E::Unavailable)?;
        let root = root.as_ref().canonicalize().map_err(|_| E::Unavailable)?;
        if root.to_string_lossy().contains(',') {
            return Err(E::Denied);
        }
        Ok(Self {
            root,
            vault,
            command,
            checkpoint,
        })
    }
    fn locked<T>(
        &self,
        id: &str,
        op: impl FnOnce(&Path, Option<Metadata>) -> Result<T>,
    ) -> Result<T> {
        if !crate::valid_id(id) {
            return Err(E::Denied);
        }
        let dir = self.root.join(id);
        fs::create_dir_all(&dir).map_err(|_| E::Unavailable)?;
        let lock = File::options()
            .create(true)
            .append(true)
            .open(dir.join("lock"))
            .map_err(|_| E::Unavailable)?;
        lock.lock().map_err(|_| E::Unavailable)?;
        let info = match fs::read(dir.join("metadata")) {
            Ok(data) => Some(serde_json::from_slice(&data).map_err(|_| E::Unavailable)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            _ => return Err(E::Unavailable),
        };
        op(&dir, info)
    }
    // Expose just this Pod's gateway socket inside its read-only stage.
    pub(crate) fn bind(&self, id: &str, alias: &str) -> Result<tokio::net::UnixListener> {
        self.locked(id, |dir, info| {
            if info.is_some_and(|i| i.alias != alias) {
                return Err(E::Denied);
            }
            let stage = dir.join("stage");
            fs::create_dir_all(&stage).map_err(|_| E::Unavailable)?;
            let path = stage.join("gateway.sock");
            if path.exists() {
                fs::remove_file(&path).map_err(|_| E::Unavailable)?;
            }
            tokio::net::UnixListener::bind(path).map_err(|_| E::Unavailable)
        })
    }
    pub fn deliver_token(&self, id: &str, token: &str) -> Result<()> {
        self.locked(id, |dir, info| {
            if status(&info.ok_or(E::Missing)?)? != PodStatus::Running {
                return Err(E::Conflict);
            }
            atomic(&dir.join("stage/token"), token.as_bytes()).map_err(|_| E::Unavailable)
        })
    }
}
impl PodRuntime for DockerRuntime {
    fn provision(&self, spec: &PodSpec) -> Result<()> {
        if spec.provider != ProviderKind::LocalSelfHosted {
            return Err(E::Unsupported);
        }
        self.locked(&spec.pod_id, |dir, prior| {
            if prior.is_some() {
                return Err(E::Conflict);
            }
            self.vault
                .get(&spec.vault_alias)
                .map_err(|_| E::Unavailable)?;
            let stage = dir.join("stage");
            fs::create_dir_all(&stage).map_err(|_| E::Unavailable)?;
            let name = format!("podprov-{}", spec.pod_id);
            let network = output(&[
                "network",
                "create",
                "--driver",
                "bridge",
                "--internal",
                "--opt",
                "com.docker.network.bridge.gateway_mode_ipv4=isolated",
                &name,
            ])?;
            let (cpu, ram) = match spec.wake_policy.tier {
                ResourceTier::Standard => ("1", "2g"),
                ResourceTier::Power => ("4", "8g"),
            };
            let image = format!(
                "sha256:{}",
                spec.image_digest
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>()
            );
            let mount = format!("type=bind,src={},dst=/run/pod,readonly", stage.display());
            let mut args = vec![
                "create",
                "--name",
                &name,
                "--network",
                &network,
                "--read-only",
                "--cap-drop=ALL",
                "--security-opt=no-new-privileges",
                "--tmpfs",
                "/tmp:rw,nosuid,nodev,size=256m",
                "--mount",
                &mount,
                "--cpus",
                cpu,
                "--memory",
                ram,
                "--memory-swap",
                ram,
                "--pids-limit",
                "256",
                "--init",
                "--log-driver=none",
                "--pull=never",
                &image,
            ];
            args.extend(self.command.iter().map(String::as_str));
            let created = output(&args).and_then(|container| {
                let info = Metadata {
                    container,
                    alias: spec.vault_alias.clone(),
                    grace: spec.wake_policy.drain_grace.as_secs(),
                    etag: None,
                };
                save(dir, &info).inspect_err(|_| {
                    let _ = docker(&["rm", "-fv", &info.container]);
                })
            });
            if created.is_err() {
                let _ = docker(&["network", "rm", &network]);
            }
            created
        })
    }
    fn wake(&self, id: &str) -> Result<()> {
        self.locked(id, |dir, info| {
            let mut info = info.ok_or(E::Missing)?;
            match status(&info)? {
                PodStatus::Running => return Ok(()),
                PodStatus::Sleeping => {}
                _ => return Err(E::Conflict),
            }
            let blob = self.vault.get(&info.alias).map_err(|_| E::Unavailable)?;
            atomic(
                &dir.join("stage/checkpoint"),
                blob.as_ref().map_or(&[], |v| v.bytes.as_slice()),
            )
            .map_err(|_| E::Unavailable)?;
            atomic(&dir.join("stage/token"), b"").map_err(|_| E::Unavailable)?;
            info.etag = blob.map(|v| v.etag);
            save(dir, &info)?;
            docker(&["start", &info.container])?;
            if status(&info)? != PodStatus::Running {
                return Err(E::Unavailable);
            }
            Ok(())
        })
    }
    fn sleep(&self, id: &str) -> Result<()> {
        self.locked(id, |dir, info| {
            let mut info = info.ok_or(E::Missing)?;
            if status(&info)? == PodStatus::Sleeping {
                return Ok(());
            }
            let grace = info.grace.to_string();
            let mut args = vec!["exec", "-e"];
            let env = format!("POD_DRAIN_GRACE={grace}");
            args.extend([env.as_str(), info.container.as_str()]);
            args.extend(self.checkpoint.iter().map(String::as_str));
            let bytes = docker(&args)?;
            if !bytes.starts_with(b"PODVAULT\x01") {
                return Err(E::Denied);
            }
            info.etag = Some(
                self.vault
                    .put_if_match(&info.alias, info.etag.as_deref(), &bytes)
                    .map_err(|_| E::Conflict)?,
            );
            save(dir, &info)?;
            docker(&["stop", "-t", &grace, &info.container])?;
            Ok(())
        })
    }
    fn status(&self, id: &str) -> Result<PodStatus> {
        self.locked(id, |_, info| status(&info.ok_or(E::Missing)?))
    }
    fn destroy(&self, id: &str) -> Result<()> {
        self.locked(id, |dir, info| {
            let info = info.ok_or(E::Missing)?;
            docker(&["rm", "-fv", &info.container])?;
            docker(&["network", "rm", &format!("podprov-{id}")])?;
            for name in ["checkpoint", "token"] {
                let path = dir.join("stage").join(name);
                if path.exists() {
                    fs::remove_file(path).map_err(|_| E::Unavailable)?;
                }
            }
            fs::remove_file(dir.join("metadata")).map_err(|_| E::Unavailable)
        })
    }
}
