//! The Canvas visit owns its loopback capability and native child.

use std::{
    cell::{Cell, RefCell},
    sync::Arc,
};

use clarp_presenter::artifact_panel::{MediaKind, artifact_file_url, artifact_summary, audio_author, audio_chapters};
use serde_json::Value;
use slint::ComponentHandle;

use crate::{
    App, AppWindow,
    artifacts_view::{artifact_host_url, can_use_id, panel_row, row_owner},
    panel_webview::{self, MountOutcome, PreviewBounds, VideoChild, to_physical_bounds},
    playback::{
        video_server::{Audiobook, CanvasPage, Chapter, Resume, Server},
        video_source::VideoSource,
    },
};

use super::{
    CURRENT_ID,
    canvas::CanvasKey,
    viewer::{HostReport, Owner},
};

struct Visit {
    key: CanvasKey,
    marker: String,
    kind: MediaKind,
    caption: String,
    source: Option<Arc<VideoSource>>,
    poster: Option<Arc<VideoSource>>,
    audiobook: Option<Audiobook>,
    server: Option<Server>,
    child: Option<VideoChild>,
    failed: bool,
}

#[derive(serde::Deserialize)]
struct ResumeMessage {
    resume: Resume,
}

enum MediaEvent {
    Playing,
    Escape,
    Resume(Resume),
}

