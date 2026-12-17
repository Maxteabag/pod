use super::*;

pub(super) const ADDRESS: &str = "wss://generativelanguage.googleapis.com/v1beta/interactions/live";

impl Upstream {
    pub(in crate::oracle) fn duplex(&self) -> bool {
        matches!(&self.protocol, Protocol::Gemini(s) if s.machine.is_duplex())
    }

    pub(in crate::oracle) fn keepalive_at(&self) -> Option<tokio::time::Instant> {
        let Protocol::Gemini(s) = &self.protocol else {
            return None;
        };
        Some((s.opened + s.machine.keepalive_at()?).into())
    }

    pub(in crate::oracle) async fn keepalive(&mut self) -> Result<(), ()> {
        if let Protocol::Gemini(s) = &mut self.protocol
            && let Some(frame) = s.machine.keepalive(s.now())
        {
            self.apply(vec![frame]).await?;
        }
        Ok(())
    }

    pub(in crate::oracle) fn duplex_close_at(&self) -> Option<tokio::time::Instant> {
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
        let mut socket = connect(address).await.ok_or(())?;
        handshake(&mut socket, attach, "interaction.connected").await?;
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
        if let Ok(Ok(ack)) = tokio::time::timeout(
            Duration::from_secs(2),
            handshake(&mut self.socket, complete, "interaction.completed"),
        )
        .await
        {
            let now = s.now();
            s.machine
                .personal_message(ack, now, false, || ids::hex(16))
                .map_err(|_| ())?;
        }
        let _ = tokio::time::timeout(Duration::from_secs(1), self.socket.close(None)).await;
        let mut socket = connect(address).await.ok_or(())?;
        let create = s.machine.reset_duplex(&setup).ok_or(())?;
        let ack = handshake(&mut socket, create, "interaction.created").await?;
        let now = s.now();
        // The phone already has the capability flags from its original setup.
        // Only the upstream interaction and its input authority are replaced.
        s.machine
            .personal_message(ack, now, false, || ids::hex(16))
            .map_err(|_| ())?;
        s.microphone = Microphone::Held;
        self.socket = socket;
        self.events.push_back(s.machine.resumed("handoff_rollback"));
        Ok(())
    }

    pub(in crate::oracle) async fn await_duplex_completion(&mut self, app: &App) {
        while let Some(Ok(frame)) = self.socket.next().await {
            if frame.is_close() {
                break;
            }
            if let Some(value) = event(&frame)
                && (self.receive(app, value).await.is_err()
                    || self.machine().is_some_and(|machine| machine.closed))
            {
                break;
            }
        }
    }
}

async fn handshake(socket: &mut Voice, request: Value, expected: &str) -> Result<Value, ()> {
    let exchange = async {
        socket
            .send(Message::text(request.to_string()))
            .await
            .map_err(|_| ())?;
        while let Some(Ok(frame)) = socket.next().await {
            if frame.is_close() {
                break;
            }
            if let Some(event) = event(&frame) {
                let kind = event["event_type"].as_str();
                if kind == Some(expected) {
                    return Ok(event);
                }
                if kind == Some("error") {
                    return Err(());
                }
            }
        }
        Err(())
    };
    tokio::time::timeout(Duration::from_secs(gemini::SETUP_SECONDS), exchange)
        .await
        .map_err(|_| ())?
}

fn event(frame: &Message) -> Option<Value> {
    match frame {
        Message::Text(raw) => serde_json::from_str(raw.as_str()).ok(),
        Message::Binary(raw) => serde_json::from_slice(raw).ok(),
        _ => None,
    }
}
