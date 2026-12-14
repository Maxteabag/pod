//! The reading measure can be smaller than the composer's controls even on
//! a wide screen. Exercise the real input and inspect the pixels it can show.
//! Send in Mike's chat to leave Rachel's two font samples intact for restart.

use std::{
    cell::{Cell, OnceCell},
    env,
    ops::ControlFlow,
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use clarp_core::{prefs, settings::shared_filesystem_key};
use i_slint_backend_testing::AccessibleRole;
use i_slint_core::{
    accessibility::AccessibleStringProperty,
    item_tree::{ItemRc, ParentItemTraversalMode},
    items::{Clip, Flickable, TextInput},
    window::WindowInner,
};
use image::{DynamicImage, GrayImage, imageops::FilterType};
use serde_json::Value;
use slint::{ComponentHandle, LogicalSize, Model, PhysicalSize, platform::Key};

use super::{TACTILE, family, size, theme_family};
use crate::e2e::{
    Rect, Stage, app_now, check, click_at, native_ui_checks::element, posts, rect, row_overlap_checks::rows_from_top,
    sends, shot, url_host, view, within,
};
use crate::{App, AppWindow, Design, Look, headless};

const CHAT: &str = "mike";
const DRAFT: &str = "Meet  pm";
const GAP: usize = "Meet ".len();
// Enough for this single-line edit in the bundled 9px reading face.
const MIN_INPUT: f32 = 48.;

fn fixture(app: &App) -> bool {
    let (Some(log), Some(photo)) = (env::var_os("CLARP_TEST_HOST_LOG"), env::var_os("CLARP_TEST_ATTACH_FILE")) else {
        return false;
    };
    let (log, photo) = (PathBuf::from(log), PathBuf::from(photo));
    let engine = app.engine.borrow();
    url_host(engine.base_url()).is_some()
        && env::var("CLARP_TOKEN").as_deref() == Ok("probe-token")
        && log.is_file()
        && photo == log.with_file_name("photo.png")
        && photo.is_file()
}

// Restore absence as well as values. Standard mode also updates the legacy
// Vim key. Loopback defaults to shared files, so force a real fixture upload.
struct Run {
    size: PhysicalSize,
    keys: Vec<(String, Option<Value>)>,
    aborted: Cell<bool>,
}

impl Run {
    fn save(app: &App, w: &AppWindow) -> Self {
        let engine = app.engine.borrow();
        let shared = shared_filesystem_key(engine.base_url());
        let keys = [
            prefs::THEME_KEY,
            prefs::FONT_OVERRIDES_KEY,
            prefs::INTERACTION_MODE_KEY,
            prefs::VIM_KEY,
            "typography/measure",
            "conversation/chatZoom",
            "explorer/compact",
            &shared,
        ]
        .into_iter()
        .map(|key| (key.to_owned(), engine.settings().get(key).cloned()))
        .collect();
        Self { size: w.window().size(), keys, aborted: Cell::new(false) }
    }

    fn restore(&self, app: &App, w: &AppWindow) {
        {
            let mut engine = app.engine.borrow_mut();
            for (key, value) in &self.keys {
                match value {
                    Some(value) => engine.settings_mut().set(key, value.clone()),
                    None => engine.settings_mut().remove(key),
                }
            }
            engine.reload_preferences();
        }
        w.window().set_size(self.size);
        app.refresh(&[clarp_engine::Change::Preferences, clarp_engine::Change::Panes]);
        w.invoke_chat_chosen("rachel".into());
        app.focus_composer();
    }
}

pub(super) fn append(stages: &mut Vec<Stage>, out: String) {
    let original = Rc::new(OnceCell::new());
    let setup = original.clone();
    stages.push((
        "small reading measure",
        Box::new(move |app, w, _| {
            if !fixture(app) {
                check(false, "editor sends require check.sh's loopback fake Host, log and photo");
                return true;
            }
            setup.get_or_init(|| Run::save(app, w));
            app.engine.borrow_mut().set_reading_theme(TACTILE);
            app.engine.borrow_mut().set_shared_filesystem(false);
            crate::pump();
            for (key, value) in
                [("interactionmode", "standard"), ("fontsize", "9"), ("measure", "40"), ("chatzoom", "60")]
            {
                crate::look::set_pref(&app_now(), w, key, value);
            }
            w.invoke_chat_chosen(CHAT.into());
            true
        }),
    ));
    let layouts =
        [("wide", 1280., false, ["1", "2"]), ("compact", 520., true, ["3", "4"]), ("narrow", 520., false, ["5", "6"])];
    for (layout, width, compact, digits) in layouts {
        for (photo, digit) in [(false, digits[0]), (true, digits[1])] {
            let kind = if photo { "photo" } else { "plain" };
            let name = format!("fonts-editor-{layout}-{kind}");
            stages.push(trial(&out, name, width, compact, photo, digit, original.clone()));
        }
    }
    let mut restored = false;
    stages.push((
        "restore font fixture",
        Box::new(move |app, w, _| {
            let Some(original) = original.get() else { return true };
            if !restored {
                original.restore(app, w);
                restored = true;
                return false;
            }
            let engine = app.engine.borrow();
            if !original.aborted.get() {
                check(
                    sends().len() == 2 * layouts.len() && posts("/upload").len() == layouts.len(),
                    "each layout submitted exactly two messages and one photo",
                );
            }
            check(
                original.keys.iter().all(|(key, old)| engine.settings().get(key) == old.as_ref())
                    && w.window().size() == original.size
                    && app.active_session() == "rachel"
                    && engine.draft(CHAT).is_empty()
                    && engine.attachments(CHAT).is_empty()
                    && engine.reading_theme() == "hacker"
                    && family(w) == "DejaVu Sans Mono"
                    && size(w) == 16.,
                "restored all editor preferences, window size, Rachel and Hacker for the restart",
            );
            true
        }),
    ));
}

fn bounds(item: &ItemRc) -> Rect {
    let g = item.geometry();
    let p = item.map_to_window(g.origin);
    (p.x, p.y, g.size.width, g.size.height)
}

fn intersection(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a.0.max(b.0), a.1.max(b.1));
    (x, y, ((a.0 + a.2).min(b.0 + b.2) - x).max(0.), ((a.1 + a.3).min(b.1 + b.3) - y).max(0.))
}

