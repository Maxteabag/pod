//! Isolated first-run journeys, driven by slint-app/tests/onboarding.py.
//! The desktop renders its usual controls. Both servers are loopback fixtures.
use clarp_core::chat_key::ChatKey;
use clarp_core::chat_key::Session;
use std::time::{Duration, Instant};

use crate::org_view::check::{center, click, item};
use crate::{AppWindow, HostDownBridge, LaunchHub, OrgBridge, headless};
use slint::{ComponentHandle, Model};

const PROMPT: &str = "draft an agenda for the weekly check-in";

struct Walk {
    start: Instant,
    stage: usize,
    out: String,
    prefix: String,
    prompt: String,
    original: String,
    sent_frame: Option<u64>,
}

impl Walk {
    fn shot(&self, name: &str) {
        headless::save_frame(&format!("{}/{name}.png", self.out)).unwrap();
    }

    fn welcome(&mut self, w: &AppWindow) -> bool {
        let org = w.global::<OrgBridge>();
        let down = w.global::<HostDownBridge>();
        match self.stage {
            0 => {
                if w.get_overlay() == "connection" && item(w, "connection-demo").is_some() {
                    self.prefix = "connection-".to_owned();
                } else if down.get_full_page()
                    && down.get_page().first_run
                    && w.get_overlay().is_empty()
                {
                    self.prefix = "onboarding-".to_owned();
                } else {
                    return false;
                }
                assert!(down.get_invite_enabled());
                assert!(w.get_error().is_empty(), "first run must not report a failed local probe");
                assert!(w.global::<crate::ConnectionBridge>().get_dialog_error().is_empty());
                self.shot("welcome");
                click(w, &format!("{}demo", self.prefix));
            }
            1 => {
                center(w, &format!("{}demo-reply", self.prefix));
                println!(
                    "ok  sample reply at {} ms",
                    self.start.elapsed().as_millis()
                );
                self.shot("sample");
                click(w, &format!("{}demo-next", self.prefix));
            }
            2 => {
                self.shot("reminder");
                click(w, &format!("{}demo", self.prefix));
            }
            3 => {
                click(w, &format!("{}show-install", self.prefix));
            }
            4 => {
                assert!(down.get_show_install());
                self.shot("install");
                click(w, &format!("{}show-install", self.prefix));
            }
            5 => {
                if self.prefix == "onboarding-" {
                    click(w, "onboarding-pair-remote");
                }
            }
            6 => {
                assert_eq!(w.get_overlay(), "connection");
                center(w, "connection-code");
                self.shot("pair");
                click(w, "connection-invite");
            }
            7 => {
                assert_eq!(w.get_surface(), "organization");
                assert!(w.get_overlay().is_empty());
                assert!(!org.get_signed_in());
                self.shot("invite");
                let base = std::env::var("CLARP_TEST_ORG").unwrap();
                assert!(base.starts_with("http://127.0.0.1:"));
                let mut url = url::Url::parse("pod://org-join").unwrap();
                url.query_pairs_mut()
                    .append_pair("code", "sky")
                    .append_pair("url", &base);
                click(w, "org-invite-input");
                headless::type_text(url.as_str());
                assert_eq!(org.get_join_input().as_str(), url.as_str());
                assert!(
                    org.invoke_invite_preview(org.get_join_input(), org.get_join_address())
                        .contains(&base)
                );
            }
            8 => {
                assert!(!org.get_signed_in());
                self.shot("review");
                click(w, "org-invite-join");
            }
            9 => {
                if org.get_busy() || !org.get_signed_in() {
                    assert!(
                        org.get_error_message().is_empty(),
                        "{}",
                        org.get_error_message()
                    );
                    return false;
                }
                assert!(org.get_join_input().is_empty());
                assert_eq!(org.get_user_id(), "sky");
                self.shot("joined");
                w.global::<OrgBridge>().invoke_select_tab("rooms".into());
            }
            _ => {
                if org.get_busy() {
                    return false;
                }
                assert!(
                    org.get_error_message().is_empty(),
                    "{}",
                    org.get_error_message()
                );
                assert_eq!(org.get_active_tab(), "rooms");
                assert!(w.get_overlay().is_empty());
                self.shot("rooms");
                return finish();
            }
        }
        true
    }

