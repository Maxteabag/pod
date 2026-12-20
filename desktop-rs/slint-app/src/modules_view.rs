//! Connected Host module catalogue bindings.

use crate::control::bindings::*;
use clarp_core::tr;
use clarp_engine::modules::{ExecutionMode, Hook, Janitor, ModuleManifest};
use clarp_presenter::modules as present;
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::{
    App, AppWindow, ModuleDetail, ModuleJanitor, ModuleJanitorDraft, ModuleJanitorEdit, ModuleLine,
    ModuleSummary, ModulesBridge,
};

fn model<T: Clone + 'static>(items: impl IntoIterator<Item = T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items.into_iter().collect::<Vec<_>>()))
}

pub fn visible(window: &AppWindow) -> bool {
    window.get_surface() == "settings"
        && window.get_settings_scope() == "host"
        && window.get_settings_category() == "modules"
        && window.get_settings_query().is_empty()
}

fn summary(module: &ModuleManifest, org: Option<&str>) -> ModuleSummary {
    let janitors = module.janitors.len();
    let count = tr!("{} janitor" | "{} janitors" % janitors, janitors);
    ModuleSummary {
        id: module.id.as_str().into(),
        title: present::name(module).into(),
        status: present::status(module).into(),
        policy: present::policy_badge(module, org).into(),
        cost: format!("{} · {count}", present::prompt_cost(module)).into(),
    }
}

// Keep the final count and its unit together. Slashes allow a line
// break even between words without spaces, as in "agent/day".
// Translations without a group separator retain their own break points.
fn group_last_metric(value: &str) -> slint::SharedString {
    let Some((earlier, recent)) = value.rsplit_once(" · ") else {
        return value.into();
    };
    let group = recent.replace(' ', "\u{a0}").replace('/', "/\u{2060}");
    format!("{earlier} ·\u{a0}{group}").into()
}

fn janitor_row(janitor: &Janitor) -> ModuleJanitor {
    let hook = &janitor.hook;
    let scope = match hook.scope.as_str() {
        "chat" => tr!("per chat"),
        "chat_and_helpers" => tr!("chat and helpers"),
        other => other.replace('_', " "),
    };
    let timing = match hook.kind {
        Hook::IdleCheck => tr!(
            "Every {} s after {} s idle",
            hook.interval_seconds,
            janitor.current_config.idle_threshold_seconds
        ),
        Hook::Interval => tr!("Every {} s", hook.interval_seconds),
        Hook::Manual => String::new(),
        _ => tr!("{} s debounce", hook.debounce_seconds),
    };
    let trigger = if timing.is_empty() {
        format!("{} · {scope}", hook.description)
    } else {
        format!("{} · {scope} · {timing}", hook.description)
    };
    let budget = &janitor.token_budget;
    let observed = match budget.observed_avg_tokens {
        // i18n: Module details, measured token use and skipped runs
        Some(average) => tr!(
            "Observed · {} avg tokens · {} runs · {} zero-token skips · {} tokens in 24 h",
            format!("{average:.1}"),
            budget.observed_runs,
            budget.observed_skipped_zero_token,
            budget.observed_tokens_24h
        ),
        // i18n: Module details, the Host has not reported an average
        None => tr!(
            "Observed · {} runs · {} zero-token skips · {} tokens in 24 h",
            budget.observed_runs,
            budget.observed_skipped_zero_token,
            budget.observed_tokens_24h
        ),
    };
    let estimate = tr!(
        "Estimated · {} tokens/call · {} tokens/active agent/day",
        budget.estimated_tokens_per_call,
        budget.estimated_tokens_per_active_agent_day
    );
    ModuleJanitor {
        id: janitor.id.as_str().into(),
        title: janitor.name.as_str().into(),
        description: janitor.description.as_str().into(),
        hook: if timing.is_empty() {
            trigger.as_str().into()
        } else {
            group_last_metric(&trigger)
        },
        hook_label: trigger.into(),
        routing: present::routing(janitor).into(),
        estimate: group_last_metric(&estimate),
        estimate_label: estimate.into(),
        observed: group_last_metric(&observed),
        customized: janitor.customized,
        active: janitor.current_config.enabled,
        runs: model(
            janitor
                .run_log
                .iter()
                .map(|run| present::run_line(run).into()),
        ),
    }
}

