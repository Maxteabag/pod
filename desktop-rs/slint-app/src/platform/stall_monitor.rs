//! Catches the moments the desktop feels laggy (C++ `StallMonitor`): a
//! watchdog thread expects the GUI thread to answer a heartbeat. When it
//! misses for longer than the threshold, the watchdog interrupts the GUI
//! thread, captures its call stack right there, and appends it to the stall
//! log; when the GUI thread comes back it logs how long the stall lasted.
//! Resident memory crossing a mark (and every further 512 MB) captures the
//! stack too, so a runaway allocation is caught before the launcher's
//! memory limit kills the process. Unlike the C++ build, frames are named
//! from debug info after the capture, not only from exported symbols; the
//! release keeps its symbol table (desktop.yml strips debug info only), and
//! each frame also says its file and offset, so one left unnamed can be
//! named later from the same build.
//!
//! Each heartbeat wakes the GUI thread, so it is asked for only as often as
//! it can tell something: at the full rate while the GUI thread works and for
//! a second after, twice a second while nothing happens but a frame now and then, and in a window that
//! shows nothing, where no one feels a stall, every two seconds.

#[cfg(unix)]
use std::collections::HashMap;
#[cfg(unix)]
use std::ffi::c_void;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use clarp_core::diagnostics::{MemoryWatch, StallDetector, StallEvent};


const ROTATE_BYTES: u64 = 4 * 1024 * 1024;
/// How long after the GUI thread last worked the heartbeat keeps its full rate.
const ACTIVE_FOR_MS: i64 = 1000;
/// And after it only drew, when frames come `SPARSE_MS` apart, as a caret
/// blinks. A rest ended early costs more wakes than it saves, so none begins
/// between frames that come faster than that.
const DREW_FOR_MS: i64 = 70;
const SPARSE_MS: i64 = 250;
const QUIET_REST: Duration = Duration::from_millis(500);
const HIDDEN_REST: Duration = Duration::from_secs(2);
const MEMORY_EVERY: Duration = Duration::from_millis(500);
/// More frames than any run was seen to meet (about fifty); past it the names start anew.
#[cfg(unix)]
const NAMES_KEPT: usize = 4096;

/// What each frame's address was named, kept for the watchdog's life. Naming one reads the
/// whole symbol table of the program, and captures repeat themselves: a hidden window blocks
/// in the same place about once a second.
#[derive(Default)]
struct Names {
    #[cfg(unix)]
    of: HashMap<usize, String>,
}

#[cfg(unix)]
#[path = "stall_stack.rs"]
mod stack;

#[cfg(windows)]
mod stack {
    // Keep heartbeat and memory tracking without Unix signal-based stacks.
    pub(super) struct Thread;
    pub(super) fn install() -> Thread { Thread }
    pub(super) fn capture_gui_stack(_: &Thread) -> Vec<usize> { Vec::new() }
}

/// What the watchdog and the minute line share.
pub struct Shared {
    started: Instant,
    last_beat_ms: AtomicI64,
    last_awake_ms: AtomicI64,
    last_active_ms: AtomicI64,
    /// Between the last two times it woke to work (within 50 ms is one).
    awake_gap_ms: AtomicI64,
    running: AtomicBool,
    /// The window shows nothing.
    hidden: AtomicBool,
    /// The watchdog rests until its time is up or the GUI thread works.
    resting: AtomicBool,
    watchdog: OnceLock<std::thread::Thread>,
    detector: Mutex<StallDetector>,
}

/// How long the watchdog may rest after the GUI thread answered.
fn rest(since_awake_ms: i64, awake_gap_ms: i64, since_active_ms: i64, hidden: bool) -> Option<Duration> {
    let drew_for = if awake_gap_ms >= SPARSE_MS { DREW_FOR_MS } else { SPARSE_MS };
    if hidden {
        Some(HIDDEN_REST)
    } else if since_awake_ms >= drew_for && since_active_ms >= ACTIVE_FOR_MS {
        Some(QUIET_REST)
    } else {
        None
    }
}

impl Shared {
    fn now_ms(&self) -> i64 {
        self.started.elapsed().as_millis() as i64
    }

    /// The GUI thread ran: called from it.
    pub fn beat(&self) {
        self.last_beat_ms.store(self.now_ms(), Ordering::SeqCst);
    }

    /// The GUI event loop woke to work (`QAbstractEventDispatcher::awake`),
    /// on the GUI thread: a block is measured from here.
    pub fn awake(&self) {
        let now = self.now_ms();
        let gap = now - self.last_awake_ms.swap(now, Ordering::SeqCst);
        if gap >= 50 {
            self.awake_gap_ms.store(gap, Ordering::SeqCst);
        }
        // Work in a hidden window is looked at when the rest is over.
        if !self.hidden.load(Ordering::SeqCst) {
            self.end_rest();
        }
    }

