//! Running the window without a display: Slint's software renderer into a
//! memory buffer, with our own event loop (so engine wakes and timers work),
//! for checks and screenshots. Nothing is shown on the user's desktop.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType};
use slint::platform::{EventLoopProxy, Platform, WindowAdapter, WindowEvent};
use slint::{EventLoopError, PhysicalSize, PlatformError, SharedString};

type Task = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Queue {
    tasks: Mutex<VecDeque<Task>>,
    ready: Condvar,
    quit: AtomicBool,
}

struct Headless {
    clipboard: RefCell<Option<String>>,
    window: Rc<MinimalSoftwareWindow>,
    queue: Arc<Queue>,
    size: (u32, u32),
}

struct Proxy(Arc<Queue>);

impl EventLoopProxy for Proxy {
    fn quit_event_loop(&self) -> Result<(), EventLoopError> {
        self.0.quit.store(true, Ordering::SeqCst);
        self.0.ready.notify_all();
        Ok(())
    }
    fn invoke_from_event_loop(&self, task: Box<dyn FnOnce() + Send>) -> Result<(), EventLoopError> {
        self.0.tasks.lock().map_err(|_| EventLoopError::EventLoopTerminated)?.push_back(task);
        self.0.ready.notify_all();
        Ok(())
    }
}

/// How headless frames are drawn (the frame-budget check): `partial`
/// repaints only what changed into the kept buffer, as the real window does;
/// `hz` above 0 draws at most that many frames a second, as a display's
/// frame callbacks allow. The default draws every frame whole, at once.
#[derive(Debug, Clone, Copy, Default)]
pub struct Pacing {
    pub partial: bool,
    pub hz: u32,
}

/// Sets how frames are drawn from now on.
pub fn pace(pacing: Pacing) {
    PACING.with(|p| p.set(pacing));
}

/// Next display tick measured against a fixed cadence. Paint and the
/// post-frame hook consume part of the interval. A slow paint skips ticks
/// instead of immediately rendering a burst of catch-up frames.
fn until_refresh(period: Duration, elapsed: Duration) -> Duration {
    let phase = elapsed.as_nanos() % period.as_nanos();
    period - Duration::from_nanos(phase as u64)
}

#[test]
fn refresh_budget_includes_paint_and_skips_elapsed_ticks() {
    let period = Duration::from_micros(8_333);
    assert_eq!(until_refresh(period, Duration::ZERO), period);
    assert_eq!(until_refresh(period, Duration::from_micros(3_000)), Duration::from_micros(5_333));
    assert_eq!(until_refresh(period, 2 * period + Duration::from_micros(500)), Duration::from_micros(7_833));
}

/// The next frame repaints the whole window (and is drawn even if nothing
/// changed): one full frame's cost.
pub fn full_frame() {
    FULL_NEXT.with(|f| f.set(true));
    if let Some(window) = window() {
        window.request_redraw();
    }
}

thread_local! {
    static PACING: Cell<Pacing> = const { Cell::new(Pacing { partial: false, hz: 0 }) };
    static LAST_DRAWN: Cell<Option<std::time::Instant>> = const { Cell::new(None) };
    /// Turns of the loop that had a due timer or a queued task: what wakes a
    /// real window's loop, without this one's own 16 ms poll.
    static WAKES: Cell<u64> = const { Cell::new(0) };
    static FULL_NEXT: Cell<bool> = const { Cell::new(false) };
    static WINDOW: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) };
    /// The last frame drawn (width, height, pixels) and how many so far.
    static FRAME: RefCell<(usize, usize, Vec<PremultipliedRgbaColor>, u64)> = const { RefCell::new((0, 0, Vec::new(), 0)) };
    static VERIFY: RefCell<Option<Verify>> = const { RefCell::new(None) };
    static AFTER_DISPATCH: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
    static AFTER_DRAW: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
}

