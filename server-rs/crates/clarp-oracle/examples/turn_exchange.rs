//! Offline transcript of one Realtime session. Each input line is a direction
//! and an event. Each output line is the synchronous result from the production
//! adapter. No credentials, network, agent actions or persistence.
use clarp_oracle::{ElevenEffect, realtime::Session};
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};
use std::time::Instant;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut output = io::stdout().lock();
    let mut clock = Instant::now();
    let mut session = Session::new(false, None);
    for line in io::stdin().lock().lines() {
        let (direction, event): (String, Value) = serde_json::from_str(&line?)?;
        let effects = match direction.as_str() {
            "begin" if event["type"] == "session.start" => {
                clock = Instant::now();
                session = Session::new(false, None);
                session.send(&event)
            }
            "phone" => session.send(&event),
            "provider" => session.receive(&event, clock.elapsed().as_millis().try_into()?),
            _ => return Err("invalid direction or session start".into()),
        };
        let events: Vec<_> = effects
            .into_iter()
            .map(|action| match action {
                ElevenEffect::Send(event) => ("send", event),
                ElevenEffect::Audio(event) => ("microphone", event),
                ElevenEffect::Event(event) => ("phone", event),
            })
            .collect();
        serde_json::to_writer(
            &mut output,
            &json!({"ready":session.ready(),"item":session.input_item(),"effects":events}),
        )?;
        writeln!(output)?;
        output.flush()?;
    }
    Ok(())
}
