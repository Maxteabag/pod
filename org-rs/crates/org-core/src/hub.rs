use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use tokio::sync::broadcast;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomSseEvent {
    pub event_type: String,
    pub id: String,
    pub data: Value,
}

#[derive(Default)]
pub struct RoomEventHub {
    channels: Mutex<HashMap<String, broadcast::Sender<RoomSseEvent>>>,
}

impl RoomEventHub {
    pub fn new() -> Self {
        Self::default()
    }

    fn channels(&self) -> MutexGuard<'_, HashMap<String, broadcast::Sender<RoomSseEvent>>> {
        self.channels
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn subscribe(&self, room_id: &str) -> broadcast::Receiver<RoomSseEvent> {
        self.channels()
            .entry(room_id.to_string())
            .or_insert_with(|| broadcast::channel(256).0)
            .subscribe()
    }

    /// Reaches whoever listens now. A room that nobody ever listened to takes no memory.
    pub fn publish(&self, room_id: &str, event: RoomSseEvent) {
        if let Some(room) = self.channels().get(room_id) {
            let _ = room.send(event);
        }
    }
}
