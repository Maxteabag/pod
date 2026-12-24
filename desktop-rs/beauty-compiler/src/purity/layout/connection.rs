//! The connection state is readable without its signal colour. Only the
//! small dot takes the signal colour, directly over the surrounding surface.
use super::{K, Node, binding, elements, expression, kind, length, matches, named};

pub(super) fn check(node: &Node, component: &str, ty: &str, report: &mut impl FnMut(&str)) {
    let surface = matches!(
        component,
        "ConnectionPage" | "ShortcutBar" | "ConnectionStatus"
    );
    if surface
        && matches!(ty, "Text" | "ControlLabel" | "Badge" | "Chip")
        && ["text", "label", "words"].iter().any(|key| {
            binding(node, key).is_some_and(|s| s == r#""live""# || s.contains(r#"@tr("live")"#))
        })
    {
        report("use a localized connection label instead of the live code");
    }

    if component == "ScopeMenu" && named(node, "scope-box") {
        if !binding(node, "accessible-description")
            .is_some_and(|text| text.starts_with("ConnectionLabels.describe(root.host-state)"))
        {
            report("describe the Host state in the Settings scope menu");
        }
        let signal = elements(node).last().is_some_and(|menu| {
            menu.descendants().any(|part| {
                part.kind() == K::Element
                    && kind(&part) == "Rectangle"
                    && matches(
                        &part,
                        &[(
                            "background",
                            r#"root.host-state!="live"?Palette.warning:Palette.accent"#,
                        )],
                    )
            })
        });
        if !signal {
            report("give the Settings scope menu the current connection color");
        }
    }
    if component == "ConnectionRow"
        && ty == "TextButton"
        && !matches(node, &[("width-limit", "root.width")])
    {
        report("bound each connection action to its own row");
    }
    if component == "ConnectionPage"
        && ty == "TextButton"
        && ["cancel-btn", "forget-btn", "submit-btn"]
            .iter()
            .any(|name| named(node, name))
        && !matches(node, &[("width-limit", "parent.width")])
    {
        report("bound each connection action to its own row");
    }
    if component == "ConnectionPage"
        && named(node, "actions")
        && !matches(
            node,
            &[("split-key", "forget-btn.visible&&self.last-two>self.width")],
        )
    {
        report("only reserve the key row when Forget is visible");
    }
    // The logical parent of a child of Modal is the whole overlay. Use
    // the actual clipped card for any explicitly sized scroll viewport.
    if component == "ConnectionPage"
        && ty == "ScrollView"
        && ["width", "height"]
            .iter()
            .any(|axis| binding(node, axis).is_some_and(|v| v.contains("parent.")))
    {
        report("size connection viewports from the clipped card");
    }
    if elements(node).next().is_some() {
        return;
    }
    if component == "ConnectionLabels" {
        let mapping = expression(node);
        if !mapping.contains(r#"if(state=="live"){return@tr("Connected")}"#) {
            report("use a localized connection label instead of the live code");
        }
        return;
    }
    let parts = || node.descendants().filter(|n| n.kind() == K::Element);
    let expected = match component {
        "ConnectionPage" => Some((
            "Text",
            r#""connection-status""#,
            ("text", "ConnectionLabels.describe(root.state)"),
        )),
        "ShortcutBar" => Some((
            "ConnectionStatus",
            r#""shortcut-status""#,
            ("state", "root.connection"),
        )),
        _ => None,
    };
    if let Some((element, id, state)) = expected {
        let Some(status) = parts().find(|n| {
            kind(n) == element && matches(n, &[("accessible-id", id), state])
        }) else {
            report("show the shared connection status words for this Host");
            return;
        };
        if component == "ShortcutBar" {
            if !matches(&status, &[("allow-wrap", "true"), ("room", "root.lane")]) {
                report("wrap the shortcut status within the available width");
            }
            if !binding(node, "hint-room").is_some_and(|s| s.contains("first-hint.preferred-width"))
                || !binding(node, "stacked").is_some_and(|s| s.contains("self.hint-room"))
            {
                report("measure the first shortcut before placing the connection status");
            }
        }
        return;
    }
    if component != "ConnectionStatus" {
        return;
    }
    let dot = parts().find(|n| named(n, "dot"));
    let label = parts().find(|n| named(n, "caption"));
    if parts()
        .any(|n| !named(&n, "dot") && binding(&n, "background").is_some_and(|s| s != "transparent"))
    {
        report("keep the connection status free of tinted backgrounds");
    }
    if !dot.is_some_and(|n| {
        kind(&n) == "Rectangle"
            && binding(&n, "width").as_deref().and_then(length) == Some(6.)
            && matches(
                &n,
                &[
                    ("height", "self.width"),
                    ("border-radius", "self.width/2"),
                    (
                        "background",
                        r#"root.state=="live"?Palette.success:Palette.warning"#,
                    ),
                ],
            )
    }) {
        report("show one round 6px success or warning dot");
    }
    if !matches(
        node,
        &[
            ("accessible-role", "text"),
            ("accessible-label", "caption.text"),
        ],
    ) || !label.is_some_and(|n| {
        matches(
            &n,
            &[
                ("color", "Palette.muted"),
                ("text", "ConnectionLabels.describe(root.state)"),
            ],
        )
    }) {
        report("the muted connection label and its accessible name must agree");
    }
}
