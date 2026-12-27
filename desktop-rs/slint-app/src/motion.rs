//! The shared animation clock (`Motion` in theme.slint): every spinner,
//! shimmer, busy dot and breathing ring reads it instead of
//! `animation-tick()`. A binding on `animation-tick()` keeps Slint drawing
//! at the display's rate for as long as it lives, and each of those frames
//! walks the whole window (180 explorer rows and two chats on a busy fleet):
//! on the software renderer that saturated the UI thread.
//!
//! The clock has two hands: `spin` for explorer spinners and shimmering
//! names, and `glow` for the chat's running labels and typing dots. The
//! software renderer updates them on separate ticks. It repaints at most
//! three rectangles, merging the rest: an explorer row and
//! a chat row moving in the same frame became one box over everything
//! between them. Neither hand moves while the window is hidden, motion is
//! reduced, or a chat is actively scrolling (`held`): every scroll frame
//! repaints the chat, and a spinner moving in the same frame merged with it
//! into a box over most of the window. A typed key repaints the composer, so
//! it moves the next tick away from its own frame (`note_typed`); the hands
//! keep their rate and move between the keys.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Model};

/// The software-renderer base tick when both hands are active (20 wakeups/s);
/// `hand` emits `glow` at 10 Hz and `spin` at 5 Hz on disjoint ticks (15 fps
/// total) so headless software checks stay <= 20 fps and well inside CPU budget.
pub const TICK: Duration = Duration::from_millis(50);

/// GPU-accelerated (Skia) frame interval when focused (60 Hz; advances all
/// active hands together in a single vsynced GPU composite).
pub const GPU_TICK: Duration = Duration::from_millis(16);

/// GPU-accelerated frame interval while the desktop window is unfocused but
/// still visible (e.g. tiling WM / second monitor: smooth 30 Hz instead of 1 Hz;
/// still drops to `Cadence::Occluded` = 0 Hz if the compositor stops redrawing).
const GPU_UNFOCUSED_TICK: Duration = Duration::from_millis(33);

/// The same two on battery (`platform::power`): each frame composites the
/// whole window, so half the frames cost about half as much.
const GPU_BATTERY_TICK: Duration = Duration::from_millis(33);
const GPU_UNFOCUSED_BATTERY_TICK: Duration = Duration::from_millis(66);

/// Headless checks only, which set `ChatLook.window-shown` and
/// `reduced-motion` themselves: a slow look at whether the clock may go on.
/// On the desktop both are followed by a `sync`, and the clock stops.
const PAUSED_CHECK: Duration = Duration::from_millis(250);

/// Software-renderer interval when only `spin` is active (~12.5 Hz).
const SPIN_ONLY_TICK: Duration = Duration::from_millis(80);

/// Software-renderer interval when only `glow` is active (~15 Hz, <= 20 fps live check cap).
const GLOW_ONLY_TICK: Duration = Duration::from_millis(66);

/// Watchdog interval while a chat scrolls (`held`): neither hand advances
/// during scrolling, and this guard clears an orphaned hold after `HOLD_AT_MOST`.
const HELD_TICK: Duration = Duration::from_millis(250);

/// Software-renderer interval while a desktop window is unfocused: alternates
/// hands every 125 ms (4 Hz per hand) instead of 1 Hz.
const UNFOCUSED_TICK: Duration = Duration::from_millis(125);

/// Consecutive desktop ticks without a frame drawn before
/// assuming the surface is compositor-occluded (e.g. inactive Wayland
/// workspace) or all active spinners are scrolled off-screen, stopping the
/// timer completely until the next redraw or focus gain.
const OCCLUDE_AFTER: u8 = 4;

fn use_redraw_watchdog(demand: Demand, headless: bool) -> bool {
    // Slint's macOS display link can draw directly without a winit
    // RedrawRequested event. Use Cocoa's explicit Occluded event for chat.
    !headless && (!cfg!(target_os = "macos") || !demand.glow)
}

/// Which hand moves on software-renderer tick `n` (200 ms cycle of 4 × 50 ms):
/// `glow` twice (10 Hz), `spin` once (5 Hz), never both on the same tick (15 fps total).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hand {
    Spin,
    Glow,
}