fn detail(module: &ModuleManifest, org: Option<&str>) -> ModuleDetail {
    let summary = summary(module, org);
    let installation_locked = present::installation_locked(module);
    let policy_note = module.org_policy.reason.as_deref().unwrap_or_default();
    let lock_note = if installation_locked && !policy_note.is_empty() {
        format!("{} · {policy_note}", summary.policy)
    } else if installation_locked {
        summary.policy.to_string()
    } else {
        policy_note.to_owned()
    };
    let managed = present::organization(module, org)
        .map_or_else(String::new, |name| tr!("Managed by {}", name));
    let action = if module.desired_enabled {
        tr!("Uninstall")
    } else {
        tr!("Install")
    };
    let instructions = &module.instructions;
    let loaded = present::tokens(instructions.tokens_per_turn_when_loaded);
    let count = if instructions.files.is_empty() {
        tr!("{} tokens/turn", instructions.tokens_per_turn)
    } else {
        tr!(
            "{} tokens/turn · {} when loaded",
            instructions.tokens_per_turn,
            loaded
        )
    };
    let description = module
        .description
        .clone()
        .unwrap_or_else(|| match module.id.as_str() {
            "intentions" => tr!("Track requests and their evidence across agent conversations."),
            "calls" => tr!("Talk to agents in real-time calls and manage call participants."),
            "voice" => tr!("Use speech input and spoken replies with the Host’s voice engines."),
            _ => module
                .ui_surfaces
                .first()
                .map(|surface| surface.description.clone())
                .unwrap_or_default(),
        });
    ModuleDetail {
        summary,
        description: description.into(),
        managed: managed.into(),
        lock_note: lock_note.into(),
        action: action.into(),
        installation_locked,
        janitors_locked: present::janitors_locked(module),
        surfaces: model(module.ui_surfaces.iter().map(|surface| ModuleLine {
            title: format!("{} / {}", surface.title, surface.location.replace('_', " ")).into(),
            detail: surface.description.as_str().into(),
        })),
        janitors: model(module.janitors.iter().map(janitor_row)),
        instruction_cost: count.into(),
        instructions: model(instructions.files.iter().map(|file| {
            ModuleLine {
                title: file.path.as_str().into(),
                detail: tr!(
                    "{} tokens when loaded · {}",
                    present::tokens(file.tokens),
                    instructions.tokenizer
                )
                .into(),
            }
        })),
    }
}

pub fn show(app: &App, window: &AppWindow) {
    if !visible(window) {
        return;
    }
    let bridge = window.global::<ModulesBridge>();
    let engine = app.engine.borrow();
    let state = engine.modules();
    bridge.set_online(engine.connected());
    bridge.set_busy(state.busy());
    bridge.set_offered(state.offered == Some(true));
    bridge.set_error(state.error.as_str().into());
    bridge.set_notice(match state.offered {
        Some(false) => tr!("This Host does not offer a module catalogue. Modules are available on supporting Hosts."),
        _ if !engine.connected() => tr!("Connect to the Host to view its modules."),
        None => tr!("Checking Host capabilities…"),
        Some(true) if state.catalogue.is_empty() && state.busy() => tr!("Loading modules…"),
        Some(true) if state.catalogue.is_empty() && state.error.is_empty() => tr!("No optional modules reported."),
        Some(true) => String::new(),
    }.into());
    let org = engine.managed_org_name();
    let mut catalogue = state.catalogue.iter().collect::<Vec<_>>();
    catalogue.sort_by_cached_key(|module| (module.id != "intentions", present::name(module)));
    bridge.set_catalogue(model(
        catalogue.into_iter().map(|module| summary(module, org)),
    ));
    bridge.set_detail(
        state
            .detail()
            .map_or_else(ModuleDetail::default, |module| detail(module, org)),
    );
    if state.detail().is_none() {
        clear_editor(window);
    }
}

pub fn enter(app: &App, window: &AppWindow) {
    clear_editor(window);
    app.engine.borrow_mut().load_module_catalogue();
    show(app, window);
}

