//! Join instance overrides to the definition in the imported file, including
//! aliases. Keep facts instead of retaining every Slint syntax tree.
use crate::purity::layout::{binding, elements, expression, kind, length, visible_when};
use i_slint_compiler::parser::{SyntaxKind as K, SyntaxNode as Node};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

type Key = (PathBuf, String);

#[derive(Default)]
struct Definition {
    location: String,
    inner: Vec<String>,
    rounded: bool,
    background: Option<String>,
    screen: bool,
}

struct Instance {
    key: Key,
    location: String,
    decorated: bool,
    header: bool,
    routed: bool,
    background: Option<String>,
}

#[derive(Default)]
pub(crate) struct SurfaceAudit {
    violations: Vec<String>,
    definitions: HashMap<Key, Definition>,
    calls: Vec<Instance>,
}

fn decorated(node: &Node) -> bool {
    ["border-radius", "border-width", "backdrop-blur"]
        .iter()
        .any(|key| binding(node, key).is_some_and(|v| length(&v) != Some(0.)))
}

// Only pass through full-size containers. A layout cell or a fixed-size
// badge inside the component has its own edges.
fn spans(node: &Node) -> bool {
    ["width", "height"].iter().all(|axis| {
        binding(node, axis).is_none_or(|v| {
            v == "100%"
                || ["parent.", "root.", "100%"].iter().any(|prefix| {
                    let extent = if *prefix == "100%" {
                        prefix.to_string()
                    } else {
                        format!("{prefix}{axis}")
                    };
                    let value = v
                        .strip_prefix("Math.max(0px,")
                        .and_then(|s| s.strip_suffix(')'))
                        .unwrap_or(&v);
                    value
                        .strip_prefix(&extent)
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
                })
        })
    })
}

fn same_surface(child: &Node, root: &Node) -> bool {
    if kind(child) != "Rectangle" || !decorated(child) || !spans(child) {
        return false;
    }
    for ancestor in elements(child) {
        if ancestor.node == root.node {
            return !kind(root).ends_with("Layout");
        }
        if kind(&ancestor) != "Rectangle" || !spans(&ancestor) {
            return false;
        }
    }
    false
}

fn imports(path: &Path, root: &Node) -> HashMap<String, Key> {
    let mut aliases = HashMap::new();
    for import in root.children().filter(|n| n.kind() == K::ImportSpecifier) {
        let Some(file) = import.child_text(K::StringLiteral) else {
            continue;
        };
        let mut target = path.parent().unwrap().to_owned();
        for part in file.trim_matches('"').split('/') {
            match part {
                ".." => {
                    target.pop();
                }
                "." => (),
                other => target.push(other),
            }
        }
        for id in import
            .descendants()
            .filter(|n| n.kind() == K::ImportIdentifier)
        {
            let Some(name) = id.child_node(K::ExternalName) else {
                continue;
            };
            let original = expression(&name);
            let local = id
                .child_node(K::InternalName)
                .map_or_else(|| original.clone(), |n| expression(&n));
            aliases.insert(local, (target.clone(), original));
        }
    }
    aliases
}

