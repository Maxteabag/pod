//! One isolated theme, sidebar and scale per fake Host. tools/visual-matrix
//! drives the product of those axes and verifies that every scene arrived.
mod inspect;
mod press;
#[cfg(target_os = "linux")]
pub(super) use inspect::budget_backdrop;

use std::{env, fs, rc::Rc, time::Duration};

use clarp_core::chat_key::Session;
use clarp_core::reading_theme;
use serde_json::json;
use slint::{ComponentHandle, ModelRc, VecModel, platform::Key};

use super::{Stage, app_now, check, control, run_stages};
use crate::{AppWindow, headless};

const DRAFT: &str =
    "Keep the first train.\nPlease add the platform number and the walk to the ferry.";
const DENSE: [&str; 4] = ["workspace", "composer", "tooltip", "picker"];
const SCENES: [&str; 7] = [
    "workspace",
    "composer",
    "settings",
    "keymap",
    "connection",
    "members",
    "budgets",
];

struct Case {
    out: String,
    theme: String,
    scale: f32,
    layout: String,
    width: Option<u32>,
}

impl Case {
    fn load(out: String) -> Result<Self, String> {
        let ids: Vec<_> = reading_theme::themes()
            .iter()
            .map(|t| t["id"].as_str().expect("theme id"))
            .collect();
        let theme = env::var("CLARP_VISUAL_THEME").unwrap_or_else(|_| ids[0].to_owned());
        let installed = !ids.contains(&theme.as_str());
        if installed && (!super::dense_fixture() || reading_theme::theme(&theme)["id"] != theme) {
            return Err(format!("unknown theme {theme}"));
        }
        let layout = env::var("CLARP_VISUAL_LAYOUT").unwrap_or_else(|_| "narrow".into());
        let width = match layout.as_str() {
            "compact" => None,
            "narrow" => Some(200),
            "wide" => Some(420),
            _ => return Err(format!("unknown sidebar {layout}")),
        };
        let scale = match env::var("CLARP_VISUAL_SCALE").as_deref() {
            Ok("0.85") => 0.85,
            Ok("1.25") => 1.25,
            Ok("1.5") => 1.5,
            Ok("1.8") => 1.8,
            Ok("1") | Err(env::VarError::NotPresent) => 1.0,
            _ => return Err("expected scale 0.85, 1, 1.25, 1.5 or 1.8".into()),
        };
        // Compare both the literal input (the driver checks this against
        // disk) and the verified bytes. An OKLCH-only change is observable.
        let source = if installed {
            let path = env::var_os("CLARP_TEST_THEME_FILE").ok_or("missing theme fixture")?;
            let input = fs::read_to_string(path).map_err(|e| e.to_string())?;
            let doc: serde_json::Value = serde_json::from_str(input.trim_start_matches('\u{feff}'))
                .map_err(|e| e.to_string())?;
            let entries = match doc {
                serde_json::Value::Array(items) => items,
                item => vec![item],
            };
            entries
                .into_iter()
                .find(|v| v["id"] == theme)
                .and_then(|v| v.as_object().cloned())
        } else {
            [
                include_str!("../../../../core/src/reading_themes.json"),
                include_str!("../../../../core/src/personalities.json"),
            ]
            .into_iter()
            .flat_map(|doc| serde_json::from_str::<Vec<beauty_compiler::Object>>(doc).unwrap())
            .find(|item| item["id"] == theme)
        }
        .ok_or("missing source document")?;
        let normalized = beauty_compiler::validate(source.clone())?;
        if normalized.spec != *reading_theme::theme(&theme) {
            return Err(format!(
                "compiled theme differs from normalized source for {theme}"
            ));
        }
        let manifest = json!({
            "themes": ids, "theme": theme, "scale": scale, "layout": layout,
            "definition": normalized.spec, "source": source, "installed": installed,
            "scenes": if super::dense_fixture() { &DENSE[..] } else { &SCENES[..] },
        });
        fs::create_dir_all(&out).map_err(|e| e.to_string())?;
        fs::write(format!("{out}/case.json"), manifest.to_string()).map_err(|e| e.to_string())?;
        Ok(Self {
            out,
            theme,
            scale,
            layout,
            width,
        })
    }

