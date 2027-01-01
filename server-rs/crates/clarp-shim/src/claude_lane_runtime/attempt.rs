//! One attempt on the lane: its message given to Claude Code, more words and a Stop while it
//! runs, the lines Claude Code answers with, and its end.

use std::os::unix::process::ExitStatusExt;

use clarp_shim::claude_lane::{CONTROL_RESPONSE, interrupt, stop_task, take_back};
use clarp_spool::{Entry, Record, ShimEvent};

use super::*;
use crate::{now_ms, streaming_owner};

impl Lane {
    pub(super) fn prompt(
        &mut self,
        claim: Claim,
        text: &str,
        token: Option<&str>,
    ) -> io::Result<()> {
        if self.turn.as_ref().is_some_and(|turn| turn.claim == claim) {
            return Ok(());
        }
        if !self.is_free() {
            return Err(io::Error::other("the Claude lane cannot take a turn now"));
        }
        let uuid =
            uuid_of(text).ok_or_else(|| io::Error::other("the turn's message names no uuid"))?;
        if !self.login.acquire_with(&mut self.credentials)? {
            self.stale_login = true;
            return Err(io::Error::other(
                "the Claude login changed before this attempt",
            ));
        }
        let opened = self.open(&claim);
        let (socket, writer) = match opened {
            Ok(opened) => opened,
            Err(error) => {
                self.login.release();
                return Err(error);
            }
        };
        self.own.keep_token(token, "Claude");
        self.claims = self.claims.saturating_add(1);
        self.behind.turn_runs();
        self.idle.reset();
        self.turn = Some(Turn {
            claim,
            writer,
            _socket: socket,
            followers: Vec::new(),
            unsettled: BTreeSet::from([uuid]),
            open: true,
            stop_by: None,
        });
        if let Err(error) = self.give(text) {
            // Claude Code cannot be written to: it has gone, and the lane with it.
            self.end_turn(Some(1), None)?;
            self.leave_after = true;
            return Err(error);
        }
        Ok(())
    }

    /// The attempt's socket and spool. The spool is made before anything reaches Claude Code:
    /// an attempt whose spool is there must never be given to it again. It opens as a turn's
    /// own shim opens one, with the process that runs it and who owns its input.
    fn open(&self, claim: &Claim) -> io::Result<(Socket, SpoolWriter)> {
        let socket = Socket::turn(claim, self.send.clone(), Input::turn, true)?;
        let mut writer = SpoolWriter::create(&claim.spool)?;
        let now = now_ms();
        let pid = self.child.id();
        let mut opening = vec![
            Entry::Shim(ShimEvent::Session {
                id: self.thread.clone(),
            }),
            Entry::Shim(ShimEvent::Spawned { pid }),
        ];
        opening.extend(streaming_owner(pid, self.cwd.as_deref()).map(Entry::Shim));
        for entry in opening {
            writer.append(&Record { t: now, entry })?;
        }
        writer.sync()?;
        Ok((socket, writer))
    }

