//! Runs an agent's Claude chat turns on its kept Claude Code while the owner's
//! `claude_chat_lane` is on (issue 761). No turn waits for a cold lane: a turn runs on the lane
//! that is there for its conversation, started as the turn would start Claude Code, or, where
//! none is, starts its Claude Code as the lane and runs on that (issue 833): a queued turn, and
//! an idle agent's first, start one process and keep it. A turn for which no lane may start
//! (no place) runs in a process of its own, and a lane may be started once that process is
//! gone. A turn the lane refused because
//! the login changed (a seat switch: the lane leaves, and nothing of the turn reached Claude Code)
//! starts the lane anew under the current login the same way, once, and runs on it (issue 849).

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use clarp_actor::ShimOrder;
use clarp_kernel::provider_tasks::EndedBy;
use clarp_kernel::turn::{COMPACTION, TurnId};

use clarp_shim::claude_lane::Snapshot;

use crate::lane::claude::{self, Fit, Lane, Mcp};

use super::{
    Actor, ActorError, Ask as WorkerAsk, Setup, Told, Worker, launch_permitted, launcher, tell,
};

/// What a Claude lane's launch asks of the agent's thread.
pub(super) enum Ask {
    /// The lane did not take the attempt: it runs in a process of its own.
    Missed(Box<ShimOrder>, launcher::Starting),
    /// Whether a lane may be started now: the agent runs no turn, has no terminal open on its
    /// tool and is not moving, and the owner's switch is still on.
    Permit(mpsc::SyncSender<bool>),
    /// An attempt is about to run on the lane of process `instance`. The background tasks of
    /// all that lane's turns are its first attempt's, until the process ends (issue 1040).
    Boundary {
        turn: TurnId,
        attempt: u32,
        instance: u32,
        /// Whether the attempt's prompt can be added to.
        tells: bool,
        answer: mpsc::SyncSender<Result<Option<String>, String>>,
    },
}

/// What starts an agent's lane, carried to the thread of a turn of its own process.
pub(super) struct Start {
    pub(super) lane: Lane,
    pub(super) run: PathBuf,
    tx: mpsc::Sender<WorkerAsk>,
    login: claude::Login,
}

/// What a turn with no lane there needs to start its Claude Code as the lane.
struct AsLane {
    start: Start,
    launcher: std::sync::Arc<crate::launcher::Launcher>,
}

impl AsLane {
    /// Starts the turn's Claude Code as the lane, with what the turn would start it with
    /// (`order`), within the limits and the reserve, under the login there now: the lane reads
    /// it as it starts. The lane, once it is there and free; `None`: none started (no place, or
    /// the start failed), and the turn runs in a process of its own. A start that fails, which
    /// may be one that met the old lane's owner still there (a lane on its way out, or one that
    /// just refused for its login), is tried once more once that owner has let go, within
    /// `TURN_LEAVE_WAIT`, the turn's bound, never `LEAVE_WAIT` (issues 857 and 860), whichever
    /// way the turn came to start it.
    fn begin(&self, order: &ShimOrder, fit: &Fit, mcp: &Mcp) -> Option<Snapshot> {
        let endpoint = self.start.lane.endpoint();
        let started = crate::lane::start_once_more(endpoint, crate::lane::TURN_LEAVE_WAIT, || {
            self.start(order, fit, mcp)
        });
        self.warm(started, fit)
    }

    /// Whether a lane was started: `false` where none was (no place within the limits).
    fn start(&self, order: &ShimOrder, fit: &Fit, mcp: &Mcp) -> std::io::Result<bool> {
        let start = &self.start;
        let child = start
            .lane
            .start(&self.launcher, &start.run, order, fit, mcp, &start.login)?;
        let started = child.is_some();
        reap(child);
        Ok(started)
    }

    /// The lane a start made, once it is there and free.
    fn warm(&self, started: std::io::Result<bool>, fit: &Fit) -> Option<Snapshot> {
        match started {
            Ok(true) => self.start.lane.warm(fit),
            Ok(false) => None,
            Err(error) => {
                eprintln!("claudeLaneStartFail: {error}");
                None
            }
        }
    }
}

