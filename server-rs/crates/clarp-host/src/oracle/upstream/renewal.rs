//! A personal Gemini rollback has no provider item ID to fence. Complete
//! the hold on the original connection and open a clean input stream before
//! forwarding any new microphone packet. The phone stays on its original call.

use super::*;
use serde_json::json;

impl Upstream {
    pub fn needs_fresh_input(&self) -> bool {
        matches!(&self.protocol, Protocol::Muse(s) if s.session.held())
            || matches!(&self.protocol, Protocol::Gemini(s)
            if s.personal() && s.microphone == Microphone::HeldWithInput)
    }

    pub async fn renew_input(
        &mut self,
        call: &str,
        fragments: &[Fragment],
        waiting: VecDeque<Message>,
    ) -> Result<(), ()> {
        if self.is_muse() {
            // A held Muse socket can still have uncommitted samples. A new
            // handshake fences them before the phone's microphone resumes.
            return self
                .reconnect_muse(fragments, true)
                .await?
                .then_some(())
                .ok_or(());
        }
        let Protocol::Gemini(second) = &mut self.protocol else {
            return Err(());
        };
        if !second.personal() || second.microphone != Microphone::HeldWithInput {
            return Err(());
        }
        // Only local events survive retirement. Never send a new tool
        // response or microphone packet back down the retiring connection.
        for packet in waiting {
            let value = match packet {
                Message::Text(text) => serde_json::from_str::<Value>(text.as_str()).ok(),
                Message::Binary(bytes) => serde_json::from_slice::<Value>(&bytes).ok(),
                frame @ Message::Close(_) => {
                    self.failures.extend(Failure::close(&frame));
                    break;
                }
                _ => None,
            };
            if let Some(value) = value.filter(Value::is_object) {
                if let Some(failure) = Failure::protocol(&value) {
                    self.failures.push(failure);
                    return Err(());
                }
                for effect in second.receive(value, second.now())? {
                    if let Effect::Event(event) = effect {
                        self.events.push_back(event);
                    }
                }
            }
        }
        discard_input_events(&mut self.events);
        if second.machine.is_duplex() {
            let setup = second.machine.rollback_context(call, fragments).ok_or(())?;
            return self.renew_duplex(setup).await;
        }
        let setup = second.machine.rollback_setup(call, fragments).ok_or(())?;
        // No further PCM can arrive from the old model. Flush only the
        // player's existing batch. Never synthesize a playback receipt.
        self.events
            .push_back(json!({"type":"oracle_v2.gemini_audio_complete"}));
        if !self.replace("handoff_rollback", Some(setup)).await? {
            return Err(());
        }
        let Protocol::Gemini(second) = &mut self.protocol else {
            return Err(());
        };
        second.microphone = Microphone::Held;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use tokio::net::TcpListener;

    async fn accept(
        listener: &TcpListener,
    ) -> tokio_tungstenite::WebSocketStream<tokio::net::TcpStream> {
        let (stream, _) = listener.accept().await.unwrap();
        tokio_tungstenite::accept_async(stream).await.unwrap()
    }

    #[tokio::test]
    async fn the_retired_socket_cannot_delegate_after_silent_input_on_rollback() {
        tokio::time::timeout(Duration::from_secs(10), rollback_exchange())
            .await
            .unwrap();
    }

    async fn rollback_exchange() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("ws://{}", listener.local_addr().unwrap());
        let (client, mut old) = tokio::join!(connect(&address), accept(&listener));
        let mut machine = Gemini::new("model".into(), "speaker".into(), 0.);
        machine.send(
            &json!({"type":"session.start","session":{"instructions":"Original"}}),
            0.,
        );
        machine
            .personal_message(
                json!({"setupComplete":{},"sessionResumptionUpdate":{
                    "newHandle":"old-private-handle","resumable":true
                }}),
                0.,
                false,
                String::new,
            )
            .unwrap();
        let mut voice = Upstream {
            socket: client.unwrap(),
            protocol: Protocol::Gemini(Box::new(Second {
                machine,
                destination: Destination::Personal(address),
                opened: Instant::now(),
                microphone: Microphone::HeldWithInput,
            })),
            events: VecDeque::new(),
            failures: Vec::new(),
            secrets: Vec::new(),
        };
        let stale = json!({"toolCall":{"functionCalls":[{"id":"discarded","name":"delegate_to_agent"}]},
            "serverContent":{"inputTranscription":{"text":"late user fragment"}}});
        let waiting = VecDeque::from([
            Message::text(json!({"usageMetadata":{"totalTokenCount":3}}).to_string()),
            Message::text(stale.to_string()),
            Message::text(
                json!({"serverContent":{"modelTurn":{"parts":[{"inlineData":{"data":"AAA="}}]}}})
                    .to_string(),
            ),
        ]);
        let history = [Fragment {
            role: "assistant".into(),
            text: "Earlier answer".into(),
            provider_session: Some("call".into()),
            end_ms: 0,
            revision: None,
            at: None,
            by_a_tool: false,
        }];
        let receive = async {
            let mut next = accept(&listener).await;
            let request = next.next().await.unwrap().unwrap();
            let setup: Value = serde_json::from_str(request.to_text().unwrap()).unwrap();
            assert!(setup["setup"]["sessionResumption"].get("handle").is_none());
            let words = setup["setup"]["systemInstruction"]["parts"][0]["text"]
                .as_str()
                .unwrap();
            assert!(words.contains("Original") && words.contains("Earlier answer"));
            assert!(!words.contains("late user fragment"));
            next.send(Message::text(r#"{"setupComplete":{}}"#))
                .await
                .unwrap();
            next
        };
        let (result, mut next) =
            tokio::join!(voice.renew_input("call", &history, waiting), receive);
        result.unwrap();
        assert!(!voice.needs_fresh_input());
        assert!(matches!(old.next().await, Some(Ok(Message::Close(_)))));
        let Protocol::Gemini(s) = &mut voice.protocol else {
            panic!()
        };
        assert!(s.machine.handle().is_none());
        assert!(
            s.send_personal(&json!({"type":"oracle_v2.resume_input"}), Duration::ZERO)
                .is_empty()
        );
        let silence = s.send_personal(
            &json!({"type":"session.input_audio.append","audio":"AAA="}),
            Duration::ZERO,
        );
        voice.apply(silence).await.unwrap();
        let input = next.next().await.unwrap().unwrap();
        assert!(input.to_text().unwrap().contains("AAA="));
        assert!(
            voice
                .events
                .iter()
                .any(|e| e["type"] == "session.usage.updated")
        );
        assert!(
            voice
                .events
                .iter()
                .any(|e| e["type"] == "session.output_audio.delta")
        );
        assert!(
            !voice
                .events
                .iter()
                .any(|e| e["type"] == "session.input_transcript.delta"
                    || e["type"] == "session.delegation.created")
        );
        assert!(!voice.request_current("discarded"));
    }
}