/// Observe the bridge after the UI queue drains, before software rendering.
pub fn after_dispatch(hook: Option<Box<dyn Fn()>>) {
    AFTER_DISPATCH.with(|h| *h.borrow_mut() = hook);
}

/// Runs `hook` after every frame drawn from now on (None: no longer).
pub fn after_draw(hook: Option<Box<dyn Fn()>>) {
    AFTER_DRAW.with(|h| *h.borrow_mut() = hook);
}

/// Per-pixel contrast against the left edge of each scanline in a logical
/// rectangle. Read the current software frame without encoding a screenshot.
pub fn frame_ink((x, y, w, h): (f32, f32, f32, f32), scale: f32) -> Vec<u8> {
    FRAME.with_borrow(|(width, height, pixels, _)| {
        let left = (x * scale) as usize;
        let right = (((x + w) * scale) as usize).min(*width);
        let top = (y * scale) as usize;
        let bottom = (((y + h) * scale) as usize).min(*height);
        if left >= right || top >= bottom {
            return Vec::new();
        }
        let mut ink = Vec::with_capacity((right - left) * (bottom - top));
        for row in top..bottom {
            let start = row * (*width + MARGIN);
            let paper = pixels[start + left];
            ink.extend(pixels[start + left..start + right].iter().map(|p| {
                p.red.abs_diff(paper.red).max(p.green.abs_diff(paper.green)).max(p.blue.abs_diff(paper.blue))
            }));
        }
        ink
    })
}

/// How many pixels of the current frame inside a logical rectangle have
/// `color`, give or take a rounding of its blend.
pub fn frame_color((x, y, w, h): (f32, f32, f32, f32), scale: f32, color: slint::Color) -> usize {
    FRAME.with_borrow(|(width, height, pixels, _)| {
        let right = (((x + w) * scale) as usize).min(*width);
        let bottom = (((y + h) * scale) as usize).min(*height);
        let near = |a: u8, b: u8| a.abs_diff(b) <= 2;
        ((y * scale) as usize..bottom)
            .flat_map(|row| ((x * scale) as usize..right).map(move |column| (row, column)))
            .filter(|(row, column)| {
                let p = &pixels[row * (*width + MARGIN) + column];
                near(p.red, color.red()) && near(p.green, color.green()) && near(p.blue, color.blue())
            })
            .count()
    })
}

/// A partial frame that differs from a whole repaint of the same state:
/// what the screen showed was not what the window holds.
#[derive(Clone)]
pub struct Stale {
    /// The frame's number (`frames_drawn`).
    pub frame: u64,
    /// How many pixels differ, and the box around them (x, y, width,
    /// height, in physical pixels).
    pub pixels: u64,
    pub rect: [usize; 4],
}

impl std::fmt::Debug for Stale {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Stale")
            .field("frame", &self.frame)
            .field("pixels", &self.pixels)
            .field("rect", &self.rect)
            .finish()
    }
}

/// What the paint check found so far: partial frames compared, and those
/// that differed.
#[derive(Debug, Clone, Default)]
pub struct Paint {
    pub compared: u64,
    pub stale: Vec<Stale>,
}

struct Verify {
    found: Paint,
    /// The last frame was partial and left the renderer's cache as a
    /// partial frame does (a whole repaint empties it, and the next partial
    /// frame then repaints everything).
    primed: bool,
    /// Where the first stale frames are saved (partial and whole).
    out: Option<String>,
}

/// The paint check: from now on every other partial frame is repainted
/// whole into a scratch buffer and compared with what the partial repaint
/// left in the kept buffer, as the real window's buffer would show it. A
/// region the partial renderer did not know was dirty keeps an older
/// frame's pixels there: a flash of another scroll state. The first few
/// stale frames are saved in `out`. Off stops it.
pub fn verify_paint(on: bool, out: Option<String>) {
    VERIFY.with(|v| *v.borrow_mut() = on.then(|| Verify { found: Paint::default(), primed: false, out }));
}

