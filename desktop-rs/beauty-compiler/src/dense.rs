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
                let background = binding(&node, "background");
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
                    if !centered {
                        reject(
                            problems,
                            "meter baseline · center the meter box on the model control",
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
