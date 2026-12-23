//! Quiet interface rules. Each one refuses a pattern that was taken out of
//! the app once: emphasis that moves text, decoration that carries no fact,
//! and several controls that all ask to be pressed.
use super::{K, Node, ancestors, binding, elements, expression, kind, length};

/// Shared chips and badges, and the few with a job the shared ones lack.
const LABELS: &[&str] = &[
    "AttachmentChip",
    "AuxTabPill",
    "Badge",
    "CallPill",
    "CanvasActionPill",
    "CategoryPill",
    "CheckPill",
    "Chip",
    "DashToneBadge",
    "GlassPill",
    "Pill",
    "ProvenanceBadge",
    "ScopePill",
    "SettingsScopeBadge",
    "StatusChoiceChip",
    "StatusPill",
    "TabPill",
    "TonePill",
];

/// Where a gradient is the material itself, or fades a cut edge.
const GRADIENTS: &[&str] = &[
    // The themes' glass and paper.
    "Composer", "GlassPopup", "MessageBubble", "Pane",
    // Oracle's light, the caret's trail and a frosted card's top edge.
    "Orb", "PlainEditor", "UpdateCard",
    // The faded edges of a table that scrolls sideways.
    "Block",
];

/// The words of a condition that hold while a choice is merely picked or
/// pointed at.
fn picked(condition: &str) -> bool {
    condition
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .any(|word| {
            matches!(
                word,
                "active" | "selected" | "current" | "chosen" | "checked" | "on" | "has-hover"
                    | "highlighted"
            )
        })
}

fn weight_moves(value: &str) -> bool {
    value.split_once('?').is_some_and(|(condition, rest)| {
        let changes = rest.split_once(':').is_none_or(|(a, b)| a != b);
        (picked(condition) && changes) || weight_moves(rest)
    })
}

/// The conditions an element is drawn under, up to its component or popup.
fn guards(element: &Node) -> Vec<String> {
    ancestors(element)
        .take_while(|n| !(n.kind() == K::Element && kind(n) == "PopupWindow"))
        .filter(|n| n.kind() == K::ConditionalElement)
        .filter_map(|n| n.child_node(K::Expression))
        .flat_map(|n| {
            expression(&n)
                .split("&&")
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .collect()
}

fn popup(element: &Node) -> Option<usize> {
    elements(element)
        .find(|n| kind(n) == "PopupWindow")
        .map(|n| n.text_range().start().into())
}

fn primary(element: &Node) -> bool {
    binding(element, "primary").as_deref() == Some("true")
        && binding(element, "visible").is_none()
}

/// The conditions of one `a ? b : c ? d : e` chain, in order.
fn chain(node: &Node) -> Vec<String> {
    let mut found = Vec::new();
    let mut next = Some(node.clone());
    while let Some(node) = next {
        let parts: Vec<_> = node
            .children()
            .filter(|n| n.kind() == K::Expression)
            .collect();
        let [condition, _, otherwise] = parts.as_slice() else {
            break;
        };
        found.extend(expression(condition).split("||").map(str::to_owned));
        next = otherwise.child_node(K::ConditionalExpression);
    }
    found
}

pub(super) fn check(element: &Node, ty: &str, report: &mut impl FnMut(&str)) {
    let get = |key| binding(element, key);
    if get("font-weight").is_some_and(|v| weight_moves(&v)) {
        report("K: keep the weight when a choice is picked or hovered; the text would move");
    }
    // A narrow full-height strip in a state's colour, against the left edge.
    if ty == "Rectangle"
        && get("x").is_none_or(|x| length(&x) == Some(0.))
        && matches!(
            get("width").as_deref(),
            Some("Grid.optical1_5" | "Grid.optical3" | "Grid.u1" | "Space.pin" | "Space.tight")
        )
        && matches!(
            get("height").as_deref(),
            Some("parent.height" | "root.height" | "100%")
        )
        && get("background").is_some_and(|v| {
            ["accent", "warning", "danger", "success"]
                .iter()
                .any(|tone| v.contains(&format!("Palette.{tone}")))
        })
    {
        report("K: show a state with its words or icon, not a coloured strip on the edge");
    }
    if ty == "Rectangle"
        && get("border-width").is_some_and(|v| length(&v) != Some(0.))
        && get("accessible-role").as_deref() != Some("button")
        && elements(element).any(|n| matches!(kind(&n).as_str(), "Card" | "OrgCard"))
    {
        report("K: a card has the border; separate what is inside it with space or a divider");
    }
    if primary(element)
        && ancestors(element)
            .take_while(|n| !(n.kind() == K::Element && kind(n) == "PopupWindow"))
            .any(|n| n.kind() == K::RepeatedElement)
    {
        report("K: a repeated row cannot hold the view's one primary button");
    }
}

/// Rules that need the whole component.
pub(super) fn component(node: &Node, name: &str, report: &mut impl FnMut(&str)) {
    if ["Badge", "Pill", "Chip"].iter().any(|s| name.ends_with(s)) && !LABELS.contains(&name) {
        report("K: use the shared Chip or Badge instead of a new kind");
    }
    // One is always on screen together with the other when its conditions
    // are a subset of the other's. Exclusive branches never are.
    let filled: Vec<_> = node
        .descendants()
        .filter(|n| n.kind() == K::Element && primary(n))
        .map(|n| (popup(&n), guards(&n)))
        .collect();
    let together = filled.iter().enumerate().any(|(at, (popup, guards))| {
        filled.iter().enumerate().any(|(other, (place, conditions))| {
            at != other && popup == place && guards.iter().all(|g| conditions.contains(g))
        })
    });
    if together {
        report("K: only one primary button may show at a time");
    }
    for value in node.descendants() {
        if value.kind() == K::AtGradient && !GRADIENTS.contains(&name) {
            report("K: gradients belong to the theme's materials");
        }
        if value.kind() == K::AtImageUrl && expression(&value).contains("sparkle") {
            report("K: use an icon that names the thing");
        }
        if value.kind() == K::ConditionalExpression {
            let conditions = chain(&value);
            if let Some(twice) = conditions
                .iter()
                .enumerate()
                .find_map(|(at, c)| (c.contains("==\"") && conditions[..at].contains(c)).then_some(c))
            {
                report(&format!("K: {twice} is tested twice; the second branch never shows"));
            }
        }
    }
}