impl Start {
    /// Starts the lane for the next turn, with what this turn's process was started with, once
    /// that process is gone. Nothing is started where the agent's thread says no.
    pub(super) fn warm(
        self,
        launcher: &crate::launcher::Launcher,
        order: &ShimOrder,
        fit: &Fit,
        mcp: &Mcp,
    ) {
        let hold = self.lane.hold();
        let _held = claude::held(&hold);
        let (answer, permit) = mpsc::sync_channel(1);
        let asked = self
            .tx
            .send(WorkerAsk::ClaudeLane(Ask::Permit(answer)))
            .is_ok();
        if !(asked && permit.recv().unwrap_or(false)) {
            return;
        }
        // The conversation is there by now: the lane resumes what this turn made.
        let order = claude::resuming(order);
        match self
            .lane
            .start(launcher, &self.run, &order, fit, mcp, &self.login)
        {
            Ok(child) => reap(child),
            Err(error) => eprintln!("claudeLaneStartFail: {error}"),
        }
    }
}

impl Setup {
    fn claude_lane(&self) -> Lane {
        Lane::of(&self.profile.run_dir, &self.record.agent_id)
    }

    /// What says in its environment that a process was started for this agent by the Host: a
    /// lane names the file of its turn, and a turn's own process its session. The user's own
    /// Claude Code has neither, and a terminal of the agent gets neither.
    pub(super) fn process_marks(&self) -> Vec<String> {
        let (run, agent) = (&self.profile.run_dir, &self.record.agent_id);
        vec![
            format!(
                "{}={}",
                crate::lane::TURN_FILE_ENV,
                crate::lane::turn_file(run, agent).display()
            ),
            format!("CLARP_SESSION={}", self.record.session),
        ]
    }

    /// Whether the process that owns the background tasks of the conversation `native` has
    /// ended: that of a turn with its turn, a lane's when the lane has gone.
    pub(super) fn provider_owner_ended(&self, actor: &Actor, native: &str) -> bool {
        actor.provider_session(native).is_some_and(|session| {
            session.owner_ended(actor.provider_attempt(), |kept| {
                self.claude_lane().runs(kept)
            })
        })
    }

    /// Ends that ownership where the transcript ends now.
    pub(super) fn end_provider_owner(
        &self,
        actor: &mut Actor,
        native: &str,
        now_ms: i64,
    ) -> Result<(), String> {
        let root = crate::past::projects(&crate::config::home());
        let cwd = actor
            .provider_session(native)
            .map(|session| session.cwd.as_str())
            .filter(|cwd| !cwd.is_empty())
            .unwrap_or(&self.record.cwd);
        let end = crate::helper_source::boundary(&root, cwd, native)
            .map_err(|error| error.to_string())?;
        actor
            .provider_boundary(native, None, None, end, now_ms)
            .map_err(|error| error.to_string())
    }
}

/// How long Claude Code has to end a command it was asked to end, before the Host does.
const TASK_ENDED_WITHIN: Duration = Duration::from_secs(2);

