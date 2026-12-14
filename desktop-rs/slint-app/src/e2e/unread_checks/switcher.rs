//! The preview remains the last message. Read state has a separate
//! visual marker and a localized announcement on the mounted result.
use super::*;

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str, unread: bool) {
    let folder = out.to_owned();
    stages.push((
        "open the agent switcher",
        Box::new(|_, w, _| {
            if w.get_switcher_open() {
                return false;
            }
            headless::press_with(&[Key::Control], "k");
            true
        }),
    ));
    stages.push((
        "search the live switcher",
        Box::new(|_, w, elapsed| {
            if !w.get_switcher_open() || elapsed < Duration::from_millis(200) {
                return false;
            }
            headless::type_text("mike");
            true
        }),
    ));
    stages.push((
        "inspect Mike's switcher announcement",
        Box::new(move |_, w, elapsed| {
            if w.get_switcher_query() != "mike" || elapsed < Duration::from_millis(300) {
                return false;
            }
            let Some((index, row)) = w
                .get_switcher_rows()
                .iter()
                .enumerate()
                .find(|(_, r)| r.kind == "agent" && r.label == "Mike")
            else {
                return false;
            };
            let id = format!("switcher-agent:{index}");
            let result = crate::e2e::native_ui_checks::element(&id);
            let expected = if unread { "未读消息" } else { "" };
            check(
                result.is_some_and(|item| {
                    item.accessible_role() == Some(AccessibleRole::ListItem)
                        && item.accessible_label().as_deref() == Some("Mike")
                        && item.accessible_description().unwrap_or_default() == expected
                        && item.accessible_value().unwrap_or_default() == row.detail
                        && (row.group == "unread") == unread
                }),
                &format!(
                    "switcher announcement {expected:?} matches the dot and keeps preview {:?}",
                    row.detail
                ),
            );
            shot(
                &folder,
                if unread {
                    "switcher-unread"
                } else {
                    "switcher-snoozed"
                },
            );
            headless::press(Key::Escape);
            true
        }),
    ));
    stages.push((
        "close the agent switcher",
        Box::new(|_, w, _| !w.get_switcher_open()),
    ));
}
