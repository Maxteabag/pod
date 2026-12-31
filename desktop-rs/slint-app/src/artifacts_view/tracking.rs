use super::*;

pub fn sync_clock(app: &App) {
    let active = needs_clock(app) || !app.artifact_cursor.borrow().is_empty();
    CLOCK.with(|clock| {
        let mut slot = clock.borrow_mut();
        match (active, slot.is_some()) {
            (true, false) => {
                let timer = slint::Timer::default();
                timer.start(slint::TimerMode::Repeated, Duration::from_millis(500), || {
                    let (Some(window), Some(app)) = (crate::window(), crate::app()) else {
                        return;
                    };
                    let want_clock = needs_clock(&app);
                    if want_clock {
                        let bridge = window.global::<ArtifactBridge>();
                        let now = clock_now();
                        if bridge.get_now() != now {
                            bridge.set_now(now);
                        }
                    }
                    let cursor = app.artifact_cursor.borrow().clone();
                    if !cursor.is_empty()
                        && app.overlay.borrow().is_empty()
                        && selected(&app).is_none()
                        && app.artifact_editing.borrow().is_empty()
                        && !seeking()
                    {
                        app.artifact_cursor.borrow_mut().clear();
                        app.refresh(&[Change::Updates]);
                        crate::commands::show_hints(&app, &window);
                    }
                    if !want_clock && app.artifact_cursor.borrow().is_empty() {
                        CLOCK.with(|c| {
                            c.borrow_mut().take();
                        });
                    }
                });
                *slot = Some(timer);
            }
            (false, true) => {
                *slot = None;
            }
            _ => {}
        }
    });
}

const TRACK_WINDOW: Duration = Duration::from_millis(1500);

pub fn wake_tracking() {
    let deadline = Instant::now() + TRACK_WINDOW;
    TRACK_UNTIL.with(|u| u.set(Some(deadline)));
    if TRACK_STOP.with(|slot| slot.borrow().is_some()) {
        return;
    }
    if let Some(window) = crate::window() {
        let bridge = window.global::<ArtifactBridge>();
        if !bridge.get_tracking_cards() {
            bridge.set_tracking_cards(true);
        }
    }
    arm_tracking_stop(TRACK_WINDOW);
}

fn arm_tracking_stop(wait: Duration) {
    TRACK_STOP.with(|slot| {
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::SingleShot, wait, || {
            if seeking() {
                TRACK_UNTIL.with(|u| u.set(Some(Instant::now() + TRACK_WINDOW)));
                arm_tracking_stop(TRACK_WINDOW);
                return;
            }
            if let Some(until) = TRACK_UNTIL.with(std::cell::Cell::get) {
                let now = Instant::now();
                if now < until {
                    arm_tracking_stop(until - now);
                    return;
                }
            }
            TRACK_UNTIL.with(|u| u.set(None));
            TRACK_STOP.with(|s| {
                s.borrow_mut().take();
            });
            if let Some(window) = crate::window() {
                window.global::<ArtifactBridge>().set_tracking_cards(false);
            }
        });
        *slot.borrow_mut() = Some(timer);
    });
}

fn needs_clock(app: &App) -> bool {
    let Ok(panes) = app.pane_state.try_borrow() else {
        return true;
    };
    crate::handoff_view::is_open(app)
        || panes.iter().any(|pane| pane.is_shown() && pane.has_clock_artifact)
        || crate::org_view::cards::tick()
}

thread_local! {
    static CLOCK: std::cell::RefCell<Option<slint::Timer>> = const { std::cell::RefCell::new(None) };
    static TRACK_STOP: std::cell::RefCell<Option<slint::Timer>> = const { std::cell::RefCell::new(None) };
    static TRACK_UNTIL: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}
