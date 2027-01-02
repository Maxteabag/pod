//! What a turn in a room asks the Host to do, and what the Host does about it.
//!
//! The model of such a turn has no tool at all: it answers with a [`RoomAnswer`], and asking in
//! it is all it can do. [`CapabilityProfile::judge`] decides each thing asked for by what it is,
//! never by how it is worded. What the profile does not hold is not run: it becomes a question
//! only the owner sees.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::shield::{Capability, CapabilityProfile, quoted};

/// What a room turn's model answers with.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomAnswer {
    /// What it says in the room; empty for nothing.
    #[serde(default)]
    pub reply: String,
    /// What it asks the Host to do before it says more.
    #[serde(default)]
    pub actions: Vec<Asked>,
}

/// One thing the model asks for. The same four fields for every kind, because some model
/// providers take no schema with optional ones.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asked {
    #[serde(rename = "do", default)]
    pub name: String,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub content: String,
}

impl RoomAnswer {
    /// The answer in what a model printed: the JSON object it was asked for, alone, in a code
    /// block or among other words. Models write it twice at times, which is one answer. `None`
    /// where there is none, and where two say different things: only the model knows which it
    /// meant.
    pub fn read(printed: &str) -> Option<Self> {
        let mut answers = Self::all_in(printed).into_iter();
        let answer = answers.next()?;
        answers.all(|other| other == answer).then_some(answer)
    }

    /// Every answer in what a model printed, in its order.
    fn all_in(printed: &str) -> Vec<Self> {
        let mut answers = Vec::new();
        let mut rest = printed;
        while let Some(at) = rest.find('{') {
            rest = &rest[at..];
            let mut objects = serde_json::Deserializer::from_str(rest).into_iter::<Value>();
            let Some(Ok(object)) = objects.next() else {
                rest = &rest[1..];
                continue;
            };
            rest = &rest[objects.byte_offset()..];
            // What has neither of the two is some other object that it wrote of.
            let is_one = ["reply", "actions"]
                .iter()
                .any(|key| object.get(key).is_some());
            if is_one && let Ok(answer) = serde_json::from_value(object) {
                answers.push(answer);
            }
        }
        answers
    }

    /// The JSON schema a model is held to.
    pub fn schema() -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["reply", "actions"],
            "properties": {
                "reply": {
                    "type": "string",
                    "description": "What you say in the room now. Empty while you wait for an \
                        action's result, and when nothing needs saying."
                },
                "actions": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["do", "target", "title", "content"],
                        "properties": {
                            "do": { "type": "string" },
                            "target": { "type": "string" },
                            "title": { "type": "string" },
                            "content": { "type": "string" }
                        }
                    }
                }
            }
        })
    }
}

/// Something a room turn may have done, once the profile allows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoomAction {
    ListFiles,
    ReadFile {
        name: String,
    },
    /// What was said in the room before this message. `None`: before what the model was shown.
    ReadMessages {
        before: Option<u64>,
    },
    /// Which messages of the room have this text, of those before this one where one is named.
    SearchMessages {
        words: String,
        before: Option<u64>,
    },
    SearchArtifacts {
        words: String,
    },
    ReadArtifact {
        id: String,
        /// The revision of it that is meant. `None`: the one it is at.
        revision: Option<u64>,
    },
    Publish {
        title: String,
        content: String,
    },
    /// Has other words stand in an artifact where these stand now. The rest of it stays as it is,
    /// so that nothing is lost of what the model was not shown.
    Change {
        id: String,
        was: String,
        now: String,
    },
}

impl RoomAction {
    /// Whether others see that it was done.
    pub fn goes_out(&self) -> bool {
        matches!(self, Self::Publish { .. } | Self::Change { .. })
    }
}

/// What only the owner can let happen, in words made safe to show them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerRequest {
    /// What was asked for, as the model named it.
    pub tool: String,
    /// What it was to be done with.
    pub detail: String,
}

/// What the Host does about one thing a room turn asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// The Host does it.
    Do(RoomAction),
    /// The Host does not do it, and puts it to the owner.
    Owner(OwnerRequest),
    /// Nothing was asked.
    Nothing,
}