    fn draft(&mut self, w: &AppWindow) -> bool {
        let app = crate::app().unwrap();
        let hub = w.global::<LaunchHub>();
        match self.stage {
            0 => {
                // The first snapshot can select the session before the editor
                // takes the keyboard. Dispatch Ctrl+N only after that handoff.
                if !app.engine.borrow().connected()
                    || app.active_session().is_empty()
                    || !app.active_report().composer_focused
                {
                    return false;
                }
                self.original = app.active_session().to_string();
                app.set_draft_at(&app.active_id(), "keep", 4);
                headless::press_with(&[slint::platform::Key::Control], "n");
            }
            1 => {
                if !app.active_report().composer_focused {
                    return false;
                }
                self.shot("new-chat");
                headless::type_text(PROMPT);
            }
            2 => {
                self.prompt = app.active_draft();
                assert_eq!(self.prompt, PROMPT);
                assert!(!hub.get_instant_launching());
                assert_eq!(app.engine.borrow().draft(&ChatKey::Agent(Session::new(&self.original))), "keep");
                self.shot("editable");
                crate::launch_view::close_instant(&app, w);
            }
            3 => {
                assert_eq!(app.active_draft(), "keep");
                assert!(item(w, "rail-new-chat").is_none());
                click(w, "sidebar-new-chat");
            }
            4 => {
                if !app.active_report().composer_focused {
                    return false;
                }
                headless::type_text(PROMPT);
            }
            5 => {
                assert_eq!(app.active_draft(), self.prompt);
                assert!(hub.get_instant_open() && !hub.get_instant_launching());
                assert!(item(w, "composer-send").is_none());
                headless::press(slint::platform::Key::Return);
            }
            6 => {
                if hub.get_instant_open() || app.active_session() == self.original {
                    return false;
                }
                let log =
                    std::fs::read_to_string(std::env::var("CLARP_TEST_HOST_LOG").unwrap()).unwrap();
                let requests: Vec<_> = log
                    .lines()
                    .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                    .filter(|row| row["method"] == "POST")
                    .collect();
                let sends: Vec<_> = requests.iter().filter(|r| r["path"] == "/send").collect();
                if sends.is_empty() {
                    return false;
                }
                assert_eq!(
                    requests.iter().filter(|r| r["path"] == "/agents").count(),
                    1
                );
                assert_eq!(sends.len(), 1);
                assert_eq!(sends[0]["body"]["session"], app.active_session().as_str());
                assert_eq!(sends[0]["body"]["text"], self.prompt);
                assert_eq!(app.engine.borrow().draft(&ChatKey::Agent(Session::new(&self.original))), "keep");
                // The loopback Host can receive the POST before the new pane
                // paints. Capture the outgoing row after its first redraw.
                if !app.active_messages().is_some_and(|rows| {
                    rows.iter().any(|row| {
                        row.author == "user"
                            && item(w, &format!("row:{}", row.id))
                                .is_some_and(|r| r.is_visible() && r.geometry().size.height > 1.)
                    })
                }) {
                    return false;
                }
                let frame = headless::frames_drawn();
                if frame == *self.sent_frame.get_or_insert(frame) {
                    w.window().request_redraw();
                    return false;
                }
                self.shot("sent");
                app.engine.borrow_mut().select(&Session::new("pair:a1:a2"));
                crate::pump();
            }
            7 => {
                if !app.active_view().is_some_and(|v| v.pair) {
                    return false;
                }
                assert!(!composer_visible(w));
                crate::launch_view::open_instant(&app, w);
            }
            8 => {
                assert!(composer_visible(w));
                if !app.active_report().composer_focused {
                    return false;
                }
                headless::type_text(PROMPT);
            }
            9 => {
                assert!(!app.active_draft().is_empty());
                assert!(app.engine.borrow().draft(&ChatKey::Agent(Session::new("pair:a1:a2"))).is_empty());
                center(w, "composer-editor");
                assert!(item(w, "composer-send").is_none());
                self.shot("editable-over-pair");
                crate::launch_view::close_instant(&app, w);
            }
            _ => {
                assert_eq!(app.active_session(), "pair:a1:a2");
                assert!(app.active_draft().is_empty());
                assert!(!composer_visible(w));
                return finish();
            }
        }
        true
    }
}

fn composer_visible(w: &AppWindow) -> bool {
    let id = crate::app().unwrap().active_id();
    item(w, &format!("composer-box:{id}"))
        .is_some_and(|element| element.is_visible() && element.geometry().size.height > 1.)
}

fn finish() -> bool {
    println!("E2E_PASS");
    slint::quit_event_loop().unwrap();
    false
}

pub fn start(name: &str, out: String) {
    let welcome = name == "onboarding";
    let state = std::cell::RefCell::new(Walk {
        start: Instant::now(),
        stage: 0,
        out,
        prefix: String::new(),
        prompt: String::new(),
        original: String::new(),
        sent_frame: None,
    });
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(250),
        move || {
            let Some(w) = crate::window() else { return };
            let mut walk = state.borrow_mut();
            // The event loop services timers before painting. A slow first
            // layout can therefore leave the first tick with no frame to save.
            let painted = headless::frames_drawn() != 0;
            if walk.start.elapsed() >= Duration::from_secs(45) {
                if painted {
                    walk.shot("timeout");
                }
                panic!("first-run stage {} timed out", walk.stage);
            }
            if !painted {
                return;
            }
            if if welcome {
                walk.welcome(&w)
            } else {
                walk.draft(&w)
            } {
                println!(
                    "ok  stage {} in {} ms",
                    walk.stage,
                    walk.start.elapsed().as_millis()
                );
                walk.stage += 1;
            }
        },
    );
    thread_local! { static DRIVER: std::cell::RefCell<Option<slint::Timer>> = const { std::cell::RefCell::new(None) }; }
    DRIVER.set(Some(timer));
}
