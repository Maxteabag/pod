//! Native controls shared by the dashboard surface and the artifact pane.
use crate::control::bindings::*;
use crate::{
    App, AppWindow, ArtifactPanelBridge, DashActionButton, DashBand, DashBlockView, DashChartBar,
    DashChoice, DashColumn, DashListRow, DashMetricTile, DashPillItem, DashProgressRow,
    DashTableRow, DashboardsBridge, NativeBridge, model_sync, pump_now,
};
use clarp_core::chat_key::Session;
use clarp_core::{dashboards::{NativeActionItem, NativeDashboardAction}, tr};
use clarp_engine::{Engine, NativeCommand};
use clarp_presenter::dashboards::{self, DashBlockVm, NativeState};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::{cell::RefCell, collections::HashMap, fmt::Write, rc::Rc, time::Duration};

#[path = "native_ui_media.rs"]
mod media;
pub use media::Owner;

pub(super) fn invalidate_projection() {
    ACTIONS.with_borrow_mut(|slot| *slot = None);
}

#[derive(Default, Hash, PartialEq, Eq, Clone)]
struct Key {
    scope: String,
    artifact: bool,
    id: String,
}

fn key(engine: &Engine, artifact: bool) -> Option<Key> {
    if artifact {
        let c = engine.native_canvas()?;
        Some(Key {
            scope: c.scope.clone(),
            id: c.id.clone(),
            artifact,
        })
    } else {
        Some(Key {
            scope: engine.native_scope(),
            id: engine.selected_dashboard_id().to_owned(),
            artifact,
        })
    }
}

struct PendingSend {
    key: Key,
    revision: u64,
    session: String,
    agent: String,
    text: String,
}

thread_local! {
    static PENDING:RefCell<Option<PendingSend>>=const{RefCell::new(None)};
    static STATES: RefCell<HashMap<Key, NativeState>> = RefCell::default();
    static ACTIONS: RefCell<Option<(Key, u64, Vec<NativeActionItem>)>> = const { RefCell::new(None) };
    static TIMER: RefCell<Option<(Key, u64, slint::Timer)>> = const { RefCell::new(None) };
}

pub fn project_dashboard(engine: &Engine, confirm: bool) -> dashboards::DashboardSurfaceVm {
    STATES.with_borrow_mut(|states| {
        dashboards::project_surface_with_state(
            engine,
            confirm,
            states.entry(key(engine, false).unwrap()).or_default(),
        )
    })
}

fn model<T: Clone + 'static>(items: impl IntoIterator<Item = T>) -> ModelRc<T> {
    let rows: Vec<_> = items.into_iter().collect();
    if rows.is_empty() {
        ModelRc::default()
    } else {
        ModelRc::new(VecModel::from(rows))
    }
}

