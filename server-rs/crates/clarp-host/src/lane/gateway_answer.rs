//! What a model's provider answers in one round of a gateway turn: a stream of chunks, or one
//! JSON text. An answer that failed under way is a failure and never an empty reply, and one
//! that was cut short says so.

use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;

use clarp_org::scrub_egress;
use serde_json::{Value, json};

use super::gateway_wait::Lines;

#[derive(Debug, Default)]
pub(super) struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Default)]
pub(super) struct Round {
    pub content: String,
    pub tool_calls: Vec<ToolCall>,
    pub tokens_in: u64,
    pub tokens_out: u64,
    /// Why the provider says the answer ended, where it says so.
    finish: Option<String>,
}

impl Round {
    /// What the user is told of an answer that ended before the model was done.
    pub fn cut_short(&self) -> Option<&'static str> {
        match self.finish.as_deref() {
            Some("length") => {
                Some("The model reached its length limit, so this answer is not complete.")
            }
            Some("content_filter") => {
                Some("The provider's content filter cut this answer short, so it is not complete.")
            }
            _ => None,
        }
    }

    fn count(&mut self, said: &Value) {
        let usage = &said["usage"];
        if let Some(tokens) = usage["prompt_tokens"].as_u64() {
            self.tokens_in = tokens;
        }
        if let Some(tokens) = usage["completion_tokens"].as_u64() {
            self.tokens_out = tokens;
        }
    }

    fn finished(&mut self, choice: &Value) {
        if let Some(why) = choice["finish_reason"]
            .as_str()
            .filter(|why| !why.is_empty())
        {
            self.finish = Some(why.to_string());
        }
    }
}

/// The failure a provider tells of in an answer that began well.
fn failure(said: &Value) -> Result<(), String> {
    let error = &said["error"];
    if error.is_null() {
        return Ok(());
    }
    let why = error["message"]
        .as_str()
        .or_else(|| error.as_str())
        .map_or_else(|| error.to_string(), str::to_owned);
    Err(format!(
        "gateway upstream error: {}",
        scrub_egress(&why).scrubbed
    ))
}

/// The id of a call its provider gave none: no other call of the turn has it. `before` is how
/// many messages the round answers, which grows with every round.
fn own_id(before: usize, idx: usize) -> String {
    format!("call_{before}_{idx}")
}

/// Reads an answer that comes in chunks, and tells its text as it comes.
pub(super) fn streamed(
    lines: &Lines,
    before: usize,
    cancel: &AtomicBool,
    emit: &mut impl FnMut(&Value),
) -> Result<Round, String> {
    let mut round = Round::default();
    let mut pending: BTreeMap<usize, ToolCall> = BTreeMap::new();
    let mut done = false;
    while let Some(line) = lines.next(cancel)? {
        let Some(data) = line.strip_prefix("data:").map(str::trim) else {
            continue;
        };
        if data == "[DONE]" {
            done = true;
            break;
        }
        let Ok(chunk) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        failure(&chunk)?;
        round.count(&chunk);
        let choice = &chunk["choices"][0];
        round.finished(choice);
        let delta = &choice["delta"];
        if let Some(text) = delta["content"].as_str().filter(|text| !text.is_empty()) {
            if round.content.is_empty() {
                emit(&json!({"type": "activity", "activity": "responding"}));
            }
            round.content.push_str(text);
            emit(&json!({"type": "delta", "text": text}));
        }
        for (at, part) in delta["tool_calls"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let idx = part["index"].as_u64().map_or(at, |idx| idx as usize);
            let call = pending.entry(idx).or_default();
            if let Some(id) = part["id"].as_str().filter(|id| !id.is_empty()) {
                call.id = id.to_string();
            }
            let function = &part["function"];
            call.name
                .push_str(function["name"].as_str().unwrap_or_default());
            let arguments = function["arguments"].as_str();
            call.arguments.push_str(arguments.unwrap_or_default());
        }
    }
    if !done && round.finish.is_none() {
        return Err("gateway stream ended before the answer was done".to_string());
    }
    for (idx, mut call) in pending {
        if call.id.is_empty() {
            call.id = own_id(before, idx);
        }
        if !call.name.is_empty() {
            round.tool_calls.push(call);
        }
    }
    Ok(round)
}

