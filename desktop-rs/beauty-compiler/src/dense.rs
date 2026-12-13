//! Structural requirements at the points where control geometry is decided.
//! Inspect the parsed tree, so comments and unrelated siblings cannot supply
//! the missing binding. Measured boxes and ink are checked by the frame audit.
use i_slint_compiler::parser::{SyntaxKind as K, SyntaxNode};

fn element(node: &SyntaxNode) -> String {
    node.child_node(K::QualifiedName)
        .map(|name| name.text().to_string().trim().to_owned())
        .unwrap_or_default()
}

fn binding(node: &SyntaxNode, key: &str) -> String {
    node.children()
        .find(|n| n.kind() == K::Binding && n.child_text(K::Identifier).as_deref() == Some(key))
        .and_then(|n| n.child_node(K::BindingExpression))
        .map(|n| {
            n.text()
                .to_string()
                .trim()
                .trim_end_matches(';')
                .trim()
                .to_owned()
        })
        .unwrap_or_default()
}

fn parents(node: &SyntaxNode) -> impl Iterator<Item = SyntaxNode> {
    std::iter::successors(node.parent(), |p| p.parent()).filter(|n| n.kind() == K::Element)
}

fn expression(node: &SyntaxNode) -> String {
    node.child_node(K::Expression)
        .map(|e| e.text().to_string())
        .unwrap_or_default()
}

// The keyboard meter moves out of the folded composer. Its reference line
// is the profile name. Require both horizontal edges and the live mode guard.
fn beside_header_title(node: &SyntaxNode) -> bool {
    let visible = std::iter::successors(node.parent(), |p| p.parent())
        .find(|p| p.kind() == K::ConditionalElement)
        .is_some_and(|p| expression(&p).contains("Look.keyboard-focus && !Look.keyboard-hints"));
    visible
        && binding(node, "x") == "header-name.x + header-name.width + Space.normal"
        && binding(node, "width") == "Math.max(0px, header-artifacts.x - self.x - Space.normal)"
        && binding(node, "y") == "header-name.y"
        && binding(node, "height") == "header-name.height"
        && binding(node, "vertical-alignment") == "center"
}

// The two lists may grow independently as the connected Hosts change.
// An unconstrained second column can draw over the last primary action.
fn shared_rail_viewport(button: &SyntaxNode) -> bool {
    let Some(view) =
        parents(button).find(|node| matches!(element(node).as_str(), "Flickable" | "ScrollView"))
    else {
        return false;
    };
    !binding(&view, "height").is_empty()
        && !binding(&view, "content-height").is_empty()
        && !binding(button, "height").is_empty()
        && ["root.primary-items", "root.footer-items"]
            .iter()
            .all(|list| {
                view.descendants().any(|node| {
                    node.kind() == K::RepeatedElement && expression(&node).trim() == *list
                })
            })
}

