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
                "!Design.log&&(self.is-top||self.is-bottom)?Math.max(Grid.u4,Design.control)*ChatText.scale+self.inset:0px",
            ),
            ("seam", "Math.max(self.radius,Grid.pixel)"),
        ],
    ) && children(band).count() == 1
        && children(band).any(|surface| {
            matches(
                &surface,
                &[
                    ("border-radius", "band.radius"),
                    ("border-width", "Design.borderless||Design.log?0px:Grid.pixel"),
                    (
                        "background",
                        "Design.log?transparent:Palette.raised.transparentize(Design.borderless?1-Design.surface-opacity:0.65)",
                    ),
                    ("y", "band.is-top?0px:-band.seam"),
                    (
                        "height",
                        "parent.height-self.y+(band.is-bottom?0px:band.seam)",
                    ),
                ],
            )
        })
}

// Only a single, literal action kind can select a branch. The expression
// comes from Slint's parser without whitespace or comments.
fn action_kind(test: &str) -> Option<&str> {
    let (left, right) = test.trim_matches(['(', ')']).split_once("==")?;
    let literal = match (left, right) {
        ("root.kind", other) | (other, "root.kind") => other,
        _ => return None,
    };
    let name = literal.strip_prefix('"')?.strip_suffix('"')?;
    (!name.contains('"')).then_some(name)
}

// The shared image chooses its normal glyph by action. Confirmations can
// temporarily replace Copy and Save, but must never replace Work.
fn confirmation_excludes_work(action: &Node) -> bool {
    let valid = |test: &str, state: &str| {
        matches!(
            (action_kind(test), state.trim_matches(['(', ')'])),
            (Some("msg-copy"), "root.copied") | (Some("msg-save-artifact"), "root.saved")
        )
    };
    binding(action, "confirmed").is_some_and(|guard| {
        guard.split("||").all(|clause| {
            clause
                .split_once("&&")
                .is_some_and(|(a, b)| valid(a, b) || valid(b, a))
        })
    })
}

// Follow the normal state through the shared image's conditional source.
// Other actions can use their own icons or helpers, in any order.
fn selects_work(image: &Node, role: &str) -> Option<bool> {
    let source = image.children().find(|n| {
        n.kind() == K::Binding && n.child_text(K::Identifier).as_deref() == Some("source")
    })?;
    let mut value = source
        .child_node(K::BindingExpression)?
        .child_node(K::Expression)?;
    while let Some(choice) = value.child_node(K::ConditionalExpression) {
        let mut parts = choice.children().filter(|n| n.kind() == K::Expression);
        let test = expression(&parts.next()?);
        let yes = test.trim_matches(['(', ')']) != "root.confirmed" && action_kind(&test)? == role;
        value = parts.nth(usize::from(!yes))?;
    }
    Some(value.child_node(K::AtImageUrl).is_some_and(|url| {
        url.child_text(K::StringLiteral).is_some_and(|s| {
            std::path::Path::new(s.trim_matches('"')) == std::path::Path::new("../icons/work.svg")
        })
    }))
}

fn owns_work_glyph(action: &Node) -> bool {
    // Count the asset in the whole component, including nested images
    // and alternate spellings such as icons/./work.svg.
    let mut uses = action.descendants().filter(|n| {
        n.kind() == K::AtImageUrl
            && n.child_text(K::StringLiteral)
                .is_some_and(|s| std::path::Path::new(s.trim_matches('"')).ends_with("work.svg"))
    });
    let Some(wrench) = uses.next() else {
        return false;
    };
    let Some(image) = elements(&wrench).next() else {
        return false;
    };
    // A plain SubElement sits directly under the button. A repeater,
    // conditional or nested wrapper could paint zero or several copies.
    uses.next().is_none()
        && kind(&image) == "Image"
        && image
            .parent()
            .filter(|p| p.kind() == K::SubElement)
            .and_then(|p| p.parent())
            .is_some_and(|p| p.node == action.node)
        && confirmation_excludes_work(action)
        && ["work", "msg-copy", "msg-panel", "msg-save-artifact"]
            .iter()
            .all(|role| selects_work(&image, role) == Some(*role == "work"))
}

