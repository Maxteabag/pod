//! The context meter stays aligned in the header and composer. Bindings are read without comments or trivia.
use super::{Node, binding, elements, kind, matches, named};

const CENTER: &str = "(parent.height-self.height)/2";

fn header(node: &Node, parent: &Node) -> bool {
    if named(node, "header-meter") {
        let visible = binding(node, "visible").as_deref()
            == Some(r#"root.pane.meter-warn&&root.pane.meter!="""#);
        return visible
            && matches(
                node,
                &[
                    (
                        "accessible-id",
                        r#"self.visible?"composer-meter:"+root.pane.id:"""#,
                    ),
                    ("x", "header-status.x+header-status.width+root.identity-gap"),
                    ("y", CENTER),
                    ("height", "header-name.height"),
                    ("text", r#""!""#),
                    (
                        "width",
                        "self.visible?Math.min(root.narrow?Grid.u6:Grid.u7,root.text-room/2):0px",
                    ),
                ],
            )
            && matches(
                parent,
                &[
                    (
                        "accessory",
                        "header-policy.width+header-meter.width+(header-policy.visible&&header-meter.visible?Space.normal:0px)",
                    ),
                    (
                        "identity-room",
                        "Math.max(0px,self.text-room-(self.accessory>0px?self.accessory+self.identity-gap:0px))",
                    ),
                ],
            );
    }
    false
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
            "meter baseline · center the context readout in its row or reserve a separate space beside the header title",
        );
    }
}
