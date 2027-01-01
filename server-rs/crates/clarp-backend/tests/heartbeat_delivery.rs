//! Pass synthetic records through each adapter. The first event containing
//! ordinary words must come from that very record, without waiting for a timer,
//! another item, a completed message, or a read of the snapshot.
#![allow(clippy::unwrap_used)]

use clarp_backend::{Signal, by_id};
use clarp_kernel::live::Hub;
use clarp_spool::{Entry, Record};
use serde_json::{Value, json};

fn start(lane: &str) -> Vec<Value> {
    match lane {
        "claude" => vec![
            json!({"type":"stream_event","event":{"type":"message_start","message":{"id":"msg_a","role":"assistant","content":[]}}}),
            json!({"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}),
        ],
        "opencode" => vec![
            json!({"type":"message.part.updated","properties":{"part":{"type":"step-start","id":"step","messageID":"msg_a"}}}),
        ],
        "agy-acp" => vec![json!({"clarp":"bound","session":"conv-a","resumed":false})],
        "codex" => vec![json!({"type":"turn.started"})],
        _ => vec![],
    }
}

fn piece(lane: &str, delta: &str, text: &str) -> Value {
    match lane {
        "codex" => {
            json!({"type":"item.updated","item":{"type":"agent_message","id":"m","text":text}})
        }
        "claude" => {
            json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":delta}}})
        }
        "agy-acp" => {
            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"conv-a","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":delta}}}})
        }
        "grok" => json!({"type":"text","data":delta}),
        "muse" => json!({"payload_type":"run.output.delta","payload":{"text":delta}}),
        "opencode" => {
            json!({"type":"message.part.updated","properties":{"part":{"type":"text","messageID":"msg_a","id":"part","text":text}}})
        }
        _ => unreachable!(),
    }
}

#[test]
fn every_lane_delivers_the_first_distinguishing_piece_immediately() {
    for lane in ["codex", "claude", "agy-acp", "grok", "opencode", "muse"] {
        for (origin, first, next) in [
            ("user", "Hello", ""),
            ("user", "H", "i"),
            ("heartbeat", "HEART", "BEAT_OK"),
        ] {
            let mut interpreter = by_id(lane).unwrap().interpreter(1, "chat");
            let mut hub = Hub::new("epoch", "agent", "session").growing();
            hub.begin_turn_from("session", "conv", "turn", None, ("user", origin), 1);
            let mut feed = |line: Value| {
                let mut signals = Vec::new();
                interpreter.on_record(
                    &Record {
                        t: 2,
                        entry: Entry::Out(line.to_string()),
                    },
                    &mut signals,
                );
                let mut events = vec![];
                for signal in signals {
                    if let Signal::Glimpse(item) = signal {
                        events.extend(hub.show(&item, Some("turn"), 2));
                    }
                }
                events
            };
            for event in start(lane) {
                assert!(feed(event).is_empty(), "{lane}");
            }
            let mut events = feed(piece(lane, first, first));
            let whole = format!("{first}{next}");
            if !next.is_empty() {
                assert!(events.is_empty(), "{lane} {events:?}");
                events = feed(piece(lane, next, &whole));
            }
            if origin == "heartbeat" {
                assert!(events.is_empty(), "{lane} {events:?}");
            } else {
                assert_eq!(
                    events
                        .first()
                        .unwrap_or_else(|| panic!("no text from {lane} for {whole}"))["ops"][0]["item"]
                        ["text"],
                    whole,
                    "{lane}"
                );
            }
        }
    }
}