fn disjoint(a: Rect, b: Rect) -> bool {
    let (_, _, width, height) = intersection(a, b);
    width == 0. || height == 0.
}

fn area(id: &str) -> Option<Rect> {
    element(id).as_ref().map(rect)
}

fn ancestors(item: ItemRc) -> impl Iterator<Item = ItemRc> {
    std::iter::successors(Some(item), |i| i.parent_item(ParentItemTraversalMode::StopAtPopups))
}

fn clipped(item: ItemRc, surface: Rect) -> Option<Rect> {
    let mut visible = intersection(surface, bounds(&item));
    for parent in ancestors(item) {
        if !parent.is_visible() {
            return None;
        }
        if parent.downcast::<Flickable>().is_some() || parent.downcast::<Clip>().is_some_and(|c| c.as_pin_ref().clip())
        {
            visible = intersection(visible, bounds(&parent));
        }
    }
    Some(visible)
}

// The hidden non-image file row has the same label as the thumbnail's
// corner button. Only accept the visible target inside the chip scroller.
fn remove_button(w: &AppWindow, surface: Rect) -> Option<Rect> {
    let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    root.visit_descendants(|item| {
        if item.accessible_string_property(AccessibleStringProperty::Label).as_deref() == Some("Remove photo.png")
            && let Some(r) = clipped(item.clone(), surface)
            && r.2 >= 16.
            && r.3 >= 16.
        {
            return ControlFlow::Break(r);
        }
        ControlFlow::Continue(())
    })
}

