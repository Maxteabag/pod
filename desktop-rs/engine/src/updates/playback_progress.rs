//! Where the user is in the Hosts' audio artifacts. A row carries the place it had when it
//! was read; an event names a newer one, held beside the rows rather than read again.

use clarp_core::json::Object;
use clarp_core::playback_progress::{CHANGED, FEATURE, Kept};
use url::Url;

use crate::{Change, Engine};

/// Places are small, and a chat's audio is played one at a time.
const MOST: usize = 256;

#[derive(Default)]
pub(crate) struct Places {
    offered: bool,
    history_offered: bool,
    heard: std::collections::HashMap<String, Kept>,
}

impl Engine {
    pub(crate) fn note_playback_progress_offer(&mut self, info: &Object) {
        self.playback_places.offered = clarp_core::host_mode::has_server_info_feature(info, FEATURE);
        self.playback_places.history_offered =
            clarp_core::host_mode::has_server_info_feature(info, clarp_core::listening::FEATURE);
    }

    pub(crate) fn forget_playback_places(&mut self) {
        self.playback_places.heard.clear();
    }

    /// Takes the event that a place changed. Whether the event was one.
    pub(crate) fn playback_place_changed(&mut self, event: &Object) -> bool {
        if event.get("type").and_then(|kind| kind.as_str()) != Some(CHANGED) {
            return false;
        }
        if let Some((id, kept)) = Kept::from_event(event) {
            let heard = &mut self.playback_places.heard;
            if heard.len() >= MOST && !heard.contains_key(id) {
                heard.clear();
            }
            heard.insert(id.to_owned(), kept);
            self.changes.push(Change::PlaybackProgress);
        }
        true
    }

    /// The place the artifact's Host has for the user, if it has one.
    pub fn playback_place(&self, id: &str) -> Option<Kept> {
        let (row, owner) = self.artifact_with_owner(id)?;
        let listed = Kept::from_json(&row["playback_progress"]);
        let heard = owner.playback_places.heard.get(id).copied();
        listed.into_iter().chain(heard).max_by_key(|kept| kept.updated_at_ms)
    }

    /// Where to report the user's place in this artifact: its own Host, where that keeps
    /// places. A Host that does not is never asked.
    pub fn playback_place_endpoint(&self, id: &str) -> Option<(Url, String)> {
        let (row, owner) = self.artifact_with_owner(id)?;
        (matches!(row["type"].as_str(), Some("audio" | "podcast"))
            && owner.server_info_loaded && owner.playback_places.offered)
            .then(|| owner.endpoint())?
    }

    /// Whether that Host keeps what was listened to as well.
    pub fn keeps_playback_history(&self, id: &str) -> bool {
        self.artifact_with_owner(id).is_some_and(|(_, owner)| owner.playback_places.history_offered)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn engine() -> Engine {
        let mut e = Engine::new(
            crate::Config {
                base_url: "http://host.invalid".into(),
                token: "token".into(),
                settings: clarp_core::settings::Settings::in_memory(),
                workspace_store: None,
                keyring: false,
                transcript_cache: None,
                form_events: None,
            },
            || {},
        )
        .unwrap();
        e.artifact_summary_server_info(json!({"server_id":"a"}).as_object().unwrap());
        e.updates.artifacts_mut().extend([
            json!({"artifact_id":"book","type":"audio","playback_progress":place(10.0, 100)}),
            json!({"artifact_id":"page","type":"document"}),
        ]);
        e
    }

    fn place(position: f64, at: i64) -> Value {
        json!({"position_sec":position,"duration_sec":null,"chapter_index":2,"updated_at_ms":at,"finished":false})
    }

    fn event(e: &mut Engine, place: Value) -> bool {
        let event = json!({"type":CHANGED,"artifact_id":"book","playback_progress":place});
        e.playback_place_changed(event.as_object().unwrap())
    }

    #[test]
    fn the_newer_of_the_row_and_the_event_is_the_place() {
        let mut e = engine();
        assert_eq!(e.playback_place("book").unwrap().place.position, 10.0);
        assert_eq!(e.playback_place("page"), None);
        assert!(event(&mut e, place(20.0, 200)));
        assert!(e.changes.contains(&Change::PlaybackProgress));
        assert_eq!(e.playback_place("book").unwrap().place.position, 20.0);
        // A row read after a missed event is the newer one.
        e.updates.artifacts_mut()[0]["playback_progress"] = place(30.0, 300);
        assert_eq!(e.playback_place("book").unwrap().place.position, 30.0);
        assert!(!e.playback_place_changed(json!({"type":"artifact-updated"}).as_object().unwrap()));
    }

    #[test]
    fn only_a_host_that_keeps_places_is_told_of_one_and_only_for_audio() {
        let mut e = engine();
        e.server_info_loaded = true;
        assert!(e.playback_place_endpoint("book").is_none(), "an older Host");
        let info = json!({"capabilities":{"features":[FEATURE]}});
        e.note_playback_progress_offer(info.as_object().unwrap());
        assert_eq!(e.playback_place_endpoint("book").unwrap().1, "token");
        assert!(!e.keeps_playback_history("book"));
        let info = json!({"capabilities":{"features":[FEATURE, clarp_core::listening::FEATURE]}});
        e.note_playback_progress_offer(info.as_object().unwrap());
        assert!(e.keeps_playback_history("book"));
        assert!(e.playback_place_endpoint("page").is_none());
        assert!(e.playback_place_endpoint("gone").is_none());
    }
}