impl Worker {
    /// Ends the background command of job `id`, for whoever asks: by Claude Code where it runs
    /// it, which then asks nothing of its model, else by its processes, also where Claude Code
    /// would end what the command detached with it. The job stays as it is until nothing of the
    /// command is left. False: no command of that job is found here, or the agent leaves and the
    /// user's own Claude Code started it, which is none of its.
    pub(super) fn end_command(&mut self, id: &str, by: EndedBy) -> Result<bool, ActorError> {
        let now = self.now_ms();
        let lane = self.claude_lane();
        let Some(actor) = self.actor.as_mut() else {
            return Ok(false);
        };
        let Some((native, task)) = actor.provider_command(id) else {
            return Ok(false);
        };
        let Some(place) = actor
            .provider_place(&native, id)
            .or_else(|| crate::followed::find(&native, &task, &self.setup.process_marks()))
        else {
            return Ok(false);
        };
        if by == EndedBy::Leaving && !place.ours {
            return Ok(false);
        }
        let revisions = &self.setup.revisions;
        let out = actor.provider_ending(id, by, now, || revisions.next(now))?;
        self.after(out);
        let (tx, session) = (self.tx.clone(), self.setup.record.session.clone());
        let ending = crate::followed::Ending {
            native,
            task,
            place,
        };
        let noted = ending.note(&self.setup.profile.run_dir);
        let ending = move || {
            let crate::followed::Ending {
                native,
                task,
                place,
            } = ending;
            let gone = !crate::followed::detached(&native, &place)
                && lane.end_task(&task)
                && crate::followed::gone_within(&native, &task, &place, TASK_ENDED_WITHIN)
                || crate::followed::end(&native, &task, &place);
            if !gone {
                eprintln!("claudeCommandEndFail: agent {session}: task {task} still runs");
            }
            if let Some(noted) = noted {
                let _ = std::fs::remove_file(noted);
            }
            let _ = tx.send(WorkerAsk::VisitProvider(native));
        };
        std::thread::Builder::new()
            .name("claude-command-end".into())
            .spawn(ending)
            .map_err(|error| ActorError::Corrupt(error.to_string()))?;
        Ok(true)
    }

    /// Ends all the background commands its own processes started: the agent is put away, or goes
    /// to another computer.
    pub(super) fn end_commands(&mut self) -> Result<(), ActorError> {
        let Some(actor) = self.actor.as_ref() else {
            return Ok(());
        };
        let running: Vec<String> = actor
            .jobs()
            .active()
            .filter(|job| job.provider_owned())
            .map(|job| job.id.clone())
            .collect();
        for id in running {
            self.end_command(&id, EndedBy::Leaving)?;
        }
        Ok(())
    }

    pub(super) fn claude_lane(&self) -> Lane {
        self.setup.claude_lane()
    }

    pub(super) fn claude_lane_start(&self) -> Start {
        Start {
            lane: self.claude_lane(),
            run: self.setup.profile.run_dir.clone(),
            tx: self.tx.clone(),
            login: claude::Login {
                lock: self
                    .setup
                    .pool()
                    .and_then(|pool| pool.login_lock())
                    .map(std::path::Path::to_owned),
                file: Some(claude::login_file(&crate::config::home())),
                credentials: self.setup.backend.login_file(&crate::config::home()),
            },
        }
    }

    /// Whether this launch goes to the agent's Claude lane: a Claude agent's turn, while the
    /// owner's switch is on, that is no opening of a call and no compaction (the lane leaves
    /// before one, and the turn after it starts a new process on the shortened conversation),
    /// and that the lane has not already turned away.
    pub(super) fn claude_lane_turn(&self, order: &ShimOrder) -> bool {
        self.setup.record.backend == "claude"
            && order.opening.is_none()
            && self.claude_bypass != Some((order.turn, order.attempt))
            && !self
                .actor
                .as_ref()
                .and_then(|actor| actor.status().live)
                .is_some_and(|live| live.origin.name() == COMPACTION)
            && self.chat_lane()
    }