pub fn refresh_changes(app: &App, window: &AppWindow, changes: &[clarp_engine::Change]) {
    use clarp_engine::Change;
    if changes
        .iter()
        .any(|change| matches!(change, Change::Endpoint))
    {
        clear_editor(window);
    }
    if !visible(window) {
        return;
    }
    if changes
        .iter()
        .any(|change| matches!(change, Change::ServerInfo | Change::Connection | Change::Modules))
    {
        let mut engine = app.engine.borrow_mut();
        let state = engine.modules();
        if state.offered == Some(true)
            && state.catalogue.is_empty()
            && !state.catalogue_loaded
            && state.error.is_empty()
            && !state.busy()
        {
            engine.load_module_catalogue();
        }
    }
    let state = app.engine.borrow();
    // Record the saved serial when opening the editor. Only an acknowledged
    // write closes a draft. A rejected patch leaves its inputs in place.
    SAVED_ON_OPEN.with(|serial| {
        if serial
            .get()
            .is_some_and(|saved| state.modules().saved != saved)
        {
            clear_editor(window);
        }
    });
    drop(state);
    show(app, window);
}

thread_local! {
    static SAVED_ON_OPEN: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

pub fn clear_editor(window: &AppWindow) {
    let bridge = window.global::<ModulesBridge>();
    bridge.set_editor(ModuleJanitorEdit::default());
    bridge.set_edit_error("".into());
    SAVED_ON_OPEN.with(|serial| serial.set(None));
}

fn editor(module: &ModuleManifest, janitor: &Janitor) -> ModuleJanitorEdit {
    let config = &janitor.current_config;
    let hooks = present::hooks(janitor);
    let tiers = present::tiers(module);
    let managed = janitor.execution_mode == ExecutionMode::OrgGateway;
    let uses_model = janitor.execution_mode != ExecutionMode::Rust;
    let lock = |field: &str| module.org_policy.locked_fields.contains(field);
    let index = |found: Option<usize>| found.map_or(-1, |i| i as i32);
    ModuleJanitorEdit {
        id: janitor.id.as_str().into(),
        draft: ModuleJanitorDraft {
            hook: index(hooks.iter().position(|hook| *hook == config.hook)),
            tier: index(tiers.iter().position(|tier| *tier == config.tier)),
            debounce: config.debounce_seconds.to_string().into(),
            interval: config.interval_seconds.to_string().into(),
            idle: config.idle_threshold_seconds.to_string().into(),
            model: config.model.as_str().into(),
            prompt: config.prompt.as_str().into(),
            active: config.enabled,
        },
        hooks: model(hooks.into_iter().map(|hook| present::hook_label(hook).into())),
        tiers: model(tiers.into_iter().map(|tier| present::tier_label(tier).into())),
        managed,
        uses_model,
        show_model_interval: uses_model && janitor.editable_fields.is_some()
            && janitor.edits("interval_seconds"),
        show_prompt: janitor.edits("prompt"),
        automatic_routing: if let Some(backend) = janitor.backend.as_deref() {
            tr!("Uses the configured {} backend.", backend)
        } else if managed {
            tr!("Routing is clamped to the chat and organization ceilings · Local < EU < Global")
        } else {
            tr!("The Host uses its configured local provider, API provider, or personal subscription.")
        }.into(),
        lock_hook: lock("hook"),
        fixed_hook: !janitor.edits("hook"),
        lock_tier: lock("tier"),
        lock_debounce: lock("debounce_seconds"),
        lock_interval: lock("interval_seconds"),
        lock_idle: lock("idle_threshold_seconds"),
        lock_model: lock("model"),
        lock_prompt: lock("prompt"),
        lock_enabled: lock("enabled"),
    }
}

pub fn poll(app: &App, window: &AppWindow) {
    if !visible(window) || !window.global::<ModulesBridge>().get_editor().id.is_empty() {
        return;
    }
    let mut engine = app.engine.borrow_mut();
    if engine.modules().error.is_empty()
        && let Some(id) = engine.modules().selected.clone()
    {
        engine.read_module_detail(&id);
    }
}

pub fn wire(window: &AppWindow) {
    let bridge = window.global::<ModulesBridge>();
    bridge.bind_refresh(|| {
        with_page(|app, window| {
            let mut engine = app.engine.borrow_mut();
            if let Some(id) = engine.modules().selected.clone() {
                engine.read_module_detail(&id);
            } else {
                engine.load_module_catalogue();
            }
            drop(engine);
            show(app, window);
        })
    });
    bridge.bind_overview(|| with_page(enter));
    bridge.bind_open_module(|id| {
        with_page(|app, window| {
            app.engine.borrow_mut().read_module_detail(&id);
            show(app, window);
        })
    });
    bridge.bind_toggle_installation(|id| {
        with_page(|app, window| {
            app.engine.borrow_mut().toggle_module_installation(&id);
            show(app, window);
        })
    });
    bridge.bind_open_editor(|id| {
        with_page(|app, window| {
            let engine = app.engine.borrow();
            let state = engine.modules();
            if let Some(module) = state
                .detail()
                .filter(|module| !present::janitors_locked(module))
                && let Some(janitor) = module.janitors.iter().find(|row| row.id == id.as_str())
                && !state.busy()
                && engine.connected()
            {
                SAVED_ON_OPEN.with(|serial| serial.set(Some(state.saved)));
                let bridge = window.global::<ModulesBridge>();
                bridge.set_edit_error("".into());
                bridge.set_editor(editor(module, janitor));
            }
        })
    });
    bridge.bind_close_editor(|| with_page(|_, window| clear_editor(window)));
    bridge.bind_reset_janitor(|id| {
        with_page(|app, window| {
            let mut engine = app.engine.borrow_mut();
            if let Some(module) = engine.modules().selected.clone() {
                engine.update_module_janitor(&module, &id, None);
            }
            drop(engine);
            show(app, window);
        })
    });
    bridge.bind_save(|id, draft| with_page(|app, window| save(app, window, &id, &draft)));
}

fn with_page(f: impl FnOnce(&App, &AppWindow)) {
    if let (Some(app), Some(window)) = (crate::app(), crate::window())
        && visible(&window)
    {
        f(&app, &window);
    }
}

fn save(app: &App, window: &AppWindow, id: &str, draft: &ModuleJanitorDraft) {
    let mut engine = app.engine.borrow_mut();
    let Some(module) = engine.modules().detail() else {
        return;
    };
    let Some(janitor) = module.janitors.iter().find(|row| row.id == id) else {
        return;
    };
    let edit = present::JanitorEdit {
        hook: draft.hook,
        tier: draft.tier,
        debounce: &draft.debounce,
        interval: &draft.interval,
        idle: &draft.idle,
        model: &draft.model,
        prompt: &draft.prompt,
        enabled: draft.active,
    };
    let bridge = window.global::<ModulesBridge>();
    match edit.patch(module, janitor) {
        Ok(patch) => {
            let module = module.id.clone();
            let was_busy = engine.modules().busy();
            engine.update_module_janitor(&module, id, Some(patch));
            if !was_busy && !engine.modules().busy() {
                clear_editor(window);
            } else {
                bridge.set_edit_error("".into());
            }
        }
        Err(error) => bridge.set_edit_error(error.into()),
    }
    drop(engine);
    show(app, window);
}

#[cfg(test)]
mod tests {
    use super::group_last_metric;

    #[test]
    fn groups_only_the_last_metric_including_breaks_after_slashes() {
        assert_eq!(
            group_last_metric("Estimated · 2 tokens/call · 20 tokens/active agent/day").as_str(),
            "Estimated · 2 tokens/call ·\u{a0}20\u{a0}tokens/\u{2060}active\u{a0}agent/\u{2060}day"
        );
        assert_eq!(
            group_last_metric("Observed · 3 runs · 19 tokens in 24 h").as_str(),
            "Observed · 3 runs ·\u{a0}19\u{a0}tokens\u{a0}in\u{a0}24\u{a0}h"
        );
    }

    #[test]
    fn keeps_the_delay_with_its_unit_and_leaves_the_hook_description_wrappable() {
        assert_eq!(
            group_last_metric("New message · per chat · 4 s debounce").as_str(),
            "New message · per chat ·\u{a0}4\u{a0}s\u{a0}debounce"
        );
    }

    #[test]
    fn leaves_translations_without_group_separators_unchanged() {
        let text = "20 jetons par agent/jour";
        assert_eq!(group_last_metric(text).as_str(), text);
    }
}