thread_local! {
    static VISIT: RefCell<Option<Visit>> = const { RefCell::new(None) };
    static GENERATION: Cell<u64> = const { Cell::new(0) };
    static MOUNTING: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn active() -> bool {
    VISIT.with_borrow(Option::is_some)
}

pub(super) fn clear() {
    GENERATION.set(GENERATION.get().wrapping_add(1));
    drop(VISIT.take());
}

pub(super) fn open(app: &App, window: &AppWindow, row: &Value, kind: MediaKind) {
    let id = row["artifact_id"].as_str().unwrap_or_default();
    let engine = app.engine.borrow();
    let Some(owner) = row_owner(&engine, id, row) else {
        return;
    };
    let Some(key) = Owner::from_engine(&engine, owner, row).key(id, row) else {
        return;
    };
    let api = owner.endpoint().map(|(base, token)| {
        let api = clarp_net::ApiClient::new(crate::platform::runtime::handle(), |_| {});
        api.set_endpoint(base, &token);
        api
    });
    let source_for = |raw: &str, name: &str, mime: &str, allow_local: bool| {
        if allow_local && raw.starts_with("file://") && owner.shared_filesystem() {
            let path = url::Url::parse(raw).ok()?.to_file_path().ok()?;
            let session = row["session"].as_str()?;
            let local =
                clarp_core::all_hosts::split(session).map_or(session, |(_, session)| session);
            let root = std::path::PathBuf::from(&owner.roster().find(local)?.working_directory);
            if root.is_absolute() && path.starts_with(&root) {
                let filename = path.file_name()?.to_str()?.to_owned();
                return Some(Arc::new(
                    VideoSource::local(root, path, filename).with_mime_hint(mime.to_owned()),
                ));
            }
            return None;
        }
        let api = api.as_ref()?.clone();
        let path = artifact_host_url(owner, raw)?;
        let name = if name.is_empty() {
            path.split(['?', '#']).next().unwrap_or(path)
        } else {
            name
        };
        Some(Arc::new(
            VideoSource::new(api, path.to_owned(), name.to_owned()).with_mime_hint(mime.to_owned()),
        ))
    };
    let name = ["file_name", "title"]
        .into_iter()
        .find_map(|field| row[field].as_str().filter(|name| !name.is_empty()))
        .unwrap_or_default();
    let source = artifact_file_url(row)
        .and_then(|raw| source_for(raw, name, row["mime_type"].as_str().unwrap_or_default(), true));
    if source.as_ref().is_some_and(|source| source.is_local()) {
        window.global::<crate::ArtifactPanelBridge>().set_can_open_external(true);
    }
    let audiobook = if kind == MediaKind::Audio && row["type"] == "audio" && let Some(fields) = row.as_object() {
        let chapters: Vec<_> = audio_chapters(fields).iter().filter_map(|value| {
            let source = match value["url"].as_str().filter(|url| !url.is_empty()) {
                Some(raw) => {
                    // Use only the published media path syntax accepted by the Host.
                    let asset = raw.strip_prefix("/media/")?;
                    if !(1..=180).contains(&asset.len())
                        || !asset.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
                    {
                        return None;
                    }
                    Some(source_for(
                        raw,
                        value["file_name"].as_str().unwrap_or_default(),
                        value["mime_type"].as_str().unwrap_or_default(),
                        false,
                    )?)
                }
                None => None,
            };
            let start_ms = value["start_ms"].as_u64()?;
            let end_ms = value["end_ms"].as_u64().filter(|end| *end >= start_ms);
            Some(Chapter {
                source,
                title: value["title"].as_str()?.to_owned(),
                start_ms,
                end_ms,
                duration_ms: value["duration_ms"].as_u64().or_else(|| end_ms.map(|end| end - start_ms)),
            })
        }).collect();
        (!chapters.is_empty()).then(|| Audiobook {
            artifact_id: id.to_owned(),
            title: row["title"].as_str().unwrap_or(name).to_owned(),
            author: audio_author(fields).to_owned(),
            chapters,
            resume: None,
        })
    } else {
        None
    };
    let poster = if kind == MediaKind::Video || audiobook.is_some() {
        row["thumbnail_url"].as_str()
            .or_else(|| row["poster_url"].as_str())
            .or_else(|| row["payload"]["thumbnail_url"].as_str())
            .or_else(|| row["payload"]["poster_url"].as_str())
            .and_then(|raw| source_for(raw, "", "", false))
    } else {
        None
    };
    drop(engine);
    VISIT.set(Some(Visit {
        key,
        marker: HostReport::marker(row),
        kind,
        caption: artifact_summary(row),
        source,
        poster,
        audiobook,
        server: None,
        child: None,
        failed: false,
    }));
    super::sync_webview(app, window);
}

pub(super) fn sync(
    app: &App,
    window: &AppWindow,
    visible: bool,
    bounds: PreviewBounds,
) -> Option<MountOutcome> {
    const FAILED: &str =
        "Could not display this media. Use Open externally to open the original file.";
    if MOUNTING.get() {
        return Some(MountOutcome::Hidden);
    }
    let mut visit = VISIT.take()?;
    let id = CURRENT_ID.with_borrow(Clone::clone);
    let current = |visit: &Visit| {
        let engine = app.engine.borrow();
        panel_row(&engine, &id).is_some_and(|row| {
            can_use_id(&engine, &id, &row)
                && visit.marker == HostReport::marker(&row)
                && row_owner(&engine, &id, &row).is_some_and(|owner| {
                    Owner::from_engine(&engine, owner, &row)
                        .key(&id, &row)
                        .as_ref()
                        == Some(&visit.key)
                })
        })
    };
    if !current(&visit) {
        window
            .global::<crate::ArtifactPanelBridge>()
            .set_can_open_external(false);
        return Some(MountOutcome::TornDown);
    }

    // WebView2 may pump the window's event loop while creating a controller.
    // A clear or a new selection on that loop wins over this mount.
    let generation = GENERATION.get();
    MOUNTING.set(true);
    let native = window.window();
    let size = native.size();
    let outcome = if !visible
        || !to_physical_bounds(
            bounds,
            f64::from(native.scale_factor()),
            size.width,
            size.height,
        )
        .is_usable()
    {
        let had_child = visit.child.take().is_some();
        visit.server = None;
        if had_child {
            panel_webview::reclaim_host_focus(window);
        }
        MountOutcome::Hidden
    } else if visit.failed || visit.source.is_none() || !panel_webview::is_supported(window) {
        MountOutcome::Fallback(FAILED)
    } else {
        let result = (|| -> Result<(), String> {
            if visit.server.is_none() {
                let audiobook = visit.audiobook.clone().map(|mut book| {
                    book.resume = Resume::load(&visit.key.scope);
                    book
                });
                visit.server = Some(Server::start_canvas(
                    &crate::platform::runtime::handle(),
                    visit.source.as_ref().ok_or(FAILED)?.clone(),
                    CanvasPage {
                        kind: visit.kind,
                        caption: visit.caption.clone(),
                        poster: visit.poster.clone(),
                        audiobook,
                        // i18n: shown when the embedded player reports a load or codec error
                        error: clarp_core::tr!("Couldn't preview this media. Use Open externally to open the original file."),
                    },
                ).map_err(|e| e.to_string())?);
            }
            if visit.child.is_none() {
                let page = visit.server.as_ref().ok_or(FAILED)?.page.clone();
                let issuing_page = page.clone();
                visit.child = Some(VideoChild::new(native, bounds, &page, move |body| {
                    #[cfg(feature = "e2e")]
                    if let Some(probe) = body.strip_prefix("canvas-probe ") {
                        let probe = probe.to_owned();
                        let _ = slint::invoke_from_event_loop(move || {
                            crate::e2e::canvas_media::probe(&probe);
                        });
                        return;
                    }
                    let event = match body {
                        "\"playing\"" => MediaEvent::Playing,
                        "\"escape\"" => MediaEvent::Escape,
                        _ if body.len() <= 256 => {
                            let Ok(message) = serde_json::from_str::<ResumeMessage>(body) else { return };
                            MediaEvent::Resume(message.resume)
                        }
                        _ => return,
                    };
                    let issuing_page = issuing_page.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        let scope = VISIT.with_borrow(|slot| {
                            let visit = slot.as_ref()?;
                            let server = visit.server.as_ref()?;
                            if GENERATION.get() != generation || server.page != issuing_page {
                                return None;
                            }
                            if let MediaEvent::Resume(resume) = &event
                                && !visit.audiobook.as_ref().is_some_and(|book| resume.valid(book.chapters.len()))
                            {
                                return None;
                            }
                            Some(visit.key.scope.clone())
                        });
                        let Some(scope) = scope else { return };
                        match event {
                            MediaEvent::Playing => crate::playback::quiet_other_sound(),
                            MediaEvent::Escape => {
                                if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
                                    super::close(&app, &window);
                                }
                            }
                            MediaEvent::Resume(resume) => {
                                if let Err(error) = resume.save(&scope) {
                                    eprintln!("clarp-slint: could not save audiobook position: {error}");
                                }
                            }
                        }
                    });
                })?);
                if let Some(child) = &visit.child {
                    let zoom = window.global::<crate::ArtifactPanelBridge>().get_zoom();
                    child.set_zoom(window, f64::from(super::normalize_zoom(zoom)));
                }
            }
            visit.child.as_mut().ok_or(FAILED)?.update(native, bounds)
        })();
        match result {
            Ok(()) => MountOutcome::Active,
            Err(error) => {
                eprintln!("clarp-slint: Canvas media: {error}");
                visit.child = None;
                visit.server = None;
                visit.failed = true;
                MountOutcome::Fallback(FAILED)
            }
        }
    };
    MOUNTING.set(false);
    if GENERATION.get() == generation
        && VISIT.with_borrow(Option::is_none)
        && window.global::<crate::ArtifactPanelBridge>().get_open()
        && current(&visit)
    {
        VISIT.set(Some(visit));
        Some(outcome)
    } else {
        Some(MountOutcome::TornDown)
    }
}