    /// It works on more than a frame: more is likely to follow.
    pub fn active(&self) {
        self.last_active_ms.store(self.now_ms(), Ordering::SeqCst);
        self.awake();
    }

    pub fn set_hidden(&self, hidden: bool) {
        self.hidden.store(hidden, Ordering::SeqCst);
        self.active();
    }

    /// How long the watchdog may rest now; not while work that began after
    /// the last heartbeat may still go on.
    fn may_rest(&self) -> Option<Duration> {
        let last_awake = self.last_awake_ms.load(Ordering::SeqCst);
        let answered = self.last_beat_ms.load(Ordering::SeqCst) >= last_awake;
        let (now, gap) = (self.now_ms(), self.awake_gap_ms.load(Ordering::SeqCst));
        let last_active = self.last_active_ms.load(Ordering::SeqCst);
        let hidden = self.hidden.load(Ordering::SeqCst);
        rest(now - last_awake, gap, now - last_active, hidden).filter(|_| answered || hidden)
    }

    fn end_rest(&self) {
        if self.resting.swap(false, Ordering::SeqCst)
            && let Some(watchdog) = self.watchdog.get()
        {
            watchdog.unpark();
        }
    }

    /// Rests on the watchdog's thread; the time a block may be measured from
    /// afterwards, as no one looked before it.
    fn rest(&self, time: Duration) -> i64 {
        self.resting.store(true, Ordering::SeqCst);
        // Work that began just before `resting` was set did not end it.
        if self.running() && self.may_rest().is_some() {
            std::thread::park_timeout(time);
        }
        self.resting.store(false, Ordering::SeqCst);
        self.now_ms()
    }

    pub fn running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// Stall count and the longest stall since the last call.
    pub fn take_counters(&self) -> (u32, i64) {
        match self.detector.lock() {
            Ok(mut detector) => (detector.stalls(), detector.take_longest_ms()),
            Err(error) => {
                eprintln!("StallMonitor: counters unavailable: {error}");
                (0, 0)
            }
        }
    }
}

pub struct StallMonitor {
    shared: Arc<Shared>,
    watchdog: Option<std::thread::JoinHandle<()>>,
}

impl StallMonitor {
    /// Starts watching the calling thread, which must be the GUI thread.
    /// `threshold_ms <= 0` watches nothing but still counts (zero stalls).
    /// `request_beat` asks the GUI thread to call `Shared::beat`; false
    /// means the GUI side is gone.
    pub fn start(threshold_ms: i64, memory_mb: i64, log: PathBuf, request_beat: impl Fn(Arc<Shared>) -> bool + Send + 'static) -> Self {
        let shared = Arc::new(Shared {
            started: Instant::now(),
            last_beat_ms: AtomicI64::new(0),
            last_awake_ms: AtomicI64::new(0),
            last_active_ms: AtomicI64::new(0),
            awake_gap_ms: AtomicI64::new(0),
            running: AtomicBool::new(threshold_ms > 0),
            hidden: AtomicBool::new(false),
            resting: AtomicBool::new(false),
            watchdog: OnceLock::new(),
            detector: Mutex::new(StallDetector::new(threshold_ms)),
        });
        if threshold_ms <= 0 {
            return Self { shared, watchdog: None };
        }
        if let Some(parent) = log.parent()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            eprintln!("StallMonitor: cannot create {}: {error}", parent.display());
        }
        let gui_thread = stack::install();
        let watched = shared.clone();
        let watchdog = std::thread::Builder::new()
            .name("stall-watchdog".into())
            .spawn(move || watch(watched, threshold_ms, memory_mb, log, gui_thread, request_beat));
        match watchdog {
            Ok(handle) => {
                let _ = shared.watchdog.set(handle.thread().clone());
                Self { shared, watchdog: Some(handle) }
            }
            Err(error) => {
                eprintln!("StallMonitor: cannot start the watchdog: {error}");
                Self { shared, watchdog: None }
            }
        }
    }

    pub fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }
}

impl Drop for StallMonitor {
    fn drop(&mut self) {
        self.shared.running.store(false, Ordering::SeqCst);
        self.shared.end_rest();
        if let Some(watchdog) = self.watchdog.take()
            && watchdog.join().is_err()
        {
            eprintln!("StallMonitor: the watchdog panicked");
        }
    }
}