    pub(super) fn launch_on_claude_lane(&mut self, order: Box<ShimOrder>) {
        // The turn as its own process would be started with it, before it is wrapped for one.
        let mut lane_order = (*order).clone();
        let agent_id = self.setup.record.agent_id.clone();
        if let Some(settings) = self.setup.launcher.claude_settings(&agent_id) {
            crate::conversation_forks::add_settings(&mut lane_order.args, &settings);
        }
        // Who the turn is, for the Clarp tools it calls: the lane keeps it in its turn file.
        let token = self.setup.turns.token(&agent_id, order.turn.0);
        let mcp: Mcp = (
            self.setup.effective_mcp_mode().is_strict(),
            self.setup.turn_mcp_servers(),
        );
        let lane = self.claude_lane();
        // Where no lane is there for it, the turn starts its Claude Code as the lane.
        let as_lane = AsLane {
            start: self.claude_lane_start(),
            launcher: self.setup.launcher.clone(),
        };
        let (versions, runtime) = (self.setup.versions.clone(), self.setup.runtime.clone());
        let tx = self.tx.clone();
        let (turn, attempt) = (order.turn, order.attempt);
        let starting = self.launches.begin(turn, &order.socket);
        let spawned = std::thread::Builder::new()
            .name(format!("turn-{}", turn.0))
            .spawn(move || {
                let missed = |order| {
                    let missed = Ask::Missed(order, starting.clone());
                    let _ = tx.send(WorkerAsk::ClaudeLane(missed));
                };
                runtime.block_on(launcher::gate_steering(&mut lane_order, &versions));
                let Some(fit) = claude::fits(&lane_order, &mcp) else {
                    return missed(order);
                };
                let hold = lane.hold();
                let held = claude::held(&hold);
                let state = match lane.warm(&fit) {
                    Some(state) => Some(state),
                    // None there: the turn's own Claude Code starts as the lane.
                    None => as_lane.begin(&lane_order, &fit, &mcp),
                };
                let Some(state) = state else {
                    drop(held);
                    return missed(order);
                };
                // The attempt offered to a lane that is there: `None` once the turn has been told
                // what became of it.
                let offer = |state: Snapshot| {
                    let (answer, marked) = mpsc::sync_channel(1);
                    let boundary = Ask::Boundary {
                        turn,
                        attempt,
                        instance: state.instance,
                        tells: takes_more(&lane_order),
                        answer,
                    };
                    let mark = if tx.send(WorkerAsk::ClaudeLane(boundary)).is_ok() {
                        marked
                            .recv()
                            .unwrap_or_else(|_| Err("the agent has closed".into()))
                    } else {
                        Err("the agent has closed".into())
                    };
                    match mark {
                        Ok(None) => {}
                        Ok(Some(more)) => add_to_prompt(&lane_order, &more),
                        Err(why) => {
                            let why = format!("could not record provider turn boundary: {why}");
                            tell(&tx, turn, attempt, Told::Failed(why));
                            return None;
                        }
                    }
                    if !launch_permitted(&tx, turn, attempt) {
                        return None;
                    }
                    // Stopped while the lane started: nothing of the turn is given to it.
                    if !starting.may_start() {
                        tell(&tx, turn, attempt, Told::Gone);
                        return None;
                    }
                    Some(lane.submit(&lane_order, token.clone()))
                };
                let Some(mut submitted) = offer(state) else {
                    return;
                };
                let reached = || order.spool.try_exists().unwrap_or(true);
                // Refused because the login changed (a seat switch), with nothing of the attempt
                // reaching Claude Code: the lane is on its way out. Once it has gone, the turn
                // starts its Claude Code as the lane under the login there now, still within the
                // hold, and runs on it; once, never again for this attempt.
                if let Err(error) = &submitted
                    && crate::lane::LoginChanged::is(error)
                    && !reached()
                {
                    // At most TURN_LEAVE_WAIT: one that has not let go by then is left, and the
                    // turn runs in a process of its own at once (issue 860).
                    let wait = crate::lane::TURN_LEAVE_WAIT;
                    if lane.endpoint().gone_within(wait).unwrap_or(false)
                        && let Some(state) = as_lane.begin(&lane_order, &fit, &mcp)
                    {
                        let Some(again) = offer(state) else {
                            return;
                        };
                        submitted = again;
                    }
                }
                drop(held);
                match submitted {
                    // Nothing of the attempt reached Claude Code (no spool): the lane left
                    // between the look and the offer, or no lane could start under the new
                    // login. It runs in a process of its own, and the lane is started again
                    // after it.
                    Err(_) if !reached() => missed(order),
                    _ => {
                        starting.on_a_lane(&order.socket);
                        launcher::follow(&order.socket, &|told| tell(&tx, turn, attempt, told));
                    }
                }
            });
        if let Err(error) = spawned {
            tell(
                &self.tx,
                turn,
                attempt,
                Told::Failed(format!("could not start the turn's thread: {error}")),
            );
        }
    }

