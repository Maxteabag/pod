use super::*;

pub(super) const ADDRESS: &str = "wss://generativelanguage.googleapis.com/v1beta/interactions/live";

impl Upstream {
    pub(in crate::oracle) fn duplex(&self) -> bool {
        matches!(&self.protocol, Protocol::Gemini(s) if s.machine.is_duplex())
    }

    pub(in crate::oracle) fn keepalive_at(&self) -> Option<tokio::time::Instant> {
        if let Protocol::Muse(s) = &self.protocol {
            return s.silence_at();
        }
        let Protocol::Gemini(s) = &self.protocol else {
            return None;
        };
        Some((s.opened + s.machine.keepalive_at()?).into())
    }

    pub(in crate::oracle) async fn keepalive(&mut self) -> Result<(), ()> {
        if let Protocol::Muse(s) = &mut self.protocol {
            let effects = s.silence();
            return self.apply(effects).await;
        }
        if let Protocol::Gemini(s) = &mut self.protocol
            && let Some(frame) = s.machine.keepalive(s.now())
        {
            self.apply(vec![frame]).await?;
        }
        Ok(())
    }

    pub(in crate::oracle) fn close_at(&self) -> Option<tokio::time::Instant> {
        if let Protocol::GptLive(Some(attached)) = &self.protocol {
            return attached.close_at;
        }
        let Protocol::Gemini(s) = &self.protocol else {
            return None;
        };
        Some((s.opened + s.machine.duplex_close_at()?).into())
    }

    pub(super) async fn reconnect_duplex(&mut self, reason: &str) -> Result<bool, ()> {
        let Protocol::Gemini(s) = &mut self.protocol else {
            return Ok(false);
        };
        let Destination::Personal(address) = &s.destination else {
            return Ok(false);
        };
        let Some(attach) = s.machine.duplex_reconnect() else {
            return Ok(false);
        };
        let _ = tokio::time::timeout(Duration::from_secs(1), self.socket.close(None)).await;
        let mut socket = connect(address)
            .await
            .map_err(|error| self.failures.push(error))?;
        handshake(&mut socket, attach, "interaction.connected")
            .await
            .map_err(|error| self.failures.push(error))?;
        self.socket = socket;
        s.machine.duplex_connected(s.now());
        self.events.push_back(s.machine.resumed(reason));
        Ok(true)
    }

    pub(super) async fn renew_duplex(&mut self, setup: Value) -> Result<(), ()> {
        let Protocol::Gemini(s) = &mut self.protocol else {
            return Err(());
        };
        let Destination::Personal(address) = &s.destination else {
            return Err(());
        };
        let now = s.now();
        let Some(Effect::Send(complete)) = s
            .machine
            .send(&serde_json::json!({"type":"session.close"}), now)
            .pop()
        else {
            return Err(());
        };
        let completed = tokio::time::timeout(
            Duration::from_secs(2),
            handshake(&mut self.socket, complete, "interaction.completed"),
        )
        .await;
        match completed {
            Ok(Ok(ack)) => {
                let now = s.now();
                s.machine
                    .personal_message(ack, now, false, || ids::hex(16))
                    .map_err(|why| self.failures.push(Failure::new(why)))?;
            }
            Ok(Err(error)) => self.failures.push(error),
            Err(_) => self
                .failures
                .push(Failure::new("Live Interactions completion timed out")),
        }
        let _ = tokio::time::timeout(Duration::from_secs(1), self.socket.close(None)).await;
        let mut socket = connect(address)
            .await
            .map_err(|error| self.failures.push(error))?;
        let create = s.machine.reset_duplex(&setup).ok_or(())?;
        let ack = handshake(&mut socket, create, "interaction.created")
            .await
            .map_err(|error| self.failures.push(error))?;
        let now = s.now();
        // The phone already has the capability flags from its original setup.
        // Only the upstream interaction and its input authority are replaced.
        s.machine
            .personal_message(ack, now, false, || ids::hex(16))
            .map_err(|why| self.failures.push(Failure::new(why)))?;
        s.microphone = Microphone::Held;
        self.socket = socket;
        self.events.push_back(s.machine.resumed("handoff_rollback"));
        Ok(())
    }

    pub(in crate::oracle) async fn await_duplex_completion(&mut self, app: &App) {
        loop {
            match self.socket.next().await {
                Some(Ok(frame)) if !frame.is_close() => {
                    if let Some(value) = event(&frame)
                        && (self.receive(app, value).await.is_err()
                            || self.machine().is_some_and(|machine| machine.closed))
                    {
                        break;
                    }
                }
                terminal => {
                    self.provider_departed(terminal);
                    break;
                }
            }
        }
    }
}

async fn handshake(socket: &mut Voice, request: Value, expected: &str) -> Result<Value, Failure> {
    exchange(socket, request, |event| Ok(event["event_type"] == expected)).await
}

pub(super) async fn exchange(
    socket: &mut Voice,
    request: Value,
    mut accepted: impl FnMut(&Value) -> Result<bool, &'static str>,
) -> Result<Value, Failure> {
    let exchange = async {
        socket
            .send(Message::text(request.to_string()))
            .await
            .map_err(|_| Failure::new("Could not send the provider handshake"))?;
        while let Some(frame) = socket.next().await {
            let frame =
                frame.map_err(|_| Failure::new("WebSocket failed during provider handshake"))?;
            if frame.is_close() {
                return Err(Failure::close(&frame).unwrap_or_else(|| {
                    Failure::new("The provider closed before acknowledging setup")
                }));
            }
            if let Some(event) = event(&frame) {
                if let Some(failure) = Failure::protocol(&event) {
                    return Err(failure);
                }
                if accepted(&event).map_err(Failure::new)? {
                    return Ok(event);
                }
            }
        }
        Err(Failure::new(
            "The provider disconnected before acknowledging setup",
        ))
    };
    tokio::time::timeout(Duration::from_secs(gemini::SETUP_SECONDS), exchange)
        .await
        .map_err(|_| Failure::new("Provider handshake timed out"))?
}

pub(in crate::oracle) fn event(frame: &Message) -> Option<Value> {
    match frame {
        Message::Text(raw) => serde_json::from_str(raw.as_str()).ok(),
        Message::Binary(raw) => serde_json::from_slice(raw).ok(),
        _ => None,
    }
}