fn block(b: DashBlockVm, owner: &Owner) -> DashBlockView {
    let mut plot = String::new();
    if matches!(b.style.as_str(), "line" | "sparkline") {
        for (i, point) in b.bars.iter().enumerate() {
            let x = i as f32 * 1000.0 / b.bars.len().saturating_sub(1).max(1) as f32;
            let y = 190.0 - point.ratio * 180.0;
            let _ = write!(plot, "{}{x:.2} {y:.2} ", if i == 0 { "M" } else { "L" });
        }
    }
    let (lines_model, truncated_lines) = if matches!(b.kind.as_str(), "code" | "diff") {
        let all: Vec<SharedString> = b.body.lines().map(SharedString::from).collect();
        if b.max_lines > 0 && all.len() > b.max_lines as usize {
            let cap = b.max_lines as usize;
            let hidden = (all.len() - cap) as i32;
            (model(all.into_iter().take(cap)), hidden)
        } else {
            (model(all), 0)
        }
    } else {
        (ModelRc::default(), 0)
    };
    let image_src = match b.kind.as_str() {
        "image" => b.media_src.as_str(),
        "video" => b.media_poster.as_str(),
        _ => "",
    };
    let resolved_image = if image_src.is_empty() {
        None
    } else {
        media::resolve_image(owner, image_src)
    };
    let has_image = resolved_image.is_some();
    DashBlockView {
        image: resolved_image.unwrap_or_default(),
        has_image,
        media_src: b.media_src.into(),
        media_poster: b.media_poster.into(),
        media_alt: b.media_alt.into(),
        media_caption: b.media_caption.into(),
        media_aspect: b.media_aspect,
        media_height: b.media_height,
        media_duration_label: b.media_duration_label.into(),
        media_duration_ms: b.media_duration_ms.clamp(0, i64::from(i32::MAX)) as i32,
        action_index: b.action_index,
        markdown: if b.kind == "markdown" {
            crate::view::styled(&b.body, false)
        } else {
            Default::default()
        },
        lines: lines_model,
        truncated_lines,
        plot: plot.into(),
        style: b.style.into(),
        key: b.key.into(),
        filter: b.filter.into(),
        active: b.active.into(),
        choices: model(b.choices.into_iter().map(|c| DashChoice {
            key: c.key.into(),
            label: c.label.into(),
            badge: c.badge.into(),
        })),
        sort_column: b.sort_column.map_or(-1, |i| i as i32),
        descending: b.descending,
        selected_row: b.selected_row.map_or(-1, |i| i as i32),
        total: b.total as i32,
        dense: b.dense,
        sortable: b.sortable,
        filterable: b.filterable,
        kind: b.kind.into(),
        eyebrow: b.eyebrow.into(),
        title: b.title.into(),
        subtitle: b.subtitle.into(),
        body: b.body.into(),
        badge: b.badge.into(),
        badge_count: b.badge_count,
        tone: b.tone.into(),
        language: b.language.into(),
        unit: b.unit.into(),
        copyable: b.copyable,
        label: b.label.into(),
        placeholder: b.placeholder.into(),
        button_label: b.button_label.into(),
        action_id: b.action_id.into(),
        payload_key: b.payload_key.into(),
        columns: b.columns,
        metrics: model(b.metrics.into_iter().map(|m| DashMetricTile {
            label: m.label.into(),
            value: m.value.into(),
            delta: m.delta.into(),
            tone: m.tone.into(),
        })),
        progress: model(b.progress.into_iter().map(|p| DashProgressRow {
            label: p.label.into(),
            detail: p.detail.into(),
            ratio: p.ratio,
            percent_label: p.percent_label.into(),
            tone: p.tone.into(),
        })),
        bars: model(b.bars.into_iter().map(|p| DashChartBar {
            label: p.label.into(),
            value_label: p.value_label.into(),
            ratio: p.ratio,
            tone: p.tone.into(),
        })),
        rows: model(b.rows.into_iter().map(|r| DashListRow {
            title: r.title.into(),
            subtitle: r.subtitle.into(),
            time: r.time.into(),
            value: r.value.into(),
            badge: r.badge.into(),
            tone: r.tone.into(),
            copyable: r.copyable,
            action_index: r.action_index,
        })),
        pills: model(b.pills.into_iter().map(|p| DashPillItem {
            label: p.label.into(),
            tone: p.tone.into(),
        })),
        actions: model(b.actions.into_iter().map(|a| DashActionButton {
            label: a.label.into(),
            style: a.style.into(),
            action_index: a.action_index,
        })),
        table_headers: model(b.table_headers.into_iter().map(SharedString::from)),
        table_rows: model(b.table_rows.into_iter().map(|row| DashTableRow {
            cells: model(row.into_iter().map(SharedString::from)),
        })),
    }
}