fn reply_pill(pill: &Node) -> bool {
    let Some(column) = children(pill).find(|n| kind(n) == "VerticalLayout") else {
        return false;
    };
    let Some(grid) = children(pill).find(|n| named(n, "inside-grid")) else {
        return false;
    };
    kind(pill) == "Panel"
        && matches(pill, &[("clip", "true"), ("opaque", "true"), ("x", "root.gap")])
        && visible_when(&column).as_deref() == Some("root.outside")
        && matches(&column, &[("padding", "root.inset"), ("spacing", "root.spacing")])
        && children(&column).any(|button| {
            kind(&button) == "ReplyAction"
                && binding(&button, "kind").as_deref() == Some("root.action(index)")
                && binding(&button, "x").is_none()
                && binding(&button, "y").is_none()
        })
        && visible_when(&grid).as_deref() == Some("!root.outside")
        && binding(&grid, "paired").as_deref() == Some("root.columns==2&&root.count==4")
        && children(&grid).any(|button| {
            kind(&button) == "ReplyAction" && matches(&button, &[
                ("kind", "root.action(index)"),
                ("slot", "!inside-grid.paired||index==0?index:index==3?1:index+1"),
                ("x", "root.inset+(root.columns==2&&root.count==3&&self.slot==2?inside-grid.step/2:Math.mod(self.slot,root.columns)*inside-grid.step)"),
                ("y", "root.inset+Math.floor(self.slot/root.columns)*inside-grid.step"),
            ])
        })
}

// The outline is a choice between one pixel and zero. Evaluate the parsed
// conditions for every flag, independent of how the choices are nested.
#[derive(Clone, Copy)]
struct LiveState {
    selected: bool,
    calm: bool,
    borderless: bool,
    log: bool,
}

impl LiveState {
    fn stroke(self, value: &Node) -> Option<bool> {
        if let Some(choice) = value.child_node(K::ConditionalExpression) {
            let mut parts = choice.children().filter(|n| n.kind() == K::Expression);
            let yes = self.stroke(&parts.next()?)?;
            return self.stroke(&parts.nth(usize::from(!yes))?);
        }
        if let Some(binary) = value.child_node(K::BinaryExpression) {
            let mut parts = binary.children().filter(|n| n.kind() == K::Expression);
            let a = self.stroke(&parts.next()?)?;
            let b = self.stroke(&parts.next()?)?;
            return if binary.child_token(K::AndAnd).is_some() {
                Some(a && b)
            } else if binary.child_token(K::OrOr).is_some() {
                Some(a || b)
            } else {
                None
            };
        }
        if let Some(unary) = value.child_node(K::UnaryOpExpression) {
            unary.child_token(K::Bang)?;
            return Some(!self.stroke(&unary.child_node(K::Expression)?)?);
        }
        if value.child_token(K::LParent).is_some() {
            return self.stroke(&value.child_node(K::Expression)?);
        }
        match expression(value).as_str() {
            "root.selected" => Some(self.selected),
            "root.calm-accordion" => Some(self.calm),
            "Design.borderless" => Some(self.borderless),
            "Design.log" => Some(self.log),
            "Grid.pixel" => Some(true),
            "0px" => Some(false),
            _ => None,
        }
    }
}

fn live_outline(root: &Node) -> bool {
    let width = root.children().find(|n| {
        n.kind() == K::Binding && n.child_text(K::Identifier).as_deref() == Some("border-width")
    });
    let Some(value) = width
        .and_then(|n| n.child_node(K::BindingExpression))
        .and_then(|n| n.child_node(K::Expression))
    else {
        return false;
    };
    for selected in [false, true] {
        for calm in [false, true] {
            for borderless in [false, true] {
                for log in [false, true] {
                    let state = LiveState {
                        selected,
                        calm,
                        borderless,
                        log,
                    };
                    if state.stroke(&value) != Some(selected || (calm && !borderless && !log)) {
                        return false;
                    }
                }
            }
        }
    }
    true
}