/// The longest request put on the owner's card; what is cut is not handed on either.
const DETAIL_CHARS: usize = 2_000;
const TOOL_CHARS: usize = 60;

impl CapabilityProfile {
    /// Decides one thing a room turn asked for.
    pub fn judge(self, asked: &Asked) -> Verdict {
        let name = asked.name.trim();
        let (target, content) = (asked.target.trim(), asked.content.trim());
        if name.is_empty() && target.is_empty() && content.is_empty() {
            return Verdict::Nothing;
        }
        let known = match name {
            "list_room_files" => Some((Capability::RoomFiles, RoomAction::ListFiles)),
            // A name that leads out of the room's folder is not a room file.
            "read_room_file" => room_file_name(target)
                .map(|name| (Capability::RoomFiles, RoomAction::ReadFile { name })),
            // What is no number names no message: where it was read from the model is told.
            "read_room_messages" => Some((
                Capability::RoomMessages,
                RoomAction::ReadMessages {
                    before: target.parse().ok(),
                },
            )),
            "search_room_messages" if !target.is_empty() => Some((
                Capability::RoomMessages,
                RoomAction::SearchMessages {
                    words: target.to_string(),
                    before: asked.title.trim().parse().ok(),
                },
            )),
            "search_org_artifacts" => Some((
                Capability::OrgArtifacts,
                RoomAction::SearchArtifacts {
                    words: target.to_string(),
                },
            )),
            // What is no number names no revision. Which one it was given the model is told.
            "read_org_artifact" => artifact_id(target).map(|id| {
                let revision = asked.title.trim().parse().ok();
                (
                    Capability::OrgArtifacts,
                    RoomAction::ReadArtifact { id, revision },
                )
            }),
            "publish_org_artifact" if !asked.title.trim().is_empty() && !content.is_empty() => {
                Some((
                    Capability::PublishOrgArtifact,
                    RoomAction::Publish {
                        title: asked.title.trim().to_string(),
                        content: asked.content.clone(),
                    },
                ))
            }
            "change_org_artifact" if !asked.title.trim().is_empty() => {
                artifact_id(target).map(|id| {
                    let (was, now) = (asked.title.clone(), asked.content.clone());
                    (
                        Capability::ChangeOrgArtifact,
                        RoomAction::Change { id, was, now },
                    )
                })
            }
            _ => None,
        };
        match known {
            Some((needs, action)) if self.allows(needs) => Verdict::Do(action),
            _ if self.allows(Capability::AskOwner) => Verdict::Owner(OwnerRequest::of(asked)),
            _ => Verdict::Nothing,
        }
    }
}

impl OwnerRequest {
    fn of(asked: &Asked) -> Self {
        let mut detail = String::new();
        for part in [&asked.target, &asked.title, &asked.content] {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            if !detail.is_empty() {
                detail.push('\n');
            }
            detail.push_str(part);
        }
        Self {
            tool: shown(&asked.name, TOOL_CHARS).replace(['\n', '`'], " "),
            detail: shown(&detail, DETAIL_CHARS),
        }
    }
}

/// Text from a room as the owner is shown it: nothing hidden in it, and what is cut said to be.
fn shown(text: &str, longest: usize) -> String {
    let plain: Vec<String> = quoted(text.trim())
        .lines()
        .map(|line| line.trim_start_matches("> ").to_string())
        .collect();
    let plain = plain.join("\n");
    let length = plain.chars().count();
    if length <= longest {
        return plain;
    }
    let kept: String = plain.chars().take(longest).collect();
    format!("{kept}… (cut here, {length} characters)")
}

/// A file of the room's folder by its name in it: relative, and never upwards or through a
/// hidden file.
pub fn room_file_name(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let name = raw.strip_prefix("./").unwrap_or(raw);
    let plain = !name.is_empty()
        && name.len() <= 255
        && !name.contains('\\')
        && !name.chars().any(char::is_control)
        && name
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with(['.', '~']));
    plain.then(|| name.to_string())
}

/// An artifact's id, fit to stand in a path of the organization's server.
pub fn artifact_id(raw: &str) -> Option<String> {
    let id = raw.trim();
    let plain = !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'));
    plain.then(|| id.to_string())
}
