//! Run one Hotseat command, keeping credential changes serialized and
//! allowing the child to finish writing back when the Host stops.
use super::*;
use tokio::io::AsyncReadExt as _;

impl Desk {
    pub(crate) async fn codex_for_waiters(&self, answer: impl FnOnce(Option<&Value>)) {
        // A reading must not take the switch slot: the very switch that
        // will release the waiters would see another switch as pending.
        // Serialize the reading and its delivery with the credential change.
        let _command = self.credential_command.lock().await;
        if !self.selected() || !self.supports("codex") || !self.available() {
            return answer(None);
        }
        let body = self
            .run_command(&["codex", "--json"], reading_seconds(), None, false)
            .await
            .ok();
        answer(body.as_ref());
    }

    /// One asking of the tool: run without a shell, in a group of its own, given nothing,
    /// and read for at most its time; then it is ended, with what it started. The Host's
    /// own secrets stay with the Host.
    pub(super) async fn asking(&self, (args, most): (&[&str], u64)) -> Answer {
        let budget = if args == desk::LIST_ASKED.0 || args == desk::DESK_ASKED.0 {
            reading_seconds()
        } else {
            most
        };
        self.command(args, budget, None, false).await
    }

    pub(super) async fn command(
        &self,
        args: &[&str],
        most: u64,
        lock: Option<&std::fs::File>,
        exit_only: bool,
    ) -> Answer {
        let _guard = if args == desk::WORK_ASKED.0 {
            None
        } else {
            Some(self.credential_command.lock().await)
        };
        self.run_command(args, most, lock, exit_only).await
    }

    // The caller holds credential_command unless this is the work lookup.
    pub(super) async fn run_command(
        &self,
        args: &[&str],
        most: u64,
        lock: Option<&std::fs::File>,
        exit_only: bool,
    ) -> Answer {
        if self.tool.is_empty() {
            return Err(Failed::DidNotRun);
        }
        if let Some(shim) = &self.scope_shim
            && args != desk::WORK_ASKED.0
        {
            let program = clarp_child::which(&self.tool).ok_or(Failed::DidNotRun)?;
            let mut scope = crate::child::asynchronous("systemd-run");
            scope
                .args([
                    "--user",
                    "--scope",
                    "--quiet",
                    "--collect",
                    "--expand-environment=no",
                    "--property=TimeoutStopSec=8s",
                    "--unit",
                ])
                .arg(format!("pod-seats-{}", crate::ids::hex(12)))
                .arg("--")
                .arg(shim)
                .arg("seat-scope")
                .arg(std::process::id().to_string())
                .arg(program);
            if let Some(answer) = self.attempt(scope, args, most, lock, exit_only, true).await {
                return answer;
            }
            self.warned.call_once(|| eprintln!("clarp-host: systemd user scope unavailable; running Hotseat directly. A service stop can interrupt a login refresh."));
        }
        self.attempt(
            crate::child::asynchronous(&self.tool),
            args,
            most,
            lock,
            exit_only,
            false,
        )
        .await
        .unwrap_or(Err(Failed::DidNotRun))
    }

    // None means the scope never reached the shim's pre-launch acknowledgement.
    // A program that failed, or whose completion is uncertain, is never retried.
    pub(super) async fn attempt(
        &self,
        mut tool: tokio::process::Command,
        args: &[&str],
        most: u64,
        lock: Option<&std::fs::File>,
        exit_only: bool,
        scoped: bool,
    ) -> Option<Answer> {
        let mut stopping = self.stopping.subscribe();
        tool.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .kill_on_drop(true);
        if let Some(lock) = lock {
            // The child retains the machine-wide lock even if its Host exits during the switch.
            let Ok(input) = lock.try_clone() else {
                return Some(Err(Failed::DidNotRun));
            };
            tool.stdin(input);
        }
        if self.bundled {
            let providers = bundled::multiple().into_keys().collect::<Vec<_>>();
            if providers.is_empty() || self.conflict() {
                return Some(Err(Failed::DidNotRun));
            }
            tool.env("HOTSEAT_SNAPSHOT_PROVIDERS", providers.join(","));
        }
        if !self.selected() {
            tool.env(RENEW_NOTHING.0, RENEW_NOTHING.1);
        }
        // A tool whose file is still open for writing cannot be started (`ETXTBSY`): it is
        // being replaced, or a process that was being started beside it when it was written
        // still holds it for a moment. It is tried again a little later, a few times.
        let mut tries = 0;
        let (mut running, _active) = loop {
            // Synchronize the actual spawn with stop(), including busy retries.
            let started = {
                let stopped = stopping.borrow();
                if *stopped {
                    return Some(Err(Failed::DidNotRun));
                }
                // Publish under the same guard as spawn. Once stop() returns
                // the live command can only disappear, never be replaced.
                tool.spawn().map(|child| {
                    let active = (args != desk::WORK_ASKED.0).then(|| {
                        let kind =
                            if matches!(args, ["switch", ..] | ["codex-account", "switch", ..]) {
                                "switch"
                            } else {
                                "reading"
                            };
                        self.active.send_replace(Some(kind));
                        Active(&self.active)
                    });
                    (child, active)
                })
            };
            match started {
                Ok(running) => break running,
                Err(error)
                    if error.kind() == std::io::ErrorKind::ExecutableFileBusy
                        && tries < BUSY_TRIES =>
                {
                    tries += 1;
                    tokio::time::sleep(BUSY_APART).await;
                }
                Err(_) => return None,
            }
        };
        let group = running.id();
        let printed = running.stdout.take();
        let to_its_end = async {
            let mut bytes = Vec::new();
            if let Some(printed) = printed {
                // What is beyond the most is not read: the tool finds its pipe closed.
                let _ = printed.take(MOST_PRINTED).read_to_end(&mut bytes).await;
            }
            (running.wait().await, bytes)
        };
        tokio::pin!(to_its_end);
        let deadline = async {
            tokio::select! {
                () = tokio::time::sleep(Duration::from_secs(most)) => {}
                _ = stopping.changed() => tokio::time::sleep(FINISH_BEFORE_TERM).await,
            }
        };
        let ended = tokio::select! {
            result = &mut to_its_end => Some(result),
            () = deadline => None,
        };
        Some(match ended {
            Some((Ok(ended), bytes)) => {
                let payload = if scoped {
                    match bytes.strip_prefix(b"\0") {
                        Some(data) => data,
                        None if bytes.is_empty() && ended.code().is_some() && !ended.success() => {
                            return None;
                        }
                        None => return Some(Err(Failed::DidNotRun)),
                    }
                } else {
                    &bytes
                };
                if exit_only && ended.success() {
                    Ok(Value::Bool(true))
                } else {
                    desk::answer(ended.code(), &String::from_utf8_lossy(payload))
                }
            }
            Some((Err(_), _)) => Err(Failed::DidNotRun),
            None => {
                if let Some(group) = group.and_then(|id| i32::try_from(id).ok()) {
                    use nix::sys::signal::{Signal, killpg};
                    let pgid = nix::unistd::Pid::from_raw(group);
                    let _ = killpg(pgid, Signal::SIGTERM);
                    // Keep draining stdout while Hotseat finishes writing back.
                    if tokio::time::timeout(TERM_GRACE, &mut to_its_end)
                        .await
                        .is_err()
                    {
                        let _ = killpg(pgid, Signal::SIGKILL);
                        let _ = tokio::time::timeout(Duration::from_secs(1), &mut to_its_end).await;
                    }
                }
                Err(Failed::TookTooLong)
            }
        })
    }
}