// Follow parsed names in title expressions, including aliases and the
// letter repeater. Check the outer row and each nested title layout.
// The shimmer row inherits its height through a clipping rectangle.
fn live_title(root: &Node) -> bool {
    use std::collections::HashSet;

    let uses = |node: &Node, names: &HashSet<String>| {
        node.descendants()
            .any(|n| n.kind() == K::QualifiedName && names.contains(&expression(&n)))
    };
    let mut names = HashSet::from(["root.live.title".to_owned(), "root.live.letters".to_owned()]);
    loop {
        let before = names.len();
        for property in root
            .children()
            .filter(|n| n.kind() == K::PropertyDeclaration)
        {
            if uses(&property, &names)
                && let Some(id) = property.child_node(K::DeclaredIdentifier)
            {
                let key = expression(&id);
                names.insert(format!("root.{key}"));
                names.insert(key);
            }
        }
        if names.len() == before {
            break;
        }
    }
    let mut rows = root
        .descendants()
        .filter(|n| n.kind() == K::Element && kind(n) == "HorizontalLayout" && uses(n, &names))
        .peekable();
    rows.peek().is_some()
        && rows.all(|row| {
            for owner in std::iter::once(row.clone()).chain(elements(&row)) {
                match binding(&owner, "height").as_deref() {
                    Some("parent.height") => continue,
                    Some("Grid.u10*ChatText.scale" | "ChatText.scale*Grid.u10") => return true,
                    _ => return false,
                }
            }
            false
        })
}

pub(super) fn check(node: &Node, component: &str, ty: &str, report: &mut impl FnMut(&str)) {
    let get = |key| binding(node, key);
    match component {
        "LiveItem" if node.parent().is_some_and(|p| p.kind() == K::Component) => {
            if !live_outline(node) {
                report(
                    "a borderless work row or log row needs an outline only for keyboard selection",
                );
            }
            if !matches(
                node,
                &[
                    (
                        "border-radius",
                        "Design.log?0px:root.calm-accordion?Math.max(Grid.u4,Design.control)*ChatText.scale:root.selected||self.boxed?Design.chip:0px",
                    ),
                    (
                        "surface-target",
                        "Design.log||(root.calm-accordion&&Design.sheet)?transparent:root.calm-accordion?(root.interrupted?Palette.warning.with-alpha(0.05):(root.running||root.live.expanded?Palette.accent.with-alpha(0.055):Palette.raised.with-alpha(0.55))):self.boxed?Palette.raised:transparent",
                    ),
                ],
            ) {
                report(
                    "a live row needs square, transparent chrome in logs and its themed surface elsewhere",
                );
            }
            if !live_title(node) {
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
        "ReplyActions" if named(node, "floating-actions") && !reply_pill(node) => {
            report("reply actions must share the clipped, padded floating pill");
        }
        "ReplyAction" if node.parent().is_some_and(|p| p.kind() == K::Component) => {
            if binding(node, "accessible-id").as_deref() != Some(r#"root.kind+":"+root.message.id"#)
                || !children(node).any(|child| kind(&child) == "TooltipArea")
            {
                report("reply actions must own their accessible identity and tooltip hit target");
            }
            if !owns_work_glyph(node) {
                report("reply actions must reserve one wrench for Work alone");
            }
        }
        "TranscriptRow" => {
            if get("accessible-id").is_some_and(|id| id.contains("\"work-box:")) && !work_band(node)
            {
                report(
                    "opened work needs transparent square bands in logs and continuous rounded chrome elsewhere",
                );
            }
            // The user prompt has its own gutter. A second assistant
            // wrench outside the action surface must never be painted.
            if get("source").is_some_and(|s| s.contains("/work.svg"))
                && !elements(node).any(|p| {
                    visible_when(&p).as_deref() == Some("root.user-work&&!root.measuring")
                })
            {
                report("reply actions cannot paint a wrench outside the floating pill");
            }
        }
        _ => (),
    }
}
