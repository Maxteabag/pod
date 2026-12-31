//! Who writes what an artifact says: read off the request that brings the change, by the turn it
//! proves or because it is of none. What the body says of it is never asked.

use axum::http::{HeaderMap, StatusCode};
use clarp_kernel::artifacts::history::Author;
use clarp_kernel::artifacts::shared::Side;

use crate::edge::{ApiError, App, Principal, turn_of};
use crate::tools::ToolCall;

/// Who a change comes from, as its request shows it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Writer<'a> {
    /// The token it presents as its turn's (`X-Clarp-Turn`).
    pub(crate) turn: Option<&'a str>,
    /// It came with the token every agent's tools have.
    pub(crate) tools: bool,
    /// Nothing in it is an agent's: no turn, no agent's token, no other Host.
    person: bool,
}

impl<'a> Writer<'a> {
    pub(crate) fn of(principal: &Principal, headers: &'a HeaderMap) -> Self {
        Self {
            turn: turn_of(headers),
            tools: *principal == Principal::Tools,
            person: !principal.is_agent_request(headers),
        }
    }

    /// The same of a call of an agent's tool. `owner`: it came with the Host's own token.
    pub(crate) fn tool(call: &'a ToolCall, owner: bool) -> Self {
        let turn = call.env.get(crate::turn_identity::TURN_ENV);
        let turn = turn.map(|turn| turn.trim()).filter(|turn| !turn.is_empty());
        Self {
            turn,
            tools: !owner,
            person: owner && turn.is_none(),
        }
    }

    /// What of an artifact it is answered with.
    pub(crate) fn side(self) -> Side {
        match self.person {
            true => Side::Owner,
            false => Side::Agent,
        }
    }

    /// The agent whose turn it proves, also where a person's message began that turn: the agent
    /// wrote the words. A person where nothing in it is an agent's, and otherwise nobody can say.
    pub(crate) async fn author(self, app: &App) -> Result<Author, ApiError> {
        if self.person {
            return Ok(Author::Human);
        }
        let Some(turn) = self.turn else {
            return Ok(Author::Unknown);
        };
        let caller = crate::turn_identity::caller(app, turn).await;
        let caller =
            caller.map_err(|why| ApiError::retryable(StatusCode::SERVICE_UNAVAILABLE, why.0))?;
        Ok(caller.map_or(Author::Unknown, |member| {
            Author::Agent(member.record.persona.clone())
        }))
    }
}
