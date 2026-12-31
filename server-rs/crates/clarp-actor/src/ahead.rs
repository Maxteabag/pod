//! What the agent's next turn would start its tool with, asked before there is a turn: for a
//! lane started while its user still writes (`POST /agents/{session}/warm`).

use super::*;

/// The turn an [`Actor::order_ahead`] names. Turns count from 1, so no turn has it.
const NO_TURN: TurnId = TurnId(0);

impl Actor {
    /// The order of a plain typed message of the user's, were it sent now, and the words its
    /// tool would be given, with no message in them. Nothing is written, and no turn begins.
    /// `None` while the agent is not free for one, or while its conversation has no session of
    /// the tool's that a turn could go on in.
    pub fn order_ahead(&self) -> Option<(ShimOrder, Vec<u8>)> {
        let status = self.status();
        if status.moved.is_some()
            || status.paused
            || status.live.is_some()
            || !status.waiting.is_empty()
            || self.lingers()
        {
            return None;
        }
        let backend_session = status
            .backend_session
            .filter(|session| !session.is_empty() && self.backend.keeps(session))?;
        let told = self.profile.told.as_ref();
        let priming = told.map(|told| {
            let now = ToldWho::of(told, &self.profile.session);
            self.prompt_priming(Some(&backend_session), &now, false)
        });
        let preferences = self.own_preferences();
        let mut launch = self.backend.launch(&TurnSpec {
            agent_id: self.profile.agent_id.clone(),
            session: self.profile.session.clone(),
            turn: NO_TURN.0,
            attempt: 1,
            trace_id: None,
            takeover: None,
            cwd: self.profile.cwd.clone(),
            prompt: String::new(),
            new_session: None,
            backend_session: Some(backend_session.clone()),
            model: preferences.model.clone(),
            effort: preferences.effort.clone(),
            identity: told.and_then(|told| told.identity.clone()),
            told: told.map(|told| told::Turn {
                persona: told.persona.clone(),
                text_ack: self
                    .turn_settings
                    .as_ref()
                    .is_some_and(|settings| settings().text_ack),
                include_guidance: priming.is_none_or(|due| due.guidance),
                include_whose: priming.is_none_or(|due| due.whose),
                who: told
                    .identity
                    .as_deref()
                    .filter(|_| priming.is_none_or(|due| due.who))
                    .map(told::who_now),
                ..told::Turn::default()
            }),
        });
        let streams_input = self.backend.steers() == Steers::Stdin;
        if streams_input && self.backend.id() == "claude" {
            launch
                .args
                .push(clarp_kernel::steering::REPLAY_USER_MESSAGES.to_owned());
        }
        let order = ShimOrder {
            opening: None,
            turn: NO_TURN,
            attempt: 1,
            spool: self.profile.spool_path_of(NO_TURN, 1),
            socket: self.profile.socket_path_of(NO_TURN, 1),
            stdin_file: self.profile.stdin_path_of(NO_TURN, 1),
            prompt_as_file: launch.prompt_as_file,
            streams_input,
            named_session: self.backend.binds_at_spawn().then_some(backend_session),
            model: preferences.model,
            effort: preferences.effort,
            cwd: self.profile.cwd.clone(),
            before_stop: launch.before_stop,
            program: launch.program,
            args: launch.args,
            env: launch
                .env
                .into_iter()
                .chain(self.profile.tool_env.iter().cloned())
                .collect(),
        };
        Some((order, launch.stdin))
    }
}