// Keep the same Slint repeaters alive on refresh so an editing text field
// retains focus, selection and IME, and long tables retain their viewport.
pub fn sync_bands(
    current: &ModelRc<DashBand>,
    blocks: Vec<DashBlockVm>,
    owner: &Owner,
    attach: impl FnOnce(ModelRc<DashBand>),
) {
    let mut bands = vec![];
    for b in blocks {
        if b.lanes.is_empty() {
            bands.push(DashBand {
                lanes: model([DashColumn {
                    blocks: model([block(b, owner)]),
                }]),
            });
        } else {
            // Keep the logical columns in one model. Slint wraps them at
            // the viewport width of each mounted dashboard or canvas.
            bands.push(DashBand {
                lanes: model(b.lanes.into_iter().map(|lane| DashColumn {
                    blocks: model(lane.into_iter().map(|b| block(b, owner))),
                })),
            });
        }
    }
    use model_sync::{reuse_nested_model_rc as reuse, reuse_nested_model_rc_with as nested};
    model_sync::sync_model_rc_with(
        current,
        bands,
        |old, next| {
            nested(&old.lanes, &mut next.lanes, |a, b| {
                nested(&a.blocks, &mut b.blocks, |a, b| {
                    reuse(&a.choices, &mut b.choices);
                    reuse(&a.lines, &mut b.lines);
                    reuse(&a.bars, &mut b.bars);
                    reuse(&a.rows, &mut b.rows);
                    reuse(&a.pills, &mut b.pills);
                    reuse(&a.metrics, &mut b.metrics);
                    reuse(&a.progress, &mut b.progress);
                    reuse(&a.actions, &mut b.actions);
                    reuse(&a.table_headers, &mut b.table_headers);
                    nested(&a.table_rows, &mut b.table_rows, |a, b| {
                        reuse(&a.cells, &mut b.cells)
                    })
                })
            })
        },
        attach,
    );
}

fn change(artifact: bool, edit: impl FnOnce(&mut NativeState)) {
    let (Some(app), Some(window)) = (crate::app(), crate::window()) else {
        return;
    };
    let Some(k) = key(&app.engine.borrow(), artifact) else {
        return;
    };
    STATES.with_borrow_mut(|states| edit(states.entry(k).or_default()));
    if artifact {
        ACTIONS.with_borrow_mut(|slot| *slot = None);
        show(&app, &window);
    } else {
        crate::dashboards_view::show(&app, &window);
    }
}

fn command(cmd: NativeCommand) {
    if let Some(app) = crate::app() {
        app.engine.borrow_mut().native_command(cmd);
        pump_now(&app);
    }
}

/// Whether the canvas still shows `revision` of the page `target` and can run something.
fn canvas_is(engine: &Engine, target: &Key, revision: u64) -> bool {
    key(engine, true).as_ref() == Some(target)
        && engine.native_canvas().is_some_and(|c| {
            !c.busy() && c.artifact.as_ref().is_some_and(|a| a.revision == revision)
        })
}

/// A button that destroys something asks first. A message to an agent already
/// asks, with its recipient and its words.
fn run_action(index: i32) {
    let (Some(app), Some(window)) = (crate::app(), crate::window()) else {
        return;
    };
    let found = ACTIONS.with_borrow(|actions| {
        let (target, revision, actions) = actions.as_ref()?;
        if !canvas_is(&app.engine.borrow(), target, *revision) {
            return None;
        }
        let item = actions.get(usize::try_from(index).ok()?)?.clone();
        Some((target.clone(), *revision, item))
    });
    let Some((target, revision, item)) = found else { return };
    if !item.is_destructive() || item.action.kind == "send_agent" {
        return perform(&app, &window, item.action);
    }
    crate::dashboards_view::confirm_destructive(&app, &window, item.label, move |app, window| {
        let same = canvas_is(&app.engine.borrow(), &target, revision);
        if same {
            perform(app, window, item.action);
        }
    });
}

fn perform(app: &Rc<App>, window: &AppWindow, action: NativeDashboardAction) {
    match action.kind.as_str() {
        "refresh" => command(NativeCommand::Refresh),
        "open_chat" | "send_agent" => {
            let Some(session) = app.engine.borrow().native_session(&action.session) else {
                return;
            };
            if action.kind == "open_chat" {
                crate::updates_view::open_chat(app, window, &session);
            } else if !action.text.is_empty() {
                let engine = app.engine.borrow();
                let Some(canvas) = engine.native_canvas() else {
                    return;
                };
                let Some(item) = canvas.artifact.as_ref() else {
                    return;
                };
                let Some(who) = engine.roster().find(&session) else {
                    return;
                };
                let Some(key) = key(&engine, true) else {
                    return;
                };
                let target = format!(
                    "{}, {} ({})",
                    canvas.host_name,
                    engine.chat_name(&session),
                    action.session
                );
                let bridge = window.global::<NativeBridge>();
                bridge.set_recipient(target.into());
                bridge.set_prompt(action.text.as_str().into());
                PENDING.with_borrow_mut(|p| {
                    *p = Some(PendingSend {
                        key,
                        revision: item.revision,
                        session,
                        agent: who.agent_id.clone(),
                        text: action.text,
                    })
                });
            }
        }
        "open_url" => link(action.url.trim()),
        _ => command(NativeCommand::Action {
            id: if action.id.is_empty() {
                action.kind
            } else {
                action.id
            },
            payload: action.payload,
        }),
    }
}

