//! Engine wake/pump loop, voice & desktop notification event dispatch, and
//! window callback helper.

use std::rc::Rc;
use std::sync::atomic::Ordering;

use clarp_core::chat_key::ChatKey;
use clarp_core::chat_key::Session;
use clarp_core::features::FeatureDataRequirement;
use clarp_engine::Change;
use clarp_net::by_agent;
use slint::ComponentHandle;

use crate::{
    App, AppWindow, PUMP_SCHEDULED, artifacts_view, perf, platform, playback, window,
};

use super::refresh::change_names;

/// A selected chat in a hidden window, a covered pane or another surface
/// cannot acknowledge a reply. Keyboard focus alone is insufficient.
fn visible_chat(app: &App, window: &AppWindow, session: &str) -> bool {
    shows_chats(app, window) && !session.is_empty() && app.displays_chat(session)
}

/// Whether the person has the chats before them, and nothing over them.
pub(crate) fn shows_chats(app: &App, window: &AppWindow) -> bool {
    platform::desktop::window_focused() && window.global::<crate::ChatLook>().get_window_shown() && chats_in_front(app, window)
}

/// Whether nothing in the window lies over the chats.
pub(crate) fn chats_in_front(app: &App, window: &AppWindow) -> bool {
    window.get_surface() == "chats"
        && !window.get_switcher_open()
        && app.overlay.borrow().is_empty()
        && !window.global::<crate::ArtifactPanelBridge>().get_fullscreen()
}

/// Whether what is said in a chat is told in a popup.
pub(crate) fn popups_wanted(engine: &clarp_engine::Engine) -> bool {
    match engine.settings().string("control/popups", "follow_settings").as_str() {
        "always" => true,
        "never" => false,
        _ => clarp_core::prefs::flag(engine.settings(), "notifyreplies"),
    }
}

