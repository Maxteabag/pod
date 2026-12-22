use super::release;
use crate::{
    config::{EffectiveGateway, HostMode},
    edge::App,
};
use serde_json::{Value, json};
use std::{
    env,
    fs::{self, File},
    io,
    path::PathBuf,
    process::Stdio,
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) struct Installation {
    share: PathBuf,
    config: PathBuf,
}

impl Installation {
    pub(super) fn paths(self) -> (PathBuf, PathBuf) {
        (self.share, self.config)
    }
}

pub(super) fn installation(app: &App) -> Option<Installation> {
    let version = &app.config.deployed_version;
    if version.is_empty()
        || version == "unknown"
        || app.config.auth_token.is_empty()
        || env::var("CLARP_DISABLE_IN_APP_UPDATE").as_deref() == Ok("1")
        || env::var("POD_HOST_MODE").as_deref() == Ok("managed")
        || env::var("CLARP_IMAGE_VERSION").is_ok_and(|v| !v.is_empty())
        || EffectiveGateway::for_app(app).host_mode == HostMode::Managed
    {
        return None;
    }
    // install-host always installs into these two XDG trees. A disposable
    // Host with a copied DEPLOYED_VERSION must never update a different one.
    let share = app.config.data_dir.parent()?.to_owned();
    let config = app.config.config_dir.clone()?;
    if !share.is_absolute()
        || !config.is_absolute()
        || !share.ends_with("clarp-host")
        || !config.ends_with("clarp-host")
        || !app.config.data_dir.ends_with("data")
        || env::var_os("CLARP_SHARE_DIR").as_deref() != Some(share.as_os_str())
        || env::var_os("CLARP_CONFIG_DIR").as_deref() != Some(config.as_os_str())
        || !share.join("libexec/install-host").is_file()
    {
        return None;
    }
    for dir in [
        &share,
        &config,
        &share.join("bin"),
        &app.config.data_dir,
        &share.join("logs"),
    ] {
        rustix::fs::access(dir, rustix::fs::Access::WRITE_OK).ok()?;
    }
    let run = share.join("run");
    if run.exists() {
        rustix::fs::access(&run, rustix::fs::Access::WRITE_OK).ok()?;
    }
    Some(Installation { share, config })
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl Installation {
    fn lock(&self) -> io::Result<File> {
        File::options()
            .append(true)
            .create(true)
            .open(self.share.join("run/self-update.lock"))
    }

    fn attempt(&self) -> Option<Value> {
        serde_json::from_slice(&fs::read(self.share.join("run/self-update.json")).ok()?).ok()
    }

    // During handoff the submitting process can exit before the manager
    // schedules the worker. Only that short gap needs a lease. After startup
    // the kernel releases the lock even if the installer is interrupted.
    fn pending(attempt: &Value) -> bool {
        attempt["result"] == "queued"
            && now().abs_diff(attempt["timestamp"].as_u64().unwrap_or_default()) < 60
    }

    pub(super) fn running(&self) -> Option<String> {
        let attempt = self.attempt();
        let held = self
            .lock()
            .is_ok_and(|f| matches!(f.try_lock(), Err(fs::TryLockError::WouldBlock)));
        (held || attempt.as_ref().is_some_and(Self::pending)).then(|| {
            attempt
                .as_ref()
                .and_then(|value| value["target"].as_str())
                .unwrap_or_default()
                .to_owned()
        })
    }

    pub(super) fn message(&self) -> Option<String> {
        let attempt = self.attempt()?;
        let target = attempt["target"].as_str()?;
        (attempt["result"] != "success").then(|| format!(
            "Host update to {target} failed or was interrupted. See logs/self-update.log and try again."
        ))
    }

    // A bad release must not restart a rolled-back Host on every poll.
    pub(super) fn already_attempted(&self, sha: &str) -> bool {
        self.attempt()
            .is_some_and(|attempt| attempt["commit"] == sha)
    }

    fn save(&self, attempt: &Value) -> io::Result<()> {
        let run = self.share.join("run");
        let tmp = run.join("self-update.json.tmp");
        fs::write(&tmp, attempt.to_string())?;
        fs::rename(tmp, run.join("self-update.json"))
    }

    pub(super) fn launch(&self, sha: &str) -> io::Result<bool> {
        let run = self.share.join("run");
        fs::create_dir_all(&run)?;
        let lock = self.lock()?;
        match lock.try_lock() {
            Ok(()) => (),
            Err(fs::TryLockError::WouldBlock) => return Ok(false),
            Err(fs::TryLockError::Error(e)) => return Err(e),
        }
        if let Some(last) = self.attempt()
            && Self::pending(&last)
        {
            return Ok(false);
        }
        let id = crate::ids::hex(12);
        let mut attempt = json!({"id":id,"timestamp":now(),"target":super::prefix(sha),
            "commit":sha,"result":"queued","repo":release::repository(),"tag":release::tag(),
            "config":self.config,"path":env::var("PATH").unwrap_or_default()});
        fs::write(
            run.join("install-from-release"),
            include_str!("../../../../tools/install-from-release"),
        )?;
        self.save(&attempt)?;
        if let Err(error) = self.submit(&id) {
            attempt["result"] = json!("failed");
            attempt["error"] = json!(error.to_string());
            self.save(&attempt)?;
            return Err(error);
        }
        Ok(true)
    }

    fn submit(&self, id: &str) -> io::Result<()> {
        let unit = format!("clarp-host-self-update-{id}");
        let log = File::options()
            .create(true)
            .append(true)
            .open(self.share.join("logs/self-update.log"))?;
        let direct = cfg!(target_os = "linux")
            && env::var_os("INVOCATION_ID").is_none()
            && env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none()
            && env::var_os("XDG_RUNTIME_DIR").is_none();
        let mut command = if cfg!(target_os = "macos") {
            let mut cmd = crate::child::command("launchctl");
            cmd.args(["submit", "-l", &unit, "--", "/usr/bin/env"])
                .arg(format!("PATH={}", env::var("PATH").unwrap_or_default()))
                .arg("python3");
            cmd
        } else if direct {
            let mut cmd = crate::child::command("setsid");
            cmd.arg("python3");
            cmd
        } else {
            let mut cmd = crate::child::command("systemd-run");
            cmd.args([
                "--user",
                &format!("--unit={unit}"),
                "--collect",
                "--property=Type=exec",
                "--",
                "/usr/bin/python3",
            ]);
            cmd
        };
        command
            .args(["-I", "-c", include_str!("worker.py")])
            .arg(&self.share)
            .arg(id)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log);
        if direct {
            let mut child = command.spawn()?;
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        } else if !command.status()?.success() {
            return Err(io::Error::other("Service manager refused the update"));
        }
        Ok(())
    }
}
