use super::*;

/// Exercise the actual Slint event bindings with an isolated window. The
/// authenticated requests and callback server are covered in clarp-net.
#[test]
fn connectors_settings_and_org_controls_dispatch_the_displayed_row() {
    // Use a main-thread-sized stack to construct the full generated window.
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(check_connector_controls)
        .unwrap()
        .join()
        .unwrap();
}

#[cfg(test)]
fn check_connector_controls() {
    use crate::SettingRow;
    use slint::{ModelRc, VecModel};
    use std::{cell::RefCell, rc::Rc};

    let (width, height, scale) = headless::size_from_env();
    headless::install(width, height, scale).unwrap();
    let w = AppWindow::new().unwrap();
    crate::settings_view::wire_navigation(&w);
    let actions = Rc::new(RefCell::new(Vec::new()));
    let events = actions.clone();
    w.on_setting_changed(move |id, delta| events.borrow_mut().push((id.to_string(), delta)));
    let events = actions.clone();
    let b = w.global::<OrgBridge>();
    b.on_connector_action(move |id| events.borrow_mut().push((id.to_string(), 0)));
    let rows = ModelRc::new(VecModel::from(vec![
        SettingRow {
            label: "Connectors".into(),
            ..Default::default()
        },
        SettingRow {
            kind: "action".into(),
            id: "connector:sample:connect:0".into(),
            label: "Notes".into(),
            detail: "Connect".into(),
            ..Default::default()
        },
        SettingRow {
            kind: "toggle".into(),
            id: "connector:sample:policy:0".into(),
            label: "Approval".into(),
            detail: "Off".into(),
            ..Default::default()
        },
    ]));
    w.set_setting_rows(rows.clone());
    w.set_settings_scope("host".into());
    w.set_setting_current(1);
    w.set_surface("settings".into());
    w.show().unwrap();
    w.window()
        .set_size(slint::LogicalSize::new(width as f32, height as f32));
    headless::set_active(true);
    w.invoke_focus_settings();
    headless::press(slint::platform::Key::Return);
    headless::press(slint::platform::Key::DownArrow);
    headless::press(slint::platform::Key::Return);

    w.set_surface("organization".into());
    b.set_signed_in(true);
    b.set_active_tab("connectors".into());
    b.set_connector_rows(rows);
    let args = serde_json::json!({
        "body": "x".repeat(8192),
        "destination": {"recipient": "last-field@example.test"},
    })
    .to_string();
    let card = crate::OrgApprovalItem {
        approval_id: "sample".into(),
        server_id: "notes".into(),
        tool_name: "share".into(),
        status: "pending".into(),
        requested_by: "member-42".into(),
        arguments_json: args.clone().into(),
        ..Default::default()
    };
    b.set_approvals(ModelRc::new(VecModel::from(vec![card])));
    let window = w.as_weak();
    headless::after_draw(Some(Box::new(move || {
        let window = window.upgrade().unwrap();
        let bridge = window.global::<OrgBridge>();
        if bridge.get_active_tab() == "connectors" {
            center(&window, "org-connectors");
            click(&window, "connector:sample:connect:0");
            click(&window, "connector:sample:policy:0");
            window
                .global::<OrgGovBridge>()
                .set_is_governance_admin(true);
            bridge.set_active_tab("mcp".into());
            window
                .window()
                .set_size(slint::LogicalSize::new(760., 640.));
            headless::full_frame();
        } else {
            slint::quit_event_loop().unwrap();
        }
    })));
    slint::run_event_loop().unwrap();
    headless::after_draw(None);
    check_approval_layout(&w, &args);
    assert_eq!(
        *actions.borrow(),
        [
            ("connector:sample:connect:0".into(), 0),
            ("connector:sample:policy:0".into(), 0),
            ("connector:sample:connect:0".into(), 0),
            ("connector:sample:policy:0".into(), 0),
        ]
    );
    w.hide().unwrap();
}

#[cfg(test)]
fn check_approval_layout(w: &AppWindow, args: &str) {
    let requester = item(w, "mcp-requester:sample").unwrap();
    let payload = item(w, "mcp-arguments:sample").unwrap();
    let approve = item(w, "mcp-approve:sample").unwrap();
    let label = |i: &ItemRc| {
        i.accessible_string_property(AccessibleStringProperty::Label)
            .unwrap()
    };
    assert!(label(&requester).contains("member-42"));
    assert!(label(&payload).as_str() == args);
    let bounds = |i: &ItemRc| {
        let rect = i.geometry();
        let pos = i.map_to_window(rect.origin);
        assert!(pos.x >= 0. && rect.size.width > 0. && pos.x + rect.size.width <= 761.);
        (pos.y, pos.y + rect.size.height)
    };
    let (_, requester_end) = bounds(&requester);
    let (start, end) = bounds(&payload);
    let (approve_start, _) = bounds(&approve);
    assert!(requester_end <= start && end <= approve_start);
    // A single unbroken value must push the button below the first screen.
    assert!(end - start > 640., "argument height was {}", end - start);
}
