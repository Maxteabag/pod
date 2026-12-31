//! Client control uses the mounted card, the same scoped media watch and the
//! same decoder as the chat, library and floating player. Never accept a URL
//! or a checkpoint key from a command.
use super::{Kind, NOW, PlaybackBridge, card, controls, places, platform};
use crate::{App, AppWindow};
use clarp_core::playback_progress::Place;
use clarp_engine::publications::published_path;
use serde_json::{Value, json};
use slint::ComponentHandle;
use std::time::Duration;

pub(crate) fn show_panel() {
    card::promote(card::Surface::Gallery);
}

pub(crate) fn active() -> bool {
    NOW.with_borrow(|slot| slot.as_ref().is_some_and(|p| p.kind == Kind::Audio))
}

fn chapters(row: &Value) -> &[Value] {
    row.as_object()
        .map(clarp_presenter::artifact_panel::audio_chapters)
        .unwrap_or_default()
}

fn source(row: &Value, chapter: &Value) -> Option<String> {
    let url = chapter["url"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| row["url"].as_str())?;
    published_path(url).map(|(_, path)| path)
}

fn chapter_at(row: &Value, path: &str, at: f64) -> Option<usize> {
    chapters(row)
        .iter()
        .enumerate()
        .filter_map(|(i, c)| {
            let start = c["start_ms"].as_u64()?;
            (start as f64 <= at * 1000.0 && source(row, c).as_deref() == Some(path))
                .then_some((start, i))
        })
        .max()
        .map(|(_, i)| i)
}

/// Where the user is, `position` seconds into this file of the artifact. At the end of a file
/// that is the start of the next chapter's, or the end of the whole.
pub(super) fn place_at(row: &Value, path: &str, position: f64, duration: Option<f64>, ended: bool) -> Place {
    let chapter = chapter_at(row, path, position);
    let next = chapter.filter(|_| ended).and_then(|at| {
        let chapters = chapters(row);
        (at + 1..chapters.len()).find(|i| source(row, &chapters[*i]).as_deref() != Some(path))
    });
    if let Some(next) = next
        && let Some(start) = chapters(row)[next]["start_ms"].as_u64()
    {
        return Place {
            position: start as f64 / 1000.0,
            duration: None,
            chapter: next.try_into().ok(),
            finished: false,
        };
    }
    Place { position, duration, chapter: chapter.and_then(|i| i.try_into().ok()), finished: ended }
}

/// The file and position a place names, where the artifact still has them.
pub(super) fn kept_media(row: &Value, place: &Place) -> Option<(String, f64)> {
    let path = match place.chapter {
        Some(i) if !chapters(row).is_empty() => source(row, chapters(row).get(i as usize)?)?,
        _ => source(row, &Value::Null)?,
    };
    Some((path, place.position))
}

/// Where the user left this artifact, with the request turned to the file it is in. `None`
/// starts it from the beginning.
pub(super) fn kept_start(app: &App, id: &str, request: &mut super::Request) -> Option<f64> {
    let e = app.engine.borrow();
    let place = match places::scope(&e, id) {
        Some(scope) => places::Resume::load(&scope)?.place(),
        None => e.playback_place(id)?.place,
    };
    let row = e.artifact_row(id)?;
    let (path, at) = kept_media(&row, &place).filter(|_| !place.finished)?;
    if path != request.path {
        request.duration_ms = place.chapter.and_then(|i| chapters(&row).get(i as usize))
            .and_then(|c| c["duration_ms"].as_i64()).unwrap_or_default();
        request.path = path;
    }
    Some(at)
}

/// What a Host is told of it. Of a recording that an organization shares it
/// hears only that something plays, and not what.
pub(crate) fn snapshot(app: &App, w: &AppWindow) -> Value {
    let mut said = state(app, w);
    if NOW.with_borrow(|slot| slot.as_ref().is_some_and(|p| p.shared.is_some()))
        && let Some(said) = said.as_object_mut()
    {
        said.retain(|field, _| !matches!(field.as_str(), "title" | "artifact_id" | "chapter_index"));
    }
    said
}

/// Marks the chapter that plays where the player lists them.
pub(super) fn show_chapter(w: &AppWindow) {
    if let Some(app) = crate::app().filter(|app| crate::artifact_panel::audio_panel_active(w) && app.engine.try_borrow().is_ok()) {
        let index = state(&app, w)["chapter_index"].as_i64().unwrap_or(-1) as i32;
        w.global::<crate::ArtifactPanelBridge>().set_audio_index(index);
    }
}

