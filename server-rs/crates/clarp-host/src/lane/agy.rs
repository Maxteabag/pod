//! Keep the ACP transport only. Each attempt still owns its usual shim,
//! driver, stop signal, steering, spool and terminal receipt.
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Write as _};
use std::os::unix::fs::MetadataExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use clarp_actor::ShimOrder;
use clarp_shim::lane::{Claim, key};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{Endpoint, Place, Settings, TURN_FILE_ENV, Tool};
use crate::launcher::Launcher;
use crate::turn_identity::TURN_ENV;

/// How often the driver that opens a conversation ahead of its turn is looked at.
const DRIVER_LOOK: Duration = Duration::from_millis(20);

/// What tells the driver of `order` which lane to run on, and as which attempt.
fn lease(endpoint: &Endpoint, digest: &str, order: &ShimOrder) -> (String, String) {
    let claim = Claim {
        turn: order.turn.0,
        attempt: order.attempt,
        spool: order.spool.clone(),
        socket: order.socket.clone(),
    };
    (
        "CLARP_AGY_LANE".into(),
        json!({ "socket": endpoint.socket(), "digest": digest, "claim": claim }).to_string(),
    )
}

pub(crate) struct Start {
    pub run: PathBuf,
    pub agent: String,
    pub session: String,
    pub epoch: String,
    pub conversation: String,
    pub guidance: String,
    pub login_lock: Option<PathBuf>,
}

impl Start {
    // The current prompt, turn and trace deliberately do not enter the
    // digest. They go through the per-attempt driver, never the keeper.
    fn fit(&self, order: &ShimOrder, idle: u64) -> io::Result<Option<(String, String)>> {
        if order.opening.is_some()
            || order.attempt != 1
            || order.args.len() != 2
            || order.program != "clarp-shim"
            || order.args[0] != "agy-acp-turn"
            || order
                .env
                .iter()
                .any(|(k, _)| k == clarp_actor::fork::FORK_ENV)
            || !order
                .env
                .iter()
                .any(|(k, v)| k == TURN_ENV && !v.is_empty())
        {
            return Ok(None);
        }
        let input: Value = serde_json::from_slice(&fs::read(&order.stdin_file)?)?;
        // Bound profiles have their own per-launch credential checks. Do not
        // place them on a persistent personal-login process.
        if input.get("bound_profile").is_some()
            || input.get("bound_error").is_some()
            || input["prompt"]
                .as_str()
                .is_none_or(|p| p.trim_start().starts_with('/'))
        {
            return Ok(None);
        }
        let session = input["session"].as_str().unwrap_or_default().to_owned();
        // The actor omits the standard instructions once the conversation
        // has them. An empty append on the second turn still describes the
        // same configuration. A special call or speech instruction must
        // never carry over to a subsequent plain chat.
        let instructions = input["append"]
            .as_str()
            .filter(|value| !value.is_empty())
            .unwrap_or(&self.guidance);
        let mut env: Vec<_> = order.env.iter().filter(|(k, _)| k != TURN_ENV).collect();
        env.sort();
        let profile = clarp_backend::agy_acp::native_store();
        let parent = profile.parent().unwrap_or(&profile);
        let program = PathBuf::from(&order.args[1]);
        let binary = if program.components().count() == 1 {
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
                .map(|dir| dir.join(&program))
                .find(|path| path.is_file())
                .unwrap_or(program)
        } else {
            order.cwd.join(program)
        };
        let mut hash = Sha256::new();
        let cwd = fs::metadata(&order.cwd)?;
        hash.update(serde_json::to_vec(&json!([
            self.epoch,
            self.agent,
            self.conversation,
            self.run,
            order.cwd,
            cwd.dev(),
            cwd.ino(),
            order.args,
            env,
            profile,
            binary,
            self.login_lock,
            self.guidance,
            instructions,
            input["model"],
            input["effort"],
            idle
        ]))?);
        for path in [
            profile.join("antigravity-oauth-token"),
            profile.join("settings.json"),
            parent.join("settings.json"),
            parent.join("google_accounts.json"),
            parent.join("oauth_creds.json"),
            order.cwd.join(".gemini/settings.json"),
            binary,
        ] {
            match fs::metadata(path) {
                Ok(m) => hash.update(format!(
                    "/{}/{}/{}/{}/{}/{}/{}",
                    m.dev(),
                    m.ino(),
                    m.len(),
                    m.mtime(),
                    m.mtime_nsec(),
                    m.ctime(),
                    m.ctime_nsec()
                )),
                Err(e) if e.kind() == io::ErrorKind::NotFound => hash.update(b"/missing"),
                Err(e) => return Err(e),
            }
        }
        Ok(Some((session, format!("{:x}", hash.finalize()))))
    }