/// Recheck after layout. A tall reply may stop following the end when
/// measured, and the reader can change panes before this callback runs.
pub(crate) fn check_visible_read() {
    thread_local! {
        static PENDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    if PENDING.with(|flag| flag.replace(true)) {
        return;
    }
    slint::Timer::single_shot(std::time::Duration::ZERO, || {
        PENDING.with(|flag| flag.set(false));
        with_window(|app, window| {
            if crate::people_view::read(app, window) {
                return;
            }
            let session = {
                let engine = app.engine.borrow();
                if !engine.selected_chat_unread() {
                    return;
                }
                engine.selected_session().to_owned()
            };
            if visible_chat(app, window, &session)
                && !crate::search_view::seeking_message(&session)
                && app.active_report().reading_the_end()
            {
                app.engine.borrow_mut().read_visible_chat(&session);
            }
        });
    });
}

impl App {
    /// Engine changes the voice follows: clips to play, the Host, mute,
    /// and a sent message silencing speech.
    pub(crate) fn voice(&self, changes: &[Change]) {
        let voice_playback = self
            .features
            .borrow()
            .has_data_requirement(FeatureDataRequirement::VoicePlayback);
        let mut sync_live = false;
        for change in changes {
            match change {
                Change::Clips(clips) if voice_playback => {
                    for clip in clips {
                        platform::audio::with(|audio| audio.enqueue_clip(clip.clone()));
                    }
                }
                Change::Silence => {
                    platform::audio::with(platform::audio::Audio::silence);
                }
                Change::Endpoint => {
                    playback::host_changed();
                    let endpoint = self.engine.borrow().endpoint();
                    platform::audio::with(|audio| match &endpoint {
                        Some((url, token)) => audio.set_endpoint(Some(url.clone()), token),
                        None => audio.set_endpoint(None, ""),
                    });
                    sync_live = true;
                }
                Change::HostStatus | Change::ServerInfo => {
                    sync_live = true;
                }
                Change::Preferences => {
                    let muted = self.engine.borrow().muted();
                    platform::audio::with(|audio| audio.set_muted(muted));
                    platform::desktop::muted_changed(muted);
                }
                Change::Notification(popup) => self.popup(popup),
                Change::NotificationRead(session, host, target) => {
                    platform::desktop::close_read(session, host, target)
                }
                _ => {}
            }
        }
        #[cfg(feature = "embedded-webview")]
        if changes.contains(&Change::PlaybackProgress) {
            crate::artifact_panel::follow_audio(self);
        }
        // Check mounted output even with the Updates surface disabled.
        if changes.iter().any(|c| matches!(c,
            Change::Roster | Change::Connection | Change::HostStatus | Change::ServerInfo
                | Change::Publications | Change::Hosts | Change::PeerRepaired(_) | Change::Updates
        )) {
            playback::check_route(self);
        }
        // Peer identification is reported as a merged roster change.
        if changes.iter().any(|c| matches!(c,
            Change::Endpoint | Change::ServerInfo | Change::Connection | Change::Roster
                | Change::Archive | Change::PeerRepaired(_)
        )) {
            platform::audio::with(|audio| audio.recheck_dictations(&self.engine.borrow(), changes));
        }
        if sync_live {
            let live_path = {
                let engine = self.engine.borrow();
                engine
                    .live_transcription_active()
                    .then(|| engine.live_transcription_path().to_owned())
            };
            platform::audio::with(|audio| audio.set_live_transcription_path(live_path));
        }
    }

    /// A popup from the engine, as the reader's switches and the window
    /// allow: none while the window has the keyboard and shows that chat.
    fn popup(&self, popup: &clarp_engine::Popup) {
        let (on, sound) = {
            let engine = self.engine.borrow();
            (popups_wanted(&engine), clarp_core::prefs::flag(engine.settings(), "notifysound"))
        };
        if !on || (popup.selected && self.window.upgrade().is_some_and(|w| visible_chat(self, &w, &popup.session))) {
            return;
        }
        let incoming = &popup.notification;
        // Device-only focus mode affects popups and their sounds. The engine
        // still tracks every receipt, unread boundary and pending decision.
        if self.engine.borrow().settings().boolean(clarp_presenter::fleet_brief::DECISIONS_ONLY, false)
            && !clarp_presenter::fleet_brief::decision_popup(incoming)
        {
            return;
        }
        // The cached portrait's `file://` address, as the desktop takes it.
        let image = self.engine.borrow_mut().avatar_source(&popup.session);
        platform::desktop::notify(platform::desktop::Note {
            title: popup.title.clone(),
            name: Some(incoming.persona.clone())
                .filter(|p| !p.is_empty())
                .unwrap_or_else(|| popup.title.clone()),
            body: popup.body.clone(),
            session: popup.session.clone(),
            agent_id: incoming.agent_id.clone(),
            message_id: incoming.message_id.clone(),
            host: incoming.host.clone(),
            order: incoming.order.clone(),
            sound: incoming.sound(sound),
            image,
            decision_id: incoming.decision_id.clone(),
            revision: incoming.revision,
            response_type: incoming.response_type.clone(),
            choices: if let Some(failure) = incoming
                .failure
                .as_ref()
                .filter(|f| !f.action.is_empty() && f.action != "copy_details")
            {
                // A failed turn: its one action, in the words of its card.
                let action = clarp_core::turn_error::Action {
                    id: failure.action.clone(),
                    at_ms: failure.action_at_ms,
                    ..Default::default()
                };
                let label = action.label_in(
                    clarp_core::turn_error_text::app_language(),
                    chrono::Utc::now().timestamp_millis(),
                );
                vec![(
                    format!("{}{}", platform::desktop::FAILURE, failure.action),
                    label,
                )]
            } else if incoming.decision_id.is_empty() {
                Vec::new()
            } else {
                incoming
                    .options
                    .iter()
                    .map(|c| {
                        (
                            format!("{}{}", platform::desktop::CHOICE, c.id),
                            c.label.clone(),
                        )
                    })
                    .collect()
            },
        });
    }
}

/// What the voice asks of the window (`platform::audio::Notice`).
pub fn audio_notices(notices: Vec<platform::audio::Notice>) {
    use platform::audio::Notice;
    let Some(app) = crate::app() else { return };
    for notice in notices {
        match notice {
            Notice::Muted(muted) => {
                if app.engine.borrow().muted() != muted {
                    app.engine.borrow_mut().set_muted(muted);
                }
            }
            Notice::Error(message) => app.engine.borrow_mut().report_error(&message),
            // i18n: the original chat lost its verified connection during dictation
            Notice::Undelivered(words) => app.engine.borrow_mut().report_undelivered(
                &clarp_core::tr!("Could not send. Check the connection and try again."), &words),
            Notice::Dictation(tag) => {
                let chat = {
                    let mut engine = app.engine.borrow_mut();
                    let Some(said) = platform::audio::with(|audio| audio.take_dictation(&engine, &tag)).flatten() else { continue };
                    if let Some(chat) = app.teammate(&said.target) {
                        drop(engine);
                        with_window(|app, window| crate::people_view::voice::deliver(app, window, &chat, said));
                        continue;
                    }
                    let session = Session::new(&said.target);
                    let platform::audio::Said::Words(transcript) = said.what else { continue };
                    let chat = ChatKey::Agent(session.clone());
                    if said.to_draft {
                        drop(engine);
                        crate::control::acting_for(said.by, || app.add_to_draft(&chat, &transcript.text));
                        continue;
                    }
                    crate::control::acting_for(said.by, || {
                        engine.send_dictation(
                            &transcript.text,
                            &transcript.trace,
                            &transcript.transcription,
                            transcript.hands_free,
                            &session,
                        );
                    });
                    chat
                };
                app.scroll_after_send_in(&chat);
            }
            Notice::Changed => {
                app.voice_state();
                artifacts_view::media_changed();
                playback::refresh_overlays(&app);
                platform::publish_playback();
            }
        }
    }
    pump_now(&app);
}

thread_local! {
    // A direct UI command has already populated the pane for this frame.
    // The engine's queue and each send's state stay independent of this flag.
    static LOCAL_FRAME: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A fast delta can arrive while a cached transcript is being laid out.
/// Let the first local update paint before a queued wake rebuilds that same
/// pane. The next event-loop turn drains everything, even if no Host replies.
pub(crate) fn defer_wake_one_tick() {
    if !LOCAL_FRAME.replace(true) {
        slint::Timer::single_shot(std::time::Duration::ZERO, || {
            LOCAL_FRAME.set(false);
            pump();
        });
    }
}

/// Applies what the engine has queued; scheduled on the UI thread by wake.
pub fn pump() {
    if LOCAL_FRAME.get() {
        return;
    }
    PUMP_SCHEDULED.store(false, Ordering::Release);
    platform::diagnostics::awake();
    let Some(app) = crate::app() else { return };
    let started = std::time::Instant::now();
    let changes = app.engine.borrow_mut().pump();
    crate::control::revision_seen(app.engine.borrow().control_revision());
    if !changes.is_empty() {
        platform::diagnostics::active();
        crate::control::soon();
        let engine = started.elapsed();
        app.refresh(&changes);
        playback::refresh_overlays(&app);
        perf::woke(
            started,
            || format!(
                "engine {:.1} ms; {}",
                perf::ms(engine),
                change_names(&changes)
            ),
        );
    }
    platform::desktop::resume_notification_clicks();
}

/// Runs `act` with the app and its window, when both are there.
pub(crate) fn with_window(act: impl FnOnce(&Rc<App>, &AppWindow)) {
    if let (Some(app), Some(window)) = (crate::app(), window()) {
        act(&app, &window);
    }
}

/// Commands change state synchronously (an optimistic row, a selection):
/// show it without waiting for the next wake.
pub fn pump_now(app: &Rc<App>) {
    let sessions = app
        .pane_state
        .borrow()
        .iter()
        .map(|p| p.session.to_string())
        .collect();
    pump_showing(app, sessions);
}

/// A chat was opened: only its transcript is built. The chats in the panes
/// beside it show what they did, unless the engine says that one changed.
pub fn pump_opened(app: &Rc<App>, session: &str) {
    pump_showing(app, vec![session.to_owned()]);
}

/// Puts the chat the window calls `text` in the active pane, and shows it.
pub(crate) fn show_chat(app: &Rc<App>, text: &str) {
    match app.chat_named(text) {
        Some(ChatKey::Agent(session)) => {
            app.engine.borrow_mut().select(&session);
            pump_opened(app, &session);
        }
        Some(teammate) => crate::people_view::put_in_front(app, &teammate),
        None => {}
    }
}

/// The keyboard moved, from one pane or region to another: no transcript
/// is built for it.
pub fn pump_pending(app: &Rc<App>) {
    pump_showing(app, Vec::new());
}

fn pump_showing(app: &Rc<App>, sessions: Vec<String>) {
    crate::control::soon();
    let started = std::time::Instant::now();
    // What came in meanwhile is not the doing of whoever asks to see it.
    let changes = by_agent::acting(false, || {
        let mut changes = app.engine.borrow_mut().pump();
        changes.extend(sessions.into_iter().map(Change::Conversation));
        app.refresh(&changes);
        changes
    });
    perf::woke(started, || format!("command: {}", change_names(&changes)));
    platform::desktop::resume_notification_clicks();
}
