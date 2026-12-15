//! Ownership and paint invariants. Live checks measure shaped strings,
//! distances to the rounded edge and actual pixels under multiple themes.
use super::{
    K, Node, ancestors, binding, elements, expression, kind, matches, named, visible_when,
};

fn children(node: &Node) -> impl Iterator<Item = Node> + '_ {
    node.descendants().filter(|e| {
        e.kind() == K::Element && elements(e).next().is_some_and(|p| p.node == node.node)
    })
}

fn signals(row: &Node, report: &mut impl FnMut(&str)) {
    let slot = row
        .descendants()
        .find(|e| e.kind() == K::Element && named(e, "status-slot"));
    let Some(slot) = slot else {
        report("C: keep unread status and the working spinner in one title slot");
        return;
    };
    let dot = children(&slot).find(|e| kind(e) == "UnreadDot");
    let spinner = children(&slot).find(|e| kind(e) == "ProcessSpinner");
    if visible_when(&slot).as_deref() != Some("root.chat.unread||root.chat.busy")
        || !matches(&slot, &[("width", "Grid.u8"), ("height", "self.width")])
        || !elements(&slot)
            .next()
            .is_some_and(|line| named(&line, "title-line"))
        || children(&slot).count() != 2
        || dot.as_ref().and_then(visible_when).as_deref()
            != Some("root.chat.unread&&!root.chat.busy")
        || spinner.as_ref().and_then(visible_when).as_deref() != Some("root.chat.busy")
    {
        report("C: keep unread status in the working indicator slot only when idle");
    }
    if !spinner.is_some_and(|e| {
        matches(
            &e,
            &[
                ("tone", "Palette.accent"),
                ("size", "parent.width"),
                ("running", "root.on-screen&&!root.quiet"),
                ("accessible-id", r#""sidebar-busy:"+root.chat.session"#),
                ("accessible-role", "image"),
                ("accessible-label", r#"@tr("Working")"#),
            ],
        )
    }) {
        report("E: show the working spinner in the primary accent and respect reduced motion");
    }
}

fn scope(track: &Node) -> bool {
    let Some(frame) = elements(track).next() else {
        return false;
    };
    if !named(&frame, "scope-frame") || kind(track) != "HorizontalLayout" {
        return false;
    }
    let Some(pad) = binding(track, "padding") else {
        return false;
    };
    super::length(&pad).is_some_and(|p| p >= 2.)
        && ["client-tab", "host-tab"].iter().all(|name| {
            children(track).find(|tab| named(tab, name)).is_some_and(|tab| {
                matches(&tab, &[
                    ("height", &format!("scope-frame.height-2*{pad}")),
                    ("border-radius", &format!("Look.inner-radius(scope-frame.border-radius,scope-frame.height,{pad})"))
                ])
            })
        })
}

fn work_band(band: &Node) -> bool {
    matches(
        band,
        &[
            ("clip", "true"),
            ("inset", "root.half-gap"),
            (
                "radius",
                "self.is-top||self.is-bottom?Math.max(Grid.u4,Design.control)*ChatText.scale+self.inset:0px",
            ),
            ("seam", "Math.max(self.radius,Grid.pixel)"),
        ],
    ) && children(band).count() == 1
        && children(band).any(|surface| {
            matches(
                &surface,
                &[
                    ("border-radius", "band.radius"),
                    ("border-width", "Design.borderless?0px:Grid.pixel"),
                    ("y", "band.is-top?0px:-band.seam"),
                    (
                        "height",
                        "parent.height-self.y+(band.is-bottom?0px:band.seam)",
                    ),
                ],
            )
        })
}

fn reply_pill(pill: &Node) -> bool {
    let Some(line) = children(pill).find(|n| named(n, "float-row")) else {
        return false;
    };
    let controls: Vec<_> = children(&line).collect();
    kind(pill) == "Panel"
        && matches(
            pill,
            &[
                ("width", "float-row.preferred-width"),
                ("height", "root.action-height"),
                ("clip", "true"),
                ("opaque", "true"),
            ],
        )
        && kind(&line) == "HorizontalLayout"
        && matches(
            &line,
            &[("padding", "root.action-inset"), ("spacing", "Space.pin")],
        )
        && controls.iter().any(|button| {
            visible_when(button).as_deref() == Some("root.work-action")
                && binding(button, "accessible-id").as_deref() == Some(r#""work:"+root.message.id"#)
                && children(button)
                    .filter(|icon| {
                        kind(icon) == "Image"
                            && binding(icon, "source").as_deref()
                                == Some(r#"@image-url("../icons/work.svg")"#)
                    })
                    .count()
                    == 1
        })
        && ["msg-copy:", "msg-panel:", "msg-save-artifact:", "work:"]
            .iter()
            .all(|id| {
                controls
                    .iter()
                    .filter(|control| {
                        binding(control, "accessible-id").as_deref()
                            == Some(&format!("\"{id}\"+root.message.id"))
                            && binding(control, "x").is_none()
                            && binding(control, "accessible-role").as_deref() == Some("button")
                    })
                    .count()
                    == 1
            })
}

pub(super) fn check(node: &Node, component: &str, ty: &str, report: &mut impl FnMut(&str)) {
    let get = |key| binding(node, key);
    match component {
        "LiveItem" if node.parent().is_some_and(|p| p.kind() == K::Component) => {
            if get("border-width").as_deref()
                != Some("root.selected||(root.calm-accordion&&!Design.borderless)?Grid.pixel:0px")
            {
                report("a borderless work row needs an outline only for keyboard selection");
            }
        }
        "LiveItem"
            if ty == "HorizontalLayout"
                && children(node)
                    .any(|child| binding(&child, "text").as_deref() == Some("root.live.title")) =>
        {
            if get("height").as_deref() != Some("Grid.u10*ChatText.scale") {
                report("keep the live title one line high and lay out any subtitle separately");
            }
        }
        "UnreadDot" if node.parent().is_some_and(|p| p.kind() == K::Component) => {
            if !matches(
                node,
                &[
                    ("background", "Palette.accent"),
                    ("border-radius", "self.width/2"),
                ],
            ) {
                report("C: reserve a solid round accent dot for unread");
            }
        }
        "Row" => {
            if get("portrait-inset").is_some() {
                signals(node, report);
            }
            if get("text").is_some_and(|t| {
                ["lineage", "root.forks", "chat.fork-"]
                    .iter()
                    .any(|field| t.contains(field))
            }) || get("source").is_some_and(|s| s.contains("branch.svg"))
                || get("accessible-id").is_some_and(|s| s.contains("row-lineage:"))
                || visible_when(node).as_deref() == Some("root.has-branches")
            {
                report("C: keep fork lineage in the row description, out of the preview");
            }
            if matches!(ty, "UnreadDot" | "ProcessSpinner")
                && elements(node)
                    .next()
                    .is_none_or(|slot| !named(&slot, "status-slot"))
            {
                report("C: keep unread status and work in one slot");
            }
        }
        "ComposerModelMenuBody"
            if ty == "PickerOption"
                && ancestors(node)
                    .take_while(|p| p.kind() != K::Element)
                    .any(|n| {
                        n.kind() == K::RepeatedElement
                            && expression(&n).contains("inMentionBridge.effort-labels:")
                    }) =>
        {
            report("effort choices cannot shrink into a single horizontal row");
        }
        "ComposerModelMenuBody"
            if named(node, "effort-grid")
                || get("labels").as_deref() == Some("MentionBridge.effort-labels") =>
        {
            if ty != "PickerGrid"
                || !matches(
                    node,
                    &[
                        ("budget", "root.option-budget"),
                        ("labels", "MentionBridge.effort-labels"),
                    ],
                )
            {
                report("effort choices need the measured wrapping picker");
            }
        }
        "Settings"
            if ty == "AboutSlint"
                && (get("max-height").is_some()
                    || ["height", "preferred-height"]
                        .iter()
                        .any(|key| get(key).is_some_and(|h| super::length(&h).is_some()))
                    || elements(node)
                        .nth(1)
                        .and_then(|panel| binding(&panel, "height"))
                        .is_some_and(|h| super::length(&h).is_some())) =>
        {
            report("let the attribution panel fit its logo, version and link");
        }
        "Settings" if named(node, "scope-track") && !scope(node) => {
            report("scope tabs must subtract the track inset from the painted outer radius");
        }
        "TranscriptRow" => {
            if get("accessible-id").is_some_and(|id| id.contains("\"work-box:")) && !work_band(node)
            {
                report("opened work needs rounded outer arcs with continuous sides between bands");
            }
            if named(node, "floating-actions") && !reply_pill(node) {
                report("reply actions must share the clipped, padded floating pill");
            }
            // The user prompt has its own gutter. A second assistant
            // wrench outside the action surface must never be painted.
            if get("source").is_some_and(|s| s.contains("/work.svg"))
                && !elements(node).any(|p| {
                    named(&p, "floating-actions")
                        || visible_when(&p).as_deref()
                            == Some(r#"root.message.author=="user"&&root.message.work-key!="""#)
                })
            {
                report("reply actions cannot paint a wrench outside the floating pill");
            }
        }
        _ => (),
    }
}