/// What the paint check has found since it started.
pub fn paint() -> Paint {
    VERIFY.with(|v| v.borrow().as_ref().map(|v| v.found.clone()).unwrap_or_default())
}

fn verify(renderer: &slint::platform::software_renderer::SoftwareRenderer, shown: &[PremultipliedRgbaColor], width: usize, height: usize, stride: usize, full: bool, index: u64) {
    VERIFY.with(|v| {
        let mut v = v.borrow_mut();
        let Some(v) = v.as_mut() else { return };
        if full || !v.primed {
            v.primed = !full;
            return;
        }
        let mut whole = vec![PremultipliedRgbaColor::default(); shown.len()];
        renderer.set_repaint_buffer_type(RepaintBufferType::NewBuffer);
        let _ = renderer.render(&mut whole, stride);
        v.primed = false;
        v.found.compared += 1;
        let (mut pixels, mut left, mut top, mut right, mut bottom) = (0u64, usize::MAX, usize::MAX, 0, 0);
        for y in 0..height {
            for x in 0..width {
                let (a, b) = (shown[y * stride + x], whole[y * stride + x]);
                let near = |p: u8, q: u8| p.abs_diff(q) <= 2;
                if !(near(a.red, b.red) && near(a.green, b.green) && near(a.blue, b.blue) && near(a.alpha, b.alpha)) {
                    pixels += 1;
                    (left, top, right, bottom) = (left.min(x), top.min(y), right.max(x), bottom.max(y));
                }
            }
        }
        // A few pixels of antialiasing at a repaint's edge are not a flash.
        if pixels < 32 {
            return;
        }
        let stale = Stale { frame: index, pixels, rect: [left, top, right + 1 - left, bottom + 1 - top] };
        if let Some(out) = v.out.as_ref().filter(|_| v.found.stale.len() < 3) {
            for (name, pixels) in [("partial", shown), ("whole", &whole[..])] {
                let path = format!("{out}/stale-{index}-{name}.png");
                if let Err(error) = save_pixels(pixels, width, height, stride, &path) {
                    eprintln!("clarp-slint: {error}");
                }
            }
        }
        v.found.stale.push(stale);
    });
}

fn save_pixels(pixels: &[PremultipliedRgbaColor], width: usize, height: usize, stride: usize, path: &str) -> Result<(), String> {
    let mut image = image::RgbaImage::new(width as u32, height as u32);
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        let color = pixels[y as usize * stride + x as usize];
        *pixel = image::Rgba([color.red, color.green, color.blue, 255]);
    }
    image.save(path).map_err(|e| format!("cannot save {path}: {e}"))
}

// Give the floating player its own software window. Reusing the primary
// adapter would replace the very surface this check should keep interactive.
thread_local! {
    static BUILDING_SECONDARY: Cell<bool> = const { Cell::new(false) };
    static SECONDARY: RefCell<std::rc::Weak<MinimalSoftwareWindow>> = const { RefCell::new(std::rc::Weak::new()) };
}

pub(crate) fn with_secondary<R>(make: impl FnOnce() -> R) -> R {
    BUILDING_SECONDARY.with(|flag| flag.set(true));
    let result = make();
    BUILDING_SECONDARY.with(|flag| flag.set(false));
    result
}

pub(crate) fn save_secondary(path: &str) -> Result<(), String> {
    let other = SECONDARY.with(|slot| slot.borrow().upgrade()).ok_or("no second window")?;
    let size = other.size();
    let (width, height) = (size.width as usize, size.height as usize);
    let stride = width + MARGIN;
    let mut pixels = vec![PremultipliedRgbaColor::default(); stride * (height + MARGIN)];
    other.request_redraw();
    if !other.draw_if_needed(|renderer| { renderer.render(&mut pixels, stride); }) {
        return Err("no second frame".into());
    }
    save_pixels(&pixels, width, height, stride, path)
}