fn state(app: &App, w: &AppWindow) -> Value {
    NOW.with_borrow(|slot| {
        let Some(p) = slot
            .as_ref()
            .filter(|p| p.kind == Kind::Audio && card::valid(app, p))
        else {
            return json!({"state":"stopped"});
        };
        let bridge = w.global::<PlaybackBridge>();
        let (state, position) = if p.ticker.is_some() {
            primary_state(&p.artifact)
        } else {
            let state = if p.state.failed.is_some() {
                "failed"
            } else if bridge.get_preparing() {
                "preparing"
            } else if p.state.ended {
                "stopped"
            } else if bridge.get_playing() {
                "playing"
            } else {
                "paused"
            };
            (state, f64::from(bridge.get_position()))
        };
        let mut result = json!({
            "state": state, "title": bridge.get_title().as_str(),
            "position_sec": position, "speed": p.rate
        });
        if bridge.get_duration() > 0.0 {
            result["duration_sec"] = json!(bridge.get_duration());
        }
        if let Some(card) = &p.card {
            result["artifact_id"] = json!(card.id);
            if let Some(row) = app.engine.borrow().artifact_row(&card.id)
                && let Some(index) = chapter_at(&row, &p.path, position)
            {
                result["chapter_index"] = json!(index);
            }
        }
        result
    })
}

pub(super) fn primary_state(key: &str) -> (&'static str, f64) {
    use platform::audio::MediaState;
    platform::audio::with(|a| {
        a.media().filter(|m| m.artifact == key).map(|m| {
            let state = match m.state {
                MediaState::Playing => "playing",
                MediaState::Preparing => "preparing",
                MediaState::Paused => "paused",
                MediaState::Failed(_) => "failed",
            };
            (state, m.position().as_secs_f64())
        })
    })
    .flatten()
    .unwrap_or(("stopped", 0.0))
}

fn seconds(v: &Value) -> Result<f64, String> {
    v.as_f64()
        .filter(|s| Duration::try_from_secs_f64(*s).is_ok())
        .ok_or_else(|| "expected nonnegative seconds".into())
}

fn index(v: &Value) -> Result<usize, String> {
    v.as_u64()
        .and_then(|n| n.try_into().ok())
        .ok_or_else(|| "invalid chapter index".into())
}

pub(crate) fn play(app: &App, id: &str, params: &Value) -> Result<(), String> {
    let id = &crate::people_view::rows::shown(id);
    let position = params.get("position_sec").map(seconds).transpose()?;
    let chapter = params.get("chapter_index").map(index).transpose()?;
    let speed = params
        .get("speed")
        .map(|v| {
            v.as_f64()
                .filter(|r| (*r as f32).is_finite() && (*r as f32) > 0.0)
                .ok_or("invalid playback speed")
        })
        .transpose()?
        .unwrap_or(1.0);
    // Without a place of its own the command goes on from where the user left off.
    let kept = position.is_none() && chapter.is_none();
    let (request, card, start) = {
        let e = app.engine.borrow();
        let mut request = crate::artifacts_view::current_media(&e, id)
            .filter(|r| r.kind == Kind::Audio)
            .ok_or("audio artifact unavailable")?;
        let card = request.path.clone();
        let mut start = 0.0;
        if let Some(i) = chapter {
            let row = e.artifact_row(id).ok_or("artifact unavailable")?;
            let c = chapters(&row).get(i).ok_or("chapter missing")?;
            start = c["start_ms"].as_u64().ok_or("invalid chapter start")? as f64 / 1000.0;
            let path = source(&row, c).ok_or("invalid chapter media")?;
            if path != request.path {
                request.path = path;
                request.duration_ms = c["duration_ms"].as_i64().unwrap_or_default();
            }
        }
        (request, card, position.unwrap_or(start))
    };
    let mounted = if kept {
        card::mount(app, id, request, card::Surface::Quick)
    } else {
        card::mount_at(app, id, request, card::Surface::Quick, card, None)
    };
    if !mounted {
        return Err("audio changed".into());
    }
    if !controls::set_rate(Some(speed)) {
        super::close();
        return Err("audio decoder unavailable".into());
    }
    if start != 0.0 {
        super::seek_to(start)
    }
    Ok(())
}

pub(crate) fn pause(app: &App, w: &AppWindow, paused: bool) -> Result<(), String> {
    let state = state(app, w);
    match state["state"].as_str() {
        Some("playing" | "paused") => {
            if (state["state"] == "playing") == paused {
                super::toggle()
            }
        }
        Some("preparing") => {
            let queued = NOW.with_borrow(|slot| {
                slot.as_ref().is_some_and(|p| {
                    if let Some(player) = &p.video {
                        player.set_paused(paused);
                        true
                    } else {
                        platform::audio::with(|a| a.pause_while_loading(&p.artifact, paused))
                            .unwrap_or(false)
                    }
                })
            });
            if !queued {
                return Err("audio unavailable".into());
            }
        }
        _ => return Err("no active audio".into()),
    }
    Ok(())
}

fn seek_target(params: &Value, at: f64) -> Result<f64, String> {
    match (params.get("position_sec"), params.get("delta_sec")) {
        (Some(v), None) => seconds(v),
        (None, Some(delta)) => {
            let target = (at + delta.as_f64().ok_or("invalid delta")?).max(0.0);
            Duration::try_from_secs_f64(target).map_err(|_| "invalid seek")?;
            Ok(target)
        }
        _ => Err("specify position_sec or delta_sec".into()),
    }
}

