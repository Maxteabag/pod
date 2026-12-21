//! Classify labels by chrome ownership and semantic title sizes, rather
//! than applying the chrome grammar to message or markdown typography.
use super::{Node, binding, elements, kind, named};

fn chrome(component: &str) -> bool {
    [
        "Header", "Heading", "Title", "Toolbar", "ToolBar", "TabBar", "Tabs", "Pill", "Action",
        "Rail",
    ]
    .iter()
    .any(|suffix| component.ends_with(suffix))
        || matches!(
            component,
            "RailButton"
                | "RailIcon"
                | "Sidebar"
                | "TabButton"
                | "HeaderAction"
                | "ShortcutBar"
                | "SidebarFooterStrip"
                | "CanvasUtilities"
                | "ChromeLabel"
                | "ControlLabel"
                | "StepHint"
        )
}

fn weight(value: &str) -> bool {
    let value = value.trim_matches(['(', ')']);
    if let Some((_, choices)) = value.split_once('?') {
        return choices
            .split_once(':')
            .is_some_and(|(a, b)| weight(a) && weight(b));
    }
    matches!(value, "Design.weight" | "Look.weight") || value.parse::<u16>().is_ok_and(|w| w <= 600)
}

fn badge(text: &str, size: &str) -> bool {
    (size == "ChromeText.micro" || size == "Math.min(ChromeText.micro,Grid.u6)")
        && (text.parse::<u64>().is_ok()
            || [
                "root.badge",
                "root.count",
                "root.total",
                "root.unread-count",
                "root.unread",
            ]
            .iter()
            .any(|prop| {
                text == *prop
                    || ["9", "99"]
                        .iter()
                        .any(|n| text == format!("{prop}>{n}?\"{n}+\":{prop}"))
            }))
}

pub(super) fn check(node: &Node, component: &str, ty: &str, report: &mut impl FnMut(&str)) {
    if component == "Row"
        && named(node, "name-frame")
        && binding(node, "weight").is_none_or(|v| !weight(&v))
    {
        report("sidebar name requires font-weight <= 600 or a semantic weight");
    }
    if !matches!(
        ty,
        "Text" | "ControlLabel" | "ChromeLabel" | "SectionHeader" | "ConsoleText" | "RevealText"
    ) {
        return;
    }
    let get = |name| binding(node, name);
    let size = get("font-size").unwrap_or_default();
    let text = get("text").unwrap_or_default();
    let family = get("font-family");
    // The studio's specimen demonstrates a selected typeface.
    let title = matches!(
        size.as_str(),
        "ChromeText.title"
            | "ChromeText.heading"
            | "ChromeText.headline"
            | "Look.header-title-size"
    ) && !(component == "ThemeStudio" && text == "Studio.name");
    let in_bar = elements(node).any(|e| {
        binding(&e, "height").as_deref() == Some("Look.header-height")
            || matches!(kind(&e).as_str(), "TabBar" | "Toolbar" | "ToolBar")
            || named(&e, "tab-bar")
            || named(&e, "toolbar")
    });
    let sidebar_name =
        component == "Row" && matches!(text.as_str(), "root.chat.name" | "name.text");
    let page_label = matches!(component, "Uploads" | "Recordings") && size == "ChromeText.body"
        || component == "Switcher" && get("font-weight").is_some_and(|w| w.contains("root.tab"))
        || component == "InstantCanvas" && size == "22*Look.unit";
    if badge(&text, &size) {
        return;
    }
    let label = chrome(component)
        || chrome(ty)
        || title
        || in_bar
        || sidebar_name
        || page_label
        || named(node, "header-name")
        || named(node, "page-title")
        || (size == "ChromeText.micro" && get("letter-spacing").is_some())
        || (component.ends_with("Page") || component.ends_with("Screen")) && text == "root.title";
    if label
        && ((ty == "Text" && family.is_none())
            || family.is_some_and(|v| v != "Palette.chrome-family"))
    {
        report("chrome typography requires font-family: Palette.chrome-family");
    }
    // Ordinary interface labels may inherit the window family. The same
    // weight ceiling applies to them, including table and menu captions.
    if (label || size.starts_with("ChromeText."))
        && get("font-weight").is_some_and(|v| {
            !(weight(&v)
                || sidebar_name
                    && ((v == "name-frame.weight"
                        && elements(node).any(|e| named(&e, "name-frame")))
                        || (v == "name.font-weight" && text == "name.text")))
        })
    {
        report("chrome typography requires font-weight <= 600 or a semantic weight");
    }
}