    pub(super) fn claude_lane_ask(&mut self, ask: Ask) {
        match ask {
            Ask::Missed(order, starting) => {
                self.claude_bypass = Some((order.turn, order.attempt));
                self.launch_given_back(order, &starting);
            }
            Ask::Permit(answer) => {
                let free = self.terminals == 0
                    && self.behind_terminal.is_none()
                    && self.held.is_none()
                    && self.actor.as_ref().is_some_and(|actor| {
                        actor.moved().is_none() && actor.status().live.is_none()
                    })
                    && self.chat_lane();
                let _ = answer.send(free);
            }
            Ask::Boundary {
                turn,
                attempt,
                instance,
                tells,
                answer,
            } => {
                let told = self.provider_turn_boundary(turn, attempt, Some(instance), tells);
                let _ = answer.send(told);
            }
        }
    }

    /// Ends the agent's Claude lane, once idle, before something else takes its conversation
    /// (a terminal on its tool, or a move) or when the tool's login changed. Taken in turn
    /// with a lane's start, so one that is starting now is ended too.
    pub(super) fn end_claude_lane(&self) {
        self.end_claude_lane_unless(|_| false);
    }

    /// The tool's login file changed. A lane that runs a background command leaves only for
    /// another login: a token refreshed for the same one is no reason to end the command.
    pub(super) fn claude_login_changed(&self) {
        self.end_claude_lane_unless(Lane::runs_on_this_login);
    }

    fn end_claude_lane_unless(&self, stays: fn(&Lane) -> bool) {
        if self.setup.record.backend != "claude" {
            return;
        }
        let lane = self.claude_lane();
        let _ = std::thread::Builder::new()
            .name("claude-lane-end".into())
            .spawn(move || {
                let hold = lane.hold();
                let _held = claude::held(&hold);
                if stays(&lane) {
                    return;
                }
                // Bounded as every retirement is: a lane that does not let go in time is ended
                // by its process id.
                match lane.retire_within(crate::lane::LEAVE_WAIT) {
                    Ok(true) => {}
                    Ok(false) => eprintln!("claudeLaneEndFail: the Claude lane did not let go"),
                    Err(error) => eprintln!("claudeLaneEndFail: {error}"),
                }
            });
    }
}

/// The turn's prompt, which is written already, with what `change` makes of its text.
fn changed_prompt(
    order: &ShimOrder,
    change: impl FnOnce(&str) -> Option<String>,
) -> std::io::Result<Option<String>> {
    let text = std::fs::read_to_string(&order.stdin_file)?;
    if !order.streams_input {
        return Ok(change(&text));
    }
    let mut line: serde_json::Value = serde_json::from_str(text.trim())?;
    let blocks = line["message"]["content"].as_array_mut();
    let Some(first) = blocks
        .into_iter()
        .flatten()
        .find(|block| block["type"] == "text")
    else {
        return Ok(None);
    };
    let Some(text) = change(first["text"].as_str().unwrap_or_default()) else {
        return Ok(None);
    };
    first["text"] = text.into();
    Ok(Some(format!("{line}\n")))
}

/// Whether the turn's prompt can be added to: not one that the tool reads as a command of its
/// own, which it is only as the whole prompt.
pub(super) fn takes_more(order: &ShimOrder) -> bool {
    let words = |text: &str| (!text.trim_start().starts_with('/')).then(String::new);
    changed_prompt(order, words).is_ok_and(|prompt| prompt.is_some())
}

/// Puts `more` into the reminder of the turn's prompt: what is known only once it is settled
/// which process runs the turn. Without it the turn runs all the same.
pub(super) fn add_to_prompt(order: &ShimOrder, more: &str) {
    let with = |text: &str| Some(clarp_kernel::chat_view::with_more_reminder(text, more));
    let added = changed_prompt(order, with).and_then(|prompt| {
        prompt.map_or(Ok(()), |prompt| std::fs::write(&order.stdin_file, prompt))
    });
    if let Err(error) = added {
        eprintln!("claudeCommandsNotTold: turn {}: {error}", order.turn.0);
    }
}

fn reap(child: Option<std::process::Child>) {
    if let Some(mut child) = child {
        let _ = std::thread::Builder::new()
            .name("claude-lane-reaper".into())
            .spawn(move || {
                let _ = child.wait();
            });
    }
}