// Start at the actual keyboard focus. A placeholder, cached message, field
// behind a clip, or accessible wrapper alone must never satisfy this probe.
fn field(w: &AppWindow, surface: Rect, draft: &str, at: usize, name: &str) -> Option<Rect> {
    let inner = WindowInner::from_pub(w.window());
    let focus = inner.focus_item.borrow().upgrade()?;
    let input = focus.downcast::<TextInput>()?;
    let input = input.as_pin_ref();
    let editor = ancestors(focus.clone()).find(|item| {
        item.accessible_string_property(AccessibleStringProperty::Id).as_deref() == Some("composer-editor")
    })?;
    let editor = bounds(&editor);
    let visible = intersection(clipped(focus.clone(), surface)?, editor);
    let caret = input.selection_anchor_and_cursor();
    check(
        !input.read_only()
            && input.text() == draft
            && caret == (at, at)
            && input.font_size().get() == 9.
            && input.font_family() == family(w).as_str()
            && element("composer-editor").is_some_and(|e| {
                e.accessible_role() == Some(AccessibleRole::TextInput)
                    && e.accessible_value().is_some_and(|s| s == draft)
            }),
        &format!("{name} focused editor shows {draft:?}, caret {caret:?} expected {at}"),
    );
    // Require a line inside the scroll viewport as well as the outer hit area.
    check(
        visible.2 >= MIN_INPUT && visible.3 >= 9. && editor.3 >= 32. && within(&editor, &surface),
        &format!("{name} usable editor {editor:?}, clipped input {visible:?}, surface {surface:?}"),
    );
    Some(visible)
}

fn controls(app: &App, w: &AppWindow, name: &str, photo: bool) -> Option<()> {
    let surface = area(&format!("composer-surface:{}", app.active_id()))?;
    let editor = area("composer-editor");
    let attach = element("composer-attach")?;
    // The previous trial's send can leave the agent working during the next edit.
    let (expected, absent) = if view().busy {
        ("composer-stop", "composer-voice")
    } else {
        ("composer-voice", "composer-stop")
    };
    let action = element(expected)?;
    check(element("composer-send").is_none() && element(absent).is_none(), &format!("{name} only {expected} on the right"));
    let (a, s) = (rect(&attach), rect(&action));
    let size = w.window().size().to_logical(w.window().scale_factor());
    let screen = (0., 0., size.width, size.height);
    let lane = rows_from_top().last().and_then(|(id, _)| area(&format!("row:{id}")));
    check(
        lane.is_some_and(|r| (r.0 - surface.0).abs() <= 1.25 && (r.0 + r.2 - surface.0 - surface.2).abs() <= 1.25),
        &format!("{name} transcript {lane:?} and composer {surface:?} share both edges"),
    );
    check(
        within(&surface, &screen)
            && disjoint(a, s)
            && [attach, action].iter().all(|button| {
                let b = rect(button);
                b.2 >= 32.
                    && b.3 >= 32.
                    && within(&b, &surface)
                    && button.accessible_role() == Some(AccessibleRole::Button)
                    && button.accessible_label().is_some_and(|l| !l.is_empty())
                    && editor.is_some_and(|e| disjoint(e, b))
            }),
        &format!("{name} separate on-screen Attach {a:?}, editor {editor:?} and {expected} {s:?}"),
    );
    if photo {
        let remove = remove_button(w, surface);
        check(
            remove.is_some_and(|r| disjoint(r, a) && disjoint(r, s) && editor.is_some_and(|e| disjoint(r, e))),
            &format!("{name} photo has a reachable Remove button {remove:?}"),
        );
    }
    Some(())
}

fn crop(frame: &DynamicImage, r: Rect, scale: f32) -> Option<DynamicImage> {
    let (x, y) = ((r.0 * scale).ceil() as u32, (r.1 * scale).ceil() as u32);
    let right = (((r.0 + r.2) * scale).floor() as u32).min(frame.width());
    let bottom = (((r.1 + r.3) * scale).floor() as u32).min(frame.height());
    (right > x && bottom > y).then(|| frame.crop_imm(x, y, right - x, bottom - y))
}

