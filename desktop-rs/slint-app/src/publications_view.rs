//! An agent's publications (`clarp_engine::publications`): everything it
//! published, newest first, a kind at a time if chosen. Pure row/filter/footer
//! projection and shortcut hints live in [`clarp_presenter::publications`]; this
//! module holds the Slint bridge bindings, thumbnail decode LRU, and media player hooks.

mod aside;

use crate::control::bindings::*;
use std::cell::RefCell;
use std::rc::Rc;

use clarp_core::chat_key::{names_shared, names_teammate};
use clarp_engine::Change;
use clarp_engine::publications::{Kind, Publication};
use clarp_presenter::ports::PublicationsDataPort;
use clarp_presenter::publications as presenter;
use slint::ComponentHandle;

pub(crate) use aside::{leave, put_aside, uncover};

use crate::commands::Below;
use crate::people_view::{rows, shelf, things};
use crate::{App, AppWindow, MessageImage, PublicationFilter, PublicationRow, PublicationsBridge, commands};
use crate::artifacts_library_view::{ArtifactList, DeleteTarget};

// i18n-screen: artifacts

pub const OVERLAY: &str = "publications";

/// The longest side a list tile's picture is decoded to.
const THUMB_SIDE: u32 = 160;
/// The longest side the viewer's picture is decoded to.
const FULL_SIDE: u32 = 2560;
/// Rows PageUp and PageDown move.
const PAGE_ROWS: i32 = 8;

#[derive(Default)]
struct Panel {
    session: String,
    selected: String,
    from_profile: bool,
    /// The dialog about people that it was opened over.
    below: Option<Below>,
    returning: bool,
    shown: Vec<Publication>,
    viewer: Vec<String>,
    armed_delete: Option<DeleteTarget>,
    /// The kind that shows of a chat between people. An agent's is in the engine.
    kind: Option<Kind>,
}

#[derive(Clone)]
enum Picture {
    Decoding,
    Ready(slint::Image),
    Failed,
}

const THUMB_CACHE_CAP: usize = 256;
const FULL_CACHE_CAP: usize = 16;

