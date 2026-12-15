//! Optional bounded Oracle context. Region, model, capability and pricing
//! decisions always remain with the proxy.
use super::protocol;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

const DELEGATE: &str = "delegate_to_agent";
const OUTSTANDING: usize = 16;
// Match the Host's per-connection ID budget. Eviction could let a later
// proposal put a cancelled ID back into the outstanding window.
const FUNCTION_IDS: usize = 16_384;

enum Cancellation {
    MayCross,
    Closed,
}

#[derive(Default)]
pub(super) struct Oracle {
    enabled: bool,
    pending: HashSet<String>,
    cancelled: HashMap<String, Cancellation>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    version: u8,
    instructions: String,
}

fn bounded(value: &Value, limit: usize) -> Result<&str, ()> {
    value.as_str().filter(|s| s.len() <= limit).ok_or(())
}

impl Oracle {
    pub fn configure(frame: &Value, mut base: Value) -> Result<(Self, Value), ()> {
        let mut session = Self::default();
        if !protocol::setup(frame) {
            return Err(());
        }
        let values = frame["setup"].as_object().ok_or(())?;
        // Legacy clients sometimes supply their own model or tools. As
        // before, discard those fields and build the generic setup here.
        if let Some(profile) = values.get("podOracle") {
            let request = Request::deserialize(profile).map_err(|_| ())?;
            if values.len() != 1 || request.version != 1 || request.instructions.len() > 32_768 {
                return Err(());
            }
            session.enabled = true;
            let setup = &mut base["setup"];
            setup["inputAudioTranscription"] = json!({});
            setup["outputAudioTranscription"] = json!({});
            if !request.instructions.is_empty() {
                setup["systemInstruction"] = json!({"parts":[{"text":request.instructions}]});
            }
            setup["tools"] = json!([{"functionDeclarations":[{
                "name":DELEGATE, "behavior":"NON_BLOCKING",
                "description":"Send the user's request to their Pod Host for routing to an agent.",
                "parameters":{"type":"OBJECT","required":["request"],"properties":{"request":{"type":"STRING"}}}
            }]}]);
        }
        Ok((session, base))
    }

    /// None consumes a crossed retirement locally, without a provider write.
    pub fn accept_host_frame(&mut self, frame: &Value) -> Result<Option<Value>, ()> {
        let Some(body) = frame.get("toolResponse") else {
            return protocol::input(frame).map(Some).ok_or(());
        };
        let replies = body["functionResponses"].as_array().ok_or(())?;
        if !self.enabled
            || frame.as_object().ok_or(())?.len() != 1
            || body.as_object().ok_or(())?.len() != 1
            || replies.len() != 1
        {
            return Err(());
        }
        let item = &replies[0];
        let id = bounded(&item["id"], 256)?;
        let outcome = &item["response"];
        let keys = if outcome["scheduling"] == "WHEN_IDLE" {
            2
        } else {
            1
        };
        let result = bounded(&outcome["result"], 65_536)?;
        if item.as_object().ok_or(())?.len() != 3
            || item["name"] != DELEGATE
            || outcome.as_object().ok_or(())?.len() != keys
        {
            return Err(());
        }
        if self.pending.remove(id) {
            return Ok(Some(frame.clone()));
        }
        // Inspection precedes the account check and the write to the Host.
        // Its empty interrupt response can already be on the way. Only the
        // exact retirement of a previously outstanding ID can cross once.
        if !result.is_empty() || outcome["scheduling"] != "WHEN_IDLE" {
            return Err(());
        }
        let state = self.cancelled.get_mut(id).ok_or(())?;
        match state {
            Cancellation::MayCross => {
                *state = Cancellation::Closed;
                Ok(None)
            }
            Cancellation::Closed => Err(()),
        }
    }

    fn proposals(&mut self, batch: &Value) -> Result<(), ()> {
        let calls = batch["functionCalls"].as_array().ok_or(())?;
        if calls.is_empty() || calls.len() > OUTSTANDING {
            return Err(());
        }
        let mut ids = HashSet::with_capacity(calls.len());
        for action in calls {
            let id = bounded(&action["id"], 256)?;
            let args = &action["args"];
            if action["name"] != DELEGATE
                || id.is_empty()
                || args.as_object().ok_or(())?.len() != 1
                || bounded(&args["request"], 32_768)?.trim().is_empty()
                || self.pending.contains(id)
                || !ids.insert(id)
            {
                return Err(());
            }
        }
        // Preserve the whole frame so the Host can spot mixed replays.
        // A cancelled ID can never have another answer or occupy a slot.
        ids.retain(|id| !self.cancelled.contains_key(*id));
        if self.pending.len() + ids.len() > OUTSTANDING {
            return Err(());
        }
        self.pending.extend(ids.into_iter().map(str::to_owned));
        Ok(())
    }

