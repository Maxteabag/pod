//! A chat poster belongs to the exact playable revision and thumbnail URL.
//! The transport tags each fetch independently, so a late reply cannot
//! satisfy the next request for a different poster under the same card ID.

use std::{cell::RefCell, collections::HashMap};

use clarp_core::chat_key::names_shared;
use clarp_engine::{Engine, TranscriptImageReply, TranscriptImageRequest};
use serde_json::Value;
use slint::{Image, Model};

use super::{host_path, pictures};
use crate::{App, model_sync::LruCache};

#[derive(Clone, Hash, PartialEq, Eq)]
struct Key {
    player: String,
    path: String,
}

impl Key {
    fn new(player: &str, row: &Value) -> Option<Self> {
        if player.is_empty() || row["type"] != "video" {
            return None;
        }
        Some(Self {
            player: player.to_owned(),
            path: host_path(row["thumbnail_url"].as_str()?)?.to_owned(),
        })
    }

    fn current(&self, engine: &Engine, id: &str) -> bool {
        if names_shared(id) {
            return engine.artifact_row(id).is_some_and(|row| self.shows(engine, &row));
        }
        let mut rows = engine
            .update_artifacts()
            .iter()
            .filter(|row| row["artifact_id"] == id);
        let Some(row) = rows.next() else { return false };
        rows.next().is_none() && self.shows(engine, row)
    }

    fn shows(&self, engine: &Engine, row: &Value) -> bool {
        row["thumbnail_url"] == self.path && engine.media_card_key(row).as_deref() == Some(self.player.as_str())
    }
}

struct Pending {
    ticket: uuid::Uuid,
    id: String,
    request: Option<TranscriptImageRequest>,
    epoch: Option<u64>,
}

enum Poster {
    Ready(Image, usize),
    Failed(Option<u64>),
}

thread_local! {
    static POSTERS: RefCell<LruCache<Key, Poster>> = RefCell::new(LruCache::new(64));
    static PENDING: RefCell<HashMap<Key, Pending>> = RefCell::default();
}

pub(super) fn trim() {
    POSTERS.with_borrow_mut(LruCache::clear);
}

pub(super) fn image(player: &str, row: &Value) -> Option<Image> {
    let key = Key::new(player, row)?;
    POSTERS.with_borrow_mut(|cache| match cache.get(&key)? {
        Poster::Ready(image, _) => Some(image.clone()),
        Poster::Failed(_) => None,
    })
}

pub(super) fn settle(app: &App, session: &str) {
    let mut engine = app.engine.borrow_mut();
    PENDING.with_borrow_mut(|pending| {
        pending.retain(|key, job| {
            if !key.current(&engine, &job.id) {
                if let Some(request) = &job.request {
                    engine.abandon_transcript_image(request);
                }
                return false;
            }
            let Some(request) = &job.request else {
                return true;
            };
            match engine.take_transcript_image(request) {
                TranscriptImageReply::Pending => true,
                TranscriptImageReply::Abandoned => false,
                TranscriptImageReply::Received(result) => {
                    let Ok(bytes) = result else {
                        POSTERS.with_borrow_mut(|cache| {
                            cache.insert(key.clone(), Poster::Failed(job.epoch))
                        });
                        return false;
                    };
                    job.request = None;
                    let key = key.clone();
                    let ticket = job.ticket;
                    pictures::decode(bytes, pictures::INLINE_PICTURE_SIDE, move |pixels| {
                        finish(
                            key,
                            ticket,
                            pixels.ok().map(|(buffer, _)| Image::from_rgba8(buffer)),
                        );
                    });
                    true
                }
            }
        });
    });

    let Some(host) = engine.transcript_image_host(session).map(str::to_owned) else {
        return;
    };
    let epoch = engine.live_epoch(&host);
    let mut wanted = Vec::new();
    let mut playable = false;
    engine.for_each_session_artifact(session, |row| {
        let thumbnail = row["type"] == "video" && row["thumbnail_url"].is_string();
        if (!thumbnail && playable) || !clarp_engine::publications::playable_card(row) {
            return;
        }
        let Some(player) = engine.media_card_key(row) else {
            return;
        };
        playable = true;
        let Some(key) = Key::new(&player, row) else {
            return;
        };
        let ready = POSTERS.with_borrow_mut(|cache| match cache.get(&key) {
            Some(Poster::Ready(..)) => true,
            Some(Poster::Failed(at)) => *at == epoch,
            None => false,
        });
        if !ready
            && !PENDING.with_borrow(|pending| pending.contains_key(&key))
            && let Some(id) = row["artifact_id"].as_str()
        {
            wanted.push((key, id.to_owned()));
        }
    });
    for (key, id) in wanted {
        let ticket = uuid::Uuid::new_v4();
        let path = super::downloads::tagged_path(&key.path, ticket);
        if let Some(request) = engine.fetch_transcript_image(session, &host, &path) {
            PENDING.with_borrow_mut(|pending| {
                pending.insert(
                    key,
                    Pending {
                        ticket,
                        id,
                        request: Some(request),
                        epoch,
                    },
                );
            });
        }
    }
    drop(engine);
    if playable {
        crate::playback::prepare();
    }
}

fn finish(key: Key, ticket: uuid::Uuid, image: Option<Image>) {
    let Some(job) = PENDING.with_borrow_mut(|pending| {
        if pending.get(&key).is_some_and(|job| job.ticket == ticket) {
            pending.remove(&key)
        } else {
            None
        }
    }) else {
        return;
    };
    let Some(app) = crate::app() else { return };
    if !key.current(&app.engine.borrow(), &job.id) {
        return;
    }
    let Some(image) = image else {
        POSTERS.with_borrow_mut(|cache| cache.insert(key, Poster::Failed(job.epoch)));
        return;
    };
    let size = image.size();
    let bytes = size.width as usize * size.height as usize * 4;
    POSTERS.with_borrow_mut(|cache| {
        cache.insert(key.clone(), Poster::Ready(image.clone(), bytes));
        cache.evict_to_budget(
            pictures::PICTURES_MAX_BYTES,
            &key,
            |poster| match poster {
                Poster::Ready(_, bytes) => *bytes,
                Poster::Failed(_) => 0,
            },
            |_| true,
        );
    });
    // The card reserves the poster's dimensions before it arrives.
    // Preserve the pane, measurement cache, focus and scroll position.
    let show = |model: &slint::VecModel<crate::ArtifactItem>| {
        for (index, mut item) in model.iter().enumerate() {
            if item.id.as_str() == job.id && item.player_key.as_str() == key.player {
                item.poster = image.clone();
                item.has_poster = true;
                model.set_row_data(index, item);
            }
        }
    };
    app.pane_state.borrow().iter().flat_map(|pane| pane.card_models()).for_each(|model| show(model));
    crate::org_view::cards::models().iter().for_each(|model| show(model));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changing_only_the_thumbnail_or_the_verified_player_misses_the_old_poster() {
        let mut row = serde_json::json!({
            "artifact_id": "same", "type": "video", "thumbnail_url": "/media/one"
        });
        let original = Key::new("first", &row);
        assert!(original.is_some());
        assert!(Key::new("", &row).is_none());
        assert!(Key::new("second", &row) != original);
        row["thumbnail_url"] = "/media/two".into();
        assert!(Key::new("first", &row) != original);
        row["thumbnail_url"] = "//example.invalid/asset".into();
        assert!(Key::new("first", &row).is_none());
    }
}
