//! A question a tool answers with all an agent's turn may do: its shell, its user's settings,
//! skills and MCP servers, and no permission asked for, since nobody is there to give it. Like
//! any one question it is outside every conversation: the tool keeps nothing of it, and it
//! neither continues nor holds the session of an agent.

use crate::{Launch, OwnHome, Question};

/// How to start a tool for such a question ([`crate::Backend::acts`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Acting {
    /// `{dir}` in an argument or a variable stands for a private directory that is taken away
    /// afterwards. The tool does not work there: it works where the agent does.
    pub launch: Launch,
    /// The files it is given there, each by its name.
    pub files: Vec<(String, String)>,
    /// What of its user's home lies in `{dir}/home`, for a tool that cannot be told to keep no
    /// conversation: it keeps it there. Its `HOME` stays its user's.
    pub profile: Option<OwnHome>,
}

/// The question with the shape of its answer in words.
pub(crate) fn asked(question: &Question, schema: &str) -> String {
    format!(
        "{}\n\nEnd with only one JSON object, matching this exact schema: {schema}",
        question.prompt
    )
}