fn link(url: &str) {
    if url.starts_with("https://") || url.starts_with("http://") {
        crate::view::open_link(url);
    }
}

/// Only routed here when the native canvas owns the keyboard. The shortcut
/// chooses a visible tab, never a server action named by an untrusted layout.
pub(super) fn canvas_key(window: &AppWindow, chord: &str) -> bool {
    let bridge = window.global::<NativeBridge>();
    if chord == "F5" {
        if !bridge.get_loading() && !bridge.get_busy() {
            bridge.invoke_refresh();
        }
        return true;
    }
    let Some(index) = chord
        .strip_prefix("Alt+")
        .filter(|s| s.len() == 1)
        .and_then(|s| s.parse::<usize>().ok())
        .and_then(|n| n.checked_sub(1))
    else {
        return false;
    };
    if bridge.get_saving() {
        return false;
    }
    for band in bridge.get_bands().iter() {
        for lane in band.lanes.iter() {
            if let Some(tabs) = lane.blocks.iter().find(|b| b.kind == "tabs")
                && let Some(choice) = tabs.choices.row_data(index)
            {
                bridge.invoke_choose(true, tabs.key, choice.key);
                return true;
            }
        }
    }
    false
}

fn answer_send(approved: bool) {
    let pending = PENDING.with_borrow_mut(Option::take);
    let Some(window) = crate::window() else {
        return;
    };
    let b = window.global::<NativeBridge>();
    b.set_recipient(Default::default());
    b.set_prompt(Default::default());
    let Some(send) = pending.filter(|_| approved) else {
        return;
    };
    let Some(app) = crate::app() else {
        return;
    };
    {
        let mut engine = app.engine.borrow_mut();
        if key(&engine, true).as_ref() != Some(&send.key)
            || !engine.native_canvas().is_some_and(|c| {
                !c.busy()
                    && !c.loading()
                    && c.artifact
                        .as_ref()
                        .is_some_and(|a| a.revision == send.revision)
            })
            || !engine
                .roster()
                .find(&send.session)
                .is_some_and(|a| a.agent_id == send.agent)
        {
            return;
        }
        engine.send_to(&Session::new(&send.session), &send.text, true);
    }
    pump_now(&app);
}

/// A title edit from the Host can arrive during naming. Keep each field
/// the user has changed, and refresh the other field independently.
fn suggest_type(bridge: &NativeBridge<'_>, title: &str) {
    if !bridge.get_type_name_edited() {
        bridge.set_type_name(title.chars().take(120).collect::<String>().into());
    }
    if !bridge.get_type_id_edited() {
        bridge.set_type_id(dashboards::suggested_type_id(title).into());
    }
}