thread_local! {
    static PANEL: RefCell<Panel> = RefCell::default();
    static THUMB_PICTURES: RefCell<crate::model_sync::LruCache<(String, u32), Picture>> =
        RefCell::new(crate::model_sync::LruCache::new(THUMB_CACHE_CAP));
    static FULL_PICTURES: RefCell<crate::model_sync::LruCache<(String, u32), Picture>> =
        RefCell::new(crate::model_sync::LruCache::new(FULL_CACHE_CAP));
    static FILL_QUEUED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn schedule_fill() {
    if FILL_QUEUED.with(|q| q.replace(true)) {
        return;
    }
    let _ = slint::invoke_from_event_loop(|| {
        FILL_QUEUED.with(|q| q.set(false));
        if let (Some(app), Some(window)) = (crate::app(), crate::window())
            && is_open(&app)
        {
            fill(&app, &window);
        }
    });
}

fn picture_get(key: &(String, u32)) -> Option<Picture> {
    if key.1 > THUMB_SIDE {
        FULL_PICTURES.with(|p| p.borrow_mut().get_cloned(key))
    } else {
        THUMB_PICTURES.with(|p| p.borrow_mut().get_cloned(key))
    }
}

fn picture_insert(key: (String, u32), picture: Picture) {
    let evictable = |p: &Picture| !matches!(p, Picture::Decoding);
    if key.1 > THUMB_SIDE {
        FULL_PICTURES.with(|p| p.borrow_mut().insert_with_evict(key, picture, evictable));
    } else {
        THUMB_PICTURES.with(|p| p.borrow_mut().insert_with_evict(key, picture, evictable));
    }
}

pub fn is_open(app: &App) -> bool {
    *app.overlay.borrow() == OVERLAY
}

pub(crate) fn trim_caches(app: &App) {
    if is_open(app) {
        return;
    }
    THUMB_PICTURES.with(|cache| cache.borrow_mut().retain(|_, p| matches!(p, Picture::Decoding)));
    FULL_PICTURES.with(|cache| cache.borrow_mut().retain(|_, p| matches!(p, Picture::Decoding)));
}

pub fn session() -> String {
    PANEL.with(|p| p.borrow().session.clone())
}

/// What the gallery lists: an agent's publications, or what was shared in a
/// chat between people.
fn read<R>(app: &App, session: &str, read: impl FnOnce(&dyn PublicationsDataPort) -> R) -> R {
    let kind = PANEL.with_borrow(|panel| panel.kind);
    match shelf::gallery(app, session, kind) {
        Some(gallery) => read(&gallery),
        None => read(&*app.engine.borrow()),
    }
}

/// Reads the newest of it.
fn load(app: &App, session: &str) {
    if shelf::look(app, session) {
        let failed = |key: &(String, u32), picture: &Picture| names_shared(&key.0) && matches!(picture, Picture::Failed);
        forget_pictures(failed);
    } else {
        app.engine.borrow_mut().load_publications(session);
    }
}

fn forget_pictures(gone: impl Fn(&(String, u32), &Picture) -> bool) {
    for cache in [&THUMB_PICTURES, &FULL_PICTURES] {
        cache.with_borrow_mut(|cache| cache.retain(|key, picture| !gone(key, picture)));
    }
}

/// Nothing of the shared artifact `name` is kept.
pub(crate) fn forget(name: &str) {
    forget_pictures(|key, _| key.0.strip_prefix(name).is_some_and(|path| path.starts_with('/')));
}

/// Whether `list` is what people shared with each other.
fn between_people(list: &str) -> bool {
    names_shared(list) || names_teammate(list)
}

/// What was shared in a chat between people changed.
pub(crate) fn people_changed(app: &App, window: &AppWindow) {
    let session = session();
    if !is_open(app) || !between_people(&session) {
        return;
    }
    if shelf::listed(app, &session).is_none() {
        close_player(window);
        close_image(window);
        return close(app, window);
    }
    fill(app, window);
}

pub fn open(app: &Rc<App>, window: &AppWindow, session: &str) {
    if session.is_empty() || session.starts_with("pair:") {
        return;
    }
    let from_profile = *app.overlay.borrow() == "profile";
    let below = if is_open(app) {
        // Another list takes its place.
        PANEL.with_borrow_mut(|panel| panel.below.take())
    } else {
        Below::about_people(app, window)
    };
    PANEL.with(|p| {
        let mut panel = p.borrow_mut();
        if panel.session != session {
            panel.selected.clear();
        }
        panel.session = session.to_owned();
        panel.kind = None;
        panel.armed_delete = None;
        panel.from_profile = from_profile;
        panel.below = below;
        panel.returning = false;
        panel.viewer.clear();
    });
    let bridge = window.global::<PublicationsBridge>();
    close_player(window);
    bridge.set_viewing(-1);
    bridge.set_selected(0);
    load(app, session);
    commands::open_overlay(app, window, OVERLAY);
    crate::pump_now(app);
    fill(app, window);
}

pub fn close(app: &App, window: &AppWindow) {
    let bridge = window.global::<PublicationsBridge>();
    if bridge.get_playing() {
        close_player(window);
        return;
    }
    if bridge.get_viewing() >= 0 {
        close_image(window);
        return;
    }
    let from_profile = PANEL.with(|p| {
        let mut panel = p.borrow_mut();
        panel.armed_delete = None;
        panel.returning = false;
        std::mem::take(&mut panel.from_profile)
    });
    crate::model_sync::clear_model_rc(&bridge.get_rows(), |m| bridge.set_rows(m));
    crate::model_sync::clear_model_rc(&bridge.get_images(), |m| bridge.set_images(m));
    if from_profile && !crate::profile_view::session().is_empty() {
        crate::profile_view::resume(app, window);
    } else {
        commands::close_overlay(app, window);
    }
}

pub fn give_back(app: &App, window: &AppWindow, closed: &str) -> bool {
    if closed == OVERLAY || !PANEL.with(|p| std::mem::take(&mut p.borrow_mut().returning)) {
        return false;
    }
    resume(app, window);
    true
}

/// What was opened over the gallery is closed.
fn resume(app: &App, window: &AppWindow) {
    let _ = crate::artifacts_view::take_return();
    commands::open_overlay(app, window, OVERLAY);
    fill(app, window);
    // It can have been left meanwhile.
    people_changed(app, window);
}

pub fn refresh(app: &App, window: &AppWindow, changes: &[Change]) {
    if !is_open(app) {
        if *app.overlay.borrow() != "report" {
            close_player(window);
        }
        let bridge = window.global::<PublicationsBridge>();
        crate::model_sync::clear_model_rc(&bridge.get_rows(), |m| bridge.set_rows(m));
        crate::model_sync::clear_model_rc(&bridge.get_images(), |m| bridge.set_images(m));
        return;
    }
    if changes.iter().any(|c| matches!(c, Change::Roster | Change::Connection)) {
        let session = session();
        app.engine.borrow_mut().ensure_publications(&session);
    }
    let relevant = changes.iter().any(|c| {
        matches!(
            c,
            Change::Publications | Change::Updates | Change::Roster | Change::Connection | Change::Media
        )
    });
    if relevant {
        crate::artifacts_view::settle_downloads(app, &session());
        fill(app, window);
    }
}

/// Something opened over the gallery, which comes back after it.
pub(crate) fn covered() {
    PANEL.with_borrow_mut(|panel| panel.returning = true);
}

/// A picture that is being read.
type Reading = std::pin::Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + Send>>;

/// The bytes of a picture: of a file on this computer, or of one that an
/// organization keeps.
fn bytes_of(url: &str) -> Option<Reading> {
    if let Some(path) = crate::profile_view::file_path(url) {
        return Some(Box::pin(async move { tokio::fs::read(&path).await.map_err(|error| error.to_string()) }));
    }
    Some(Box::pin(shelf::read(&*crate::app()?, url)?))
}

fn picture(url: &str, side: u32) -> Picture {
    if url.is_empty() {
        return Picture::Failed;
    }
    let key = (url.to_owned(), side);
    if let Some(found) = picture_get(&key) {
        return found;
    }
    picture_insert(key.clone(), Picture::Decoding);
    let Some(bytes) = bytes_of(url) else {
        picture_insert(key, Picture::Failed);
        return Picture::Failed;
    };
    let decode = move |bytes: Vec<u8>| {
        let decoded = image::load_from_memory(&bytes).map_err(|e| e.to_string())?;
        let decoded = if decoded.width().max(decoded.height()) > side {
            decoded.thumbnail(side, side)
        } else {
            decoded
        };
        let rgba = decoded.into_rgba8();
        Ok(slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(rgba.as_raw(), rgba.width(), rgba.height()))
    };
    crate::platform::runtime::handle().spawn(async move {
        let pixels = match bytes.await {
            Ok(bytes) => tokio::task::spawn_blocking(move || decode(bytes)).await.unwrap_or_else(|error| Err(error.to_string())),
            Err(error) => Err(error),
        };
        let landed = slint::invoke_from_event_loop(move || {
            let picture = match pixels {
                Ok(pixels) => Picture::Ready(slint::Image::from_rgba8(pixels)),
                Err(error) => {
                    eprintln!("clarp-slint: cannot show {}: {error}", key.0);
                    Picture::Failed
                }
            };
            // Whoever shared it may have taken it back meanwhile.
            if picture_get(&key).is_some() {
                picture_insert(key, picture);
            }
            schedule_fill();
        });
        if let Err(error) = landed {
            eprintln!("clarp-slint: dropped a decoded picture: {error}");
        }
    });
    Picture::Decoding
}

fn fill(app: &App, window: &AppWindow) {
    let session = session();
    if session.is_empty() {
        return;
    }
    let bridge = window.global::<PublicationsBridge>();
    let proj = read(app, &session, |port| {
        PANEL.with_borrow_mut(|panel| {
            let armed = if port.between_people() { None } else { DeleteTarget::armed_row(&mut panel.armed_delete, &app.engine.borrow()) };
            presenter::project_publications(port, &session, armed)
        })
    });
    if proj.shown.iter().any(|item| matches!(item.kind, Kind::Video | Kind::Audio)) {
        crate::playback::prepare();
    }
    let rows: Vec<PublicationRow> = proj
        .rows
        .into_iter()
        .map(|row| {
            let thumb = if row.image_source.is_empty() {
                None
            } else {
                Some(picture(&row.image_source, THUMB_SIDE))
            };
            PublicationRow {
                key: row.key.into(),
                kind: row.kind.into(),
                badge: row.badge.into(),
                title: row.title.into(),
                detail: row.detail.into(),
                status: row.status.into(),
                has_thumb: matches!(thumb, Some(Picture::Ready(_))),
                thumb_loading: row.image_awaited || matches!(thumb, Some(Picture::Decoding)),
                thumb: match thumb {
                    Some(Picture::Ready(image)) => image,
                    _ => slint::Image::default(),
                },
                deletable: row.deletable,
                confirm_delete: row.confirm_delete,
            }
        })
        .collect();
    let filter_rows: Vec<PublicationFilter> = proj
        .filters
        .into_iter()
        .map(|f| PublicationFilter {
            label: f.label.into(),
            key: f.key.into(),
            chosen: f.chosen,
        })
        .collect();

    if bridge.get_agent() != proj.agent.as_str() {
        bridge.set_agent(proj.agent.into());
    }
    crate::model_sync::sync_model_rc(&bridge.get_filters(), filter_rows, |m| {
        bridge.set_filters(m)
    });
    if bridge.get_footer() != proj.footer.as_str() {
        bridge.set_footer(proj.footer.into());
    }
    if bridge.get_error() != proj.error.as_str() {
        bridge.set_error(proj.error.into());
    }
    if bridge.get_loading() != proj.loading {
        bridge.set_loading(proj.loading);
    }
    if bridge.get_has_more() != proj.has_more {
        bridge.set_has_more(proj.has_more);
    }
    bridge.set_delete_stays(PANEL.with_borrow(|panel| DeleteTarget::stays(&panel.armed_delete)));
    let reduced = crate::profile_view::reduced_motion(app);
    if bridge.get_reduced_motion() != reduced {
        bridge.set_reduced_motion(reduced);
    }

    let selected_key = PANEL.with(|p| p.borrow().selected.clone());
    let next_selected =
        presenter::resolve_selected_index(&proj.shown, &selected_key, bridge.get_selected());
    crate::model_sync::sync_model_rc(&bridge.get_rows(), rows, |m| bridge.set_rows(m));
    if bridge.get_selected() != next_selected {
        bridge.set_selected(next_selected);
    }
    PANEL.with(|p| {
        let mut panel = p.borrow_mut();
        panel.selected = proj
            .shown
            .get(next_selected.max(0) as usize)
            .map(|item| item.key.clone())
            .unwrap_or_default();
        panel.shown = proj.shown;
    });
    if bridge.get_viewing() >= 0 {
        show_images(app, window);
    }
}

fn select(window: &AppWindow, index: i32) {
    let bridge = window.global::<PublicationsBridge>();
    let count = PANEL.with(|p| p.borrow().shown.len()) as i32;
    if count == 0 {
        return;
    }
    let index = index.clamp(0, count - 1);
    bridge.set_selected(index);
    PANEL.with(|p| {
        let mut panel = p.borrow_mut();
        let next = panel
            .shown
            .get(index as usize)
            .map(|item| item.key.clone())
            .unwrap_or_default();
        if panel.selected != next {
            panel.armed_delete = None;
        }
        panel.selected = next;
    });
}

fn delete_row(app: &Rc<App>, window: &AppWindow, index: i32) {
    let item = PANEL.with(|p| p.borrow().shown.get(index as usize).cloned());
    let Some(item) = item.filter(|item| !item.artifact_id.is_empty() && !names_shared(&item.artifact_id)) else { return };
    select(window, index);
    PANEL.with_borrow_mut(|panel| {
        DeleteTarget::press(
            &mut panel.armed_delete,
            &mut app.engine.borrow_mut(),
            ArtifactList::Publications,
            &item.artifact_id,
            &panel.session,
        );
    });
    fill(app, window);
}

fn cancel_delete(app: &App, window: &AppWindow) {
    PANEL.with(|p| p.borrow_mut().armed_delete = None);
    fill(app, window);
}

fn load_older(app: &App) {
    let session = session();
    app.engine.borrow_mut().load_older_publications(&session);
}

fn choose_kind(app: &App, window: &AppWindow, index: i32) {
    let kind = if index <= 0 {
        None
    } else {
        Kind::ALL.get(index as usize - 1).copied()
    };
    if index > Kind::ALL.len() as i32 {
        return;
    }
    close_player(window);
    let session = session();
    PANEL.with_borrow_mut(|panel| panel.kind = kind);
    app.engine.borrow_mut().set_publication_kind(&session, kind);
    window.global::<PublicationsBridge>().set_selected(0);
    PANEL.with_borrow_mut(|panel| {
        panel.selected.clear();
        panel.armed_delete = None;
    });
    fill(app, window);
}

// ---- the image viewer ----------------------------------------------------------

fn show_images(app: &App, window: &AppWindow) {
    let bridge = window.global::<PublicationsBridge>();
    let session = session();
    let viewing = bridge.get_viewing();
    let keys = PANEL.with(|p| p.borrow().viewer.clone());
    let items: Vec<(Publication, String, bool)> = read(app, &session, |port| {
        let items = keys.iter().filter_map(|key| port.publications(&session).iter().find(|item| item.key == *key));
        items.map(|item| {
            let source = port.publication_image(&session, &item.asset_id).unwrap_or_default().to_owned();
            (item.clone(), source, presenter::image_coming(port, &session, item))
        }).collect()
    });
    let images: Vec<MessageImage> = items
        .iter()
        .enumerate()
        .map(|(index, (item, source, coming))| {
            let picture = if index as i32 == viewing && !source.is_empty() {
                picture(source, FULL_SIDE)
            } else if source.is_empty() && !coming {
                Picture::Failed
            } else {
                Picture::Decoding
            };
            MessageImage {
                url: item.media_path().unwrap_or_default().into(),
                alt: item.title.as_str().into(),
                loaded: matches!(picture, Picture::Ready(_)),
                failed: matches!(picture, Picture::Failed),
                foreign: false,
                image: match picture {
                    Picture::Ready(image) => image,
                    _ => slint::Image::default(),
                },
            }
        })
        .collect();
    crate::model_sync::sync_model_rc(&bridge.get_images(), images, |m| bridge.set_images(m));
}

fn open_image(app: &App, window: &AppWindow, index: usize) {
    let (keys, at) = PANEL.with(|p| {
        let panel = p.borrow();
        let images: Vec<&Publication> = panel
            .shown
            .iter()
            .filter(|item| item.kind == Kind::Image)
            .collect();
        let key = panel
            .shown
            .get(index)
            .map(|item| item.key.clone())
            .unwrap_or_default();
        (
            images.iter().map(|item| item.key.clone()).collect::<Vec<_>>(),
            images.iter().position(|item| item.key == key),
        )
    });
    let Some(at) = at else { return };
    PANEL.with(|p| p.borrow_mut().viewer = keys);
    let bridge = window.global::<PublicationsBridge>();
    bridge.set_viewing(at as i32);
    show_images(app, window);
}

fn move_image(app: &App, window: &AppWindow, delta: i32) {
    let bridge = window.global::<PublicationsBridge>();
    let count = PANEL.with(|p| p.borrow().viewer.len()) as i32;
    if count == 0 || bridge.get_viewing() < 0 {
        return;
    }
    let next = (bridge.get_viewing() + delta).clamp(0, count - 1);
    bridge.set_viewing(next);
    let key = PANEL
        .with(|p| p.borrow().viewer.get(next as usize).cloned())
        .unwrap_or_default();
    if let Some(row) = PANEL.with(|p| p.borrow().shown.iter().position(|item| item.key == key)) {
        select(window, row as i32);
    }
    show_images(app, window);
}

fn close_image(window: &AppWindow) {
    let bridge = window.global::<PublicationsBridge>();
    bridge.set_viewing(-1);
    crate::model_sync::clear_model_rc(&bridge.get_images(), |m| bridge.set_images(m));
    PANEL.with(|p| p.borrow_mut().viewer.clear());
}

// ---- opening -------------------------------------------------------------------

/// The same for what an organization keeps, which has no publisher here.
fn play_shared(app: &App, window: &AppWindow, item: &Publication) {
    let shown = rows::shown(&item.artifact_id);
    let request = {
        let engine = app.engine.borrow();
        engine.artifact_row(&shown).and_then(|row| crate::artifacts_view::request_for_row(&engine, &row))
    };
    let Some(request) = request else { return crate::artifacts_view::unavailable(app) };
    if crate::playback::restore_if_same(&request.session, &request.key, &request.path, request.kind) {
        return;
    }
    if crate::playback::open_publication(app, Some(&shown), request) {
        window.global::<PublicationsBridge>().set_playing(true);
    }
}

fn play(app: &App, window: &AppWindow, item: &Publication) {
    if names_shared(&item.artifact_id) {
        return play_shared(app, window, item);
    }
    let Some(path) = item.media_path() else {
        eprintln!("clarp-slint: {} names no published file to play", item.key);
        return;
    };
    let session = session();
    let identity = crate::artifacts_view::publication_key(&app.engine.borrow(), &session, item);
    let Some((key, card)) = identity else {
        crate::artifacts_view::unavailable(app);
        return;
    };
    let kind = if item.kind == Kind::Video {
        crate::playback::Kind::Video
    } else {
        crate::playback::Kind::Audio
    };
    if crate::playback::restore_if_same(&session, &key, &path, kind) { return; }
    if !crate::playback::open_publication(
        app,
        card.as_deref(),
        crate::playback::Request {
            key,
            session,
            kind,
            path,
            title: item.title.clone(),
            filename: item.file_name.clone(),
            poster: None,
            duration_ms: item.duration_ms,
            autoplay: true,
        },
    ) { return; }
    window.global::<PublicationsBridge>().set_playing(true);
}

pub(crate) fn close_player(window: &AppWindow) {
    let bridge = window.global::<PublicationsBridge>();
    if bridge.get_playing() {
        crate::playback::close();
        bridge.set_playing(false);
        if crate::app().is_some_and(|app| is_open(&app)) {
            crate::playback::prepare();
        }
    }
}

fn player_key(chord: &str) -> Option<(String, bool)> {
    use slint::platform::Key;
    let (shift, key) = chord
        .strip_prefix("Shift+")
        .map_or((false, chord), |rest| (true, rest));
    let named = |k: Key| slint::SharedString::from(k).to_string();
    let text = match key {
        "Space" => " ".to_owned(),
        "Escape" => named(Key::Escape),
        "Left" => named(Key::LeftArrow),
        "Right" => named(Key::RightArrow),
        "Up" => named(Key::UpArrow),
        "Down" => named(Key::DownArrow),
        "Home" => named(Key::Home),
        "End" => named(Key::End),
        letter if letter.len() == 1 && letter.as_bytes()[0].is_ascii_alphabetic() => {
            letter.to_ascii_lowercase()
        }
        _ => return None,
    };
    Some((text, shift))
}

fn activate(app: &App, window: &AppWindow, index: i32) {
    let Some(item) = PANEL.with(|p| p.borrow().shown.get(index as usize).cloned()) else {
        return;
    };
    select(window, index);
    match item.kind {
        Kind::Image => open_image(app, window, index as usize),
        Kind::Video | Kind::Audio => play(app, window, &item),
        _ if item.artifact_id.is_empty() => {}
        _ if names_shared(&item.artifact_id) => {
            things::open(app, window, &item.artifact_id);
        }
        _ => {
            let session = session();
            let row = app.engine.borrow().publication_artifact(&item.artifact_id, &session);
            let Some(row) = row else { return };
            crate::artifacts_view::open_row(app, window, &item.artifact_id, row);
            let over = app.overlay.borrow().clone();
            PANEL.with(|p| p.borrow_mut().returning = !over.is_empty() && over != OVERLAY);
        }
    }
    if is_open(app) {
        fill(app, window);
    }
}

// ---- the keyboard --------------------------------------------------------------

pub fn hints(window: &AppWindow) -> Vec<crate::Hint> {
    let bridge = window.global::<PublicationsBridge>();
    presenter::shortcut_hints(bridge.get_playing(), bridge.get_viewing() >= 0)
        .into_iter()
        .map(|(keys, label)| crate::Hint {
            keys: keys.into(),
            label: label.into(),
        })
        .collect()
}

pub fn key(app: &Rc<App>, window: &AppWindow, chord: &str) -> bool {
    let bridge = window.global::<PublicationsBridge>();
    if bridge.get_playing() {
        let used =
            player_key(chord).is_some_and(|(text, shift)| crate::playback::key_pressed(&text, shift));
        if !used && matches!(chord, "Escape" | "Q" | "Backspace") {
            close_player(window);
        }
        if !crate::playback::active() {
            bridge.set_playing(false);
        }
        return true;
    }
    if bridge.get_viewing() >= 0 {
        match chord {
            "Left" | "H" | "K" | "Up" | "PageUp" => move_image(app, window, -1),
            "Right" | "L" | "J" | "Down" | "PageDown" | "Space" => move_image(app, window, 1),
            "Home" => move_image(app, window, -i32::MAX / 2),
            "End" | "Shift+G" => move_image(app, window, i32::MAX / 2),
            "Escape" | "Q" | "Return" | "Backspace" => close_image(window),
            _ => {}
        }
        return true;
    }
    let count = PANEL.with(|p| p.borrow().shown.len()) as i32;
    let at = bridge.get_selected();
    let (has_more, chosen) = read(app, &session(), |port| {
        let state = port.publications_state(&session());
        (state.has_more, state.kind)
    });
    match crate::keymap::local_action("publications", chord).unwrap_or(chord) {
        "Down" | "J" => {
            if at + 1 >= count && has_more {
                load_older(app);
            }
            select(window, at + 1);
        }
        "Up" | "K" => select(window, at - 1),
        "PageDown" => {
            if at + PAGE_ROWS >= count && has_more {
                load_older(app);
            }
            select(window, at + PAGE_ROWS);
        }
        "PageUp" => select(window, at - PAGE_ROWS),
        "Home" | "G" => select(window, 0),
        "End" | "Shift+G" => {
            if has_more {
                load_older(app);
            }
            select(window, count - 1);
        }
        "Return" | "O" | "Space" => activate(app, window, at),
        "Delete" => delete_row(app, window, at),
        "refresh" => {
            close_player(window);
            load(app, &session());
        }
        "Tab" | "Shift+Tab" => {
            let next = presenter::cycle_kind_index(chosen, chord == "Tab");
            choose_kind(app, window, next);
        }
        "escape" => {
            let had_armed = PANEL.with(|p| p.borrow_mut().armed_delete.take().is_some());
            if had_armed {
                fill(app, window);
            } else {
                close(app, window);
            }
        }
        digit if digit.len() == 1 && digit.as_bytes()[0].is_ascii_digit() => {
            let index = i32::from(digit.as_bytes()[0] - b'0');
            if index > Kind::ALL.len() as i32 {
                return false;
            }
            choose_kind(app, window, index);
        }
        _ => return false,
    }
    crate::pump_now(app);
    true
}

pub fn wire(window: &AppWindow) {
    fn with(act: impl FnOnce(&Rc<App>, &AppWindow)) {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            act(&app, &window);
            crate::pump_now(&app);
        }
    }
    let bridge = window.global::<PublicationsBridge>();
    bridge.bind_close(|| with(|app, window| close(app, window)));
    bridge.bind_open(|session| with(|app, window| open(app, window, &session)));
    bridge.bind_choose_filter(|index| with(|app, window| choose_kind(app, window, index)));
    bridge.bind_activate(|index| with(|app, window| activate(app, window, index)));
    bridge.bind_delete(|index| with(|app, window| delete_row(app, window, index)));
    bridge.bind_cancel_delete(|| with(|app, window| cancel_delete(app, window)));
    bridge.bind_load_older(|| with(|app, _| load_older(app)));
    bridge.bind_reload(|| {
        with(|app, window| {
            close_player(window);
            load(app, &session());
        })
    });
    bridge.bind_move_image(|delta| with(|app, window| move_image(app, window, delta)));
    bridge.bind_close_image(|| with(|_, window| close_image(window)));
    bridge.bind_close_player(|| with(|_, window| close_player(window)));
}