fn watch(shared: Arc<Shared>, threshold_ms: i64, memory_mb: i64, log: PathBuf, gui_thread: stack::Thread, request_beat: impl Fn(Arc<Shared>) -> bool) {
    let poll = clarp_core::diagnostics::poll_interval_ms(threshold_ms);
    let mut memory = MemoryWatch::new(memory_mb);
    let mut memory_read = Instant::now();
    let mut names = Names::default();
    let mut watched_from = 0;
    let mut stalled = false;
    shared.beat();
    while shared.running() {
        let asked = shared.now_ms();
        if !request_beat(shared.clone()) {
            return;
        }
        std::thread::sleep(Duration::from_millis(poll as u64));
        if memory_mb > 0 && memory_read.elapsed() >= MEMORY_EVERY {
            memory_read = Instant::now();
            #[cfg(windows)]
            let resident = super::diagnostics::resident_kb() / 1024;
            #[cfg(unix)]
            let resident = std::fs::read_to_string("/proc/self/statm")
                .map(|statm| clarp_core::diagnostics::resident_mb(&statm, unsafe { libc::sysconf(libc::_SC_PAGESIZE) }))
                .unwrap_or(0);
            if memory.crossed(resident) {
                let frames = stack::capture_gui_stack(&gui_thread);
                write_capture(&log, "memory", &format!("rss={resident}MB"), &frames, &mut names);
            }
        }
        let event = match shared.detector.lock() {
            Ok(mut detector) => {
                let awake = shared.last_awake_ms.load(Ordering::SeqCst).max(watched_from);
                detector.tick(shared.last_beat_ms.load(Ordering::SeqCst), awake, shared.now_ms())
            }
            Err(error) => {
                eprintln!("StallMonitor: stopped: {error}");
                return;
            }
        };
        match event {
            Some(StallEvent::Began { gap_ms }) => {
                stalled = true;
                let frames = stack::capture_gui_stack(&gui_thread);
                write_capture(&log, "stall", &format!("blocked>={gap_ms}ms"), &frames, &mut names);
            }
            Some(StallEvent::Ended { total_ms }) => {
                stalled = false;
                append(&log, &format!("-- stall ended after {total_ms} ms\n"));
            }
            None => {}
        }
        let answered = shared.last_beat_ms.load(Ordering::SeqCst) >= asked;
        if !stalled
            && answered
            && let Some(time) = shared.may_rest()
        {
            watched_from = shared.rest(time);
        }
    }
}

#[cfg(unix)]
fn symbolize(frames: &[usize], names: &mut Names) -> String {
    if names.of.len() > NAMES_KEPT {
        names.of.clear();
    }
    let mut parsed = false;
    let mut text = String::new();
    for (index, &address) in frames.iter().enumerate() {
        let name = names.of.entry(address).or_insert_with(|| {
            parsed = true;
            name_of(address)
        });
        text += &format!("#{index:<2} {address:#x}{name}\n");
    }
    // Parsed debug info is large and what was read of it is kept above.
    if parsed {
        backtrace::clear_symbol_cache();
    }
    text
}

/// What follows a frame's address in the log: its name and place where they are known, and
/// its offset in its file.
#[cfg(unix)]
fn name_of(address: usize) -> String {
    let mut named = None;
    backtrace::resolve(address as *mut c_void, |symbol| {
        if named.is_some() {
            return;
        }
        let name = symbol.name().map_or_else(|| "??".to_owned(), |name| format!("{name:#}"));
        let place = match (symbol.filename(), symbol.lineno()) {
            (Some(file), Some(line)) => format!(" ({}:{line})", file.display()),
            _ => String::new(),
        };
        named = Some(format!(" {name}{place}"));
    });
    named.unwrap_or_default() + &module_offset(address)
}

/// " [clarp-slint+0x1234]": the frame's file and its offset in it, which
/// stays the same from run to run (unlike the address), so a frame the
/// stripped release names "??" can be named later from the same build.
#[cfg(unix)]
fn module_offset(address: usize) -> String {
    // SAFETY: dladdr only reads the loader's tables and fills the zeroed
    // struct it is given; the name it returns lives as long as the module.
    let mut info: libc::Dl_info = unsafe { std::mem::zeroed() };
    if unsafe { libc::dladdr(address as *const c_void, &mut info) } == 0 || info.dli_fname.is_null() {
        return String::new();
    }
    let file = unsafe { std::ffi::CStr::from_ptr(info.dli_fname) }.to_string_lossy();
    let name = Path::new(file.as_ref()).file_name().map_or_else(|| file.to_string(), |n| n.to_string_lossy().into_owned());
    format!(" [{name}+{:#x}]", address.wrapping_sub(info.dli_fbase as usize))
}