    fn prepare(&self, w: &AppWindow) {
        let app = app_now();
        let pref = |key: &str, value: &str| crate::look::set_pref(&app, w, key, value);
        if super::dense_fixture() {
            pref("navrail", "on");
        } else {
            pref("uiscale", "1");
        }
        let percent = format!("{:.0}", self.scale * 100.0);
        pref("chromesize", &percent);
        pref("chatzoom", &percent);
        if let Some(width) = self.width {
            pref("explorerwidth", &width.to_string());
        }
        pref(
            "compactexplorer",
            if self.width.is_none() { "on" } else { "off" },
        );
        app.engine.borrow_mut().set_reading_theme(&self.theme);
        crate::pump();
        let now = chrono::Utc::now().timestamp_millis();
        for (session, stamp, message) in [
            ("rachel", now - 120_000, "The ferry leaves at 09:40."),
            ("mike", now - 1_200_000, "I added the trail map."),
        ] {
            let mut patch =
                json!({"session":session,"set":{"last_activity":stamp,"last_message":message}});
            if super::dense_fixture() && session == "rachel" {
                patch["set"]["context_tokens"] = json!(198_000);
                patch["set"]["context_window"] = json!(1_000_000);
                if self.scale >= 1.5 {
                    // A busy agent only shows the header subtitle when it
                    // is working for someone else. Own turns use the dots.
                    patch["set"]["working_audience"] = json!("agents");
                    patch["set"]["availability"] = json!({
                        "state":"busy", "text":"Working", "queue_ahead":2,
                        "since_ms":now, "back_at_ms":null, "last_alive_ms":null
                    });
                }
                patch["set"]["busy"] = json!(true);
                patch["set"]["latest_state"] = json!("thinking");
            }
            check(
                control("/__control/agent", &patch).is_ok(),
                "fixture updates sidebar preview",
            );
        }
        let sample = json!({"session":"rachel", "turns":[
            {"id":"trip-q","timestamp":"2026-09-29T10:01:00Z","role":"user","text":"Can I get from Oslo to the island before lunch on Friday?"},
            {"id":"trip-a","timestamp":"2026-09-29T10:02:00Z","role":"assistant","text":"## Friday morning\n\nThe **08:20 train** gives you time to pick up breakfast on the quay. Take the footbridge at the north end of the station.\n\n- 09:12, Arrive at the harbour\n- 09:40, Ferry to the island"},
            {"id":"trip-back","timestamp":"2026-09-29T10:03:00Z","role":"user","text":"What if the train runs late?"},
            {"id":"trip-end","timestamp":"2026-09-29T10:04:00Z","role":"assistant","text":"There’s another sailing at **10:15**. Your ticket is valid on either crossing, so keep the booking reference `F-2048` handy."}
        ]});
        let loaded = control("/__control/turns", &sample);
        check(
            loaded.is_ok(),
            &format!("fake Host accepts itinerary {loaded:?}"),
        );
        app.engine.borrow_mut().select(&Session::new("rachel"));
        crate::pump();
        app.focus_composer();
    }
}

// Use the real organization view and its rendered controls. Only its data is
// synthetic. No sign-in, network operation or privileged action is exercised.
fn organization(w: &AppWindow) {
    crate::org_view::open(&app_now(), w);
    let org = w.global::<crate::OrgBridge>();
    org.set_server_url("https://studio.invalid".into());
    org.set_signed_in(true);
    org.set_user_role("org_owner".into());
    org.set_user_display_name("Alex Morgan".into());
    org.set_user_email("alex@example.org".into());
    let console = w.global::<crate::OrgConsole>();
    console.set_verified_url(org.get_server_url());
    console.set_role_label("Owner".into());
    console.set_invite_roles(model(vec!["Member".into(), "Administrator".into()]));
    console.set_people(model(vec![crate::MemberRow {
        id: "member-1".into(),
        name: "Iris Lee".into(),
        email: "iris@example.org".into(),
        role: "Member".into(),
        status: "Active".into(),
        active: true,
        tone: "good".into(),
        detail: "Design".into(),
        ..Default::default()
    }]));
    console.set_targets(model(vec!["Design".into()]));
    console.set_target_index(0);
    console.set_amount("250.00".into());
    console.set_caps(model(vec![crate::CapRow {
        target: "Design".into(),
        spend: "$82.40 of $250.00".into(),
        ..Default::default()
    }]));
    console.set_total("$82.40".into());
    console.set_usage(model(vec![crate::UsageRow {
        user: "Iris Lee".into(),
        service: "Transcription".into(),
        units: "412 minutes".into(),
        cost: "$82.40".into(),
    }]));
    // Both forms wait behind a button; the scenes measure them open.
    console.set_invite_open(true);
    console.set_budget_open(true);
    org.set_active_tab("members".into());
}

fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(rows))
}

pub(super) fn start(out: String) {
    let case = match Case::load(out) {
        Ok(case) => Rc::new(case),
        Err(error) => {
            check(false, &error);
            return run_stages(Vec::new());
        }
    };
    let init = case.clone();
    let mut stages: Vec<Stage> = vec![(
        "itinerary",
        Box::new(move |app, w, _| {
            if app.engine.borrow().connection_state() != "live" {
                return false;
            }
            init.prepare(w);
            true
        }),
    )];
    let scenes: &[&'static str] = if super::dense_fixture() {
        &DENSE
    } else {
        &SCENES
    };
    for &scene in scenes {
        if scene == "picker" {
            picker::prepare(&mut stages);
        }
        let key_out = case.out.clone();
        let case = case.clone();
        let mut frame = None;
        stages.push((
            scene,
            Box::new(move |app, w, elapsed| {
                if frame.is_none() {
                    match scene {
                        "workspace" => {
                            let ready =
                                app.engine
                                    .borrow()
                                    .conversation("rachel")
                                    .is_some_and(|chat| {
                                        !chat.loading()
                                            && chat
                                                .rows()
                                                .iter()
                                                .any(|r| r.id.as_str() == "trip-end")
                                    });
                            if !ready {
                                return false;
                            }
                            app.focus_composer();
                        }
                        "composer" => app.set_draft_at(&app.active_id(), DRAFT, DRAFT.len()),
                        "tooltip" => {
                            app.set_draft_at(&app.active_id(), "", 0);
                            let (x, y) = crate::org_view::check::center(
                                w,
                                &format!("chat-menu:{}", app.active_id()),
                            );
                            headless::pointer_move(x, y);
                        }
                        "picker" => picker::preview_last(w),
                        "settings" => headless::press_with(&[Key::Control], ","),
                        "keymap" => w.invoke_run_command("edit-keymap".into()),
                        "connection" => w.invoke_run_command("connection".into()),
                        "members" => organization(w),
                        "budgets" => w
                            .global::<crate::OrgBridge>()
                            .set_active_tab("budgets".into()),
                        _ => unreachable!(),
                    }
                    frame = Some((headless::frames_drawn(), elapsed));
                    return false;
                }
                let (before, since) = frame.unwrap();
                // Allow the longest motion token and at least two actual repaints.
                let settle = if scene == "workspace" { 1200 } else { 600 };
                if headless::frames_drawn() < before + 2
                    || elapsed - since < Duration::from_millis(settle)
                    || (scene == "settings" && app.engine.borrow().host_status_loading())
                {
                    return false;
                }
                if super::dense_fixture() {
                    inspect::dense(&case, scene, app, w);
                } else {
                    inspect::capture(&case, scene, app, w);
                }
                if matches!(scene, "settings" | "keymap" | "connection") {
                    headless::press(Key::Escape);
                }
                true
            }),
        ));
        if scene == "composer"
            && super::dense_fixture()
            && env::var_os("CLARP_VISUAL_PRESS").is_some()
        {
            press::exercise(&mut stages, &key_out);
        }
        if scene == "picker" {
            picker::exercise(&mut stages);
        }
    }
    if super::dense_fixture() && env::var_os("CLARP_VISUAL_SPLIT").is_some() {
        let mut split_at = None;
        stages.push((
            "split backdrop",
            Box::new(move |app, w, elapsed| {
                let Some(start) = split_at else {
                    app.set_draft_at(&app.active_id(), "", 0);
                    crate::commands::run(&app_now(), w, "split-right");
                    split_at = Some(headless::frames_drawn());
                    return false;
                };
                if elapsed < Duration::from_millis(1200) || headless::frames_drawn() < start + 2 {
                    return false;
                }
                match inspect::split(&case, w) {
                    Ok(data) => {
                        fs::write(format!("{}/split.json", case.out), data.to_string()).unwrap();
                        check(true, "both split transcripts share the verified backdrop");
                    }
                    Err(e) => check(false, &e),
                }
                true
            }),
        ));
    }
    run_stages(stages);
}

