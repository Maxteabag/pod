//! One accessible meter moves between the composer, inline Keyboard
//! header and compact warning. Bindings are read without comments or trivia.
use super::{K, Node, ancestors, binding, elements, expression, kind};

const CENTER: &str = "(parent.height-self.height)/2";

fn named(node: &Node, name: &str) -> bool {
    node.parent().is_some_and(|p| {
        p.kind() == K::SubElement && p.child_text(K::Identifier).as_deref() == Some(name)
    })
}

fn matches(node: &Node, expected: &[(&str, &str)]) -> bool {
    expected
        .iter()
        .all(|(key, value)| binding(node, key).as_deref() == Some(*value))
}

fn condition(node: &Node) -> Option<String> {
    ancestors(node)
        .find(|p| p.kind() == K::ConditionalElement)
        .and_then(|p| p.child_node(K::Expression))
        .map(|expr| expression(&expr))
}

fn header(node: &Node, parent: &Node) -> bool {
    if named(node, "header-meter") {
        // Warnings must survive when the hint bar is hidden. An always
        // visible Keyboard readout already covers that state.
        let visible = matches!(
            binding(node, "visible").as_deref(),
            Some(
                r#"!root.tiny&&Look.keyboard-focus&&!Look.keyboard-hints&&root.pane.meter!="""#
                    | r#"!root.tiny&&Look.keyboard-focus&&root.pane.meter!="""#
            )
        );
        return visible
            && matches(
                node,
                &[
                    (
                        "accessible-id",
                        r#"self.visible?"composer-meter:"+root.pane.id:"""#,
                    ),
                    ("x", "header-status.x+header-status.width+Space.normal"),
                    ("y", CENTER),
                    ("height", "header-name.height"),
                    (
                        "width",
                        "self.visible?Math.min(16*self.font-size,root.text-room/2):0px",
                    ),
                ],
            )
            && matches(
                parent,
                &[
                    (
                        "accessory",
                        "Math.max(header-policy.width,header-meter.width)",
                    ),
                    (
                        "identity-room",
                        "Math.max(0px,self.text-room-(self.accessory>0px?self.accessory+Space.normal:0px))",
                    ),
                ],
            );
    }
    let guard = condition(node);
    // With no subtitle the meter can follow the name directly.
    if guard.as_deref() == Some(r#"Look.keyboard-focus&&!Look.keyboard-hints&&root.pane.meter!="""#)
    {
        return matches(
            node,
            &[
                ("x", "header-name.x+header-name.width+Space.normal"),
                (
                    "width",
                    "Math.max(0px,header-artifacts.x-self.x-Space.normal)",
                ),
                ("y", "header-name.y"),
                ("height", "header-name.height"),
            ],
        );
    }
    // The compact warning fills a separate, vertically centered chip.
    guard.as_deref()
        == Some(
            r#"root.tiny&&root.pane.meter!=""&&(root.pane.meter-warn||root.small-left>=Grid.u32)"#,
        )
        && matches(
            parent,
            &[("y", CENTER), ("x", "root.small-left-Space.pin-self.width")],
        )
        && matches(
            node,
            &[("width", "parent.width"), ("height", "parent.height")],
        )
}

pub(super) fn check(node: &Node, component: &str, report: &mut impl FnMut(&str)) {
    let id = binding(node, "accessible-id").unwrap_or_default();
    let is_meter = id.contains("\"composer-meter:")
        || (component == "PaneHeader" && named(node, "header-meter"))
        || (component == "ComposerReadout" && named(node, "meter-text"));
    if !is_meter {
        return;
    }
    let aligned = kind(node) == "Text"
        && binding(node, "vertical-alignment").as_deref() == Some("center")
        && elements(node).next().is_some_and(|parent| match component {
            "PaneHeader" => header(node, &parent),
            "ComposerReadout" => {
                matches!(
                    id.as_str(),
                    r#""composer-meter:"+root.pane-id"#
                        | r#"root.meter!=""?"composer-meter:"+root.pane-id:"""#
                ) && matches(
                    &parent,
                    &[
                        ("visible", r#"root.meter!="""#),
                        ("height", "root.action-size"),
                        ("y", CENTER),
                    ],
                ) && matches(
                    node,
                    &[("width", "parent.width"), ("height", "parent.height")],
                )
            }
            _ => false,
        });
    if !aligned {
        report(
            "meter baseline · center the readout on the model control or reserve a separate space beside the keyboard header title",
        );
    }
}
