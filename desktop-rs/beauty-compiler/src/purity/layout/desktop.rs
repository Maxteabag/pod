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
    let parts: Vec<_> = row
        .descendants()
        .filter(|n| n.kind() == K::Element)
        .collect();
    if parts.iter().any(|n| {
        matches!(
            kind(n).as_str(),
            "CompactWork" | "ProcessIndicator" | "ProcessSpinner"
        )
    }) {
        report("C: keep spinners out of the chat row");
    }
    let name = parts.iter().find(|n| named(n, "name-frame"));
    let neutral_name = name.is_some_and(|name| {
        matches(
            name,
            &[
                ("min-width", "0px"),
                ("horizontal-stretch", "1"),
                ("clip", "true"),
            ],
        ) && name
            .descendants()
            .filter(|n| n.kind() == K::Element)
            .all(|n| {
                binding(&n, "color").is_none_or(|ink| {
                    ![
                        "Palette.accent",
                        "Palette.success",
                        "Palette.warning",
                        "Palette.danger",
                    ]
                    .iter()
                    .any(|hue| ink.contains(hue))
                })
            })
            && children(name).any(|n| {
                named(&n, "name")
                    && binding(&n, "color").as_deref()
                        == Some("root.shimmering?transparent:Palette.chrome-text")
            })
            && children(name).any(|n| {
                named(&n, "shimmer")
                    && binding(&n, "x").as_deref() == Some("0px")
                    && visible_when(&n).as_deref() == Some("root.shimmering")
                    && binding(&n, "low")
                        .is_some_and(|ink| ink.contains("Palette.shimmer-muted-low"))
                    && binding(&n, "phase").is_some_and(|phase| phase.contains("Motion.glow"))
            })
    });
    if !neutral_name
        || binding(row, "shimmering").as_deref()
            != Some("root.chat.busy&&root.on-screen&&ChatLook.window-shown&&!root.quiet")
    {
        report("E: shimmer the chat name with neutral ink and respect reduced motion");
    }
    let toggle = parts.iter().find(|n| named(n, "work-toggle"));
    if binding(row, "work-count").as_deref()
        != Some("root.chat.running-helpers+root.chat.running-processes")
        || !toggle.is_some_and(|n| {
            kind(n) == "Button"
                && visible_when(n).as_deref() == Some("root.chat.fold-count>0||root.work-count>0")
                && binding(n, "ink").is_some_and(|ink| {
                    ink.contains("Palette.muted") && !ink.contains("Palette.accent")
                })
        })
    {
        report("C: combine the active work counts in a muted chevron");
    }
    let slot = parts.iter().find(|n| named(n, "status-slot"));
    if !slot.is_some_and(|slot| {
        visible_when(slot).as_deref() == Some("root.chat.unread")
            && elements(slot)
                .next()
                .is_some_and(|line| named(&line, "title-line"))
            && children(slot).any(|n| {
                kind(&n) == "UnreadDot"
                    && visible_when(&n).as_deref() == Some("root.chat.unread-count==0")
            })
            && children(slot).any(|n| {
                kind(&n) == "Badge"
                    && visible_when(&n).as_deref() == Some("root.chat.unread-count>0")
                    && matches(
                        &n,
                        &[
                            ("tone", "Palette.accent"),
                            ("solid", "true"),
                            ("accessible-value", "unread-number.text"),
                        ],
                    )
            })
    }) {
        report("C: keep unread status visible during work, with a count badge or a legacy dot");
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
                ("width", "root.action-width"),
                ("height", "root.action-height"),
                ("clip", "true"),
                ("opaque", "true"),
            ],
        )
        && kind(&line) == "Rectangle"
        && matches(
            &line,
            &[
                ("width", "parent.width"),
                ("height", "parent.height"),
                ("paired", "root.action-columns==2&&root.reply-actions==4"),
            ],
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
        && [
            ("msg-copy:", "0"),
            ("msg-panel:", "float-row.paired?2:1"),
            ("msg-save-artifact:", "float-row.paired?3:2"),
            ("work:", "float-row.paired?1:root.reply-actions-1"),
        ]
        .iter()
        .all(|(id, slot)| {
            controls
                .iter()
                .filter(|control| {
                    binding(control, "accessible-id").as_deref()
                        == Some(&format!("\"{id}\"+root.message.id"))
                        && matches(
                            control,
                            &[
                                ("slot", slot),
                                ("x", "float-row.cell-x(self.slot)"),
                                ("y", "float-row.cell-y(self.slot)"),
                                ("width", "root.action-cell"),
                                ("height", "root.action-cell"),
                                ("accessible-role", "button"),
                            ],
                        )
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
            // Only the activity line switches between ongoing work and an
            // idle warning. The name keeps neutral ink during both states.
            if get("color").is_some_and(|ink| {
                if get("text").as_deref() == Some("root.chat.activity") {
                    ink != "root.chat.busy?Palette.muted:Palette.warning"
                } else {
                    ink.contains("root.chat.busy?")
                }
            }) {
                report("E: reserve the work and warning color switch for the activity line");
            }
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
            if ty == "UnreadDot"
                && elements(node)
                    .next()
                    .is_none_or(|slot| !named(&slot, "status-slot"))
            {
                report("C: keep unread status in the trailing slot");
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