fn save(w: &AppWindow, path: &str) -> Option<(DynamicImage, Rect)> {
    let file = format!("{path}.png");
    let frame = match headless::save_frame(&file).and_then(|_| image::open(&file).map_err(|e| e.to_string())) {
        Ok(frame) => frame,
        Err(e) => {
            check(false, &format!("capture {file}: {e}"));
            return None;
        }
    };
    let screen = w.window().size();
    check(
        frame.width() == screen.width && frame.height() == screen.height,
        &format!("{file} matches the current window"),
    );
    let surface = area(&format!("composer-surface:{}", app_now().active_id()));
    let scale = w.window().scale_factor();
    let Some(panel) = surface.and_then(|r| crop(&frame, r, scale)) else {
        check(false, &format!("{path} missing on-screen composer"));
        return None;
    };
    let detail = panel.resize_exact(panel.width() * 2, panel.height() * 2, FilterType::Nearest);
    check(detail.save(format!("{path}-2x.png")).is_ok(), &format!("captured {file} and composer detail"));
    Some((frame, surface?))
}

fn capture(w: &AppWindow, path: &str, draft: &str, at: usize) -> Option<GrayImage> {
    let (frame, surface) = save(w, path)?;
    let scale = w.window().scale_factor();
    let pixels =
        field(w, surface, draft, at, path).and_then(|r| crop(&frame, r, scale)).map(|region| region.into_luma8());
    // Light text on Tactile's recessed dark well. Count occupied columns
    // inside the input, so neither a cursor nor a bright button can pass.
    let columns = pixels
        .as_ref()
        .map_or(0, |p| (0..p.width()).filter(|&x| (0..p.height()).any(|y| p.get_pixel(x, y)[0] >= 100)).count());
    check(columns as f32 >= 12. * scale, &format!("{path} clipped draft ink spans {columns} columns"));
    pixels
}

// Only the insertion point moves between these two frames. Look for a
// new vertical stroke in the gap. The bundled 9px face advances "Meet "
// by about 25px. Leave room for raster rounding and glyph positioning.
fn caret_visible(before: &GrayImage, moved: &GrayImage, scale: f32) -> bool {
    before.dimensions() == moved.dimensions()
        && (0..moved.width()).any(|x| {
            let logical = x as f32 / scale;
            (17.0..32.0).contains(&logical)
                && (0..moved.height())
                    .filter(|&y| moved.get_pixel(x, y)[0].saturating_sub(before.get_pixel(x, y)[0]) >= 60)
                    .count() as f32
                    >= 4. * scale
        })
}

fn configured(app: &App, w: &AppWindow, width: f32, compact: bool) -> bool {
    let engine = app.engine.borrow();
    let look = w.global::<Look>();
    let logical = w.window().size().to_logical(w.window().scale_factor());
    engine.reading_theme() == TACTILE
        && w.global::<Design>().get_tactile()
        && family(w) == theme_family(TACTILE)
        && size(w) == 9.
        && prefs::number_of(engine.settings(), "measure") == 40.
        && (look.get_measure() - 180.).abs() < 0.1
        && (look.get_zoom() - 0.6).abs() < 0.001
        && !look.get_keyboard_focus()
        && w.get_sidebar_visible()
        && w.get_explorer_compact() == compact
        && (logical.width - width).abs() <= 1.
        && !engine.shared_filesystem()
}

fn photo_ready() -> bool {
    let pane = view();
    pane.can_send
        && pane.attachments.row_count() == 1
        && pane
            .attachments
            .row_data(0)
            .is_some_and(|c| c.status == "ready" && c.name == "photo.png" && c.thumbnail.size().width > 0)
}

#[derive(Debug, Clone, Copy)]
enum Step {
    Resize,
    Focus,
    Upload,
    Empty,
    Click(Rect),
    Type,
    Move,
    Insert,
    Submit,
    Confirm,
}

