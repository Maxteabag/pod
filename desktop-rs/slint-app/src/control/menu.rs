use super::*;
use crate::{NavBridge, RailItem};
use slint::ComponentHandle;

pub const KEY: &str = "control/menubar";
pub(super) fn read(app: &App) -> Value {
    if let Some(v) = app.engine.borrow().settings().get(KEY) {
        return v.clone();
    }
    let registry = app.features.borrow();
    let tabs = registry
        .active_nav_items()
        .iter()
        .map(|s| s.action.target())
        .collect::<Vec<_>>();
    json!({"tabs":tabs,"pinned_dashboards":[]})
}

pub(super) fn change(mut menu: Value, action: &str, p: &Value) -> Result<Value, String> {
    match action {
        "menubar.set" | "menubar.reorder" => {
            menu["tabs"] = p["tabs"].clone();
            if let Some(pins) = p.get("pinned_dashboards") {
                menu["pinned_dashboards"] = pins.clone()
            }
        }
        "menubar.add" | "menubar.remove" | "menubar.pin_dashboard" | "menubar.unpin_dashboard" => {
            let pin = action.ends_with("_dashboard");
            let key = if pin { "pinned_dashboards" } else { "tabs" };
            let id = field(p, if pin { "dashboard_id" } else { "tab" })?;
            let list = menu[key].as_array_mut().ok_or("missing list")?;
            list.retain(|s| s != id);
            if matches!(action, "menubar.add" | "menubar.pin_dashboard") {
                let index = p["index"]
                    .as_u64()
                    .map_or(list.len(), |n| (n as usize).min(list.len()));
                list.insert(index, json!(id));
            }
        }
        _ => return Err("unknown menubar action".into()),
    }
    Ok(menu)
}

pub fn validate(menu: &Value) -> Result<(), String> {
    for (key, values) in menu.as_object().ok_or("invalid menu")? {
        if !matches!(key.as_str(), "tabs" | "pinned_dashboards") {
            return Err("unknown menu key".into());
        }
        let list = values.as_array().ok_or("expected array")?;
        for (i, v) in list.iter().enumerate() {
            let id = v.as_str().filter(|v| !v.is_empty()).ok_or("empty tab")?;
            if list[..i].contains(v) {
                return Err("duplicate menu item".into());
            }
            if key == "tabs"
                && !routes::known(id)
                && !matches!(
                    id,
                    "toggle-artifacts"
                        | "mute"
                        | "sidebar"
                        | "switcher"
                        | "search-messages"
                        | "agent-search"
                        | "shortcut-bar"
                )
            {
                return Err(format!("unknown tab {id}"));
            }
        }
    }
    Ok(())
}

pub(crate) fn sync(app: &App, w: &AppWindow) {
    let Some(menu) = app.engine.borrow().settings().get(KEY).cloned() else {
        return;
    };
    let registry = app.features.borrow();
    let items = menu["tabs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .chain(
            menu["pinned_dashboards"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|id| format!("dashboards/{id}")),
        )
        .map(|id| {
            if let Some(spec) = registry
                .active_nav_items()
                .iter()
                .find(|s| s.action.target() == id)
            {
                return crate::composition::to_rail_item(spec, false);
            }
            let icon = match id.split('/').next().unwrap_or_default() {
                "oracle" => "voice",
                "goals" => "intentions",
                "libraries" | "meetings" | "decisions" => "artifacts",
                other => other,
            };
            RailItem {
                id: id.as_str().into(),
                action: if routes::known(&id) {
                    format!("nav/{id}").into()
                } else {
                    id.as_str().into()
                },
                action_kind: "command".into(),
                icon_key: icon.into(),
                tip: id.as_str().into(),
                accessible_id: format!("nav-{id}").into(),
                ..Default::default()
            }
        })
        .collect::<Vec<_>>();
    let bridge = w.global::<NavBridge>();
    crate::model_sync::sync_model_rc(&bridge.get_primary_items(), items.clone(), |m| {
        bridge.set_primary_items(m)
    });
    crate::model_sync::sync_model_rc(&bridge.get_footer_items(), vec![], |m| {
        bridge.set_footer_items(m)
    });
    crate::model_sync::sync_model_rc(&bridge.get_workspace_menu_items(), items.clone(), |m| {
        bridge.set_workspace_menu_items(m)
    });
    crate::model_sync::sync_model_rc(&bridge.get_sidebar_footer_items(), items, |m| {
        bridge.set_sidebar_footer_items(m)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reorder_preserves_pins_and_insert_moves_without_duplicates() {
        let base = json!({"tabs":["chats","settings"],"pinned_dashboards":[]});
        let a = change(base, "menubar.add", &json!({"index":0,"tab":"settings"})).unwrap();
        assert_eq!(a["tabs"], json!(["settings", "chats"]));
        let b = change(a, "menubar.pin_dashboard", &json!({"dashboard_id":"fleet"})).unwrap();
        let c = change(b, "menubar.reorder", &json!({"tabs":["chats","oracle"]})).unwrap();
        assert_eq!(c["pinned_dashboards"], json!(["fleet"]));
        assert!(validate(&c).is_ok());
        assert!(validate(&json!({"tabs":["chats","chats"]})).is_err());
    }
}