pub fn hand(n: u64) -> Option<Hand> {
    match n % 4 {
        1 | 3 => Some(Hand::Glow),
        2 => Some(Hand::Spin),
        _ => None,
    }
}

/// Which animation hands have at least one active consumer right now.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Demand {
    pub spin: bool,
    pub glow: bool,
}

impl Demand {
    pub fn any(self) -> bool {
        self.spin || self.glow
    }

    #[cfg(test)]
    pub fn wants(self, hand: Hand) -> bool {
        match hand {
            Hand::Spin => self.spin,
            Hand::Glow => self.glow,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cadence {
    Stopped,
    Occluded,
    Paused,
    Unfocused,
    GpuUnfocused,
    GpuUnfocusedBattery,
    Held,
    SpinOnly,
    GlowOnly,
    Both,
    GpuSmooth,
    GpuBattery,
}

impl Cadence {
    fn interval(self) -> Option<Duration> {
        match self {
            Cadence::Stopped | Cadence::Occluded => None,
            Cadence::Paused => Some(PAUSED_CHECK),
            Cadence::Unfocused => Some(UNFOCUSED_TICK),
            Cadence::GpuUnfocused => Some(GPU_UNFOCUSED_TICK),
            Cadence::GpuUnfocusedBattery => Some(GPU_UNFOCUSED_BATTERY_TICK),
            Cadence::Held => Some(HELD_TICK),
            Cadence::SpinOnly => Some(SPIN_ONLY_TICK),
            Cadence::GlowOnly => Some(GLOW_ONLY_TICK),
            Cadence::Both => Some(TICK),
            Cadence::GpuSmooth => Some(GPU_TICK),
            Cadence::GpuBattery => Some(GPU_BATTERY_TICK),
        }
    }

    /// The cadence to keep while the machine runs on its battery.
    fn on_battery(self) -> Self {
        match self {
            Cadence::GpuSmooth => Cadence::GpuBattery,
            Cadence::GpuUnfocused => Cadence::GpuUnfocusedBattery,
            other => other,
        }
    }
}

/// Asks about the battery only for a clock that turns.
fn powered(target: Cadence) -> Cadence {
    if target.on_battery() != target && crate::platform::power::on_battery() { target.on_battery() } else { target }
}

#[allow(clippy::too_many_arguments)]
fn target_cadence(
    demand: Demand,
    window_shown: bool,
    reduced_motion: bool,
    headless: bool,
    gpu: bool,
    focused: bool,
    held: bool,
    unconfirmed: u8,
) -> Cadence {
    if !demand.any() {
        Cadence::Stopped
    } else if !window_shown || reduced_motion {
        if headless { Cadence::Paused } else { Cadence::Stopped }
    } else if held {
        Cadence::Held
    } else if use_redraw_watchdog(demand, headless) && unconfirmed >= OCCLUDE_AFTER {
        Cadence::Occluded
    } else if !headless && !focused {
        if gpu { Cadence::GpuUnfocused } else { Cadence::Unfocused }
    } else if gpu {
        Cadence::GpuSmooth
    } else if demand.spin && demand.glow {
        Cadence::Both
    } else if demand.glow {
        Cadence::GlowOnly
    } else {
        Cadence::SpinOnly
    }
}

fn detect_gpu(headless: bool) -> bool {
    if headless {
        return false;
    }
    if let Ok(backend) = std::env::var("SLINT_BACKEND")
        && backend.split('-').any(|part| part.eq_ignore_ascii_case("sw") || part.eq_ignore_ascii_case("software"))
    {
        return false;
    }
    true
}

thread_local! {
    static TIMER: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
    static CADENCE: Cell<Cadence> = const { Cell::new(Cadence::Stopped) };
    static HEADLESS: Cell<bool> = const { Cell::new(false) };
    static GPU: Cell<bool> = const { Cell::new(false) };
    static DEMAND: Cell<Demand> = const { Cell::new(Demand { spin: false, glow: false }) };
    static ORIGIN: Instant = Instant::now();
    static TICKS: Cell<u64> = const { Cell::new(0) };
    static ALT_HAND: Cell<bool> = const { Cell::new(false) };
    static UNCONFIRMED_TICKS: Cell<u8> = const { Cell::new(0) };
    static WAKE_QUEUED: Cell<bool> = const { Cell::new(false) };
    /// When the clock last ticked (or started), for `note_typed`.
    static LAST_TICK: Cell<Option<Instant>> = const { Cell::new(None) };
    /// When a key was last typed in a composer.
    static LAST_KEY: Cell<Option<Instant>> = const { Cell::new(None) };
    /// A key moved the next tick; the one after keeps the cadence again.
    static MOVED: Cell<bool> = const { Cell::new(false) };
    /// Since when the clock has been held.
    static HELD: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// A hold lasts this long at most: a pane closed while it scrolled leaves
/// no one to let go.
const HOLD_AT_MOST: Duration = Duration::from_secs(3);

/// Initializes the clock mode (real desktop vs headless checks). The timer
/// starts on demand once [`sync`] sees an active spinner or glow consumer.
pub fn start(headless: bool) {
    HEADLESS.with(|h| h.set(headless));
    GPU.with(|g| g.set(detect_gpu(headless)));
    sync_now();
}

/// Called once the real desktop window drew a frame it was given: confirms
/// the compositor is drawing frames and wakes an occluded clock.
pub fn note_redraw() {
    UNCONFIRMED_TICKS.with(|u| u.set(0));
    if CADENCE.with(Cell::get) == Cadence::Occluded && !WAKE_QUEUED.with(|w| w.replace(true)) {
        let _ = slint::invoke_from_event_loop(|| {
            crate::note_window_active();
            sync_now();
        });
    }
}

/// Called when desktop window focus changes: resets occlusion tracking on
/// focus gain and adjusts timer cadence immediately.
pub fn on_focus_changed(focused: bool) {
    if focused {
        UNCONFIRMED_TICKS.with(|u| u.set(0));
    }
    sync_now();
}

/// Called from Slint when a transcript starts or finishes scrolling (`Motion.held`).
pub fn on_held_changed(held: bool) {
    HELD.with(|h| h.set(if held { Some(Instant::now()) } else { None }));
    sync_now();
}

/// Refreshes the hold deadline while the reader keeps scrolling so continuous
/// scrolls longer than `HOLD_AT_MOST` never wake background spinners mid-scroll.
pub fn note_scroll() {
    HELD.with(|h| h.set(Some(Instant::now())));
    if let Some(window) = crate::window() {
        let motion = window.global::<crate::Motion>();
        if !motion.get_held() {
            motion.set_held(true);
        }
    }
    if CADENCE.with(Cell::get) != Cadence::Held && DEMAND.with(Cell::get).any() {
        sync_now();
    }
}

/// A little more than a frame at 60 Hz: a key and a tick nearer than this can
/// be drawn together.
const FRAME: Duration = Duration::from_millis(17);

/// From a typed key to the next tick when that tick is due too soon after it.
const KEY_GAP: Duration = Duration::from_millis(25);

/// Keys at most this far apart are steady typing or a held key: the next one
/// is expected as long after this one as this one was after the last.
const STEADY_KEYS: Duration = Duration::from_millis(60);

/// How long from a typed key to the clock's next tick; `None` leaves the tick
/// when it is due. `since_last` is the time since the last tick, `since_key`
/// since the key before. Between steady keys the tick falls halfway from one
/// to the next. Otherwise it keeps `KEY_GAP` from this key, and one that came
/// just before the key (and shared its frame) is followed by a later one, or
/// the two would meet again at the next key. A tick already a whole interval
/// late is not moved again: no typing stops the clock.
fn moved_tick(since_last: Duration, interval: Duration, since_key: Option<Duration>) -> Option<Duration> {
    if since_last >= interval * 2 {
        return None;
    }
    let due = interval.saturating_sub(since_last);
    if let Some(every) = since_key.filter(|every| *every > FRAME && *every <= STEADY_KEYS) {
        let whole = (due.as_micros() / every.as_micros()) as u32;
        return Some(every * whole + every / 2);
    }
    if due < KEY_GAP {
        Some(KEY_GAP)
    } else if since_last < FRAME {
        Some(due + KEY_GAP)
    } else {
        None
    }
}

/// A key was typed in a composer: its frame repaints the composer, and the
/// software renderer would merge that with a moving explorer row into most of
/// the window. The clock's next tick waits for a later frame.
pub fn note_typed() {
    let since_key = LAST_KEY.with(|k| k.replace(Some(Instant::now()))).map(|key| key.elapsed());
    let cadence = CADENCE.with(Cell::get);
    if !matches!(cadence, Cadence::Both | Cadence::SpinOnly | Cadence::GlowOnly) {
        return;
    }
    let (Some(interval), Some(last)) = (cadence.interval(), LAST_TICK.with(Cell::get)) else { return };
    if let Some(wait) = moved_tick(last.elapsed(), interval, since_key) {
        MOVED.with(|m| m.set(true));
        TIMER.with(|slot| {
            if let Some(timer) = slot.borrow().as_ref() {
                timer.set_interval(wait);
            }
        });
    }
}

/// Overlays that can display an animated spinner (`Busy` or `ProcessSpinner`).
fn overlay_has_spinner(overlay: &str) -> bool {
    matches!(
        overlay,
        "processes"
            | "profile"
            | "publications"
            | "voices"
            | "orchestrator"
            | "launch"
            | "assign"
            | "queue"
            | "connection"
            | "preview-versions"
    )
}

/// Recomputes animation demand from the live app & window state and starts,
/// slows, or stops the timer accordingly. When nothing is animating, the
/// timer is stopped completely (0 wakeups/sec).
pub fn sync(app: &crate::App, window: &crate::AppWindow) {
    WAKE_QUEUED.with(|w| w.set(false));
    let surface = window.get_surface();
    let overlay = app.overlay.borrow().clone();
    let mut glow = false;
    let mut spin = (surface == "updates"
        && (window.global::<crate::UpdatesBridge>().get_loading()
            || window.global::<crate::UpdatesBridge>().get_jobs().iter().any(|j| j.active)))
        || (surface == "artifacts" && window.global::<crate::ArtifactsLibraryBridge>().get_loading())
        || (surface == "processes" && window.global::<crate::HubBridge>().get_item().tone == "live")
        || (surface == "intentions"
            && (window.global::<crate::IntentionsBridge>().get_loading()
                || window.global::<crate::IntentionsBridge>().get_mutating()))
        || (surface == "dashboards"
            && (window.global::<crate::DashboardsBridge>().get_loading()
                || window.global::<crate::DashboardsBridge>().get_detail_loading()
                || window.global::<crate::DashboardsBridge>().get_action_running()))
        || overlay_has_spinner(&overlay)
        || {
            let pb = window.global::<crate::PlaybackBridge>();
            (pb.get_preparing() && !crate::playback::quick_only())
                || (pb.get_kind() == "video"
                    && (pb.get_voice_recording()
                        || pb.get_voice_transcribing() > 0
                        || pb.get_work_active()))
        };
    for view in app.panes.iter() {
        if !view.shown {
            continue;
        }
        if view.working {
            glow = true;
        }
        if view.chip_acting {
            spin = true;
        }
    }
    if !glow && surface == "chats" {
        let panes = app.pane_state.borrow();
        glow = panes.iter().any(|pane| pane.is_shown() && pane.has_shimmer);
    }
    let prism = window.global::<crate::LiquidPrism>();
    if prism.get_enabled() {
        let working = glow || app.has_busy_chat.get();
        if prism.get_working() != working {
            prism.set_working(working);
        }
    }
    if window.get_sidebar_visible() {
        // The names shimmer on `spin`: on the chat's tick the two would be
        // repainted as one box over everything between them.
        spin |= app.has_busy_chat.get();
    }
    let demand = Demand { spin, glow };
    let prev = DEMAND.with(|d| d.replace(demand));
    if demand != prev && demand.any() {
        UNCONFIRMED_TICKS.with(|u| u.set(0));
    }
    let look = window.global::<crate::ChatLook>();
    let motion = window.global::<crate::Motion>();
    let target = target_cadence(
        demand,
        look.get_window_shown(),
        look.get_reduced_motion(),
        HEADLESS.with(Cell::get),
        GPU.with(Cell::get),
        crate::platform::desktop::is_focused(),
        motion.get_held(),
        UNCONFIRMED_TICKS.with(Cell::get),
    );
    set_cadence(powered(target));
}

/// Convenience wrapper for callbacks without `(app, window)` in hand.
pub fn sync_now() {
    if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
        sync(&app, &window);
    }
}

fn set_cadence(target: Cadence) {
    let current = CADENCE.with(Cell::get);
    if current == target {
        return;
    }
    CADENCE.with(|c| c.set(target));
    MOVED.with(|m| m.set(false));
    LAST_TICK.with(|t| t.set(Some(Instant::now())));
    TIMER.with(|slot| match target.interval() {
        None => {
            slot.borrow_mut().take();
        }
        Some(interval) => {
            let timer = slint::Timer::default();
            timer.start(slint::TimerMode::Repeated, interval, tick);
            *slot.borrow_mut() = Some(timer);
        }
    });
    if target == Cadence::Occluded {
        crate::trim_memory_if_needed();
    }
}

fn tick() {
    LAST_TICK.with(|t| t.set(Some(Instant::now())));
    if MOVED.with(|m| m.replace(false))
        && let Some(interval) = CADENCE.with(Cell::get).interval()
    {
        TIMER.with(|slot| {
            if let Some(timer) = slot.borrow().as_ref() {
                timer.set_interval(interval);
            }
        });
    }
    let demand = DEMAND.with(Cell::get);
    if !demand.any() {
        set_cadence(Cadence::Stopped);
        return;
    }
    let Some(window) = crate::window() else { return };
    let look = window.global::<crate::ChatLook>();
    let motion = window.global::<crate::Motion>();
    if motion.get_held() {
        let since = HELD.with(|h| {
            let since = h.get().unwrap_or_else(Instant::now);
            h.set(Some(since));
            since
        });
        if since.elapsed() > HOLD_AT_MOST {
            motion.set_held(false);
            HELD.with(|h| h.set(None));
        }
    } else {
        HELD.with(|h| h.set(None));
    }
    let headless = HEADLESS.with(Cell::get);
    let gpu = GPU.with(Cell::get);
    let target = target_cadence(
        demand,
        look.get_window_shown(),
        look.get_reduced_motion(),
        headless,
        gpu,
        crate::platform::desktop::is_focused(),
        motion.get_held(),
        UNCONFIRMED_TICKS.with(Cell::get),
    );
    let target = powered(target);
    if target != CADENCE.with(Cell::get) {
        set_cadence(target);
    }
    let (advance_spin, advance_glow) = match target {
        Cadence::Stopped | Cadence::Occluded | Cadence::Paused | Cadence::Held => return,
        Cadence::GpuSmooth | Cadence::GpuUnfocused | Cadence::GpuBattery | Cadence::GpuUnfocusedBattery => {
            (demand.spin, demand.glow)
        }
        Cadence::SpinOnly => (demand.spin, false),
        Cadence::GlowOnly => (false, demand.glow),
        Cadence::Unfocused => {
            let spin_turn = ALT_HAND.with(|a| {
                let v = a.get();
                a.set(!v);
                v
            });
            let h = if spin_turn { Hand::Spin } else { Hand::Glow };
            (h == Hand::Spin && demand.spin, h == Hand::Glow && demand.glow)
        }
        Cadence::Both => {
            let n = TICKS.with(|t| {
                t.set(t.get() + 1);
                t.get()
            });
            match hand(n) {
                Some(Hand::Spin) => (demand.spin, false),
                Some(Hand::Glow) => (false, demand.glow),
                None => (false, false),
            }
        }
    };
    if !advance_spin && !advance_glow {
        return;
    }
    if use_redraw_watchdog(demand, headless) {
        UNCONFIRMED_TICKS.with(|u| u.set(u.get().saturating_add(1)));
    }
    let now = ORIGIN.with(Instant::elapsed).as_millis() as i64;
    if advance_spin {
        motion.set_spin(now);
    }
    if advance_glow {
        motion.set_glow(now);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Cadence, Demand, GLOW_ONLY_TICK, Hand, KEY_GAP, OCCLUDE_AFTER, SPIN_ONLY_TICK, TICK, hand, moved_tick,
        target_cadence,
    };
    use std::time::Duration;

    /// Eleven seconds of a key every `every` ms from `first`, over a clock of
    /// `interval` and frames at 60 Hz: the ticks a second after the first
    /// second, and the share of them drawn in a key's frame.
    fn typing_over_the_clock(every: u64, first: u64, interval: Duration) -> (f64, f64) {
        const END: u64 = 11_000_000;
        let interval_us = interval.as_micros() as u64;
        let (mut last, mut due, mut key, mut before) = (0, interval_us, first * 1_000 + 300, None);
        let (mut ticks, mut keys) = (Vec::new(), std::collections::HashSet::new());
        let frame = |at: u64| at * 60 / 1_000_000;
        while due.min(key) < END {
            if due <= key {
                ticks.push(due);
                last = due;
                due += interval_us;
            } else {
                keys.insert(frame(key));
                let since_key = before.map(|before| Duration::from_micros(key - before));
                if let Some(wait) = moved_tick(Duration::from_micros(key - last), interval, since_key) {
                    due = key + wait.as_micros() as u64;
                }
                before = Some(key);
                key += every * 1_000;
            }
        }
        ticks.retain(|at| *at > 1_000_000);
        let shared = ticks.iter().filter(|at| keys.contains(&frame(**at))).count();
        (ticks.len() as f64 / 10.0, shared as f64 / ticks.len() as f64)
    }

    #[test]
    fn steady_typing_and_the_clock_keep_apart_and_the_clock_keeps_moving() {
        for interval in [TICK, SPIN_ONLY_TICK, GLOW_ONLY_TICK] {
            for first in 0..80 {
                for every in [33, 40, 50] {
                    let (rate, shared) = typing_over_the_clock(every, first, interval);
                    let case = format!("a key every {every} ms from {first} ms, a tick every {interval:?}");
                    assert!(shared <= 0.05, "{case}: {:.0}% of the ticks in a key's frame", shared * 100.0);
                    assert!(rate >= 9.5, "{case}: {rate} ticks a second");
                }
                // Keys closer than a frame cannot be kept apart; they slow the
                // clock and never stop it.
                let (rate, _) = typing_over_the_clock(10, first, interval);
                assert!(rate >= 5.0, "a key every 10 ms, a tick every {interval:?}: {rate} ticks a second");
            }
        }
    }

    #[test]
    fn a_tick_just_before_a_key_is_followed_by_one_clear_of_the_next() {
        let ms = Duration::from_millis;
        // A few ms before the key, on the same beat: the next would be too.
        assert_eq!(moved_tick(ms(5), TICK, None), Some(ms(45) + KEY_GAP));
        assert_eq!(moved_tick(ms(5), TICK, Some(ms(50))), Some(ms(25)));
        // Due right after the key; clear of it; a whole interval late.
        assert_eq!(moved_tick(ms(45), TICK, None), Some(KEY_GAP));
        assert_eq!(moved_tick(ms(20), TICK, Some(ms(300))), None);
        assert_eq!(moved_tick(ms(100), TICK, Some(ms(33))), None);
    }

    #[test]
    fn software_hand_splits_spin_and_glow_without_overlap() {
        // Six seconds of ticks at 20 Hz: 5 spin/s, 10 glow/s, 15 total/s, never both on one tick.
        let ticks = 6000 / TICK.as_millis() as u64;
        let hands: Vec<Option<Hand>> = (1..=ticks).map(hand).collect();
        let spins = hands.iter().filter(|h| **h == Some(Hand::Spin)).count();
        let glows = hands.iter().filter(|h| **h == Some(Hand::Glow)).count();
        assert_eq!(spins, 30, "{spins} spins in 6 s");
        assert_eq!(glows, 60, "{glows} glows in 6 s");
        assert_eq!(
            hands[..8],
            [
                Some(Hand::Glow),
                Some(Hand::Spin),
                Some(Hand::Glow),
                None,
                Some(Hand::Glow),
                Some(Hand::Spin),
                Some(Hand::Glow),
                None,
            ]
        );
    }

    #[test]
    fn idle_demand_wants_neither_hand_and_split_demand_gates_each_hand() {
        let idle = Demand::default();
        assert!(!idle.any());
        assert!(!idle.wants(Hand::Spin) && !idle.wants(Hand::Glow));
        let spin_only = Demand { spin: true, glow: false };
        assert!(spin_only.any() && spin_only.wants(Hand::Spin) && !spin_only.wants(Hand::Glow));
        let glow_only = Demand { spin: false, glow: true };
        assert!(glow_only.any() && !glow_only.wants(Hand::Spin) && glow_only.wants(Hand::Glow));
    }

    #[test]
    fn a_battery_halves_the_gpu_frames_and_leaves_the_rest() {
        for (plugged, battery) in [(Cadence::GpuSmooth, Cadence::GpuBattery), (Cadence::GpuUnfocused, Cadence::GpuUnfocusedBattery)] {
            assert_eq!(plugged.on_battery(), battery);
            assert_eq!(battery.on_battery(), battery);
            let (every, slower) = (plugged.interval().unwrap(), battery.interval().unwrap());
            assert!(slower >= every * 2 - Duration::from_millis(1) && slower <= every * 2 + Duration::from_millis(1));
        }
        for same in [Cadence::Stopped, Cadence::Occluded, Cadence::Held, Cadence::Both, Cadence::SpinOnly, Cadence::GlowOnly, Cadence::Unfocused] {
            assert_eq!(same.on_battery(), same);
        }
    }

    #[test]
    fn cadence_matches_demand_focus_scroll_occlusion_and_gpu() {
        let idle = Demand::default();
        let spin = Demand { spin: true, glow: false };
        let glow = Demand { spin: false, glow: true };
        let both = Demand { spin: true, glow: true };
        assert_eq!(target_cadence(idle, true, false, false, false, true, false, 0), Cadence::Stopped);
        assert_eq!(target_cadence(both, false, false, false, true, true, false, 0), Cadence::Stopped);
        assert_eq!(target_cadence(both, true, true, false, true, true, false, 0), Cadence::Stopped);
        assert_eq!(target_cadence(both, false, false, true, false, true, false, 0), Cadence::Paused);
        assert_eq!(target_cadence(spin, true, false, false, true, true, false, OCCLUDE_AFTER), Cadence::Occluded);
        assert_eq!(target_cadence(spin, true, false, false, false, false, false, 0), Cadence::Unfocused);
        assert_eq!(target_cadence(spin, true, false, false, true, false, false, 0), Cadence::GpuUnfocused);
        assert_eq!(target_cadence(both, true, false, false, true, true, true, 0), Cadence::Held);
        assert_eq!(target_cadence(spin, true, false, false, false, true, false, 0), Cadence::SpinOnly);
        assert_eq!(target_cadence(glow, true, false, false, false, true, false, 0), Cadence::GlowOnly);
        assert_eq!(target_cadence(both, true, false, false, false, true, false, 0), Cadence::Both);
        assert_eq!(target_cadence(both, true, false, false, true, true, false, 0), Cadence::GpuSmooth);
        assert_eq!(target_cadence(spin, true, false, false, true, true, false, 0), Cadence::GpuSmooth);
        // Headless checks ignore desktop focus, occlusion backpressure, and GPU mode.
        assert_eq!(target_cadence(spin, true, false, true, false, false, false, OCCLUDE_AFTER), Cadence::SpinOnly);
        assert_eq!(target_cadence(both, true, false, true, false, false, false, OCCLUDE_AFTER), Cadence::Both);
    }
}
