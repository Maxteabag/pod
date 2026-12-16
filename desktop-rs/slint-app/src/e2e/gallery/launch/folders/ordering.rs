//! Exercise real out-of-order requests while both generations use "one"
//! and "two". The full path, not the short label, determines the result.
use super::*;

pub(super) fn hold(route: &str, path: &str, paused: bool) {
    let body = json!({"route": route, "path": path, "hold": paused});
    check(
        control("/__control/hold-launch", &body).is_ok(),
        &format!("hold {route} {path} = {paused}"),
    );
}

fn edit(x: f32, y: f32, text: &str) {
    headless::click(x, y);
    headless::press_with(&[Key::Control], "a");
    headless::type_text(text);
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    let out = out.to_owned();
    let mut before = None;
    stages.push(("type over a pending folder lookup", Box::new(move |_, w, t| {
        let Some((item, _)) = target(w, "start-workspace") else { return false };
        let Some((favorite, _)) = target(w, "start-favorite:0") else { return false };
        let current = (bounds(&item), bounds(&favorite));
        let first = before.is_none();
        let (field, saved) = *before.get_or_insert(current);
        let (x, y) = (field.0 + field.2 / 2., field.1 + field.3 / 2.);
        let start = w.global::<StartAgent>();
        if first {
            hold("/dirs", "/old", true);
            edit(x, y, "/old");
            return false;
        }
        if t < Duration::from_millis(450)
            || !requests("GET", "/dirs").iter().any(|r| r["query"]["path"] == "/old") {
            return false;
        }
        check(start.get_suggestions_loading() && start.get_suggestions().row_count() == 0
            && target(w, "start-suggestion:1").is_none(),
            "a pending lookup has no stale action");
        check((field.1 - current.0.1).abs() <= 0.51 && (saved.1 - current.1.1).abs() <= 0.51,
            &format!("Workspace and favorites stay at their original positions {field:?} {saved:?} -> {current:?}"));
        shot(&out, "folder-loading");
        edit(x, y, "/current");
        true
    })));
    let mut down = None;
    stages.push((
        "older folder response during a click",
        Box::new(move |_, w, t| {
            let start = w.global::<StartAgent>();
            if let Some((x, y, when)) = down {
                if t - when < Duration::from_millis(350) || requests("RELEASED", "/dirs").is_empty()
                {
                    return false;
                }
                check(
                    start
                        .get_suggestions()
                        .row_data(1)
                        .is_some_and(|c| c.path == "/current/two"),
                    "the older reply cannot replace the pressed path",
                );
                scrollbar_checks::pointer("release", x, y);
                return true;
            }
            let Some((button, clip)) = target(w, "start-suggestion:1") else {
                return false;
            };
            let rect = bounds(&button);
            if start.get_workspace() != "/current"
                || !within(&rect, &clip)
                || start
                    .get_suggestions()
                    .row_data(1)
                    .is_none_or(|c| c.path != "/current/two")
            {
                return false;
            }
            let (x, y) = (rect.0 + rect.2 / 2., rect.1 + rect.3 / 2.);
            crate::platform::desktop::pane_press(slint::LogicalPosition::new(x, y), true);
            scrollbar_checks::pointer("press", x, y);
            hold("/dirs", "/old", false);
            down = Some((x, y, t));
            false
        }),
    ));
    stages.push((
        "the click selects only the current child",
        Box::new(|_, w, t| {
            if t < Duration::from_millis(350) {
                return false;
            }
            let start = w.global::<StartAgent>();
            let reads = requests("GET", "/dirs");
            let prefixes: Vec<_> = reads
                .iter()
                .filter_map(|r| r["query"]["path"].as_str())
                .collect();
            check(
                start.get_workspace() == "/current/two"
                    && prefixes == ["~", "/old", "/current", "/current/two"]
                    && posts("/agents").is_empty(),
                &format!("exact child lookup after delayed response {prefixes:?}"),
            );
            w.window().set_size(slint::LogicalSize::new(720., 260.));
            true
        }),
    ));
}