impl Platform for Headless {
    // A private clipboard lets focused TextInput controls handle real
    // Ctrl+C/V events without reading the machine's desktop clipboard.
    fn set_clipboard_text(&self, text: &str, kind: i_slint_core::platform::Clipboard) {
        if matches!(kind, i_slint_core::platform::Clipboard::DefaultClipboard) {
            self.clipboard.replace(Some(text.to_owned()));
        }
    }

    fn clipboard_text(&self, kind: i_slint_core::platform::Clipboard) -> Option<String> {
        match kind {
            i_slint_core::platform::Clipboard::DefaultClipboard => self.clipboard.borrow().clone(),
            _ => None,
        }
    }

    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        if BUILDING_SECONDARY.with(|flag| flag.replace(false)) {
            let player = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
            player.set_size(PhysicalSize::new(444, 290));
            SECONDARY.with(|slot| *slot.borrow_mut() = Rc::downgrade(&player));
            return Ok(player);
        }
        Ok(self.window.clone())
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        Some(Box::new(Proxy(self.queue.clone())))
    }

    fn run_event_loop(&self) -> Result<(), PlatformError> {
        self.window.set_size(PhysicalSize::new(self.size.0, self.size.1));
        self.window.dispatch_event(WindowEvent::WindowActiveChanged(true));
        let display_clock = std::env::var("CLARP_BUDGET_CLOCK").as_deref() == Ok("display");
        let mut origin = None;
        loop {
            let due = slint::platform::duration_until_next_timer_update().is_some_and(|left| left.is_zero());
            slint::platform::update_timers_and_animations();
            let tasks: Vec<Task> = match self.queue.tasks.lock() {
                Ok(mut tasks) => tasks.drain(..).collect(),
                Err(_) => return Err(PlatformError::Other("the event queue is poisoned".into())),
            };
            if due || !tasks.is_empty() {
                WAKES.with(|n| n.set(n.get() + 1));
            }
            for task in tasks {
                task();
            }
            if self.queue.quit.load(Ordering::SeqCst) {
                return Ok(());
            }
            AFTER_DISPATCH.with_borrow(|hook| {
                if let Some(hook) = hook {
                    hook();
                }
            });
            // No resize after a scale change here: the app's own
            // (`desktop::rescale`) must keep the window in its pixels, or this
            // renderer panics as the real window's does (the avatars check
            // scales to 1.5).
            let size = self.window.size();
            let (width, height) = (size.width as usize, size.height as usize);
            // The frame-budget check paces frames as a display does; the
            // others draw as soon as something asks.
            let pacing = PACING.with(Cell::get);
            let interval = (pacing.hz > 0).then(|| Duration::from_secs_f64(1.0 / f64::from(pacing.hz)))
                .filter(|period| !period.is_zero());
            if interval.is_none() { origin = None; }
            let since = LAST_DRAWN.with(Cell::get).map(|at| at.elapsed());
            let mut early = interval.zip(since).and_then(|(interval, since)| interval.checked_sub(since)).filter(|left| !left.is_zero());
            if early.is_none() {
                if display_clock && interval.is_some() {
                    origin.get_or_insert_with(std::time::Instant::now);
                }
                let finish_palette = crate::view::finish_palette_frame();
                let drew = self.window.draw_if_needed(|renderer| {
                    FRAME.with(|frame| {
                        let mut frame = frame.borrow_mut();
                        // A margin: at a fractional scale the renderer may round
                        // the window a pixel past its size. Saving crops it.
                        let stride = width + MARGIN;
                        let forced = FULL_NEXT.with(|f| f.replace(false));
                        let mut full = !pacing.partial || forced;
                        if frame.0 != width || frame.1 != height {
                            *frame = (width, height, vec![PremultipliedRgbaColor::default(); stride * (height + MARGIN)], frame.3);
                            full = true;
                        }
                        // Partial: only what changed is repainted into the kept
                        // buffer, as the real window's softbuffer does with a
                        // buffer age of one.
                        renderer.set_repaint_buffer_type(if full { RepaintBufferType::NewBuffer } else { RepaintBufferType::ReusedBuffer });
                        let started = std::time::Instant::now();
                        crate::platform::diagnostics::awake();
                        let region = renderer.render(&mut frame.2, stride);
                        let rects: Vec<[u32; 4]> = region.iter().map(|(at, size)| [at.x.max(0) as u32, at.y.max(0) as u32, size.width, size.height]).collect();
                        let painted: u64 = rects.iter().map(|r| u64::from(r[2]) * u64::from(r[3])).sum();
                        let dirty = (painted as f64 / (width.max(1) * height.max(1)) as f64).min(1.0) as f32;
                        crate::perf::drawn(started, dirty, rects);
                        frame.3 += 1;
                        let index = frame.3;
                        verify(renderer, &frame.2, width, height, stride, full, index);
                    });
                });
                if drew {
                    finish_palette();
                    // The dashcam records the frame as drawn, then the paint check
                    // (scroll-paint) looks at it.
                    crate::scroll_journal::frame_drawn();
                    AFTER_DRAW.with(|hook| {
                        if let Some(hook) = hook.borrow().as_ref() {
                            hook();
                        }
                    });
                    let finished = std::time::Instant::now();
                    let tick = if let (Some(start), Some(period)) = (origin, interval) {
                        let remaining = until_refresh(period, finished.duration_since(start));
                        early = Some(remaining);
                        finished - (period - remaining)
                    } else {
                        finished
                    };
                    LAST_DRAWN.with(|l| l.set(Some(tick)));
                }
            }
            let wait = slint::platform::duration_until_next_timer_update()
                .unwrap_or(Duration::from_millis(50))
                .min(Duration::from_millis(16))
                .min(early.unwrap_or(Duration::MAX));
            if let Ok(tasks) = self.queue.tasks.lock()
                && tasks.is_empty()
                && !self.queue.quit.load(Ordering::SeqCst)
            {
                let _ = self.queue.ready.wait_timeout(tasks, wait);
            }
        }
    }
}