    pub(crate) fn prepare(&self, launcher: &Launcher, order: &mut ShimOrder) -> io::Result<bool> {
        let endpoint = Endpoint::of(Tool::Agy, &self.run, &self.agent);
        // A lane is optional. Fall back only before any attempt was sent,
        // and only after the sole owner of this conversation has left.
        match self.offer(launcher, order, &endpoint) {
            Err(_) if endpoint.released()? => Ok(false),
            offered => offered,
        }
    }

    /// Starts the lane before there is a turn, and has the driver open the conversation on it, as
    /// that turn's would: `order` and its `words` are a turn's with no message. The driver sends
    /// nothing. One that has not opened it within `most` is ended, and the lane leaves with it.
    pub(crate) fn warm(
        &self,
        launcher: &Launcher,
        mut order: ShimOrder,
        words: &[u8],
        most: Duration,
    ) -> io::Result<()> {
        let mut input: Value = serde_json::from_slice(words)?;
        input["prepare"] = json!(true);
        order.stdin_file = self
            .run
            .join(format!("agy-ahead-{}.json", crate::ids::hex(8)));
        // No turn runs: what a tool of the lane's would read of one names none.
        order.env.push((TURN_ENV.into(), "none".into()));
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&order.stdin_file)?;
        let opened = writeln!(file, "{input}").and_then(|()| self.open(launcher, &mut order, most));
        let _ = fs::remove_file(&order.stdin_file);
        opened
    }

    fn open(&self, launcher: &Launcher, order: &mut ShimOrder, most: Duration) -> io::Result<()> {
        let until = Instant::now() + most;
        let endpoint = Endpoint::of(Tool::Agy, &self.run, &self.agent);
        let settings = Settings::read();
        let idle = settings.idle_ms_for(Tool::Agy);
        let Some((session, digest)) = self.fit(order, idle)? else {
            return Ok(());
        };
        if session.is_empty() {
            return Ok(());
        }
        let place = endpoint.place(
            &self.run,
            Some(&session),
            &digest,
            |s| !s.available,
            settings.room(),
            false,
        )?;
        let Place::Free(admission) = place else {
            return Ok(());
        };
        self.spawn(launcher, order, &endpoint, &digest, idle)?;
        admission.visible();
        order.env.push(lease(&endpoint, &digest, order));
        let mut driver = clarp_child::command(launcher.shim())
            .args(&order.args)
            .envs(order.env.iter().map(|(name, value)| (name, value)))
            .current_dir(&order.cwd)
            .stdin(fs::File::open(&order.stdin_file)?)
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()?;
        while Instant::now() < until {
            match driver.try_wait()? {
                Some(status) if status.success() => return Ok(()),
                Some(status) => {
                    return Err(io::Error::other(format!("its driver ended: {status}")));
                }
                None => std::thread::sleep(DRIVER_LOOK),
            }
        }
        let _ = driver.kill();
        let _ = driver.wait();
        Err(io::Error::other("the conversation was not open in time"))
    }

    fn offer(
        &self,
        launcher: &Launcher,
        order: &mut ShimOrder,
        endpoint: &Endpoint,
    ) -> io::Result<bool> {
        let settings = Settings::read();
        let idle = settings.idle_ms_for(Tool::Agy);
        let fit = if settings.agy_chat(&self.session) {
            self.fit(order, idle)?
        } else {
            None
        };
        let Some((session, digest)) = fit else {
            if !endpoint.retire_for_a_turn()? {
                return Err(io::Error::other("ACP is still held by a previous attempt"));
            }
            return Ok(false);
        };
        let place = endpoint.place(
            &self.run,
            Some(&session),
            &digest,
            |s| !s.available,
            settings.room(),
            false,
        )?;
        let reused = matches!(place, Place::Kept);
        match place {
            Place::Full => return Ok(false),
            Place::Kept => {
                let status = endpoint.inspect()?;
                if !status.available
                    || status.options != digest
                    || status.thread != session
                    || session.is_empty()
                {
                    if !endpoint.retire_for_a_turn()? {
                        return Err(io::Error::other("ACP runtime changed during admission"));
                    }
                    return Ok(false);
                }
            }
            Place::Free(admission) => {
                self.spawn(launcher, order, endpoint, &digest, idle)?;
                admission.visible();
            }
        }
        order.env.push(lease(endpoint, &digest, order));
        Ok(reused)
    }

    fn spawn(
        &self,
        launcher: &Launcher,
        order: &ShimOrder,
        endpoint: &Endpoint,
        digest: &str,
        idle: u64,
    ) -> io::Result<()> {
        let file = self
            .run
            .join(format!("agy-lane-{}.json", crate::ids::hex(8)));
        let result = self.start(launcher, order, endpoint, &file, digest, idle);
        let _ = fs::remove_file(file);
        result
    }

    fn start(
        &self,
        launcher: &Launcher,
        order: &ShimOrder,
        endpoint: &Endpoint,
        file: &Path,
        digest: &str,
        idle: u64,
    ) -> io::Result<()> {
        let (socket, turn_file) = (endpoint.socket(), endpoint.turn_file(&self.run));
        let options = json!({
            key::TURN_FILE: turn_file,
            key::IDLE_MS: idle,
            key::LOGIN_LOCK: self.login_lock,
            key::OPTIONS_DIGEST: digest,
            key::THREAD_LOCK_DIR: self.run.join("agy-threads"),
        });
        let out = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(file)?;
        serde_json::to_writer(out, &options)?;
        let unit = format!("clarp-agy-lane-{}", crate::ids::hex(4));
        let mut command =
            launcher.lane_command(&unit, "agy-lane", socket, &order.args[1], file, &order.cwd);
        for (name, value) in &order.env {
            if name != TURN_ENV {
                command.env(name, value);
            }
        }
        let mut child = command
            .env_remove(TURN_ENV)
            .env_remove("CLARP_AGY_LANE")
            .env(TURN_FILE_ENV, &turn_file)
            .spawn()?;
        // This handshake is with the keeper only. It must not strand the
        // launch thread (or Stop) if the launcher never reports readiness.
        let (said, heard) = std::sync::mpsc::sync_channel(1);
        let output = child.stdout.take();
        let _ = std::thread::Builder::new()
            .name("acp-lane-ready".into())
            .spawn(move || {
                let mut line = String::new();
                if let Some(output) = output
                    && BufReader::new(output).read_line(&mut line).is_ok()
                    && line.trim() == "ready"
                {
                    let _ = said.send(());
                }
            });
        let ready = heard
            .recv_timeout(std::time::Duration::from_secs(5))
            .is_ok();
        if !ready {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other("ACP lane failed to start"));
        }
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clarp_kernel::turn::TurnId;

    #[test]
    fn reuse_fences_the_host_agent_conversation_options_and_driver() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!("acp-fit-{}", crate::ids::hex(8)));
        fs::create_dir(&root)?;
        let mut host = Start {
            run: root.clone(),
            agent: "a".into(),
            session: "ada".into(),
            epoch: "one".into(),
            conversation: "c".into(),
            guidance: "standard".into(),
            login_lock: None,
        };
        let mut order = ShimOrder {
            before_stop: None,
            opening: None,
            turn: TurnId(1),
            attempt: 1,
            spool: root.join("out"),
            socket: root.join("socket"),
            stdin_file: root.join("order"),
            prompt_as_file: false,
            streams_input: true,
            named_session: None,
            model: None,
            effort: None,
            cwd: root.clone(),
            program: "clarp-shim".into(),
            args: vec!["agy-acp-turn".into(), "./stand-in".into()],
            env: vec![(TURN_ENV.into(), "one".into())],
        };
        let input = |value: Value| fs::write(&order.stdin_file, value.to_string());
        let digest = |start: &Start, order: &ShimOrder| -> io::Result<String> {
            start
                .fit(order, 120_000)?
                .map(|(_, key)| key)
                .ok_or_else(|| io::Error::other("expected an eligible turn"))
        };
        input(json!({"prompt":"first","append":"standard"}))?;
        let key = digest(&host, &order)?;
        order.turn = TurnId(2);
        order.env[0].1 = "two".into();
        input(json!({"prompt":"second","append":"","session":"native"}))?;
        assert_eq!(key, digest(&host, &order)?);
        for extra in [
            json!({"model":"new"}),
            json!({"effort":"new"}),
            json!({"append":"voice"}),
        ] {
            let mut message = extra;
            message["prompt"] = json!("hello");
            input(message)?;
            assert_ne!(key, digest(&host, &order)?);
        }
        for cold in [
            json!({"prompt":"/compact"}),
            json!({"prompt":"next","bound_profile":{}}),
            json!({"prompt":"next","bound_error":"bad profile"}),
        ] {
            input(cold)?;
            assert!(host.fit(&order, 120_000)?.is_none());
        }
        input(json!({"prompt":"again"}))?;
        // A changed persona: the kept process has the old one in its instructions.
        host.guidance = "changed".into();
        assert_ne!(key, digest(&host, &order)?);
        host.guidance = "standard".into();
        assert_eq!(key, digest(&host, &order)?);
        host.agent = "other".into();
        assert_ne!(key, digest(&host, &order)?);
        host.agent = "a".into();
        host.epoch = "two".into();
        assert_ne!(key, digest(&host, &order)?);
        host.epoch = "one".into();
        host.conversation = "changed".into();
        assert_ne!(key, digest(&host, &order)?);
        host.conversation = "c".into();
        order.attempt = 2;
        assert!(host.fit(&order, 120_000)?.is_none());
        order.attempt = 1;
        order.cwd = root.join("other");
        fs::create_dir(&order.cwd)?;
        assert_ne!(key, digest(&host, &order)?);
        fs::remove_dir_all(root)
    }
}