mod picker {
    use crate::e2e::{Rect, Stage, check, control, posts, view, within};
    use crate::{App, AppWindow, MentionBridge, headless};
    use i_slint_core::{
        accessibility::AccessibleStringProperty as Property,
        item_tree::{ItemRc, ParentItemTraversalMode},
        items::{BasicBorderRectangle, BorderRectangle, Flickable},
        window::WindowInner,
    };
    use serde_json::json;
    use slint::{ComponentHandle, Model, platform::Key};
    use std::ops::ControlFlow;

    // The personal picker prepends Default (index 0) to the Host's 24 IDs.
    const LAST: usize = 24;
    const MODEL: &str = "studio-24";

    fn open(app: &App, w: &AppWindow) {
        let key = format!("composer-model:{}", app.active_id());
        crate::org_view::check::click(w, &key);
    }

    pub(super) fn prepare(stages: &mut Vec<Stage>) {
        stages.push((
            "picker catalog",
            Box::new(|app, _, _| {
                let models: Vec<_> = (1..=LAST)
                    .map(|n| {
                        json!({"id":format!("studio-{n:02}"),"label":format!("Studio model {n:02}")})
                    })
                    .collect();
                let catalog = json!({"providers":{"claude":{"label":"Claude","models":models}}});
                check(
                    control("/__control/catalog", &catalog).is_ok(),
                    "Host accepts the long model catalog",
                );
                // The app only requests the catalog on connection.
                app.engine.borrow_mut().reconnect();
                crate::pump();
                true
            }),
        ));
        stages.push((
            "picker catalog loaded",
            Box::new(|app, w, _| {
                let engine = app.engine.borrow();
                if engine.connection_state() != "live"
                    || !engine.model_catalog_loaded()
                    || view().session != "rachel"
                    || !engine
                        .models_for_backend("claude")
                        .iter()
                        .skip(1)
                        .map(|m| m["id"].as_str().unwrap_or_default())
                        .eq((1..=LAST).map(|n| format!("studio-{n:02}")))
                {
                    return false;
                }
                drop(engine);
                open(app, w);
                true
            }),
        ));
    }

    // The popup has its own item tree. Keep offscreen rows in the search
    // so a clipped option and a missing option are distinguishable.
    fn item(w: &AppWindow, id: &str) -> Option<ItemRc> {
        let inner = WindowInner::from_pub(w.window());
        inner.active_popups().iter().find_map(|popup| {
            ItemRc::new_root(popup.component.clone()).visit_descendants(|item| {
                if item
                    .accessible_string_property(Property::Id)
                    .is_some_and(|s| s == id)
                {
                    ControlFlow::Break(item.clone())
                } else {
                    ControlFlow::Continue(())
                }
            })
        })
    }

    fn bounds(item: &ItemRc) -> Rect {
        let g = item.geometry();
        let p = item.map_to_native_window(g.origin);
        (p.x, p.y, g.size.width, g.size.height)
    }

    #[derive(Debug)]
    struct Choice {
        rect: Rect,
        clip: Rect,
        selected: bool,
        highlighted: bool,
    }

    impl Choice {
        fn visible(&self) -> bool {
            self.rect.2 > 1. && self.rect.3 > 1. && within(&self.rect, &self.clip)
        }
    }

    fn choice(w: &AppWindow, index: usize) -> Option<Choice> {
        let row = item(w, &format!("composer-model-choice:{index}"))?;
        let viewport = std::iter::successors(Some(row.clone()), |it| {
            it.parent_item(ParentItemTraversalMode::StopAtPopups)
        })
        .find(|it| it.downcast::<Flickable>().is_some())?;
        // Only the keyboard preview draws a focus border. Hover and the
        // checked model have backgrounds too, so neither proves focus.
        let border = row
            .downcast::<BasicBorderRectangle>()
            .map(|r| r.as_pin_ref().border_width())
            .or_else(|| {
                row.downcast::<BorderRectangle>()
                    .map(|r| r.as_pin_ref().border_width())
            })?;
        Some(Choice {
            rect: bounds(&row),
            clip: bounds(&viewport),
            selected: row
                .accessible_string_property(Property::ItemSelected)?
                .parse()
                .ok()?,
            highlighted: border.get() > 0.,
        })
    }

    pub(super) fn preview_last(w: &AppWindow) {
        let bridge = w.global::<MentionBridge>();
        let labels = bridge.get_model_labels();
        let first = choice(w, 0);
        let last = choice(w, LAST);
        check(
            bridge.get_model_index() == 0
                && labels.row_count() == LAST + 1
                && labels
                    .iter()
                    .skip(1)
                    .map(|s| s.to_string())
                    .eq((1..=LAST).map(|n| format!("Studio model {n:02}")))
                && first
                    .as_ref()
                    .is_some_and(|row| row.visible() && row.selected)
                && last
                    .as_ref()
                    .is_some_and(|row| !row.visible() && !row.highlighted),
            &format!("24 models follow Default, last starts clipped: {first:?} {last:?}"),
        );
        // The existing picker capture records the highlighted last row.
        headless::press(Key::End);
    }