/// The headless window's logical size and scale: 1280×800 at 1, unless
/// `CLARP_HEADLESS_SIZE` says otherwise ("1600x1000@1.5", as the
/// frame-budget check draws a laptop's panel).
pub fn size_from_env() -> (u32, u32, f32) {
    let Ok(value) = std::env::var("CLARP_HEADLESS_SIZE") else { return (1280, 800, 1.0) };
    let parsed = (|| {
        let (size, scale) = value.split_once('@').unwrap_or((value.as_str(), "1"));
        let (width, height) = size.split_once('x')?;
        Some((width.parse().ok()?, height.parse().ok()?, scale.parse().ok()?))
    })();
    parsed.unwrap_or_else(|| {
        eprintln!("clarp-slint: CLARP_HEADLESS_SIZE={value} is not WIDTHxHEIGHT[@SCALE]; drawing 1280x800");
        (1280, 800, 1.0)
    })
}

/// Installs the headless platform for a `width`×`height` logical window.
pub fn install(width: u32, height: u32, scale: f32) -> Result<(), String> {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: scale });
    WINDOW.with(|w| *w.borrow_mut() = Some(window.clone()));
    let size = ((width as f32 * scale) as u32, (height as f32 * scale) as u32);
    slint::platform::set_platform(Box::new(Headless { clipboard: RefCell::default(), window, queue: Arc::new(Queue::default()), size }))
        .map_err(|e| format!("cannot install the headless platform: {e}"))
}

fn window() -> Option<Rc<MinimalSoftwareWindow>> {
    WINDOW.with(|w| w.borrow().clone())
}