impl SurfaceAudit {
    pub(crate) fn record(&mut self, path: &Path, root: &Node, source: &str) {
        let imports = imports(path, root);
        let location = |n: &Node| {
            let start: usize = n.node.text_range().start().into();
            format!(
                "{}:{}",
                path.display(),
                1 + source[..start].bytes().filter(|b| *b == b'\n').count()
            )
        };
        for component in root.descendants().filter(|n| n.kind() == K::Component) {
            let (Some(id), Some(body)) = (
                component.child_node(K::DeclaredIdentifier),
                component.child_node(K::Element),
            ) else {
                continue;
            };
            let name = expression(&id);
            if name == "Palette"
                && binding(&body, "window").is_some()
                && binding(&body, "screen").as_deref()
                    != Some(
                        "LiquidPrism.gpu?self.window.with-alpha(0.52):Design.glass?self.window.transparentize(1-Design.surface-opacity):self.window",
                    )
            {
                self.violations.push(format!(
                    "{} · Palette.screen must blend the window on GPU and glass themes",
                    location(&component)
                ));
            }
            let mut def = Definition {
                location: location(&component),
                rounded: binding(&body, "border-radius").is_some_and(|v| length(&v) != Some(0.)),
                background: binding(&body, "background").or_else(|| {
                    (kind(&body) == "GlassPage").then(|| "GlassPage".to_owned())
                }),
                screen: kind(&body) == "Window"
                    || (name.ends_with("Surface") && name != "Surface")
                    || name.ends_with("Page")
                    || name.ends_with("Screen")
                    || matches!(
                        name.as_str(),
                        "Settings"
                            | "Updates"
                            | "ArtifactsLibrary"
                            | "Intentions"
                            | "Dashboards"
                            | "OrgView"
                            | "Workspace"
                            | "Uploads"
                            | "Recordings"
                            | "ArtifactSidePanel"
                    ),
                ..Default::default()
            };
            for node in body.descendants().filter(|n| n.kind() == K::Element) {
                let ty = kind(&node);
                let is_root = node.node == body.node;
                if !is_root && same_surface(&node, &body) {
                    def.inner.push(location(&node));
                }
                let header = binding(&node, "height").as_deref() == Some("Look.header-height")
                    || ty == "PaneHeader"
                    || (is_root && name == "PaneHeader");
                if header {
                    for inner in node.descendants().filter(|n| {
                        n.kind() == K::Element && n.node != node.node && same_surface(n, &node)
                    }) {
                        self.violations.push(format!(
                            "{} · full-width header contains floating Rectangle at {}",
                            location(&node),
                            location(&inner)
                        ));
                    }
                }
                let routed = name == "AppWindow"
                    && [binding(&node, "visible"), visible_when(&node)]
                        .into_iter()
                        .flatten()
                        .any(|v| v.contains("root.surface"));
                if ty.is_empty() || ty == "Rectangle" {
                    if routed && !owned("", binding(&node, "background").as_deref()) {
                        self.violations
                            .push(format!("{} · unowned screen surface", location(&node)));
                    }
                    continue;
                }
                let decorated = decorated(&node);
                if decorated || header || routed {
                    self.calls.push(Instance {
                        key: imports
                            .get(&ty)
                            .cloned()
                            .unwrap_or_else(|| (path.to_owned(), ty)),
                        location: location(&node),
                        decorated,
                        header,
                        routed,
                        background: binding(&node, "background"),
                    });
                }
            }
            self.definitions.insert((path.to_owned(), name), def);
        }
    }

    pub(crate) fn finish(self, problems: &mut Vec<String>, complete_tree: bool) {
        problems.extend(self.violations);
        for ((_, name), def) in &self.definitions {
            if def.screen && !owned(name, def.background.as_deref()) {
                problems.push(format!(
                    "{} · {name} · unowned screen surface, use Palette.screen",
                    def.location
                ));
            }
        }
        for call in self.calls {
            let name = &call.key.1;
            let Some(def) = self.definitions.get(&call.key) else {
                // A single-file inspection cannot resolve external imports.
                if call.routed && complete_tree {
                    problems.push(format!(
                        "{} · unresolved screen surface {name}",
                        call.location
                    ));
                }
                continue;
            };
            if call.routed
                && !owned(
                    name,
                    call.background.as_deref().or(def.background.as_deref()),
                )
            {
                problems.push(format!(
                    "{} · {name} · unowned screen surface defined at {}",
                    call.location, def.location
                ));
            }
            if call.header && def.rounded {
                problems.push(format!(
                    "{} · {name} · full-width header must be square at {}",
                    call.location, def.location
                ));
            }
            if call.decorated || call.header {
                for inner in &def.inner {
                    problems.push(format!("{} · {name} · double chrome or floating header, inner decorative Rectangle at {inner}",call.location));
                }
            }
        }
    }
}

// Opaque exceptions are by purpose, not a blanket exemption for a file.
fn owned(name: &str, bg: Option<&str>) -> bool {
    match name {
        // Independent native windows control the OS compositor and media backing.
        "AppWindow" | "PreviewWindow" | "FloatingPlayer" => true,
        // The component lab renders reference specimens on a controlled canvas.
        "LabWindow" => true,
        // Floating active-call pill overlaid over non-call surfaces, not a full-screen page.
        "CallPill" => true,
        // Offline recovery has to obscure stale chat data. Modal pages use
        // the shared blocking scrim over their parent.
        "HostDownPage" => bg == Some("Palette.window"),
        "ConnectionPage" | "SelectTextPage" => bg.is_none(),
        _ => matches!(
            bg,
            Some(
                "Palette.screen"
                    | "GlassPage"
                    | "Glass.page"
                    | "Glass.enabled?Glass.page:Palette.screen"
                    | "Glass.enabled?Palette.sunken.with-alpha(Palette.light?0.80:0.76):Palette.sunken"
                    | "LiquidPrism.gpu||Design.glass?transparent:Palette.window"
                    | "LiquidPrism.gpu||Design.glass?Palette.screen:Palette.sunken"
                    | "LiquidPrism.gpu?Palette.window.with-alpha(0.52):Palette.window"
                    | "Design.glass?Palette.raised.transparentize(1-Design.surface-opacity):Palette.raised"
            )
        ),
    }
}