/// Reads an answer that came as one text.
pub(super) fn whole(
    said: &Value,
    before: usize,
    emit: &mut impl FnMut(&Value),
) -> Result<Round, String> {
    failure(said)?;
    let choice = &said["choices"][0];
    let message = &choice["message"];
    if !message.is_object() {
        return Err("gateway answer holds no message".to_string());
    }
    let mut round = Round::default();
    round.count(said);
    round.finished(choice);
    if let Some(text) = message["content"].as_str().filter(|text| !text.is_empty()) {
        emit(&json!({"type": "activity", "activity": "responding"}));
        round.content.push_str(text);
        emit(&json!({"type": "delta", "text": text}));
    }
    let calls = message["tool_calls"].as_array().into_iter().flatten();
    for (idx, call) in calls.enumerate() {
        let function = &call["function"];
        let Some(name) = function["name"].as_str().filter(|name| !name.is_empty()) else {
            continue;
        };
        let id = call["id"].as_str().filter(|id| !id.is_empty());
        round.tool_calls.push(ToolCall {
            id: id.map_or_else(|| own_id(before, idx), str::to_owned),
            name: name.to_string(),
            arguments: function["arguments"].as_str().unwrap_or("{}").to_string(),
        });
    }
    Ok(round)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn read(stream: &'static str) -> Result<Round, String> {
        let lines = Lines::of(std::io::Cursor::new(stream)).unwrap();
        streamed(&lines, 2, &AtomicBool::new(false), &mut |_| {})
    }

    #[test]
    fn a_provider_that_fails_under_way_fails_the_turn() {
        let failed = "data: {\"choices\":[{\"delta\":{\"content\":\"Half\"}}]}\n\n\
             data: {\"error\":{\"message\":\"the model is overloaded\",\"code\":503}}\n\n\
             data: [DONE]\n\n";
        let why = read(failed).unwrap_err();
        assert_eq!(why, "gateway upstream error: the model is overloaded");
        let broken = "data: {\"choices\":[{\"delta\":{\"content\":\"Half\"}}]}\n\n";
        assert!(read(broken).unwrap_err().contains("before the answer"));

        let mut told = |_: &Value| {};
        let failed = json!({"error": "no such model"});
        let why = whole(&failed, 2, &mut told).unwrap_err();
        assert_eq!(why, "gateway upstream error: no such model");
        assert!(whole(&json!({"choices": []}), 2, &mut told).is_err());
        // Where no error happened, some say so.
        let fine = json!({"error": null, "choices": [{"message": {"content": "ok"}}]});
        assert_eq!(whole(&fine, 2, &mut told).unwrap().content, "ok");
    }

    #[test]
    fn an_answer_that_was_cut_short_says_so() {
        let ended = |why: &str| {
            let said = json!({"choices": [{"message": {"content": "A"}, "finish_reason": why}]});
            whole(&said, 2, &mut |_| {}).unwrap().cut_short().is_some()
        };
        assert!(ended("length") && ended("content_filter"));
        assert!(!ended("stop") && !ended("tool_calls"));
        let streamed = "data: {\"choices\":[{\"delta\":{\"content\":\"A\"}}]}\n\n\
             data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\n";
        assert!(read(streamed).unwrap().cut_short().is_some());
    }

    #[test]
    fn calls_without_an_id_get_one_that_no_other_round_gives() {
        let call = json!({"function": {"name": "find", "arguments": "{}"}});
        let said = json!({"choices": [{"message": {"tool_calls": [call.clone(), call]}}]});
        let ids = |before| -> Vec<String> {
            let round = whole(&said, before, &mut |_| {}).unwrap();
            round.tool_calls.into_iter().map(|call| call.id).collect()
        };
        assert_eq!(ids(2), ["call_2_0", "call_2_1"]);
        assert_eq!(ids(5), ["call_5_0", "call_5_1"]);
    }
}