    pub fn inspect(&mut self, frame: &mut Value, ack: bool) -> Result<(), ()> {
        if frame.get("podOracleReady").is_some()
            || frame.get("tool_call").is_some()
            || frame.get("tool_call_cancellation").is_some()
        {
            return Err(());
        }
        let call = frame.get("toolCall");
        let cancellation = frame.get("toolCallCancellation");
        if call.is_some() || cancellation.is_some() {
            if !self.enabled || ack || (call.is_some() && cancellation.is_some()) {
                return Err(());
            }
            if let Some(batch) = call {
                self.proposals(batch)?;
            } else if let Some(batch) = cancellation {
                for id in batch["ids"].as_array().ok_or(())? {
                    let id = bounded(id, 256)?;
                    if self.cancelled.contains_key(id) {
                        continue;
                    }
                    if self.cancelled.len() >= FUNCTION_IDS {
                        return Err(());
                    }
                    let state = if self.pending.remove(id) {
                        Cancellation::MayCross
                    } else {
                        Cancellation::Closed
                    };
                    self.cancelled.insert(id.to_owned(), state);
                }
            }
        }
        if self.enabled && ack {
            frame["podOracleReady"] = json!(1);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> Oracle {
        let frame = json!({"setup":{"podOracle":{"version":1,"instructions":""}}});
        Oracle::configure(&frame, json!({"setup":{}})).unwrap().0
    }

    fn calls(ids: &[&str]) -> Value {
        let calls: Vec<_> = ids
            .iter()
            .map(|id| json!({"name":DELEGATE,"id":id,"args":{"request":"hello"}}))
            .collect();
        json!({"toolCall":{"functionCalls":calls}})
    }

    fn reply(id: &str, result: &str) -> Value {
        json!({"toolResponse":{"functionResponses":[{
            "name":DELEGATE, "id":id, "response":{"result":result,"scheduling":"WHEN_IDLE"}
        }]}})
    }

    #[test]
    fn interrupt_crossing_cancel_keeps_the_call_open() {
        let mut session = oracle();
        session.inspect(&mut calls(&["x"]), false).unwrap();
        // The relay has inspected X's cancellation but has yet to deliver
        // it. The Host interrupts and writes this closure in the meantime.
        let mut cancel = json!({"toolCallCancellation":{"ids":["x"]}});
        session.inspect(&mut cancel, false).unwrap();
        // The stream end and the independent playback instruction still
        // pass through. Neither consumes the crossed retirement.
        let end = json!({"realtimeInput":{"audioStreamEnd":true}});
        let stop = json!({"clientContent":{"turnComplete":false,"turns":[
            {"role":"user","parts":[{"text":"[Host, context] Stop speaking now and listen."}]}
        ]}});
        for input in [end, stop] {
            assert_eq!(session.accept_host_frame(&input), Ok(Some(input)));
        }
        let crossed = reply("x", "");
        assert_eq!(session.accept_host_frame(&crossed), Ok(None));
        session.inspect(&mut calls(&["fresh"]), false).unwrap();
        let fresh = reply("fresh", "accepted");
        assert_eq!(session.accept_host_frame(&fresh), Ok(Some(fresh)));
        // Neither duplicate cancellation nor reissue can grant a new reply.
        session.inspect(&mut cancel, false).unwrap();
        session.inspect(&mut calls(&["x"]), false).unwrap();
        assert!(session.accept_host_frame(&crossed).is_err());
        assert!(session.accept_host_frame(&reply("x", "work")).is_err());
    }

    #[test]
    fn only_an_exact_retirement_can_cross_an_outstanding_cancellation() {
        let mut session = oracle();
        session.inspect(&mut calls(&["done", "x"]), false).unwrap();
        let done = reply("done", "");
        assert_eq!(session.accept_host_frame(&done), Ok(Some(done)));
        let mut cancel = json!({"toolCallCancellation":{"ids":["x","x","unknown","done"]}});
        session.inspect(&mut cancel, false).unwrap();
        session
            .inspect(&mut calls(&["x", "unknown", "done"]), false)
            .unwrap();
        for id in ["unknown", "done", "another"] {
            assert!(session.accept_host_frame(&reply(id, "")).is_err());
        }
        let empty = reply("x", "");
        let mut wrong_name = empty.clone();
        wrong_name["toolResponse"]["functionResponses"][0]["name"] = json!("other");
        let mut extra = empty.clone();
        extra["realtimeInput"] = json!({"text":"extra"});
        let item = &empty["toolResponse"]["functionResponses"][0];
        let double = json!({"toolResponse":{"functionResponses":[item, item]}});
        for invalid in [
            wrong_name,
            extra,
            double,
            reply("x", " "),
            reply("x", "answer"),
        ] {
            assert!(session.accept_host_frame(&invalid).is_err());
        }
        for invalid in [
            json!({"result":""}),
            json!({"result":"","scheduling":"NOW"}),
            json!({"result":"","scheduling":"WHEN_IDLE","extra":true}),
        ] {
            let mut frame = empty.clone();
            frame["toolResponse"]["functionResponses"][0]["response"] = invalid;
            assert!(session.accept_host_frame(&frame).is_err());
        }
        assert_eq!(session.accept_host_frame(&empty), Ok(None));
        assert!(session.accept_host_frame(&empty).is_err());
    }

    #[test]
    fn cancelled_reissues_leave_all_sixteen_slots_available() {
        let mut session = oracle();
        let labels: Vec<_> = (0..16).map(|n| n.to_string()).collect();
        let ids: Vec<_> = labels.iter().map(String::as_str).collect();
        let mut batch = calls(&ids);
        session.inspect(&mut batch, false).unwrap();
        let mut cancel = json!({"toolCallCancellation":{"ids":ids}});
        session.inspect(&mut cancel, false).unwrap();
        session.inspect(&mut batch, false).unwrap();
        assert!(session.pending.is_empty());
        // An empty reply already in flight for the first proposal must
        // not become a provider write for the reissued ID.
        for id in &ids {
            assert_eq!(session.accept_host_frame(&reply(id, "")), Ok(None));
        }
        for n in 1..16 {
            session
                .inspect(&mut calls(&[&format!("new-{n}")]), false)
                .unwrap();
        }
        let mut mixed = calls(&["0", "new-16"]);
        let original = mixed.clone();
        session.inspect(&mut mixed, false).unwrap();
        assert_eq!(mixed, original);
        assert_eq!(session.pending.len(), 16);
        let fresh = reply("new-16", "ok");
        assert_eq!(session.accept_host_frame(&fresh), Ok(Some(fresh)));
        session
            .inspect(&mut calls(&["replacement"]), false)
            .unwrap();
        assert!(session.inspect(&mut calls(&["extra"]), false).is_err());
    }

    #[test]
    fn cancellation_history_never_evicts_an_id_to_make_room() {
        let mut session = oracle();
        let ids: Vec<_> = (0..FUNCTION_IDS).map(|n| n.to_string()).collect();
        let mut full = json!({"toolCallCancellation":{"ids":ids}});
        session.inspect(&mut full, false).unwrap();
        let mut repeat = json!({"toolCallCancellation":{"ids":["0"]}});
        session.inspect(&mut repeat, false).unwrap();
        session.inspect(&mut calls(&["0"]), false).unwrap();
        assert!(session.pending.is_empty());
        let mut extra = json!({"toolCallCancellation":{"ids":["extra"]}});
        assert!(session.inspect(&mut extra, false).is_err());
    }

    #[test]
    fn cancelled_and_unknown_tool_calls_cannot_be_answered() {
        let mut session = oracle();
        let mut call = calls(&["one"]);
        let reply = json!({"toolResponse":{"functionResponses":[
            {"name":DELEGATE,"id":"one","response":{"result":"yes"}}
        ]}});
        assert!(session.accept_host_frame(&reply).is_err());
        session.inspect(&mut call, false).unwrap();
        session
            .inspect(&mut json!({"toolCallCancellation":{"ids":["one"]}}), false)
            .unwrap();
        assert!(session.accept_host_frame(&reply).is_err());
        call["toolCall"]["functionCalls"][0]["name"] = json!("unexpected");
        assert!(session.inspect(&mut call, false).is_err());
        assert!(Oracle::default().inspect(&mut call, false).is_err());
    }
}