/// Presses and releases one key (a character, or a `slint::platform::Key`).
pub fn press(key: impl Into<SharedString>) {
    let Some(window) = window() else { return };
    let text: SharedString = key.into();
    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window.dispatch_event(WindowEvent::KeyReleased { text });
}

/// `key` with `modifiers` held (e.g. Control, Shift), as a keyboard sends it.
pub fn press_with(modifiers: &[slint::platform::Key], key: impl Into<SharedString>) {
    use crate::platform::keyboard::Modifiers;
    use slint::platform::Key;

    // Mirror winit's ModifiersChanged after each event. With just the key,
    // a long paint between modifier and shortcut looks like a lost release.
    // The held-key checks use hold/release to exercise that case separately.
    fn report(keys: &[Key]) {
        modifiers_changed(Modifiers {
            control: keys.iter().any(|k| matches!(k, Key::Control | Key::ControlR)),
            shift: keys.iter().any(|k| matches!(k, Key::Shift | Key::ShiftR)),
            alt: keys.iter().any(|k| matches!(k, Key::Alt)),
            meta: keys.iter().any(|k| matches!(k, Key::Meta | Key::MetaR)),
        });
    }

    for (i, modifier) in modifiers.iter().enumerate() {
        hold(*modifier);
        report(&modifiers[..=i]);
    }
    press(key);
    for (i, modifier) in modifiers.iter().enumerate().rev() {
        release(*modifier);
        report(&modifiers[..i]);
    }
}

/// A compositor remaps Super to Ctrl without sending a Ctrl press.
/// Leave Meta down in Slint so the shortcut has to repair it.
pub fn injected_control(key: impl Into<SharedString>) {
    use crate::platform::keyboard::Modifiers;
    hold(slint::platform::Key::Meta);
    modifiers_changed(Modifiers { control: true, ..Default::default() });
    press(key);
    modifiers_changed(Modifiers::default());
}

/// Puts one key down and leaves it there (no release), as when the window
/// loses the keyboard while the key is still held.
pub fn hold(key: impl Into<SharedString>) {
    let Some(window) = window() else { return };
    window.dispatch_event(WindowEvent::KeyPressed { text: key.into() });
}

/// Lets go of a key put down with `hold`.
pub fn release(key: impl Into<SharedString>) {
    let Some(window) = window() else { return };
    window.dispatch_event(WindowEvent::KeyReleased { text: key.into() });
}

/// The window system gives the keyboard to another window (false) or back
/// to this one (true), as winit's `Focused` does.
pub fn set_active(active: bool) {
    let Some(window) = window() else { return };
    window.dispatch_event(WindowEvent::WindowActiveChanged(active));
}

/// The window system says which modifiers are held, as winit's
/// `ModifiersChanged` does after each modifier key.
pub fn modifiers_changed(modifiers: crate::platform::keyboard::Modifiers) {
    crate::platform::keyboard::reported(modifiers);
}

/// The pointer leaves the window.
pub fn pointer_exit() {
    let Some(window) = window() else { return };
    window.dispatch_event(WindowEvent::PointerExited);
}

/// The pointer moves to a logical position (entering the window).
pub fn pointer_move(x: f32, y: f32) {
    let Some(window) = window() else { return };
    window.dispatch_event(WindowEvent::PointerMoved { position: slint::LogicalPosition::new(x, y) });
}

/// A left click at a logical position, as a mouse sends it.
pub fn click(x: f32, y: f32) {
    click_with_press_check(x, y, || {});
}

/// Inspect which control took the press while Slint still holds its grab.
pub fn click_with_press_check(x: f32, y: f32, on_press: impl FnOnce()) {
    use slint::platform::PointerEventButton;
    let Some(window) = window() else { return };
    let position = slint::LogicalPosition::new(x, y);
    window.dispatch_event(WindowEvent::PointerMoved { position });
    crate::platform::desktop::pane_press(position, true);
    window.dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
    on_press();
    crate::find_view::released();
    window.dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
}