pub(crate) fn seek(app: &App, w: &AppWindow, params: &Value) -> Result<(), String> {
    let state = state(app, w);
    let at = state["position_sec"].as_f64().ok_or("no active audio")?;
    if state["state"] == "failed" || state["state"] == "stopped" {
        return Err("no active audio".into());
    }
    super::seek_to(seek_target(params, at)?);
    Ok(())
}

fn chapter_target(params: &Value, at: &Value) -> Result<usize, String> {
    match (
        params.get("index"),
        params.get("delta").and_then(Value::as_i64),
    ) {
        (Some(i), _) if params.get("delta").is_none() => index(i),
        (None, Some(d @ (-1 | 1))) => index(at)?
            .checked_add_signed(d as isize)
            .ok_or_else(|| "no previous chapter".into()),
        _ => Err("specify index or a chapter step of -1 or 1".into()),
    }
}

pub(crate) fn chapter(app: &App, w: &AppWindow, params: &Value) -> Result<(), String> {
    let state = state(app, w);
    let id = state["artifact_id"].as_str().ok_or("no audio artifact")?;
    let i = chapter_target(params, &state["chapter_index"])?;
    let (path, start) = {
        let e = app.engine.borrow();
        let row = e.artifact_row(id).ok_or("artifact unavailable")?;
        let c = chapters(&row).get(i).ok_or("chapter missing")?;
        (
            source(&row, c).ok_or("invalid chapter media")?,
            c["start_ms"].as_u64().ok_or("invalid chapter start")? as f64 / 1000.0,
        )
    };
    if NOW.with_borrow(|slot| slot.as_ref().is_some_and(|p| p.path == path)) {
        return seek(app, w, &json!({"position_sec":start}));
    }
    let panel = crate::artifact_panel::audio_panel_active(w);
    play(app, id, &json!({"chapter_index":i,"speed":state["speed"]}))?;
    if panel {
        w.global::<crate::ArtifactPanelBridge>().set_mode("audio".into());
        show_panel();
    }
    if state["state"] == "paused" {
        pause(app, w, true)?
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn seek_and_chapter_targets_are_unambiguous() {
        assert_eq!(seek_target(&json!({"delta_sec":-10}), 4.).unwrap(), 0.);
        assert_eq!(
            seek_target(&json!({"position_sec":12.25}), 3.).unwrap(),
            12.25
        );
        assert!(seek_target(&json!({"position_sec":1,"delta_sec":2}), 0.).is_err());
        assert!(seek_target(&json!({"position_sec":-1}), 0.).is_err());
        assert!(chapter_target(&json!({"delta":-1}), &json!(0)).is_err());
        assert!(chapter_target(&json!({"delta":2}), &json!(0)).is_err());
        assert!(chapter_target(&json!({"index":1,"delta":1}), &json!(0)).is_err());
        assert_eq!(chapter_target(&json!({"delta":1}), &json!(2)).unwrap(), 3);
    }

    #[test]
    fn a_place_names_its_file_and_the_end_of_a_track_is_the_start_of_the_next() {
        let row = json!({"url":"/media/main","chapters":[{"start_ms":0},{"start_ms":2500},
            {"start_ms":0,"url":"/media/two"},{"start_ms":500,"url":"/media/three"}]});
        let at = |path, position, ended| place_at(&row, path, position, Some(9.0), ended);
        let mid = at("/media/main", 3.0, false);
        assert_eq!(mid, Place { position: 3.0, duration: Some(9.0), chapter: Some(1), finished: false });
        assert_eq!(kept_media(&row, &mid), Some(("/media/main".into(), 3.0)));
        let next = at("/media/main", 9.0, true);
        assert_eq!((next.chapter, next.position, next.finished), (Some(2), 0.0, false));
        let next = at("/media/two", 9.0, true);
        assert_eq!(kept_media(&row, &next), Some(("/media/three".into(), 0.5)));
        assert!(at("/media/three", 9.0, true).finished);
        assert_eq!(kept_media(&row, &Place { chapter: Some(9), ..mid }), None);

        let plain = json!({"url":"/media/main"});
        let end = place_at(&plain, "/media/main", 9.0, None, true);
        assert_eq!((end.chapter, end.finished), (None, true));
        assert_eq!(kept_media(&plain, &end), Some(("/media/main".into(), 9.0)));
    }

    #[test]
    fn separate_media_and_timestamp_chapters_share_a_zero_based_index() {
        let row = json!({"url":"/media/main","chapters":[{"start_ms":0},{"start_ms":2500},{"start_ms":0,"url":"/media/other"},{"start_ms":0,"url":"https://example.invalid"}]});
        assert_eq!(chapter_at(&row, "/media/main", 2.49), Some(0));
        assert_eq!(chapter_at(&row, "/media/main", 2.5), Some(1));
        assert_eq!(chapter_at(&row, "/media/other", 0.), Some(2));
        assert!(source(&row, &row["chapters"][3]).is_none());
    }
}