    /// Writes one line to Claude Code's input.
    pub(super) fn give(&mut self, line: &str) -> io::Result<()> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| io::Error::other("Claude Code's input is closed"))?;
        stdin.write_all(line.trim_end().as_bytes())?;
        stdin.write_all(b"\n")?;
        stdin.flush()
    }

    /// More of the user's words for the running turn, while its input is open.
    pub(super) fn steer(&mut self, attempt: (u64, u32), data: &str) -> io::Result<()> {
        if !self.holds(attempt) {
            return Err(io::Error::other("the tool's input is closed"));
        }
        let Some(turn) = self.turn.as_mut() else {
            return Err(io::Error::other("the tool's input is closed"));
        };
        if !turn.open || turn.stop_by.is_some() {
            return Err(io::Error::other("the tool's input is closed"));
        }
        let uuid = uuid_of(data).ok_or_else(|| io::Error::other("the message names no uuid"))?;
        turn.unsettled.insert(uuid);
        self.give(data)
    }

    pub(super) fn stop(&mut self, attempt: (u64, u32), grace: Duration) -> io::Result<()> {
        if !self.holds(attempt) {
            return Ok(());
        }
        if self
            .turn
            .as_ref()
            .is_some_and(|turn| turn.stop_by.is_some())
        {
            return Ok(());
        }
        self.stops = self.stops.saturating_add(1);
        let request = format!("clarp-stop-{}", self.stops);
        if let Some(turn) = self.turn.as_mut() {
            turn.stop_by = Some(Instant::now() + grace);
            turn.open = false;
            let stopping = ShimEvent::Stopping {
                signal: "interrupt".into(),
            };
            turn.writer.append(&Record {
                t: now_ms(),
                entry: Entry::Shim(stopping),
            })?;
            Self::hint(turn);
        }
        // What Claude Code has not begun goes first: where it answers the end of a background
        // command by itself, the interrupt ends that answer, and the stopped message would run.
        let waiting: Vec<String> = self
            .turn
            .iter()
            .flat_map(|turn| &turn.unsettled)
            .map(|uuid| format!("{}\n", take_back(&format!("{request}-{uuid}"), uuid)))
            .collect();
        if let Err(error) = self.give(&(waiting.concat() + &interrupt(&request))) {
            // Nothing can reach Claude Code: it is ended at once.
            if let Some(turn) = self.turn.as_mut() {
                turn.stop_by = Some(Instant::now());
            }
            return Err(error);
        }
        Ok(())
    }

    /// True: the lane leaves.
    pub(super) fn line(&mut self, line: &str) -> io::Result<bool> {
        let event: Value = serde_json::from_str(line).unwrap_or(Value::Null);
        let kind = event["type"].as_str().unwrap_or_default();
        if kind == CONTROL_RESPONSE {
            self.choice_answered(&event["response"]);
            return self.stop_answered(&event["response"]);
        }
        // A compaction shortened the conversation the process holds: the next turn starts a new
        // one on it.
        if kind == "system" && event["subtype"] == "compact_boundary" {
            self.renew = true;
        }
        self.runs_behind(&event);
        // A message read together with the Stop is dropped before it begins: its taking back is
        // answered `cancelled: false`, no result comes, and only this line says what became of
        // it, before the interrupt is answered (measured with 2.1.321 and 2.1.358).
        if kind == "command_lifecycle"
            && event["state"] == "cancelled"
            && let Some(turn) = self.turn.as_mut().filter(|turn| turn.stop_by.is_some())
        {
            turn.unsettled
                .remove(event["command_uuid"].as_str().unwrap_or_default());
        }
        let top_result = kind == "result"
            && event["parent_tool_use_id"]
                .as_str()
                .is_none_or(str::is_empty);
        let Some(turn) = self.turn.as_mut() else {
            // Claude Code answered with no turn of the Host's running: what it holds is no
            // longer what the Host knows of the conversation, and a new process reads it anew,
            // once no command runs that would end with this one. Its watchers end here either
            // way: each line of theirs would be one more request that nobody sees.
            if let Some(said) = self.behind.request(&event) {
                eprintln!("clarp-shim: Claude lane of {}: {said}", self.agent);
            }
            if !top_result {
                return Ok(false);
            }
            if !self.behind.commands() {
                eprintln!("clarp-shim: Claude lane: a result came with no turn; leaving");
                return Ok(true);
            }
            self.end_watchers();
            return Ok(false);
        };
        turn.writer.append(&Record {
            t: now_ms(),
            entry: Entry::Out(line.to_owned()),
        })?;
        Self::hint(turn);
        if !top_result {
            return Ok(false);
        }
        for uuid in event["user_message_uuids"].as_array().into_iter().flatten() {
            if let Some(uuid) = uuid.as_str() {
                // A result that settles none of them ends an answer Claude Code gave by itself,
                // and the turn is still to come.
                if turn.unsettled.remove(uuid) {
                    turn.open = false;
                }
            }
        }
        let stopped = turn.stop_by.is_some();
        if !(turn.unsettled.is_empty() || stopped) {
            return Ok(false);
        }
        // A turn that ended in an error (a usage limit, a failed request) leaves the process
        // behind it: the next turn starts a new one. An interrupt's own result is not one.
        if event["is_error"] == true && !stopped {
            self.renew = true;
        }
        if stopped {
            self.end_turn(None, Some(nix::libc::SIGINT))?;
        } else {
            self.end_turn(Some(0), None)?;
        }
        Ok(self.leaves())
    }

    /// Claude Code answered a part of a Stop. Where it took back every message of the turn, it
    /// had begun none of them and no result comes: the turn is over. True: the lane leaves.
    fn stop_answered(&mut self, response: &Value) -> io::Result<bool> {
        let asked = response["request_id"].as_str().unwrap_or_default();
        let stop = format!("clarp-stop-{}", self.stops);
        let Some(turn) = self.turn.as_mut().filter(|turn| turn.stop_by.is_some()) else {
            return Ok(false);
        };
        if asked != stop {
            if let Some(uuid) = asked.strip_prefix(&format!("{stop}-"))
                && response["response"]["cancelled"] == true
            {
                turn.unsettled.remove(uuid);
            }
            return Ok(false);
        }
        if !turn.unsettled.is_empty() {
            return Ok(false);
        }
        self.end_turn(None, Some(nix::libc::SIGINT))?;
        Ok(self.leaves())
    }

    /// Claude Code says which background tasks run now: all of them, each time one starts or
    /// ends.
    fn runs_behind(&mut self, event: &Value) {
        let before = self.behind.commands();
        self.behind.line(event);
        let now = self.behind.commands();
        if before && !now {
            self.idle.reset();
        }
        if before != now {
            self.show();
        }
    }

    pub(super) fn end_task(&mut self, task: &str) -> io::Result<()> {
        if !self.behind.runs(task) {
            return Err(io::Error::other("Claude Code runs no such task"));
        }
        self.give(&(stop_task(task) + "\n"))
    }

    /// Ends what only watches. Claude Code writes the end of each where the agent reads it.
    pub(super) fn end_watchers(&mut self) {
        let lines = self.behind.end_watchers();
        if !lines.is_empty() {
            let _ = self.give(&lines);
        }
    }

    /// The attempt is over: its spool says so as a turn's own shim says its tool exited, and the
    /// lane is free.
    pub(super) fn end_turn(&mut self, code: Option<i32>, signal: Option<i32>) -> io::Result<()> {
        let Some(mut turn) = self.turn.take() else {
            return Ok(());
        };
        turn.writer.append(&Record {
            t: now_ms(),
            entry: Entry::Shim(ShimEvent::Exited { code, signal }),
        })?;
        let synced = turn.writer.sync();
        Self::hint(&mut turn);
        drop(turn);
        self.login.release();
        self.idle.reset();
        self.weigh();
        self.show();
        synced
    }

    /// Weighs the lane: itself and Claude Code's group, its MCP servers among them (issue 761).
    /// Done when an attempt has ended, after its last spool line, so never on a turn's path; a
    /// Claude Code that has just started is not weighed yet, and the Host counts Claude's
    /// typical size for it until then.
    fn weigh(&mut self) {
        self.memory = crate::lane_memory::held(std::process::id(), self.child.id());
    }

    /// Claude Code did not answer a Stop in its time: it is ended with its group, and the lane
    /// leaves.
    pub(super) fn unanswered_stop(&mut self) -> io::Result<()> {
        self.kill();
        self.end_turn(None, Some(nix::libc::SIGKILL))?;
        Err(io::Error::other(
            "Claude Code did not end its turn after a Stop",
        ))
    }

    /// Claude Code has gone by itself: the running attempt ends with how it went.
    pub(super) fn gone(&mut self) -> io::Result<()> {
        let status = self.child.wait().ok();
        let code = status.and_then(|status| status.code());
        let signal = status.and_then(|status| status.signal());
        self.end_turn(code.or(Some(1)).filter(|_| signal.is_none()), signal)?;
        Err(io::Error::other("Claude Code exited"))
    }
}
