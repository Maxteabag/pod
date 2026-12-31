//! An agent's lane started while its user still writes, so that the message they are about to
//! send finds it there (`POST /agents/{session}/warm`, feature `agent_warm_on_intent`).
//!
//! Only what the turn itself would start is started, with what it would be started with
//! ([`clarp_actor::Actor::order_ahead`]). No words of the user's come with it, and none are asked
//! of a model. It is for an idle agent that has a conversation with its tool, no lane, and a place
//! for one: a lane that is there is left as it is, no other lane leaves for this one, and
//! where nothing can be started the next turn starts as it always did.
//!
//! A turn that is launched meanwhile waits for the start, which it would otherwise make itself, at
//! most until [`MOST`] has passed since the start began.

use std::time::Duration;

use clarp_actor::{Action, ShimOrder};
use clarp_kernel::turn::TurnId;
use clarp_shim::codex_lane::Request;

use super::{Told, Worker, launcher, tell};
use crate::lane::{Endpoint, Settings, Tool, Want, claude};

/// How long a start ahead of a turn may hold that turn back.
const MOST: Duration = Duration::from_secs(10);

/// What became of the ask to start the agent's lane ahead of a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Warm {
    /// It starts now, where the limits of lanes have a place for it.
    Started,
    /// An ask before this one is starting it.
    Starting,
    /// A lane is there.
    There,
    /// The agent works, is held, moves, has a goal of its own or a terminal open.
    Busy,
    /// The owner runs this agent's turns on no lane, or what governs it lets its tool run none.
    Off,
    /// The agent has no conversation with its tool yet that a lane could take up.
    New,
}

impl Warm {
    /// How the apps are told why nothing starts, where nothing does.
    pub fn reason(self) -> Option<&'static str> {
        match self {
            Self::Started => None,
            Self::Starting => Some("starting"),
            Self::There => Some("already_warm"),
            Self::Busy => Some("busy"),
            Self::Off => Some("lane_off"),
            Self::New => Some("no_session"),
        }
    }
}

/// The agent's thread's part in it.
#[derive(Default)]
pub(super) struct State {
    starting: bool,
    /// The launch that waits for the start.
    waiting: Option<Box<ShimOrder>>,
}

impl State {
    pub(super) fn is_busy(&self) -> bool {
        self.starting || self.waiting.is_some()
    }
}

impl Worker {
    fn runs_on_a_lane(&self, tool: Tool) -> bool {
        let settings = Settings::read();
        match tool {
            Tool::Agy => settings.agy_chat(&self.setup.record.session),
            _ => settings.chat(tool),
        }
    }

    /// Whether nothing of the agent's stands in the way of a lane that no turn asked for.
    fn free_for_a_lane(&self) -> bool {
        self.terminals == 0
            && self.behind_terminal.is_none()
            && self.held.is_none()
            && !self.native.is_busy()
            && !self.native.owns()
            && !self.muse.is_busy()
            && self
                .actor
                .as_ref()
                .is_some_and(|actor| actor.moved().is_none() && actor.status().live.is_none())
    }

    pub(super) fn warm(&mut self) -> Warm {
        if self.ahead.starting {
            return Warm::Starting;
        }
        let Some(tool) = Tool::of(&self.setup.record.backend) else {
            return Warm::Off;
        };
        // What would refuse the turn starts no tool either: the organization the agent works for.
        let governing = self.setup.governing();
        if !self.runs_on_a_lane(tool) || governing.forbids(&self.setup.record.backend).is_some() {
            return Warm::Off;
        }
        if !self.free_for_a_lane() {
            return Warm::Busy;
        }
        let run = self.setup.profile.run_dir.clone();
        let agent_id = self.setup.record.agent_id.clone();
        let endpoint = Endpoint::of(tool, &run, &agent_id);
        if !endpoint.released().unwrap_or(false) {
            return Warm::There;
        }
        let Some(session) = self
            .actor
            .as_ref()
            .and_then(|actor| actor.status().backend_session)
            .filter(|session| !session.is_empty())
        else {
            return Warm::New;
        };
        let Some((order, words)) = self.actor.as_ref().and_then(|actor| actor.order_ahead()) else {
            return Warm::Busy;
        };
        let cwd = order.cwd.clone();
        let Some(start) = self.start_ahead(tool, order, words, session) else {
            return Warm::Off;
        };
        self.ahead.starting = true;
        let binding = self.setup.record.binding();
        let backend = self.setup.record.backend.clone();
        let runtime = self.setup.runtime.clone();
        let tx = self.tx.clone();
        self.setup.runtime.spawn(async move {
            let start = runtime.spawn_blocking(move || {
                // Whoever writes to the agent has its chat open.
                crate::lane::mark_owners_view(&run, &agent_id);
                // What would keep a turn from starting is told by the turn.
                if crate::fleet::admitted(&binding).is_ok()
                    && clarp_spool::folder_gone(&cwd).is_none()
                    && crate::tool_check::missing(&backend).is_none()
                    && endpoint.has_a_place(&run, Settings::read().room())
                {
                    start();
                }
            });
            let _ = tokio::time::timeout(MOST, start).await;
            let _ = tx.send(super::Ask::Warmed);
        });
        Warm::Started
    }