pub fn wire(window: &AppWindow) {
    let bridge = window.global::<NativeBridge>();
    bridge.bind_filter(|artifact, id, value| {
        change(artifact, |state| {
            state.filters.insert(id.to_string(), value.to_string());
        })
    });
    bridge.bind_choose(|artifact, id, value| {
        change(artifact, |state| {
            state.tabs.insert(id.to_string(), value.to_string());
        })
    });
    bridge.bind_copy_text(|text| {
        let _ = crate::platform::clipboard::copy(&text);
    });
    bridge.bind_submit_input(|artifact, action_id, payload_key, value| {
        let Some(app) = crate::app() else { return };
        let key_name = if payload_key.is_empty() {
            "text"
        } else {
            payload_key.as_str()
        };
        let payload = serde_json::json!({ key_name: value.as_str() });
        if artifact {
            command(NativeCommand::Action {
                id: action_id.to_string(),
                payload,
            });
        } else {
            let dash_id = app.engine.borrow().selected_dashboard_id().to_owned();
            if !dash_id.is_empty() && !action_id.is_empty() {
                app.engine
                    .borrow_mut()
                    .run_dashboard_action(&dash_id, &action_id, payload);
                pump_now(&app);
            }
        }
    });
    bridge.bind_expand(|artifact, id, value| {
        change(artifact, |state| {
            state.expanded.insert(id.to_string(), value);
        })
    });
    bridge.bind_sort(|artifact, id, column| {
        change(artifact, |state| {
            state.sort(id.to_string(), column as usize)
        })
    });
    bridge.bind_select_row(|artifact, id, index| {
        let Some(window) = crate::window() else {
            return;
        };
        let bands = if artifact {
            window.global::<NativeBridge>().get_bands()
        } else {
            window.global::<DashboardsBridge>().get_blocks()
        };
        for band in bands.iter() {
            for lane in band.lanes.iter() {
                for (i, mut b) in lane.blocks.iter().enumerate() {
                    if b.kind == "table"
                        && b.key == id
                        && let Some(row) = b.table_rows.row_data(index as usize)
                    {
                        let Some(app) = crate::app() else { return };
                        let Some(k) = key(&app.engine.borrow(), artifact) else {
                            return;
                        };
                        STATES.with_borrow_mut(|states| {
                            states.entry(k).or_default().selections.insert(
                                id.to_string(),
                                row.cells.iter().map(|v| v.to_string()).collect(),
                            );
                        });
                        b.selected_row = index;
                        lane.blocks.set_row_data(i, b);
                        return;
                    }
                }
            }
        }
    });
    bridge.bind_run_action(run_action);
    bridge.bind_toggle_media(|artifact, kind, key, src, title, duration_ms| {
        media::toggle_media(artifact, &kind, &key, &src, &title, duration_ms);
    });
    bridge.bind_answer_send(answer_send);
    bridge.bind_link(|url| link(&url));
    bridge.bind_refresh(|| command(NativeCommand::Refresh));
    bridge.bind_share(|| command(NativeCommand::Share));
    bridge.bind_cancel_naming(|| {
        let (Some(app), Some(window)) = (crate::app(), crate::window()) else {
            return;
        };
        let engine = app.engine.borrow();
        let Some(artifact) = engine.native_canvas().and_then(|c| c.artifact.as_ref()) else {
            return;
        };
        let ui = window.global::<NativeBridge>();
        ui.set_type_id_edited(false);
        ui.set_type_name_edited(false);
        suggest_type(&ui, &artifact.title);
        ui.set_saving(false);
    });
    bridge.bind_save(|| {
        let Some(window) = crate::window() else {
            return;
        };
        let bridge = window.global::<NativeBridge>();
        command(NativeCommand::Promote {
            type_id: bridge.get_type_id().to_string(),
            name: bridge.get_type_name().to_string(),
        });
    });
}

fn timer(target: Key, seconds: u64) {
    TIMER.with_borrow_mut(|timer| {
        if seconds == 0 {
            *timer = None;
            return;
        }
        if timer
            .as_ref()
            .is_some_and(|(key, s, _)| *key == target && *s == seconds)
        {
            return;
        }
        let t = slint::Timer::default();
        let expected = target.clone();
        t.start(
            slint::TimerMode::Repeated,
            Duration::from_secs(seconds),
            move || {
                let Some(app) = crate::app() else { return };
                let Some(window) = crate::window() else {
                    return;
                };
                let panel = window.global::<ArtifactPanelBridge>();
                if !panel.get_open()
                    || panel.get_mode() != "native_ui"
                    || panel.get_aux_tab() != "canvas"
                {
                    return;
                }
                let ready = {
                    let e = app.engine.borrow();
                    e.connected()
                        && key(&e, true).as_ref() == Some(&expected)
                        && e.native_canvas().is_some_and(|c| !c.busy() && !c.loading())
                };
                if ready {
                    // The engine uses POST only for a declared generator.
                    // Ordinary layouts keep a side-effect-free detail read.
                    command(NativeCommand::Refresh);
                }
            },
        );
        *timer = Some((target, seconds, t));
    });
}