// No visual condition is a prerequisite for typing. In particular, on a
// collapsed field still capture the draft, perform the edit and log the
// actual send. Bound asynchronous waits locally so cleanup always runs.
fn trial(
    out: &str,
    name: String,
    width: f32,
    compact: bool,
    photo: bool,
    digit: &'static str,
    original: Rc<OnceCell<Run>>,
) -> Stage {
    let out = out.to_owned();
    let path = format!("{out}/{name}");
    let edited = format!("Meet {digit} pm");
    let wire = if photo { format!("{edited} /srv/uploads/photo.png") } else { edited.clone() };
    let echo = format!("Echo: {wire}");
    let mut step = Step::Resize;
    let mut frame = 0;
    let mut since = Duration::ZERO;
    let mut before = None;
    let mut sent = 0;
    let mut uploaded = 0;
    (
        "edit at 9px, 40ch, 60%",
        Box::new(move |app, w, elapsed| {
            let Some(run) = original.get().filter(|run| !run.aborted.get()) else {
                return true;
            };
            // Abandon dependent stages once if the fixture, input or Host fails.
            // A visual failure alone leaves the other dimensions runnable.
            let abort = |reason: &str| {
                run.aborted.set(true);
                check(
                    false,
                    &format!("{name} {reason}, active {:?}, draft {:?}", app.active_session(), app.active_draft()),
                );
                shot(&out, &format!("{name}-failed"));
                if app.active_session() == CHAT {
                    app.set_draft_at(&app.active_id(), "", 0);
                    for chip in view().attachments.iter() {
                        w.invoke_remove_attachment(app.active_id(), chip.id);
                    }
                }
                true
            };
            let age = elapsed - since;
            if elapsed > Duration::from_secs(11) || age > Duration::from_secs(5) {
                return abort(&format!("stalled at {step:?}"));
            }
            if headless::frames_drawn() <= frame {
                return false;
            }
            step = match step {
                Step::Resize => {
                    w.window().set_size(LogicalSize::new(width, 800.));
                    crate::look::set_pref(&app_now(), w, "compactexplorer", if compact { "on" } else { "off" });
                    app.focus_composer();
                    Step::Focus
                }
                Step::Focus => {
                    if age < Duration::from_millis(400)
                        || app.active_session() != CHAT
                        || !app.active_report().composer_focused
                        || app.engine.borrow().conversation(CHAT).is_none_or(|c| c.loading() || c.is_empty())
                    {
                        return false;
                    }
                    if !configured(app, w, width, compact) {
                        let look = w.global::<Look>();
                        return abort(&format!(
                            "unexpected setup, font {} {}, measure {}, zoom {}, compact {}",
                            family(w),
                            size(w),
                            look.get_measure(),
                            look.get_zoom(),
                            w.get_explorer_compact()
                        ));
                    }
                    check(true, &format!("{name} Tactile, Standard, 9px, explicit 40ch, 60%, {width}px"));
                    if !app.active_draft().is_empty() || view().attachments.row_count() != 0 {
                        return abort("expected a clean composer");
                    }
                    sent = sends().len();
                    uploaded = posts("/upload").len();
                    if photo {
                        headless::press_with(&[Key::Control, Key::Shift], "O");
                        Step::Upload
                    } else {
                        Step::Empty
                    }
                }
                Step::Upload => {
                    if !photo_ready() {
                        return false;
                    }
                    let uploads = posts("/upload");
                    check(
                        uploads.len() == uploaded + 1
                            && uploads[uploaded]["body"]["session"] == CHAT
                            && uploads[uploaded]["body"]["name"] == "photo.png"
                            && uploads[uploaded]["body"]["size"].as_u64().is_some_and(|n| n > 0),
                        &format!("{name} fake Host received one photo for Mike and its thumbnail is ready"),
                    );
                    Step::Empty
                }
                Step::Empty => {
                    let _ = save(w, &format!("{path}-empty"));
                    let editor = area("composer-editor");
                    let usable = editor.filter(|e| e.2 >= MIN_INPUT && e.3 >= 32.);
                    check(usable.is_some(), &format!("{name} empty editor is usable {editor:?}"));
                    if let Some(hit) = usable {
                        headless::press(Key::Escape);
                        Step::Click(hit)
                    } else {
                        Step::Type
                    }
                }
                Step::Click(hit) => {
                    if !app.active_report().transcript_focused && age < Duration::from_secs(1) {
                        return false;
                    }
                    check(app.active_report().transcript_focused, &format!("{name} Escape left the editor"));
                    click_at(w, hit.0 + hit.2 / 2., hit.1 + hit.3 / 2.);
                    Step::Type
                }
                Step::Type => {
                    if !app.active_report().composer_focused && age < Duration::from_secs(1) {
                        return false;
                    }
                    if app.active_session() != CHAT || !app.active_report().composer_focused {
                        return abort("the editor did not take the keyboard");
                    }
                    headless::type_text(DRAFT);
                    Step::Move
                }
                Step::Move => {
                    before = capture(w, &format!("{path}-before"), DRAFT, DRAFT.len());
                    if app.active_draft() != DRAFT {
                        return abort("typing did not reach the composer");
                    }
                    for _ in GAP..DRAFT.len() {
                        headless::press(Key::LeftArrow);
                    }
                    Step::Insert
                }
                Step::Insert => {
                    let moved = capture(w, &format!("{path}-caret"), DRAFT, GAP);
                    if let Some((first, second)) = before.as_ref().zip(moved.as_ref()) {
                        let visible = caret_visible(first, second, w.window().scale_factor());
                        // The cursor blinks. Accept any rendered on-phase.
                        if !visible && age < Duration::from_millis(1200) {
                            return false;
                        }
                        check(visible, &format!("{name} caret appears between the words"));
                    }
                    headless::press(digit);
                    Step::Submit
                }
                Step::Submit => {
                    let after = capture(w, &format!("{path}-after"), &edited, GAP + 1);
                    if let Some((first, last)) = before.as_ref().zip(after.as_ref()) {
                        let changed = (0..first.width().min(last.width()))
                            .filter(|&x| {
                                (0..first.height().min(last.height()))
                                    .any(|y| first.get_pixel(x, y)[0].abs_diff(last.get_pixel(x, y)[0]) >= 60)
                            })
                            .count();
                        check(
                            changed as f32 >= 5. * w.window().scale_factor(),
                            &format!("{name} edit repainted {changed} columns beyond a lone caret"),
                        );
                    }
                    let Some(()) = controls(app, w, &name, photo) else {
                        return abort("missing the composer surface, Attach or expected right action");
                    };
                    if app.active_session() != CHAT
                        || app.active_draft() != edited
                        || app.engine.borrow().draft(CHAT) != edited
                        || photo != photo_ready()
                        || view().attachments.row_count() != usize::from(photo)
                        || sends().len() != sent
                    {
                        return abort("wrong draft, destination, attachment or premature send");
                    }
                    headless::press(Key::Return);
                    Step::Confirm
                }
                Step::Confirm => {
                    let requests = sends();
                    if requests.len() == sent {
                        return false;
                    }
                    let exact = requests.len() == sent + 1
                        && requests[sent]["body"]["session"] == CHAT
                        && requests[sent]["body"]["text"] == wire
                        && requests[sent]["body"]["queue_if_busy"] == false
                        && posts("/upload").len() == uploaded + usize::from(photo);
                    if !exact {
                        return abort(&format!("expected one send of {wire:?}, saw {requests:?}"));
                    }
                    let echoed = app
                        .engine
                        .borrow()
                        .conversation(CHAT)
                        .is_some_and(|c| c.rows().iter().any(|m| m.role == "assistant" && m.text == echo));
                    if !echoed || !w.global::<crate::SendFlight>().get_phase().is_empty() {
                        return false;
                    }
                    check(true, &format!("{name} fake Host received one send and echoed {wire:?}"));
                    check(
                        app.active_draft().is_empty()
                            && app.engine.borrow().draft(CHAT).is_empty()
                            && view().attachments.row_count() == 0,
                        &format!("{name} cleared the draft and attachments"),
                    );
                    return true;
                }
            };
            since = elapsed;
            frame = headless::frames_drawn();
            false
        }),
    )
}
