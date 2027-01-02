//! Who speaks in what an organization is sent: the person, or an agent of
//! theirs in their place.

use clarp_core::org_client::{OrgApiRequest, OrgFailure, Turn};

use crate::org::OrgHttpClient;

/// What a change is answered that is never sent, as the organization would:
/// with a 403.
pub(crate) const UNSENT: &str = r#"{"error": "agents_may_not"}"#;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum Speaker {
    /// The person, or this app by itself.
    #[default]
    Person,
    /// An agent, by its name as a header can have it, and whose words led to
    /// what it does.
    Agent(String, Turn),
    /// An agent that the organization cannot be told of. It would take what
    /// that one does for the person's own, so nothing but reading goes there.
    Untold,
}

impl Speaker {
    /// What is said of it beside a change. None where there is to be no
    /// change.
    pub(crate) fn said(&self) -> Option<Vec<(&'static str, String)>> {
        match self {
            Self::Person => Some(Vec::new()),
            Self::Agent(agent, turn) => Some(vec![("Pod-By-Agent", agent.clone()), ("Pod-Turn", turn.word().to_owned())]),
            Self::Untold => None,
        }
    }

    /// The request as it goes out. To read, an agent needs no more than the
    /// person does, so nothing is said of that.
    pub(crate) fn sends(&self, mut request: OrgApiRequest) -> Option<OrgApiRequest> {
        if request.method != "GET" {
            request.headers.extend(self.said()?.into_iter().map(|(name, value)| (name.to_owned(), value)));
        }
        Some(request)
    }
}

/// A name as a header can have it: `Åse` is `%C3%85se`.
fn in_a_header(name: &str) -> String {
    name.bytes().map(|byte| if byte.is_ascii_graphic() && byte != b'%' { char::from(byte).to_string() } else { format!("%{byte:02X}") }).collect()
}

impl OrgHttpClient {
    /// For what one of the person's agents does in their place: the
    /// organization is told which one, and whose words led to it.
    pub fn signed(&self, agent: &str, turn: Turn) -> Self {
        self.spoken_by(Speaker::Agent(in_a_header(agent), turn))
    }

    /// For an agent that the organization cannot be told of.
    pub fn only_reading(&self) -> Self {
        self.spoken_by(Speaker::Untold)
    }

    /// Whether the organization tells who speaks here from the person. One
    /// that the person does not belong to yet has to be asked.
    pub async fn can_be_told(&self) -> Result<bool, OrgFailure> {
        match self.speaker {
            Speaker::Person => Ok(true),
            Speaker::Untold => Ok(false),
            Speaker::Agent(..) => Ok(self.abilities().await?.hears_agents),
        }
    }

    fn spoken_by(&self, speaker: Speaker) -> Self {
        let mut one = self.clone();
        one.speaker = speaker;
        one
    }
}