pub(super) fn open_local_copy(app: &App, window: &AppWindow, id: &str) -> bool {
    let source = VISIT.with_borrow(|slot| {
        slot.as_ref()?
            .source
            .as_ref()
            .filter(|source| source.is_local())
            .cloned()
    });
    let Some(source) = source else { return false };
    if !super::viewer::artifact_current(app, id) {
        super::external::unavailable(window);
        return true;
    }
    let id = id.to_owned();
    let window = window.as_weak();
    let generation = GENERATION.get();
    crate::platform::runtime::handle().spawn(async move {
        let result = source.save().await;
        let _ = window.upgrade_in_event_loop(move |window| {
            let Some(app) = crate::app() else { return };
            if GENERATION.get() != generation || !super::viewer::artifact_current(&app, &id) {
                return;
            }
            let opened = result
                .and_then(|path| path.keep().map_err(|error| error.to_string()))
                .and_then(|path| crate::platform::opener::open_path(&path));
            if let Err(error) = opened {
                // i18n: Canvas local file open error, {} is the reason.
                super::show_save_toast(&window, &clarp_core::tr!("Couldn't open it: {}", error));
            }
        });
    });
    true
}

pub(super) fn set_zoom(window: &AppWindow, zoom: f64) {
    VISIT.with_borrow(|slot| {
        if let Some(child) = slot.as_ref().and_then(|visit| visit.child.as_ref()) {
            child.set_zoom(window, zoom);
        }
    });
}

#[cfg(feature = "e2e")]
pub(crate) fn test_page(script: &str) -> Option<String> {
    VISIT.with_borrow(|slot| {
        let visit = slot.as_ref()?;
        visit.child.as_ref()?.script(script);
        Some(visit.server.as_ref()?.page.clone())
    })
}