fn write_capture(log: &Path, reason: &str, measure: &str, frames: &[usize], names: &mut Names) {
    rotate(log);
    let header = format!(
        // ui-text: allow (the stall log's header line, read by developers, never drawn)
        "== {reason} at {} pid={} {measure} build={} exe={}\n",
        chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%.3f"),
        std::process::id(),
        env!("CARGO_PKG_VERSION"),
        std::env::current_exe().map_or_else(|e| format!("({e})"), |p| p.display().to_string())
    );
    #[cfg(windows)]
    let _ = names;
    #[cfg(windows)]
    let stack = format!("(no signal stack on Windows, {} frames)\n", frames.len());
    #[cfg(unix)]
    let stack = if frames.is_empty() { "(stack not captured)\n".to_owned() } else { symbolize(frames, names) };
    append(log, &(header + &stack));
    eprintln!("clarp {reason}: {measure}, GUI stack in {}", log.display());
}

fn rotate(log: &Path) {
    if std::fs::metadata(log).is_ok_and(|m| m.len() > ROTATE_BYTES) {
        let old = log.with_extension("log.1");
        if let Err(error) = std::fs::rename(log, &old) {
            eprintln!("StallMonitor: cannot rotate {}: {error}", log.display());
        }
    }
}

fn append(log: &Path, text: &str) {
    let written = clarp_core::dirs::private_options()
        .create(true)
        .append(true)
        .open(log)
        .and_then(|mut file| file.write_all(text.as_bytes()));
    if let Err(error) = written {
        eprintln!("StallMonitor: cannot write {}: {error}", log.display());
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::{ACTIVE_FOR_MS, DREW_FOR_MS, HIDDEN_REST, Names, QUIET_REST, SPARSE_MS, Shared, StallMonitor, module_offset, rest, symbolize};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, mpsc::channel};
    use std::time::Duration;

    #[test]
    fn the_watchdog_rests_only_while_nothing_works_or_shows() {
        let idle = ACTIVE_FOR_MS;
        assert_eq!(rest(idle - 1, 16, idle - 1, false), None);
        assert_eq!(rest(idle, 16, idle, false), Some(QUIET_REST));
        assert_eq!(rest(0, 16, 0, true), Some(HIDDEN_REST));
        // A caret blinks twice a second; a clock or an animation is faster.
        assert_eq!(rest(DREW_FOR_MS, 500, idle, false), Some(QUIET_REST));
        assert_eq!(rest(DREW_FOR_MS, 100, idle, false), None);
        assert_eq!(rest(SPARSE_MS, 100, idle, false), Some(QUIET_REST));
        assert_eq!(rest(16, 500, idle, false), None);
    }

    /// A stand-in for the event loop: answers beats until told to block.
    #[test]
    fn a_block_after_a_rest_is_caught_from_the_wake_that_began_it() {
        let folder = tempfile::tempdir().unwrap();
        let log = folder.path().join("stalls.log");
        let (beats, asked) = channel::<Arc<Shared>>();
        let count = Arc::new(AtomicUsize::new(0));
        let counted = count.clone();
        let monitor = StallMonitor::start(150, 0, log.clone(), move |shared| {
            counted.fetch_add(1, Ordering::SeqCst);
            beats.send(shared).is_ok()
        });
        let answer = |time: Duration| {
            let until = std::time::Instant::now() + time;
            while let Ok(shared) = asked.recv_timeout(until.saturating_duration_since(std::time::Instant::now())) {
                shared.beat();
            }
        };
        monitor.shared().set_hidden(true);
        answer(Duration::from_millis(500));
        let before = count.load(Ordering::SeqCst);
        answer(Duration::from_secs(3));
        let quiet = count.load(Ordering::SeqCst) - before;
        assert!(quiet <= 3, "{quiet} beats in three hidden seconds");
        // Shown again and at work: the rest ends at once.
        monitor.shared().set_hidden(false);
        monitor.shared().awake();
        std::thread::sleep(Duration::from_millis(600));
        // Naming the frames of a debug build takes the watchdog a while.
        let written = || std::fs::read_to_string(&log).unwrap_or_default();
        for _ in 0..600 {
            if written().contains("-- stall ended after") {
                break;
            }
            answer(Duration::from_millis(100));
        }
        drop(monitor);
        let log = written();
        assert!(log.contains("== stall at") && log.contains("-- stall ended after"), "{log}");
    }

    #[test]
    fn a_frame_is_named_and_placed_in_its_file() {
        // Inside the function: a frame's address is where it returns to, so
        // resolving looks a byte back.
        let address = symbolize as *const () as usize + 4;
        let mut names = Names::default();
        let text = symbolize(&[address], &mut names);
        assert!(text.contains("symbolize"), "{text}");
        let offset = module_offset(address);
        assert!(offset.starts_with(" [") && offset.contains("+0x") && offset.ends_with(']'), "{offset}");
        assert!(text.contains(&offset), "{text}");
        // The next capture says the same of the frame, from what was kept.
        assert_eq!(symbolize(&[address, address], &mut names).lines().next(), text.lines().next());
        assert_eq!(names.of.len(), 1);
    }
}
