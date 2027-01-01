use super::{
    registry::DesktopCommand::{self, *},
    *,
};
use crate::{app_update, artifact_panel, commands, people_view, playback::audio, stories_view};
use clarp_core::reading_theme;
use clarp_engine::Change;

pub(super) fn apply(
    cmd: DesktopCommand,
    app: &Rc<App>,
    w: &AppWindow,
    p: &Value,
) -> Result<(), String> {
    let run = |action| {
        if commands::run(app, w, action) {
            Ok(())
        } else {
            Err(format!("{action} unavailable"))
        }
    };
    let active = app.selected_text();
    let session = p["session"].as_str().unwrap_or(&active);
    let id = || field(p, "id");
    match cmd {
        UploadsOpen | OpenUploads | UploadsRefresh => run("uploads")?,
        UploadsDelete => crate::uploads::action(app, w, "delete", id()?)?,
        ClipOpen | ClipStart | ClipPause | ClipResume | ClipStopSave | ClipDiscard | ClipSearch
        | ClipNotes | ClipTags | ClipPlay | ClipSeek | ClipRename | ClipDelete | ClipSendToAgent => {
            crate::recordings::apply(cmd, app, w, p)?
        }
        PlayArtifact => {
            let id = id()?;
            let open = match p.get("open_player") {
                None => true,
                Some(Value::Bool(open)) => *open,
                _ => return Err("expected boolean open_player".into()),
            };
            audio::play(app, id, p)?;
            if open {
                // The chapters of the version that plays.
                artifact_panel::open_audio_player(app, w, &crate::people_view::rows::shown(id))?;
            }
        }
        AudioPause | AudioResume => audio::pause(app, w, cmd == AudioPause)?,
        AudioSeek => audio::seek(app, w, p)?,
        AudioChapter => audio::chapter(app, w, p)?,
        AudioStatus => {} // The receipt reads the playhead after pumping pending events.
        AudioStop => {
            if audio::active() {
                crate::playback::close()
            }
        }
        Back => run("escape")?,
        Section => routes::open(app, w, &format!("settings/{}", field(p, "section")?))?,
        Search | Filter => {
            if w.get_surface() != "chats" {
                routes::open(app, w, "chats")?
            }
            if cmd == Search {
                w.set_sidebar_visible(true);
                w.invoke_focus_search();
            }
            if let Some(query) = p["query"].as_str() {
                w.invoke_set_search_query(query.into())
            } else if cmd == Filter {
                return Err("missing query".into());
            }
        }
        SearchClose => {
            w.invoke_set_search_query("".into());
            app.focus_transcript();
        }
        Goal => {
            routes::open(app, w, "goals")?;
            crate::hubs::select_plan(w, id()?)
        }
        Dashboard => routes::open(app, w, &format!("dashboards/{}", id()?))?,
        Artifact | Media | Decision => {
            let id = artifact_id(app, id()?);
            artifact_panel::open_artifact(app, w, &id);
            if !artifact_panel::is_open(w) {
                return Err("item unavailable".into());
            }
        }
        Story => stories_view::open_by_id(app, w, id()?)?,
        Next => w.global::<crate::StoryViewerBridge>().invoke_next(),
        Prev => w.global::<crate::StoryViewerBridge>().invoke_prev(),
        Close => w.global::<crate::StoryViewerBridge>().invoke_close(),
        Resolve | Dismiss => crate::artifacts_view::control_decision(
            app,
            &artifact_id(app, id()?),
            cmd == Dismiss,
            p,
        )?,
        New => {
            let backend = p["backend"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| app.engine.borrow().quick_start_backend());
            let model = p["model"].as_str().unwrap_or_default();
            let dir = p["cwd"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| app.engine.borrow().launch_directory());
            if let Some(name) = p["name"].as_str() {
                if name.trim().is_empty() || backend.is_empty() || dir.is_empty() {
                    return Err("name, backend and cwd required".into());
                }
                app.engine.borrow_mut().create_agent(
                    name,
                    &dir,
                    &backend,
                    model,
                    "",
                    "",
                    "fresh",
                    "",
                    vec![],
                );
            } else if let Some(persona) = p["persona"].as_str() {
                let mut e = app.engine.borrow_mut();
                e.set_launch_directory(&dir);
                if !e.quick_start_contact(persona, &backend, model, "") {
                    return Err("contact unavailable".into());
                }
            } else if p["backend"].is_string() {
                crate::launch_view::open_launch(app, w, &backend, model, "", false, &dir)
            } else {
                crate::launch_view::open_hub(app, w)
            }
        }
        Pin | Unpin | Snooze | Wake | Mute | Unmute | Archive | Restore => {
            if session.is_empty() {
                return Err("missing session".into());
            }
            if let Some(teammate) = app.teammate(session) {
                match cmd {
                    Pin | Unpin => people_view::list::pin(app, &teammate, cmd == Pin),
                    Snooze => people_view::list::put_off(app, &teammate, p["duration"].as_str().unwrap_or("hour")),
                    Wake => people_view::list::put_off(app, &teammate, "wake"),
                    Mute | Unmute => people_view::menu::mute_for_good(app, &teammate, cmd == Mute),
                    _ => return Err("a teammate's chat is not archived".into()),
                }
                return Ok(());
            }
            match cmd {
                Pin | Unpin => {
                    let mut e = app.engine.borrow_mut();
                    let key = pin_key(&e, session);
                    e.settings_mut().set(&key, cmd == Pin);
                    drop(e);
                    app.refresh(&[Change::Roster])
                }
                Snooze | Wake => crate::triage::set(
                    app,
                    session,
                    if cmd == Wake {
                        "wake"
                    } else {
                        p["duration"].as_str().unwrap_or("hour")
                    },
                ),
                Mute | Unmute => app
                    .engine
                    .borrow_mut()
                    .set_agent_push_muted(session, cmd == Mute),
                _ => app
                    .engine
                    .borrow_mut()
                    .set_agent_archived(session, cmd == Archive),
            }
        }
        Scroll => match field(p, "message_id")? {
            "top" => app.scroll_to_row(0),
            "bottom" => app.to_latest(),
            message => {
                if !app.active_chat().is_some_and(|chat| app.reveal_message(&chat, message, None)) {
                    return Err("message not found".into());
                }
            }
        },
        Work => run("show-work")?,
        Set | Append | Clear | Send => {
            let text = p["text"].as_str();
            match (cmd, text) {
                (Clear, _) => composer::write(app, ""),
                (Set, Some(text)) => composer::write(app, text),
                (Append, Some(text)) => composer::write(app, &(composer::text(app) + text)),
                (Send, _) if text.is_some() || p.get("text").is_none() => composer::send(app, w, text)?,
                _ => return Err("expected text".into()),
            }
        }
        Stop => w.invoke_stop(composer::pane(app)),
        Record | Finish => {
            let recording = crate::platform::audio::with(|audio| audio.recording())
                .ok_or("audio unavailable")?;
            if recording != (cmd == Record) {
                run("talk")?
            }
        }
        MicOff | MicOn | Speaker => voice::audio(cmd == Speaker, cmd == MicOff)?,
        StudioOpen | StudioClose | Token | Save | Preview | Reset | Delete => {
            studio(cmd, app, w, p)?
        }
        Artifacts => run("toggle-artifacts")?,
        Sidebar => run("sidebar")?,
        Inspector => {
            let profile = w.global::<crate::ProfileBridge>();
            if w.get_overlay() == "profile" {
                profile.invoke_close()
            } else if w.get_overlay() == people_view::person::OVERLAY {
                people_view::person::close(app, w)
            } else {
                profile.invoke_open_for_pane(app.active_id())
            }
        }
        Window => {
            let mut child =
                std::process::Command::new(std::env::current_exe().map_err(|e| e.to_string())?)
                    .spawn()
                    .map_err(|e| e.to_string())?;
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Pointer => pointer(w, p)?,
        Key => {
            use slint::platform::WindowEvent;
            let text = p["text"].as_str().ok_or("expected text")?;
            let phase = p["phase"].as_str().unwrap_or("tap");
            if !matches!(phase, "press" | "release" | "tap") {
                return Err("invalid key phase".into());
            }
            if phase != "release" {
                w.window()
                    .dispatch_event(WindowEvent::KeyPressed { text: text.into() })
            }
            if phase != "press" {
                w.window()
                    .dispatch_event(WindowEvent::KeyReleased { text: text.into() })
            }
        }
        Quit => slint::quit_event_loop().map_err(|e| e.to_string())?,
        TrayMute => app
            .engine
            .borrow_mut()
            .set_muted(p["muted"].as_bool().ok_or("missing muted")?),
        Focus => {
            w.window().set_minimized(false);
            w.show().map_err(|e| e.to_string())?;
        }
        Check | Apply => app_update::action(
            app,
            w,
            if cmd == Check {
                app_update::CHECK
            } else if app_update::row(false).is_some_and(|row| row.software_update.restart_ready) {
                app_update::RESTART
            } else {
                app_update::DOWNLOAD
            },
        ),
        Reload => run("refresh")?,
        Copy => crate::platform::clipboard::copy(&format!(
            "Pod {}, {}, {}",
            env!("CARGO_PKG_VERSION"),
            app_update::BUILD_SHA,
            w.get_surface()
        ))?,
        Hold | Resume | Switch => voice::select(field(p, "session")?, cmd == Hold, cmd == Switch)?,
        OrgSwitch | OrgJoin | OrgShareArtifact | OrgAccount | OrgProfile | OrgDirectOpen | OrgDirectSend | OrgCallStart
        | OrgCallAnswer | OrgCallDecline | OrgCallEnd | OrgCallConsent => {
            crate::org_view::commands::apply(cmd, app, w, p)?
        }
        Account => {
            return Err("feature unavailable on Desktop".into());
        }
        Callback(_) | Shortcut | SettingSet | SettingPatch | HostAdd | HostSwitch | HostEdit
        | HostRemove | MenuSet | MenuAdd | MenuRemove | MenuReorder | MenuPin | MenuUnpin
        | NavOpen | ChatOpen | AudioMute | AudioUnmute | OracleStart | OracleStop | CallStart
        | CallEnd | SheetDismiss | PresetApply | Refresh | Add | Remove => {
            unreachable!("handled by registry")
        }
    }
    Ok(())
}

pub(crate) fn pin_key(e: &clarp_engine::Engine, session: &str) -> String {
    format!("desktop/pin/{}/{session}", e.server_id())
}

fn artifact_id(app: &App, id: &str) -> String {
    app.engine
        .borrow()
        .attention_items()
        .iter()
        .find(|r| r["decision_id"] == id || r["decision"]["decision_id"] == id)
        .and_then(|r| r["artifact_id"].as_str())
        .unwrap_or(id)
        .to_owned()
}

fn studio(cmd: DesktopCommand, app: &Rc<App>, w: &AppWindow, p: &Value) -> Result<(), String> {
    let editor = w.global::<crate::Studio>();
    match cmd {
        StudioOpen | Reset => {
            let id = p["theme_id"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| app.engine.borrow().reading_theme());
            if reading_theme::normalized_theme_id(&id) != id {
                return Err("unknown theme".into());
            }
            crate::studio::open_theme(app, w, &id)
        }
        StudioClose => editor.invoke_cancel(),
        Delete => {
            if field(p, "theme_id")? != reading_theme::CUSTOM_ID {
                return Err("only the custom theme is editable".into());
            }
            let mut e = app.engine.borrow_mut();
            if e.reading_theme() == reading_theme::CUSTOM_ID {
                e.set_reading_theme(reading_theme::default_theme_id())
            }
            e.settings_mut().remove(reading_theme::CUSTOM_KEY);
            reading_theme::restore(None)?;
            drop(e);
            if w.get_overlay() == "theme-studio" {
                editor.invoke_cancel()
            }
            app.refresh(&[Change::Preferences])
        }
        _ => {
            let source = editor.get_source();
            let mut value: Value = serde_json::from_str(p["source"].as_str().unwrap_or(&source))
                .map_err(|e| e.to_string())?;
            if cmd == Token {
                let mut target = &mut value;
                for key in field(p, "key")?.split('.') {
                    target = target.get_mut(key).ok_or("unknown theme token")?
                }
                *target = p.get("value").ok_or("missing value")?.clone();
            }
            if let Some(name) = p["name"].as_str() {
                value["label"] = json!(name)
            }
            let source = serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?;
            crate::studio::set_source(w, source);
            if !editor.get_valid() {
                return Err(editor.get_feedback().to_string());
            }
            if cmd == Save {
                editor.invoke_apply();
                if w.get_overlay() == "theme-studio" {
                    return Err(editor.get_feedback().to_string());
                }
            }
        }
    }
    Ok(())
}

fn pointer(w: &AppWindow, p: &Value) -> Result<(), String> {
    use slint::platform::{PointerEventButton, WindowEvent};
    let coord = |key: &str| {
        p[key]
            .as_f64()
            .map(|v| v as f32)
            .filter(|v| v.is_finite())
            .ok_or("expected logical position")
    };
    let position = slint::LogicalPosition::new(coord("x")?, coord("y")?);
    let button = match p["button"].as_str().unwrap_or("left") {
        "left" => PointerEventButton::Left,
        "right" => PointerEventButton::Right,
        "middle" => PointerEventButton::Middle,
        _ => return Err("invalid button".into()),
    };
    let phase = p["phase"].as_str().unwrap_or("click");
    if !matches!(phase, "click" | "press" | "release" | "move") {
        return Err("invalid pointer phase".into());
    }
    w.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    if matches!(phase, "click" | "press") {
        w.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button })
    }
    if matches!(phase, "click" | "release") {
        w.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button })
    }
    Ok(())
}
