//! Checks for painted edges, independent of palette and scale. The
//! Slint compiler cannot infer that a focus ring is a second outline
//! of the same surface, or that an underline needs to follow an arc.
use super::{K, Node, binding, elements, kind, length, matches, named, visible_when};

fn inset(expr: &str) -> bool {
    length(expr).is_some_and(|n| n >= 6.) || expr.starts_with("Look.inner-radius(")
}

// A narrow log prompt shares its line with the log rail and Copy.
// Do not apply the same fixed ceiling to the inside of a rounded bubble.
// The headless walk also measures the final insets on both authors.
fn cramped_bubble(pad: &str) -> bool {
    let too_small = |token: &str| length(token).is_some_and(|px| px < 8.);
    too_small(pad)
        || pad.split("root.list-width<").skip(1).any(|narrow| {
            narrow.split_once('?').is_some_and(|(guard, branches)| {
                !guard.ends_with("&&!Design.bubbles")
                    && branches
                        .split_once(':')
                        .is_some_and(|(cap, _)| too_small(cap))
            })
        })
}

pub(super) fn check(node: &Node, component: &str, ty: &str, report: &mut impl FnMut(&str)) {
    let get = |name| binding(node, name);
    let header = get("height").as_deref() == Some("Look.header-height")
        || ty == "PaneHeader"
        || (component == "PaneHeader" && elements(node).next().is_none());
    if header
        && (get("border-radius").is_some_and(|r| length(&r) != Some(0.))
            || get("glass-margin").is_some()
            || get("width")
                .is_some_and(|w| !matches!(w.as_str(), "parent.width" | "100%" | "root.width"))
            || get("x").is_some_and(|x| length(&x) != Some(0.)))
    {
        report("keep the full-width header square, without a floating glass margin");
    }
    axis(node, component, ty, report);
    if ty == "PaneHeader"
        && (!matches(
            node,
            &[
                ("x", "0px"),
                ("y", "0px"),
                ("width", "parent.width"),
                ("border-radius", "0px"),
            ],
        ) || get("border-width").is_some())
    {
        report("keep the square header flush with the full conversation column");
    }
    if component == "PaneHeader" && elements(node).next().is_none() {
        // Three 24px slots in 88px leave 16px for both insets and gaps.
        if !matches(
            node,
            &[
                ("tight", "self.width<Grid.u48"),
                ("key-gap", "self.tight?Space.pin:Space.tight"),
                ("edge-pad", "self.narrow?Space.tight:Space.normal"),
                ("profile-start", "self.narrow?Space.normal:Space.medium"),
            ],
        ) {
            report("shrink the gaps before the three header targets in a minimum split");
        }
        let mut dividers = 0;
        // Conditional layers wrap their element in additional syntax nodes.
        for part in node.descendants().filter(|part| {
            part.kind() == K::Element
                && kind(part) == "Rectangle"
                && elements(part).next().is_some_and(|p| p.node == node.node)
        }) {
            if named(&part, "header-policy") {
                continue;
            }
            if binding(&part, "border-width").is_some()
                || binding(&part, "drop-shadow-blur").is_some()
                || binding(&part, "backdrop-blur").is_some()
            {
                report("keep the header free of nested frames");
            }
            if binding(&part, "width").as_deref() == Some("parent.width") {
                dividers += 1;
                if visible_when(&part).is_some()
                    || !matches(
                        &part,
                        &[
                            ("x", "0px"),
                            ("y", "parent.height-Grid.pixel"),
                            ("height", "Grid.pixel"),
                        ],
                    )
                {
                    report("pin the header divider to the bottom");
                }
            }
        }
        if dividers != 1 {
            report("draw one full-width header divider");
        }
    }
    if component == "Sidebar"
        && get("accessible-id").as_deref() == Some(r#""front-desk-focus""#)
        && get("primary").as_deref() != Some("false")
    {
        report("keep the notification preference distinct from the active Watch filter");
    }
    if matches!(component, "SkillsInspector" | "ModulesPanel")
        && matches!(ty, "VerticalLayout" | "JanitorEditor")
        && elements(node).next().is_some_and(|p| {
            kind(&p) == "ScrollView"
                && binding(&p, "content-width").as_deref() == Some("self.visible-width")
        })
        && !get("padding-right")
            .and_then(|v| length(&v))
            .is_some_and(|v| v >= 16.)
    {
        report("reserve a scrollbar gutter outside cards and form controls");
    }
    // The title must not be the only flexible cell next to two
    // intrinsic labels. All four strings participate in the budget.
    if component == "ModuleRow"
        && get("can-open").is_some()
        && (get("stacked").as_deref() != Some("root.inline-width>root.width")
            || !get("inline-width").is_some_and(|expr| {
                ["title", "status", "policy-size", "cost-size"]
                    .iter()
                    .all(|role| expr.contains(&format!("{role}.preferred-width")))
            }))
    {
        report("measure the module title, status, policy and cost before keeping a single row");
    }
    if component == "ModuleRow"
        && ty == "Badge"
        && !super::ancestors(node).any(|n| {
            n.kind() == super::K::ConditionalElement
                && super::expression(&n).starts_with("if!root.stacked")
        })
    {
        report("move the module badges below the title before it collapses");
    }
    // Invisible Slint children can still reserve entire layout cells.
    // Keep the inactive form out of both the row and the scroll extent.
    if component == "JanitorEditor" {
        let inside = |condition: &str| {
            elements(node).any(|parent| super::visible_when(&parent).as_deref() == Some(condition))
        };
        let correct_branch = match ty {
            "Field" => match get("input-id").as_deref() {
                Some(r#""module-editor-interval""#) => {
                    inside("!root.editor.uses-model")
                        || (inside("root.editor.uses-model")
                            && inside("root.editor.show-model-interval"))
                }
                Some(r#""module-editor-idle""#) => inside("!root.editor.uses-model"),
                Some(r#""module-editor-debounce""# | r#""module-editor-model""#) => {
                    inside("root.editor.uses-model")
                }
                _ => true,
            },
            "Editor" => inside("root.editor.uses-model"),
            "SelectBox" if get("model").as_deref() == Some("root.editor.tiers") => {
                inside("root.editor.uses-model") && inside("root.editor.managed")
            }
            _ => true,
        };
        if !correct_branch {
            report(
                "remove inactive janitor fields from the layout to prevent empty rows or columns",
            );
        }
    }
    if component == "JanitorEditor"
        && matches!(ty, "Field" | "SelectBox")
        && elements(node).next().is_some_and(|p| {
            kind(&p) == "VerticalLayout"
                && !binding(&p, "spacing")
                    .and_then(|v| length(&v))
                    .is_some_and(|v| v >= 4.)
        })
    {
        report("leave an inset between the field label and its outline");
    }
    if component == "ModuleRow"
        && ty == "Badge"
        && (get("border-radius").as_deref()
            != Some("Look.inner-radius(root.border-radius,root.height,Space.medium)")
            || !elements(node).next().is_some_and(|p| {
                binding(&p, "padding-right").as_deref() == Some("Space.medium")
                    && binding(&p, "cross-axis-alignment").as_deref() == Some("center")
            }))
    {
        report("derive the module badge corner from its row and the actual inset");
    }
    if component == "TranscriptRow"
        && get("narrow-prompt").is_some()
        && (!get("prompt-width")
            .is_some_and(|s| s.contains("root.envelope-root.action-size-3*ChatText.body"))
            || !get("action-slot").is_some_and(|s| s.contains("root.action-size+Space.pin"))
            || get("prompt-fit").as_deref()
                != Some(
                    "!root.terminal-prompt?1:Math.clamp((root.envelope-Grid.u75*ChatText.scale)/(Grid.u16*ChatText.scale),0,1)",
                )
            || ["prompt-width", "side-pad", "icon-room"]
                .into_iter()
                .any(|key| !get(key).is_some_and(|s| s.contains("*root.prompt-fit"))))
    {
        report("let prompt and copy gutters yield before wrapping short words");
    }
    if component == "TranscriptRow"
        && let Some(envelope) = get("envelope")
        && envelope.contains("Look.bubble-share")
        && !envelope
            .contains("Math.max(root.lane*Look.bubble-share,3*ChatText.body+2*Space.normal)")
    {
        report("reserve a short word and both insets before applying the bubble width preference");
    }
    // A narrow reply, its separate clock and the user Copy action all
    // share the same usable width, even when the thumb is idle.
    // Both sizes of the search mark must fit before the whole track.
    if component == "TranscriptRow"
        && get("narrow-prompt").is_some()
        && (!get("tight-track").is_some_and(|s| {
            s.starts_with("root.track-space>root.gutter||")
                && s.contains("root.gutter<root.track-space+Space.tight")
        }) || get("available").as_deref()
            != Some("Math.max(Grid.pixel,root.list-width-root.left-edge-root.right-edge)")
            || get("right-edge").as_deref()
                != Some("Math.max(root.gutter,root.track-space+root.band-edge)")
            || get("band-edge").as_deref()
                != Some(
                    "root.guard-track?Space.pin+(root.banded?root.half-gap:0px):root.mark-room",
                )
            || get("mark-room").as_deref()
                != Some(
                    "root.track-space>0px?Math.clamp(root.lane-(Grid.u75-Space.room),Space.tight,Space.room):0px",
                ))
    {
        report("keep the search mark, message and Copy target clear of the scrollbar track");
    }
    if component == "TranscriptRow"
        && get("tight-copy").is_some()
        && (get("byline-copy").as_deref() != Some("root.tight-copy&&root.byline")
            || !get("byline-line")
                .is_some_and(|s| s.starts_with("Math.max(root.byline-copy?root.action-size:"))
            || !get("inside-copy").is_some_and(|s| s.contains("!root.align-end||root.byline-copy")))
    {
        report("reserve the byline height and width for Copy in a narrow Pair bubble");
    }
    // A short prompt can fit long before its AM/PM clock does. The
    // clock needs either a separate line below the bubble or the space
    // vacated by an inline Copy button, depending on the stream.
    if component == "TranscriptRow" && get("footer-clock").is_some() {
        let yields = |name| {
            get(name).is_some_and(|expr| expr.contains("root.content-width<root.clock-width"))
        };
        if !get("clock-below").is_some_and(|s| {
            s.contains("root.align-end&&root.content-width<root.clock-width")
                && s.contains(
                    "root.tight-track&&root.reply-body&&root.content-width<root.clock-width",
                )
                && s.contains("root.tight-copy")
        }) || !yields("shared-footer")
            || get("tiny-turn").as_deref() != Some("root.outgoing&&root.lane<Grid.u48")
        {
            report("reserve the full clock below Copy in every compact stream");
        }
    }
    if component == "TranscriptRow" && ty == "MessageTime" {
        if super::ancestors(node).any(|n| {
            n.kind() == super::K::ConditionalElement
                && super::expression(&n).starts_with("ifroot.footer-clock&&root.shared-footer:")
        }) && (get("y").as_deref() != Some("parent.clearance")
            || !get("width").is_some_and(|width| {
                width.contains("parent.y+self.y>=root.copy-top+root.action-size")
                    && width.contains("root.icon-room")
            })
            || !elements(node).next().is_some_and(|p| {
                binding(&p, "height").as_deref()
                    == Some("self.clearance+compact-time.preferred-height")
                    && binding(&p, "clearance")
                        .is_some_and(|s| s.contains("root.copy-top+root.action-size+Space.pin"))
            }))
        {
            report("reuse Copy clearance only below the entire button");
        }
        if super::ancestors(node).any(|n| {
            n.kind() == super::K::ConditionalElement
                && super::expression(&n).starts_with("ifroot.clock-below:")
        }) && get("min-width").as_deref() != Some("Math.min(root.available,root.clock-width)")
        {
            report("size the separate clock against the full lane");
        }
    }
    if component == "TranscriptRow" && get("side-pad").is_some_and(|expr| cramped_bubble(&expr)) {
        report("keep at least 8px of bubble inset available in a narrow split");
    }
    // Reserve space for the content that is actually on screen. Error
    // messages and additional controls can change that space mid-dialog.
    if matches!(
        component,
        "RenameAgentDialog" | "AssignAgentDialog" | "SkillsInspector"
    ) && elements(node).next().is_none()
        && !get("card-height").is_some_and(|height| height.contains(".preferred-height"))
    {
        report("size the dialog to its visible form or notice");
    }
    if component == "HelpOverlay"
        && get("accessible-id").as_deref() == Some(r#""help""#)
        && (!get("height")
            .is_some_and(|h| h.contains("Math.min(") && h.contains(".preferred-height"))
            || !node
                .descendants()
                .any(|child| child.kind() == super::K::Element && kind(&child) == "ScrollView"))
    {
        report("bound keyboard help and scroll content that cannot fit");
    }
    if component == "HelpOverlay"
        && get("accessible-id").as_deref() == Some(r#""help""#)
        && node
            .descendants()
            .any(|e| e.kind() == super::K::Element && kind(&e) == "ScrollView")
        && !node.descendants().any(|e| {
            if e.kind() != super::K::Element || kind(&e) != "FocusScope" {
                return false;
            }
            let code = super::expression(&e);
            [
                ".focus()",
                "key-pressed(",
                "Key.Home",
                "Key.End",
                "Key.PageUp",
                "Key.PageDown",
            ]
            .iter()
            .all(|part| code.contains(part))
        })
    {
        report("make scrolling help reachable from the keyboard");
    }
    if matches!(component, "HelpOverlay" | "ShortcutGroup")
        && matches!(ty, "Text" | "Chord")
        && get("text").as_deref() == Some("item.keys")
        && get("visible").as_deref() != Some("false")
        && !get("width").is_some_and(|width| width.contains("key-width"))
    {
        report("align shortcut descriptions using a shared key-width");
    }
    if component == "SkillsInspector"
        && ty == "Text"
        && get("text").as_deref() == Some("item.name")
        && (get("wrap").as_deref() != Some("word-wrap")
            || get("overflow").as_deref() == Some("elide"))
    {
        report("wrap the skill name when origin or policy badges take its space");
    }
    if component == "SkillsInspector"
        && ty == "Chip"
        && elements(node)
            .next()
            .is_some_and(|p| kind(&p) == "HorizontalLayout")
    {
        report("place skill filters on the measured category grid");
    }
    let Some(parent) = elements(node).next() else {
        if component == "MessageBubble"
            && get("border-width").is_some_and(|expr| expr.contains("root.highlighted"))
            && (!get("border-width")
                .is_some_and(|expr| expr.contains("root.highlighted&&!root.edge-mark"))
                || !get("edge-mark").is_some_and(|expr| {
                    expr.starts_with("!root.card||Design.borderless||root.width<Grid.u75")
                }))
        {
            report("search outlines must clear flush message text");
        }
        if component == "MessageBubble" && get("edge-mark").is_some() {
            // The tightest split reserves four pixels. Elsewhere leave eight
            // between the inner edge of a two-pixel rail and the text lane.
            let clear = get("mark-outset").is_some_and(|value| {
                value
                    .strip_prefix("root.width<Grid.u75?")
                    .and_then(|arms| arms.split_once(':'))
                    .is_some_and(|(tight, wide)| {
                        length(tight) == Some(4.)
                            && length(wide).is_some_and(|px| (10. ..=16.).contains(&px))
                    })
            });
            if !clear
                || !node.descendants().any(|halo| {
                    halo.kind() == super::K::Element
                        && super::visible_when(&halo).as_deref() == Some("root.highlighted&&root.edge-mark")
                        && super::matches(&halo, &[
                            ("x", "-self.lead"),
                            ("lead", "Design.log?Math.min(root.mark-outset,Space.small*ChatText.scale):root.mark-outset"),
                            ("width", "parent.width+self.lead+root.mark-outset"),
                        ])
                        && halo.children().filter_map(|n| n.child_node(super::K::Element)).any(|rail| {
                            super::matches(&rail, &[
                                ("x", "root.outgoing||Design.log?parent.width-self.width:0px"),
                                ("width", "root.width<Grid.u75?Grid.pixel:Space.pin"),
                            ])
                        })
                })
            {
                report("move the search tint and rail out into the reading gutter");
            }
        }
        if component == "ArtifactCard"
            && super::expression(node).contains("ifroot.artifact.badge!=\"\":Rectangle")
            && super::expression(node).contains("root.artifact.release-state")
        {
            report("avoid a second failure badge for a release with its own status");
        }
        if component == "ArtifactCard"
            && get("border-width").is_some_and(|v| v.contains("root.selected"))
            && get("vertical-stretch").as_deref() != Some("0")
            && get("height").is_none()
        {
            report("a feed card must size to its content");
        }
        if component == "TextButton"
            && get("min-width").is_some()
            && get("horizontal-stretch").as_deref() != Some("0")
        {
            report("keep secondary actions at their preferred width beside flexible fields");
        }
        return;
    };
    let outer = |name| binding(&parent, name);
    // The first or last highlight can share the frame's rounded edge.
    // Treat the frame, padding and highlight as one contract.
    if matches!(component, "WorkspacePopover" | "ComposerPlusMenuBody")
        && ty == "Rectangle"
        && get("accessible-role").as_deref() == Some("button")
        && kind(&parent) == "VerticalLayout"
    {
        let edge = elements(node)
            .skip(1)
            .find_map(|element| binding(&element, "border-radius"));
        if edge.as_deref() != Some("Look.r-menu")
            || outer("padding").as_deref() != Some("Space.small")
            || get("border-radius").as_deref() != Some("Look.r-option")
        {
            report("menu options need inset corners matching the frame and its padding");
        }
    }
    if component == "QueueStrip"
        && ty == "ChipAction"
        && get("border-radius").as_deref()
            != Some("Look.inner-radius(parent.border-radius,parent.height,Space.tight)")
    {
        report("a nested queue action needs inset corners inside the capsule");
    }
    if ty == "FocusRing" {
        if let Some(edge) = outer("border-radius")
            && !get("border-radius").is_some_and(|r| r == edge || r == "parent.border-radius")
        {
            report("a focus outline must follow the same corners as its frame");
        }
        if component == "Sidebar" && get("border-radius").as_deref() != Some("search.border-radius")
        {
            report("the search focus outline must follow the search field");
        }
    }
    if ty == "Rectangle"
        && outer("accessible-role").is_some_and(|role| role.ends_with(".tab"))
        && outer("border-radius").is_some()
        && outer("clip").as_deref() != Some("true")
        && get("y").is_some_and(|y| y.starts_with("parent.height-"))
        && !get("x").is_some_and(|x| x.contains("border-radius"))
    {
        report("keep a tab underline inside the rounded selection");
    }
    if component == "Settings"
        && ty == "Rectangle"
        && get("background").is_some_and(|s| s.contains("prev-touch.") || s.contains("next-touch."))
        && (get("border-radius").as_deref()
            != Some("Look.inner-radius(stepper.border-radius,stepper.height,Space.pin)")
            || get("height").as_deref() != Some("stepper.height-2*Space.pin")
            || outer("padding-left").as_deref() != Some("Space.pin")
            || outer("padding-right").as_deref() != Some("Space.pin")
            || outer("cross-axis-alignment").as_deref() != Some("center"))
    {
        report("stepper hover backgrounds need the same inset corners as their track");
    }
    // A scrollable refusal may be nested inside the footer. Measure the
    // containing modal, not the immediate viewport around the text.
    if component == "ConnectionPage"
        && ty == "ScrollView"
        && !elements(node)
            .last()
            .and_then(|dialog| binding(&dialog, "card-height"))
            .is_some_and(|s| s.contains("fields.preferred-height"))
    {
        report("size the connection dialog from the visible fields");
    }
    if component == "BudgetEditor"
        && ty == "ConsoleText"
        && get("text").as_deref() == Some("OrgConsole.targets[OrgConsole.target-index]")
        && !super::ancestors(node).any(|n| {
            n.kind() == super::K::ConditionalElement
                && super::expression(&n)
                    .split(':')
                    .next()
                    .is_some_and(|s| s.contains(".value-clipped"))
        })
    {
        report("avoid a second copy of an already visible budget target");
    }
    if ty == "Image"
        && kind(&parent) == "HorizontalLayout"
        && matches!(
            component,
            "ListSwitch"
                | "LinkButton"
                | "OrchestratorDialog"
                | "KeymapEditor"
                | "InstantCanvas"
                | "ComposerPlusMenuBody"
                | "Settings"
                | "ArtifactPanelCanvasHeader"
                | "ArtifactCard"
        )
        && outer("cross-axis-alignment").as_deref() != Some("center")
        && get("cross-axis-self-alignment").as_deref() != Some("center")
        && get("y").is_none()
        && get("height").is_some()
    {
        report("align the icon to the vertical center of the action row");
    }
    if component == "ProcessPopover"
        && ty == "ProcessGlyph"
        && kind(&parent) == "HorizontalLayout"
        && (outer("cross-axis-alignment").as_deref() != Some("center")
            || get("y").is_some()
            || get("cross-axis-self-alignment").is_some_and(|v| v != "center"))
    {
        report("center process icons and stop buttons in their rows");
    }
    if component == "Block"
        && ty == "TextInput"
        && get("accessible-id").as_deref() == Some("\"code-input\"")
        && (outer("clip").as_deref() != Some("true")
            || !outer("x").is_some_and(|x| inset(&x))
            || outer("width").as_deref() != Some("Math.max(0px,parent.width-2*self.x)"))
    {
        report("clip scrolling code inside both frame gutters");
    }
    if component == "AttachmentChip"
        && ty == "Rectangle"
        && get("accessible-role").as_deref() == Some("button")
        && outer("clip").as_deref() == Some("true")
        && get("x").is_some_and(|x| x.starts_with("parent.width-"))
        && !get("y").is_some_and(|y| inset(&y))
    {
        report("keep the close button clear of the thumbnail clip");
    }
    if component == "FooterIconButton"
        && ty == "Text"
        && get("visible").as_deref() != Some("false")
        && get("text").is_some_and(|t| t.contains("root.badge") || t == "digits.text")
        && outer("width").is_none_or(|w| !w.contains("preferred-width"))
    {
        report("size the footer badge from the displayed count");
    }
    if component == "Sidebar"
        && get("line-height")
            .is_some_and(|h| h.contains("root.width<") && !h.contains("preferred-height"))
    {
        report("measure wrapped sidebar summaries rather than guessing a line count");
    }
    if component == "StoryViewer"
        && get("accessible-label").is_some_and(|label| {
            label.contains("\"Playvideo\"") || label.contains("\"Play video\"")
        })
        && get("y").as_deref() == Some("(parent.height-self.height)/2")
        && !super::ancestors(node).any(|p| {
            p.kind() == super::K::ConditionalElement
                && super::expression(&p)
                    .split(':')
                    .next()
                    .is_some_and(|condition| condition.contains("media-loaded"))
        })
    {
        report("reserve a separate play target for a posterless video title");
    }
}

// Restrict explicit cross-axis positions to the centering identity. This
// rejects indirect shifts through a local property as well as literal counts.
// In a layout cell Slint itself owns an omitted position.
fn axis(node: &Node, component: &str, ty: &str, report: &mut impl FnMut(&str)) {
    let vertical = component.ends_with("Rail")
        || component.ends_with("RailButton")
        || component.ends_with("RailIcon")
        || component.starts_with("Rail")
        || ty.ends_with("RailIcon")
        || ty == "RailButton";
    let horizontal = component.ends_with("Bar")
        || component.contains("BarButton")
        || component.ends_with("BarIcon")
        || ty.ends_with("BarIcon")
        || component == "FooterIconButton";
    let icon = ty == "Image"
        || ty.ends_with("Icon")
        || ty.ends_with("RailButton")
        || (elements(node).next().is_none() && component.ends_with("Icon"));
    if !icon || !(vertical || horizontal) {
        return;
    }
    let (axis, dimension, center) = if horizontal {
        ("y", "height", "(parent.height-self.height)/2")
    } else {
        ("x", "width", "(parent.width-self.width)/2")
    };
    let position = binding(node, axis);
    if position.as_deref().is_some_and(|v| v != center)
        || (position.is_none() && component == "RailButton" && ty == "RailIcon")
        || binding(node, dimension).is_some_and(|v| {
            v.split(|c: char| !c.is_alphanumeric())
                .any(|word| matches!(word, "badge" | "count" | "alert"))
        })
    {
        report(&format!(
            "badge-independent icon axis requires {axis}: {center}"
        ));
    }
}
