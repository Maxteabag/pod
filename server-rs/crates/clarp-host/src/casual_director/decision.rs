//! What the front desk can choose, and the shapes it chooses in.

use serde::Deserialize;

/// What happens to a message of the user's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Act {
    /// It is answered, and the work is left alone.
    Reply,
    /// The worker is given it.
    HandOver,
    /// The running turn makes way for it.
    Stop,
}

impl Act {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Reply => "reply",
            Self::HandOver => "hand_over",
            Self::Stop => "stop",
        }
    }
}

/// When the worker reads what it is handed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum When {
    Now,
    AfterTheTurn,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Decision {
    pub(super) act: Act,
    /// Only of a hand-over.
    pub(super) when: When,
    /// The waiting requests the user no longer wants, by their ids.
    pub(super) take_back: Vec<String>,
    /// `None`: the worker is handed the message, and its answer is the only one.
    pub(super) say: Option<String>,
    /// What the model took the message to mean, for whoever reads the trace.
    pub(super) means: String,
}

impl Decision {
    /// The name and mode it is traced under, which readers of the trace know.
    pub(super) fn traced(&self) -> (&'static str, Option<&'static str>) {
        match (self.act, self.when) {
            (Act::Reply, _) => ("reply_now", None),
            (Act::HandOver, When::Now) => ("steer_or_pivot", Some("steer")),
            (Act::HandOver, When::AfterTheTurn) => ("steer_or_pivot", Some("wait_then_switch")),
            (Act::Stop, _) => ("steer_or_pivot", Some("hard_cancel_and_restart")),
        }
    }
}

/// What the front desk says of itself about the running work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Update {
    /// `None`: it has nothing to tell.
    pub(super) say: Option<String>,
    pub(super) look_again_in_secs: Option<u64>,
    /// What it took to be news, for whoever reads the trace.
    pub(super) news: String,
}

pub(super) const MESSAGE_SCHEMA: &str = r#"{"type":"object","required":["means","do","when","take_back","say"],"properties":{"means":{"type":"string","description":"What the user wants now, by each message of theirs you were given. Then what the running turn goes on to do if it is left alone, and whether the user still wants exactly that."},"do":{"type":"string","enum":["reply","hand_over","stop"]},"when":{"type":["string","null"],"enum":["now","after_the_turn",null],"description":"Only with hand_over."},"take_back":{"type":"array","items":{"type":"string"}},"say":{"type":["string","null"],"description":"null only with hand_over: your main session's answer is then the only one."}},"additionalProperties":false}"#;

pub(super) const PROGRESS_SCHEMA: &str = r#"{"type":"object","required":["news","do","say","look_again_in_secs"],"properties":{"news":{"type":"string","description":"What has come true in this turn that the user cares about and has not been told in the chat. Nothing, if there is nothing."},"do":{"type":"string","enum":["tell","silent"]},"say":{"type":["string","null"],"description":"Only with tell."},"look_again_in_secs":{"type":"integer"}},"additionalProperties":false}"#;

pub(super) const OUTCOME_SCHEMA: &str = r#"{"type":"object","required":["say"],"properties":{"say":{"type":"string"}},"additionalProperties":false}"#;