pub(crate) fn inspect(root: &SyntaxNode, problems: &mut Vec<String>) {
    let source = root.text().to_string();
    for node in root.descendants() {
        let reject = |errors: &mut Vec<String>, message: &str| {
            let offset: usize = node.text_range().start().into();
            let prefix = &source[..offset];
            let line = prefix.bytes().filter(|&c| c == b'\n').count() + 1;
            let column = prefix.rsplit('\n').next().unwrap().chars().count() + 1;
            errors.push(format!("{line}:{column} · {message}"));
        };
        match node.kind() {
            K::Function
                if node
                    .child_node(K::DeclaredIdentifier)
                    .is_some_and(|id| id.text().to_string().trim() == "reveal-picker-item") =>
            {
                let body = node.text().to_string();
                if body.contains("picker-cursor >= root.picker-first-effort")
                    && body.contains("content-y = bottom")
                {
                    reject(
                        problems,
                        "picker reveal · scroll to the actual effort row, including in short windows",
                    );
                }
            }
            K::ConditionalElement
                if expression(&node).contains("Look.keyboard-focus")
                    && !expression(&node).contains("Look.keyboard-hints")
                    && node.descendants().any(|item| {
                        item.kind() == K::Element
                            && (element(&item) == "KeyTag"
                                || binding(&item, "text").contains("enter start · esc cancel"))
                    }) =>
            {
                reject(
                    problems,
                    "inline hints · respect the keyboard hint preference for shortcut tags",
                );
            }
            K::ConditionalElement if expression(&node).contains("has-hover") => {
                let body = node.text().to_string();
                if (body.contains("tip") || body.contains("Tip") || body.contains("tooltip"))
                    && (body.contains("drop-shadow") || body.contains("preferred-width"))
                {
                    reject(
                        problems,
                        "tooltip layer · publish hover hints to the root TooltipOverlay",
                    );
                }
            }
            K::RepeatedElement if expression(&node).contains("MentionBridge.model-labels") => {
                if !parents(&node).any(|p| {
                    matches!(
                        element(&p).as_str(),
                        "ScrollView" | "ListView" | "Flickable"
                    ) && (!binding(&p, "max-height").is_empty()
                        || !binding(&p, "height").is_empty())
                }) {
                    reject(
                        problems,
                        "model picker · keep all choices in a height-bounded scroll viewport",
                    );
                }
            }
            K::Element => {
                let id = binding(&node, "accessible-id");
                if element(&node) == "RailButton" && !shared_rail_viewport(&node) {
                    reject(
                        problems,
                        "activity bar · keep both lists of sized actions in one bounded scroll viewport",
                    );
                }
                if binding(&node, "text") == "root.badge"
                    && parents(&node).next().is_some_and(|p| {
                        binding(&p, "background").contains("Palette.count-surface")
                    })
                {
                    reject(
                        problems,
                        "activity count · bound the visible label and preserve the exact accessible value",
                    );
                }
                if element(&node) == "TextButton"
                    && binding(&node, "height") == "self.preferred-height"
                {
                    reject(
                        problems,
                        "button target · let the button reserve its hit area instead of shrinking to the text line",
                    );
                }
                if element(&node) == "ErrorBanner"
                    && !binding(&node, "height")
                        .starts_with("workspace-view.visible ? workspace-view.banner-height : ")
                {
                    reject(
                        problems,
                        "error banner · cover the current header row without moving the chat",
                    );
                }
                if element(&node) == "ScopePill"
                    && id.starts_with("\"scope-")
                    && !binding(&node, "icon-only").contains("scopes.icons")
                {
                    reject(
                        problems,
                        "triage labels · choose visible words or icons as one group",
                    );
                }
                if id == "\"list-rooms\"" && !binding(&node, "label").contains('?') {
                    reject(
                        problems,
                        "compact rooms · use a shorter label when the column narrows",
                    );
                }
                if binding(&node, "text") == "root.count"
                    && let Some(parent) = parents(&node).next()
                    && parent.children().any(|child| {
                        child.kind() == K::ConditionalElement
                            && expression(&child).contains("root.unread")
                    })
                    && !std::iter::successors(node.parent(), |n| n.parent())
                        .take_while(|n| n.kind() != K::Element)
                        .any(|n| {
                            n.kind() == K::ConditionalElement
                                && expression(&n).contains("root.unread")
                        })
                {
                    reject(
                        problems,
                        "duplicate counts · suppress the total when it repeats the unread count",
                    );
                }
                let text = binding(&node, "text");
                if text.contains("Look.keyboard-focus")
                    && !text.contains("Look.keyboard-hints")
                    && (text.contains(" · Enter") || text.contains(" · Esc"))
                {
                    reject(
                        problems,
                        "inline hints · respect the keyboard hint preference in command captions",
                    );
                }
                if element(&node) == "PreviewPanel"
                    && binding(&node, "opacity").contains("window-opacity")
                {
                    reject(
                        problems,
                        "preview opacity · fade the solid backing with the content",
                    );
                }
                if element(&node) == "MediaPlayer" && binding(&node, "floating") == "true" {
                    let surface = parents(&node).next().is_some_and(|parent| {
                        binding(&parent, "opacity") == "root.window-opacity"
                            && binding(&parent, "background")
                                == "root.window-opacity < 1 ? Defaults.media-black : transparent"
                            && parents(&parent).next().is_some_and(|window| {
                                binding(&window, "background")
                                    == "root.window-opacity < 1 ? transparent : Defaults.media-black"
                            })
                    });
                    if !surface || !binding(&node, "opacity").is_empty() {
                        reject(
                            problems,
                            "player opacity · apply the window level to the entire floating surface",
                        );
                    }
                }
                let background = binding(&node, "background");
                if element(&node) == "Image"
                    && binding(&node, "source") == "PlaybackBridge.waveform"
                    && (binding(&node, "width") != "root.width"
                        || binding(&node, "height") != "root.height")
                {
                    reject(
                        problems,
                        "waveform bounds · fit both masks to the time slider",
                    );
                }
                if background.starts_with("Defaults.media-base")
                    && node.descendants().any(|part| {
                        part.kind() == K::Element
                            && binding(&part, "text").contains("PlaybackBridge.clock(")
                    })
                {
                    reject(
                        problems,
                        "transport contrast · place theme clocks on a verified theme surface",
                    );
                }
                if background.split(".with-alpha(").skip(1).any(|arg| {
                    arg.split(')')
                        .next()
                        .is_some_and(|a| a.contains("Design.surface-opacity"))
                }) {
                    reject(
                        problems,
                        "surface alpha · multiply the original alpha instead of replacing it",
                    );
                }
                if background.contains("dim-alpha") {
                    reject(
                        problems,
                        "inactive pane · keep the focus cue outside text and its backing",
                    );
                }
                let height = binding(&node, "height");
                if matches!(height.as_str(), "Grid.device" | "Grid.pixel")
                    && binding(&node, "y").is_empty()
                    && (background.contains("@linear-gradient(")
                        || background.contains("Palette.chrome-text.with-alpha(0.16)"))
                {
                    reject(
                        problems,
                        "header rim · pin the hairline to an edge, outside the title",
                    );
                }
                if height.contains("picker.menu-height")
                    && height.contains("Design.viewport-height")
                {
                    reject(
                        problems,
                        "whole picker rows · constrain keyboard reveals to a multiple of the model stride",
                    );
                }
                if element(&node) == "SectionHeader"
                    && binding(&node, "visible").contains("self.x + self.preferred-width")
                {
                    reject(
                        problems,
                        "compact caption · allow a text-only label before collapsing to an icon",
                    );
                }
                if binding(&node, "x").starts_with("root.spot ?")
                    && !binding(&node, "opacity").contains("root.working")
                {
                    reject(
                        problems,
                        "duplicate signal · separate the active cue from the work light",
                    );
                }
                if background.contains("multi-pane") && background.contains("Palette.window") {
                    reject(
                        problems,
                        "split backdrop · keep the stationary canvas visible in the chat panes",
                    );
                }
                let border = binding(&node, "border-width");
                if border.contains("root.multi-pane") && !border.contains("Design.borderless") {
                    reject(
                        problems,
                        "split chrome · respect borderless mode in multi-pane windows",
                    );
                }
                if (id.starts_with("\"pane-name:") || id.starts_with("\"pane-subtitle:"))
                    && binding(&node, "height").contains("Grid.")
                {
                    reject(
                        problems,
                        "header type · size the name and subtitle from their scaled line boxes",
                    );
                }
                let font = binding(&node, "font-family");
                if font.contains("Design.log")
                    && font.contains("Palette.code-family")
                    && font.contains("Palette.body-family")
                {
                    reject(
                        problems,
                        "reading type · drafts and send flights must respect the resolved reading family",
                    );
                }
                if id.starts_with("\"composer-meter:") {
                    let centered = parents(&node).next().is_some_and(|parent| {
                        binding(&parent, "height") == "root.action-size"
                            || binding(&parent, "y").contains("parent.height - self.height")
                    });
                    if !centered && !beside_header_title(&node) {
                        reject(
                            problems,
                            "meter baseline · center on the model control or align with the keyboard header title",
                        );
                    }
                }
                let color = binding(&node, "color");
                if color.contains("Palette.success")
                    && (color.contains("chat.busy") || color.contains("self.glow"))
                {
                    reject(
                        problems,
                        "busy hue · reserve success for outcomes and use the workspace accent for work",
                    );
                }
                if element(&node) == "ComposerSurface" {
                    let layout = node
                        .descendants()
                        .find(|n| n.kind() == K::Element && element(n) == "VerticalLayout");
                    if !layout.is_some_and(|layout| {
                        ["top", "right", "bottom", "left"].iter().all(|side| {
                            let value = binding(&layout, &format!("padding-{side}"));
                            value.contains("Design.clearance")
                                || binding(&layout, "padding") == "Design.clearance"
                        })
                    }) {
                        reject(
                            problems,
                            "action clearance · composer padding must include the stroke and a positive air gap on all sides",
                        );
                    }
                }
                if id.starts_with("\"sidebar-avatar:") && !binding(&node, "y").contains("ring-room")
                {
                    reject(
                        problems,
                        "Story ring · reserve ring-room above and below each avatar in the clipped row",
                    );
                }
                if id == "\"sidebar-search-box\""
                    && parents(&node).next().is_some_and(|layout| {
                        binding(&layout, "padding-top").is_empty() && binding(&node, "y").is_empty()
                    })
                {
                    reject(
                        problems,
                        "search clearance · leave space after the header divider",
                    );
                }
            }
            K::PropertyDeclaration => {
                let Some(id) = node.child_node(K::DeclaredIdentifier) else {
                    continue;
                };
                let Some(expr) = node.child_node(K::BindingExpression) else {
                    continue;
                };
                let value = expr.text().to_string();
                match id.text().to_string().trim() {
                    "composer-inline-room" if !value.contains("root.editor-reserve") => reject(
                        problems,
                        "draft reachability · reserve the editor before fitting actions and readouts",
                    ),
                    "composer-span"
                        if !node.parent().is_some_and(|element| {
                            element.children().any(|p| {
                                p.kind() == K::PropertyDeclaration
                                    && p.child_node(K::DeclaredIdentifier).is_some_and(|n| {
                                        n.text().to_string().trim() == "stack-actions"
                                    })
                                    && p.child_node(K::BindingExpression).is_some_and(|expr| {
                                        expr.text().to_string().contains("editor-reserve")
                                    })
                            })
                        }) =>
                    {
                        reject(
                            problems,
                            "narrow editor · move actions below the draft when the inline layout no longer fits",
                        )
                    }
                    "body-family" if value.contains("Palette.code-family") => reject(
                        problems,
                        "reading type · do not replace the chosen prose family with the code preference",
                    ),
                    "header-height"
                        if value.contains("self.header-target")
                            && !value.contains("Design.header-air") =>
                    {
                        reject(
                            problems,
                            "header clearance · reserve Design.header-air on both sides of the target",
                        )
                    }
                    "card-width"
                        if value.contains("Look.measure") && !value.contains("reading-lane") =>
                    {
                        reject(
                            problems,
                            "column alignment · use the same reading-lane as the transcript",
                        )
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}