pub fn clear(window: &AppWindow) {
    ACTIONS.with_borrow_mut(|a| *a = None);
    TIMER.with_borrow_mut(|t| *t = None);
    let bridge = window.global::<NativeBridge>();
    PENDING.with_borrow_mut(|p| *p = None);
    bridge.set_recipient(Default::default());
    bridge.set_prompt(Default::default());
    bridge.set_keyboard(false);
    bridge.set_saving(false);
    bridge.set_type_id_edited(false);
    bridge.set_type_name_edited(false);
    bridge.set_type_id(Default::default());
    bridge.set_type_name(Default::default());
    bridge.set_title(Default::default());
    bridge.set_subtitle(Default::default());
    bridge.set_badge(Default::default());
    bridge.set_revision(Default::default());
    bridge.set_saved(Default::default());
    bridge.set_shareable(Default::default());
    bridge.set_bands(Default::default());
}

pub fn show(app: &App, window: &AppWindow) {
    let panel = window.global::<ArtifactPanelBridge>();
    if !panel.get_open() || panel.get_mode() != "native_ui" {
        return;
    }
    let engine = app.engine.borrow();
    let Some(k) = key(&engine, true) else {
        drop(engine);
        crate::artifact_panel::close(app, window);
        return;
    };
    let c = engine.native_canvas().unwrap();
    let bridge = window.global::<NativeBridge>();
    bridge.set_loading(c.loading());
    bridge.set_busy(c.busy());
    bridge.set_earlier(c.earlier);
    bridge.set_message(c.message.as_str().into());
    bridge.set_error(
        if c.error.is_empty() {
            c.read_error.as_str()
        } else {
            c.error.as_str()
        }
        .into(),
    );
    bridge.set_shareable(c.shareable_type().into());
    if bridge.get_saved().as_str() != c.saved_type {
        bridge.set_saved(c.saved_type.as_str().into());
        bridge.set_saving(false);
    }
    let owner = Owner { session: c.session.clone(), scope: c.scope.clone() };
    let Some(a) = &c.artifact else { return };
    if PENDING.with_borrow(|p| {
        p.as_ref()
            .is_some_and(|send| send.key != k || send.revision != a.revision)
    }) {
        answer_send(false);
    }
    // Unrelated feed, action and loading updates leave all native controls
    // untouched. Local edits invalidate this projection explicitly.
    if ACTIONS.with_borrow(|slot| {
        slot.as_ref()
            .is_some_and(|(target, r, _)| *target == k && *r == a.revision)
    }) {
        return;
    }
    let header = a.spec.header.as_ref();
    if bridge.get_revision().is_empty() || panel.get_title() != a.title.as_str() {
        suggest_type(&bridge, &a.title);
    }
    panel.set_title(a.title.as_str().into());
    bridge.set_title(header.map_or("", |h| &h.title).into());
    bridge.set_subtitle(header.map_or("", |h| &h.subtitle).into());
    bridge.set_badge(header.map_or("", |h| &h.badge).into());
    bridge.set_tone(header.map_or("", |h| h.badge_tone.as_str()).into());
    // i18n: Native artifact view. Version label. {} is the revision number.
    bridge.set_revision(tr!("Revision {}", a.revision).into());
    let (mut blocks, actions) = STATES.with_borrow_mut(|states| {
        dashboards::project_with_state(&a.spec, states.entry(k.clone()).or_default())
    });
    if c.earlier || !a.has_action_command {
        for b in &mut blocks {
            disable_unavailable(b, &actions, c.earlier);
        }
    }
    ACTIONS.with_borrow_mut(|slot| *slot = Some((k.clone(), a.revision, actions)));
    sync_bands(&bridge.get_bands(), blocks, &owner, |m| bridge.set_bands(m));
    timer(k, if c.earlier { 0 } else { a.refresh_interval_sec });
}

/// `all` where nothing runs at all, else what a layout without a command of
/// its own can't do.
fn disable_unavailable(block: &mut DashBlockVm, actions: &[NativeActionItem], all: bool) {
    for child in block.lanes.iter_mut().flatten() {
        disable_unavailable(child, actions, all);
    }
    for i in block
        .actions
        .iter_mut()
        .map(|a| &mut a.action_index)
        .chain(block.rows.iter_mut().map(|r| &mut r.action_index))
        .chain(std::iter::once(&mut block.action_index))
    {
        if let Some(item) = actions.get(*i as usize)
            && (all
                || !matches!(
                    item.action.kind.as_str(),
                    "refresh" | "send_agent" | "open_chat" | "open_url"
                ))
        {
            *i = -1;
        }
    }
}