#[derive(Deserialize)]
struct Chosen {
    #[serde(default)]
    means: Option<String>,
    #[serde(rename = "do")]
    act: Act,
    #[serde(default)]
    when: Option<When>,
    #[serde(default)]
    take_back: Option<Vec<String>>,
    #[serde(default)]
    say: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Tells {
    Tell,
    Silent,
}

#[derive(Deserialize)]
struct Told {
    #[serde(default)]
    news: Option<String>,
    #[serde(rename = "do")]
    tells: Tells,
    #[serde(default)]
    say: Option<String>,
    #[serde(default)]
    look_again_in_secs: Option<u64>,
}

#[derive(Deserialize)]
struct Words {
    say: String,
}

fn words(say: Option<String>) -> Option<String> {
    say.map(|say| say.trim().to_owned())
        .filter(|say| !say.is_empty())
}

/// `Err`: why it is no decision, in words the model can act on.
pub(super) fn decision(raw: &str) -> Result<Decision, String> {
    let chosen: Chosen = read(raw)?;
    let say = words(chosen.say);
    if say.is_none() && chosen.act != Act::HandOver {
        return Err("`say` was empty: the user has to hear something.".to_owned());
    }
    let when = match (chosen.act, chosen.when) {
        (Act::HandOver, None) => {
            return Err("`hand_over` needs a `when`: \"now\" or \"after_the_turn\".".to_owned());
        }
        (_, when) => when.unwrap_or(When::AfterTheTurn),
    };
    Ok(Decision {
        act: chosen.act,
        when,
        take_back: chosen.take_back.unwrap_or_default(),
        say,
        means: chosen.means.unwrap_or_default(),
    })
}

pub(super) fn update(raw: &str) -> Result<Update, String> {
    let told: Told = read(raw)?;
    let say = match told.tells {
        Tells::Silent => None,
        Tells::Tell => Some(words(told.say).ok_or("`tell` came without words in `say`.")?),
    };
    Ok(Update {
        say,
        look_again_in_secs: told.look_again_in_secs,
        news: words(told.news).unwrap_or_default(),
    })
}

pub(super) fn outcome_words(raw: &str) -> Result<String, String> {
    let said: Words = read(raw)?;
    words(Some(said.say)).ok_or_else(|| "`say` was empty.".to_owned())
}

fn read<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T, String> {
    // The object may stand in a code block or behind a sentence.
    let object = match (raw.find('{'), raw.rfind('}')) {
        (Some(start), Some(end)) if start <= end => &raw[start..=end],
        _ => raw,
    };
    serde_json::from_str(object)
        .map_err(|error| format!("The answer was not the JSON object that was asked for: {error}."))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_decision_is_read_from_what_a_model_writes_around_it() {
        let plain = decision(
            r#"{"means":"Thanks.","do":"reply","when":null,"take_back":[],"say":" Any time! "}"#,
        );
        assert_eq!(plain.unwrap().say.as_deref(), Some("Any time!"));
        let fenced = decision(
            "Here:\n```json\n{\"do\":\"hand_over\",\"when\":\"after_the_turn\",\"take_back\":[\"u-1\"],\"say\":\"Next.\"}\n```",
        )
        .unwrap();
        assert_eq!(
            fenced.traced(),
            ("steer_or_pivot", Some("wait_then_switch"))
        );
        assert_eq!(fenced.take_back, ["u-1"]);
        let silent = r#"{"do":"hand_over","when":"now","take_back":[],"say":null}"#;
        assert_eq!(decision(silent).unwrap().say, None);
        let stop = decision(r#"{"do":"stop","say":"Stopped."}"#).unwrap();
        assert_eq!(stop.traced().1, Some("hard_cancel_and_restart"));
    }

    #[test]
    fn what_is_no_decision_says_why() {
        for (raw, why) in [
            ("I would stop it.", "not the JSON object"),
            (r#"{"do":"reply","say":"  "}"#, "`say` was empty"),
            (r#"{"do":"stop","say":null}"#, "`say` was empty"),
            (r#"{"do":"hand_over","say":"Next."}"#, "needs a `when`"),
            (r#"{"do":"hold_silent","say":"-"}"#, "not the JSON object"),
        ] {
            let said = decision(raw).unwrap_err();
            assert!(said.contains(why), "{raw}: {said}");
        }
        assert!(update(r#"{"do":"tell","say":null}"#).is_err());
    }

    #[test]
    fn an_update_may_be_silence_and_says_when_to_ask_again() {
        let silent = update(r#"{"do":"silent","say":null,"look_again_in_secs":300}"#).unwrap();
        assert_eq!((silent.say, silent.look_again_in_secs), (None, Some(300)));
        let told = update(r#"{"do":"tell","say":"It is live.","look_again_in_secs":60}"#).unwrap();
        assert_eq!(told.say.as_deref(), Some("It is live."));
        assert_eq!(
            outcome_words(r#"{"say":"It was done already."}"#).unwrap(),
            "It was done already."
        );
    }

    #[test]
    fn every_schema_requires_all_it_names_as_strict_output_wants() {
        for schema in [MESSAGE_SCHEMA, PROGRESS_SCHEMA, OUTCOME_SCHEMA] {
            let schema: serde_json::Value = serde_json::from_str(schema).unwrap();
            let named: Vec<_> = schema["properties"].as_object().unwrap().keys().collect();
            let required = schema["required"].as_array().unwrap();
            assert_eq!(named.len(), required.len());
            assert!(
                named
                    .iter()
                    .all(|name| required.contains(&serde_json::json!(name)))
            );
        }
    }
}