/// A mouse wheel turn over a logical position, as winit delivers it (a
/// `Moved` phase, which Slint animates): a positive `delta_y` scrolls up
/// (towards older content). A real wheel line is 60 px.
pub fn wheel(x: f32, y: f32, delta_y: f32) {
    scroll(x, y, delta_y, Phase::Moved);
}

/// The phase of a touchpad gesture (winit's `TouchPhase`).
#[derive(Debug, Clone, Copy)]
pub enum Phase {
    Started,
    Moved,
    Ended,
}

/// One touchpad (or wheel) scroll event with its gesture phase.
pub fn scroll(x: f32, y: f32, delta_y: f32, phase: Phase) {
    use i_slint_core::input::{BackendMouseEvent, TouchPhase};
    let Some(window) = window() else { return };
    let position = slint::LogicalPosition::new(x, y);
    window.dispatch_event(WindowEvent::PointerMoved { position });
    let phase = match phase {
        Phase::Started => TouchPhase::Started,
        Phase::Moved => TouchPhase::Moved,
        Phase::Ended => TouchPhase::Ended,
    };
    window.dispatch_event(WindowEvent::internal(BackendMouseEvent::Wheel {
        position: i_slint_core::lengths::LogicalPoint::new(x as _, y as _),
        delta_x: 0.0,
        delta_y: delta_y as _,
        phase,
    }));
}

pub fn type_text(text: &str) {
    for character in text.chars() {
        press(SharedString::from(character.to_string()));
    }
}

const MARGIN: usize = 8;

/// How often a timer or a task has woken the event loop so far.
#[cfg(feature = "e2e")]
pub fn loop_wakes() -> u64 {
    WAKES.with(Cell::get)
}

/// How many frames have been drawn so far.
pub fn frames_drawn() -> u64 {
    FRAME.with(|frame| frame.borrow().3)
}

/// Test-only check of the software pixels, after the timed draw. A mounted
/// model may still paint a uniform rectangle if its layout has zero height.
pub fn has_text_contrast(rect: (f32, f32, f32, f32), scale: f32) -> bool {
    let (x, y, w, h) = rect;
    FRAME.with_borrow(|(width, height, pixels, _)| {
        let left = ((x + 16.) * scale) as usize;
        let right = (((x + w - 24.) * scale) as usize).min(*width);
        let top = ((y + 8.) * scale) as usize;
        let bottom = (((y + h - 8.) * scale) as usize).min(*height);
        if left >= right || top >= bottom {
            return false;
        }
        // Exclude the border and scrollbar. Require a change within a
        // scanline so a horizontal rule alone cannot pass the check.
        (top..bottom).any(|row| {
            let start = row * (*width + MARGIN);
            let line = &pixels[start + left..start + right];
            let paper = line[0];
            line.iter().any(|p| {
                p.red.abs_diff(paper.red) > 48
                    || p.green.abs_diff(paper.green) > 48
                    || p.blue.abs_diff(paper.blue) > 48
            })
        })
    })
}

/// Read the current frame for pixel assertions even when PNG output is disabled.
pub fn frame_rgb() -> image::RgbImage {
    FRAME.with_borrow(|(width, height, pixels, _)| {
        image::RgbImage::from_fn(*width as u32, *height as u32, |x, y| {
            let p = pixels[y as usize * (*width + MARGIN) + x as usize];
            image::Rgb([p.red, p.green, p.blue])
        })
    })
}

/// Saves the last drawn frame as PNG.
pub fn save_frame(path: &str) -> Result<(), String> {
    FRAME.with(|frame| {
        let frame = frame.borrow();
        let (width, height, pixels) = (frame.0, frame.1, &frame.2);
        if pixels.is_empty() {
            return Err("nothing has been drawn yet".into());
        }
        save_pixels(pixels, width, height, width + MARGIN, path)
    })
}