    fn check_write() {
        let calls = posts("/agent-llm");
        check(
            calls.len() == 1
                && calls[0]["body"] == json!({"session":"rachel","model":MODEL,"effort":""}),
            &format!("exactly one request for Rachel's last model {MODEL}: {calls:?}"),
        );
    }

    pub(super) fn exercise(stages: &mut Vec<Stage>) {
        stages.push((
            "last model preview",
            Box::new(|_, w, _| {
                let last = choice(w, LAST);
                check(
                    last.as_ref()
                        .is_some_and(|r| r.visible() && r.highlighted && !r.selected)
                        && w.global::<MentionBridge>().get_model_index() == 0
                        && posts("/agent-llm").is_empty(),
                    &format!("End highlights the entire last row without applying it: {last:?}"),
                );
                headless::press(Key::Return);
                true
            }),
        ));
        stages.push((
            "last model requested",
            Box::new(|_, _, _| {
                if posts("/agent-llm").is_empty() {
                    return false;
                }
                check_write();
                true
            }),
        ));
        stages.push((
            "last model applied",
            Box::new(|app, w, _| {
                if app
                    .engine
                    .borrow()
                    .roster()
                    .find("rachel")
                    .is_none_or(|a| a.model != MODEL || !a.effort.is_empty())
                    || view().model != MODEL
                {
                    return false;
                }
                check(
                    item(w, "model-picker").is_none()
                        && w.get_overlay().is_empty()
                        && app.active_report().composer_focused,
                    "Return closes the picker and restores editor focus after the snapshot",
                );
                open(app, w);
                true
            }),
        ));
        stages.push((
            "reopened model picker",
            Box::new(|_, w, _| {
                let last = choice(w, LAST);
                check(
                    last.as_ref()
                        .is_some_and(|r| r.visible() && r.selected && !r.highlighted)
                        && w.global::<MentionBridge>().get_model_index() == LAST as i32,
                    &format!("reopening reveals the checked model: {last:?}"),
                );
                if let (Some(first), Some(last)) = (choice(w, 0), last) {
                    let (x, y, width, height) = last.clip;
                    headless::wheel(x + width / 2., y + height / 2., y - first.rect.1 + height);
                }
                true
            }),
        ));
        stages.push((
            "wheel to first model",
            Box::new(|_, w, _| {
                if choice(w, 0).is_none_or(|r| !r.visible())
                    || choice(w, LAST).is_none_or(|r| r.visible())
                {
                    return false;
                }
                check_write();
                headless::press(Key::Return);
                true
            }),
        ));
        stages.push((
            "hidden model",
            Box::new(|_, w, _| {
                check(
                    item(w, "model-picker").is_some() && w.get_overlay().is_empty(),
                    "Return cannot activate a row the wheel moved out of view",
                );
                headless::press(Key::Home);
                true
            }),
        ));
        stages.push((
            "cancel model preview",
            Box::new(|_, w, _| {
                let first = choice(w, 0);
                check(
                    first
                        .as_ref()
                        .is_some_and(|r| r.visible() && r.highlighted && !r.selected)
                        && w.global::<MentionBridge>().get_model_index() == LAST as i32,
                    &format!("Home previews Default without changing the chosen model: {first:?}"),
                );
                headless::press(Key::Escape);
                true
            }),
        ));
        stages.push((
            "model picker dismissed",
            Box::new(|app, w, _| {
                check(
                    item(w, "model-picker").is_none()
                        && w.get_overlay().is_empty()
                        && app.active_report().composer_focused
                        && app.active_draft().is_empty(),
                    "Escape closes the popup and restores the empty editor",
                );
                headless::type_text("focus");
                true
            }),
        ));
        stages.push((
            "editor after model picker",
            Box::new(|app, _, _| {
                check(
                    app.active_draft() == "focus"
                        && view().session == "rachel"
                        && view().model == MODEL
                        && posts("/send").is_empty(),
                    "typing reaches Rachel's editor with the confirmed model intact",
                );
                check_write();
                true
            }),
        ));
    }
}
