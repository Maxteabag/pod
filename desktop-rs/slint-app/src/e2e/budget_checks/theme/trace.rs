//! Keep the hot path small. Count every software render, including empty
//! ones. Only read the renderer history and build JSON once timing stops.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::App;
use crate::headless::{self, Phase};

use super::{Case, DRAFT, IDLE, PARTIAL, TAIL, Target};

#[derive(Clone, Copy)]
pub(super) struct Stamp {
    pub wall: Instant,
    pub process: Duration,
    pub ui: Duration,
    pub renders: usize,
}

fn cpu(clock: libc::clockid_t) -> Result<Duration, String> {
    // SAFETY: clock_gettime writes to a valid timespec on success.
    let mut time: libc::timespec = unsafe { std::mem::zeroed() };
    if unsafe { libc::clock_gettime(clock, &mut time) } != 0 {
        return Err(format!(
            "clock_gettime({clock}): {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(Duration::new(time.tv_sec as u64, time.tv_nsec as u32))
}

impl Stamp {
    pub fn read() -> Result<Self, String> {
        Ok(Self {
            wall: Instant::now(),
            process: cpu(libc::CLOCK_PROCESS_CPUTIME_ID)?,
            ui: cpu(libc::CLOCK_THREAD_CPUTIME_ID)?,
            renders: headless::frames_drawn() as usize,
        })
    }
}

pub(super) struct Draw {
    pub end: Stamp,
    pub inputs: usize,
    pub offset: f32,
    pub top: i32,
    pub draft_bytes: usize,
}

pub(super) struct Trace {
    pub case: Case,
    pub target: Target,
    pub profile_from: f64,
    pub start: Stamp,
    pub activity_end: Option<Stamp>,
    pub lifted: Option<Instant>,
    pub dispatched: Vec<Duration>,
    pub draws: Vec<Draw>,
    pub foreground: bool,
    pub initial_offset: f32,
    pub error: Option<String>,
}

impl Trace {
    fn drawn(&mut self) -> Result<(), String> {
        let end = Stamp::read()?;
        let app = crate::app().ok_or("no application at render completion")?;
        let report = app.active_report();
        // An idle popover or a backgrounded window invalidates the
        // measurement. Keep recording if that happens.
        self.foreground &= app.window.upgrade().is_some_and(|w| super::foreground(&w));
        if self.case == Case::Idle {
            self.foreground &= report.composer_focused && report.at_end;
        }
        self.draws.push(Draw {
            end,
            inputs: self.dispatched.len(),
            offset: report.offset,
            top: report.top,
            draft_bytes: if self.case == Case::Typing {
                app.active_draft().len()
            } else {
                0
            },
        });
        if self.case != Case::Idle && self.dispatched.len() == self.case.inputs() {
            self.activity_end.get_or_insert(end);
        }
        Ok(())
    }

    fn scroll(&self, delta: f32, phase: Phase) {
        let r = self.target;
        headless::scroll(r.x + r.width * 0.5, r.y + r.height * 0.45, delta, phase);
    }

    fn dispatch(&mut self, index: usize) {
        self.dispatched.push(self.start.wall.elapsed());
        match self.case {
            Case::Idle => unreachable!(),
            Case::Scroll => {
                // The default headless limiter waits a *full interval after*
                // each render. Our input deadlines already pace these draws.
                // Let the renderer service this tick immediately, and restore
                // the ordinary limiter after the draw for unsolicited frames.
                headless::pace(headless::Pacing { hz: 0, ..PARTIAL });
                if index == 0 {
                    self.scroll(0., Phase::Started);
                }
                self.scroll(24., Phase::Moved);
            }
            Case::Typing => headless::press(&DRAFT[index..index + 1]),
        }
    }
}

/// Deadlines are relative to the first input. A delayed event loop must
/// handle all queued inputs, so coalescing cannot silently stretch the
/// workload or earn a frame for every input in a single redraw.
fn input(recording: &Rc<RefCell<Trace>>) {
    let mut trace = recording.borrow_mut();
    if trace.error.is_some() {
        return;
    }
    let case = trace.case;
    let now = trace.start.wall.elapsed();
    let mut next = trace.dispatched.len();
    while next < case.inputs() && case.due(next) <= now {
        trace.dispatch(next);
        next += 1;
    }
    if next == case.inputs() && case == Case::Typing {
        return;
    }
    // A touchpad lift follows the last motion one refresh later. Any
    // remaining movement and CPU time appear in the recorded tail.
    let lift = next == case.inputs();
    let delay = case.due(next).saturating_sub(trace.start.wall.elapsed());
    let millis = delay.as_nanos().div_ceil(1_000_000).max(1) as u64;
    let weak = Rc::downgrade(recording);
    slint::Timer::single_shot(Duration::from_millis(millis), move || {
        let Some(recording) = weak.upgrade() else {
            return;
        };
        if lift {
            let mut trace = recording.borrow_mut();
            trace.lifted = Some(Instant::now());
            trace.scroll(0., Phase::Ended);
            headless::pointer_exit();
        } else {
            input(&recording);
        }
    });
}

pub(super) fn begin(case: Case, target: Target, app: &App) -> Result<Rc<RefCell<Trace>>, String> {
    if !app.active_draft().is_empty() || !app.active_report().composer_focused {
        return Err("expected the empty composer to have focus".into());
    }
    let recording = Rc::new(RefCell::new(Trace {
        case,
        target,
        dispatched: Vec::with_capacity(case.inputs()),
        draws: Vec::with_capacity(case.inputs() + 64),
        activity_end: None,
        lifted: None,
        error: None,
        foreground: true,
        initial_offset: app.active_report().offset,
        profile_from: super::super::monotonic(),
        start: Stamp::read()?,
    }));
    let watch = recording.clone();
    headless::after_draw(Some(Box::new(move || {
        headless::pace(PARTIAL);
        let mut trace = watch.borrow_mut();
        if let Err(error) = trace.drawn() {
            trace.error = Some(error);
        }
    })));
    if case != Case::Idle {
        input(&recording);
    }
    Ok(recording)
}

pub(super) fn done(recording: &Rc<RefCell<Trace>>, moving: bool) -> bool {
    let trace = recording.borrow();
    if trace.error.is_some() {
        return true;
    }
    if trace.case == Case::Idle {
        return trace.start.wall.elapsed() >= IDLE;
    }
    if let Some(end) = trace.activity_end
        && end.wall.elapsed() >= TAIL
        && (trace.case != Case::Scroll
            || (!moving && trace.lifted.is_some_and(|lift| lift.elapsed() >= TAIL)))
    {
        return true;
    }
    // A missing final repaint or a glide that never settles fails the
    // measurement. Still publish the samples before the stage watchdog.
    trace.start.wall.elapsed() >= Duration::from_secs(12)
}