    /// The start of the agent's lane as its next turn would start it. Blocking.
    fn start_ahead(
        &self,
        tool: Tool,
        mut order: ShimOrder,
        words: Vec<u8>,
        session: String,
    ) -> Option<Box<dyn FnOnce() + Send>> {
        let launcher = self.setup.launcher.clone();
        Some(match tool {
            Tool::Claude => {
                if let Some(settings) = launcher.claude_settings(&self.setup.record.agent_id) {
                    crate::conversation_forks::add_settings(&mut order.args, &settings);
                }
                let mcp: claude::Mcp = (
                    self.setup.effective_mcp_mode().is_strict(),
                    self.setup.turn_mcp_servers(),
                );
                let lane = self.claude_lane_start();
                let (versions, runtime) = (self.setup.versions.clone(), self.setup.runtime.clone());
                Box::new(move || {
                    runtime.block_on(launcher::gate_steering(&mut order, &versions));
                    if let Some(fit) = claude::fits(&order, &mcp) {
                        lane.warm(&launcher, &order, &fit, &mcp);
                    }
                })
            }
            Tool::Codex => {
                let (lane, profile) = (self.lane(), self.setup.profile.clone());
                let login = self.native_login();
                Box::new(move || {
                    let asked = Some((&order.model, &order.effort));
                    let thread = Some(session.as_str());
                    match lane.start(&launcher, &profile, &login, thread, asked, Want::Optional) {
                        Ok(child) => super::native_goal::reap(child),
                        Err(error) if crate::lane::NoPlace::is(&error) => {}
                        Err(error) => not_started(tool, &error),
                    }
                })
            }
            Tool::Muse => {
                let muse = self.muse_beside(&order)?;
                // The lane takes the session on the agent's thread's word, as after a turn.
                Box::new(move || muse.after(muse.warm(&launcher)))
            }
            Tool::OpenCode => {
                self.opencode_store();
                let opencode = self.opencode_beside(&order)?;
                Box::new(move || opencode.start_now(&session))
            }
            Tool::Agy => {
                let lane = self.agy_start();
                Box::new(move || {
                    if let Err(error) = lane.warm(&launcher, order, &words, MOST) {
                        not_started(tool, &error);
                    }
                })
            }
        })
    }

    /// The start is over, or has had its time: a launch that waited for it goes on. Without one,
    /// Codex loads the conversation, which its lane does with its first prompt otherwise.
    pub(super) fn warmed(&mut self) {
        self.ahead.starting = false;
        if let Some(order) = self.ahead.waiting.take() {
            self.carry_out_now(Action::Launch(order));
            return;
        }
        if self.setup.record.backend == "codex" && self.free_for_a_lane() && self.chat_lane() {
            let lane = self.lane();
            self.setup.runtime.spawn_blocking(move || {
                // Nobody there: no lane was started.
                if lane.endpoint().socket().exists()
                    && let Err(error) = lane.ask(Request::Load)
                {
                    eprintln!("clarp-host: the Codex lane did not load its thread: {error}");
                }
            });
        }
    }

    /// A launch while the agent's lane starts waits for it.
    pub(super) fn ahead_holds(&mut self, order: Box<ShimOrder>) -> Option<Box<ShimOrder>> {
        if self.ahead.starting {
            self.ahead.waiting = Some(order);
            return None;
        }
        Some(order)
    }

    /// The launch that waits for the start, when its turn is stopped: it is gone at once.
    pub(super) fn ahead_stopped_waiting(&mut self, turn: TurnId) -> bool {
        let Some(order) = self.ahead.waiting.take_if(|order| order.turn == turn) else {
            return false;
        };
        tell(&self.tx, turn, order.attempt, Told::Gone);
        true
    }
}

fn not_started(tool: Tool, error: &std::io::Error) {
    eprintln!(
        "clarp-host: the {} lane did not start ahead of a turn: {error}",
        tool.name()
    );
}
