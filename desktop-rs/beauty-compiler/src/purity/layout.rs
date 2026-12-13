//! Layout contracts over parsed Slint elements. Check fixed bounds here.
//! The headless chrome check measures the final boxes and pixels where the
//! answer depends on the font, viewport, data, or an ancestor in another file.
use i_slint_compiler::parser::{SyntaxKind as K, SyntaxNode as Node};

fn expression(node: &Node) -> String {
    node.node
        .descendants_with_tokens()
        .filter_map(|t| t.into_token())
        .filter(|t| !matches!(t.kind(), K::Whitespace | K::Comment | K::Semicolon))
        .map(|t| t.text().to_owned())
        .collect()
}

fn kind(node: &Node) -> String {
    node.child_node(K::QualifiedName)
        .map_or_else(String::new, |n| expression(&n))
}

fn ancestors(node: &Node) -> impl Iterator<Item = Node> {
    std::iter::successors(node.parent(), Node::parent)
}

fn elements(node: &Node) -> impl Iterator<Item = Node> {
    ancestors(node).filter(|n| n.kind() == K::Element)
}

fn binding(node: &Node, name: &str) -> Option<String> {
    node.children().find_map(|n| {
        let key = match n.kind() {
            K::Binding => n.child_text(K::Identifier)?.to_string(),
            K::PropertyDeclaration => expression(&n.child_node(K::DeclaredIdentifier)?),
            _ => return None,
        };
        if key != name {
            return None;
        }
        n.child_node(K::BindingExpression).map(|v| expression(&v))
    })
}

// The high end of the height range is enough to expose a top-pinned
// item, even if it happens to fit exactly in the smallest theme.
fn length(value: &str) -> Option<f32> {
    match value {
        "Grid.pixel" => Some(1.),
        "Space.pin" | "Design.stroke" => Some(2.),
        "Space.tight" => Some(4.),
        "Space.small" => Some(6.),
        "Space.normal" => Some(8.),
        "Space.room" => Some(10.),
        "Space.medium" => Some(12.),
        "Space.gutter" => Some(14.),
        "Space.large" => Some(16.),
        "root.action-size" | "Design.target" | "Look.header-target" => Some(48.),
        _ if value.starts_with("Grid.u") => Some(value[6..].parse::<f32>().ok()? * 2.),
        _ if value.starts_with("Grid.optical") => value[12..].replace('_', ".").parse().ok(),
        _ => value.strip_suffix("px").unwrap_or(value).parse().ok(),
    }
}

fn row_height(row: &Node) -> Option<f32> {
    for n in std::iter::once(row.clone()).chain(elements(row)) {
        if kind(&n) != "HorizontalLayout"
            || binding(&n, "cross-axis-alignment").as_deref() == Some("center")
        {
            return None;
        }
        if let Some(h) = binding(&n, "height") {
            return length(&h);
        }
    }
    None
}

fn no_clearance(pad: &str, stroke: &str) -> bool {
    let standard = pad.rsplit(':').next().unwrap_or(pad);
    if stroke == "Design.stroke"
        && matches!(
            standard,
            "Design.inset"
                | "Math.max(Design.stroke,Design.inset)"
                | "Math.max(Design.inset,Design.stroke)"
        )
    {
        return true;
    }
    matches!((length(standard), length(stroke)), (Some(a), Some(b)) if b > 0. && a <= b)
}

fn unbounded_popup_list(repeater: &Node, component: &str) -> bool {
    let mut scroll = false;
    let mut bounded = false;
    for n in elements(repeater) {
        let ty = kind(&n);
        if matches!(ty.as_str(), "ScrollView" | "Flickable" | "ListView") {
            scroll = true;
        }
        if scroll
            && ["height", "max-height"].iter().any(|k| {
                binding(&n, k).is_some_and(|v| {
                    length(&v).is_some() || v.contains("Math.min(") || v.contains("popup-limit")
                })
            })
        {
            bounded = true;
        }
        if ty == "PopupWindow" {
            // A capped body alone is insufficient. A PopupWindow with no
            // height can take the scroll widget's minimum and clip its body.
            return !bounded || binding(&n, "height").is_none();
        }
    }
    (component.ends_with("MenuBody") || component.ends_with("Popover")) && !bounded
}

// Sum static offsets through wrappers. Motion and viewport coordinates
// are dynamic, so their clipping is intentional or checked at render time.
fn crosses_clip(node: &Node, axis: &str, outset: f32) -> bool {
    let mut position = -outset;
    for ancestor in elements(node) {
        if binding(&ancestor, "clip").as_deref() == Some("true") {
            return position < 0.;
        }
        if let Some(offset) = binding(&ancestor, axis) {
            let Some(px) = length(&offset) else {
                return false;
            };
            position += px;
        } else if kind(&ancestor).ends_with("Layout") {
            return false;
        }
    }
    false
}

fn is_tooltip(element: &Node) -> bool {
    let when = element
        .parent()
        .and_then(|s| s.parent())
        .filter(|n| n.kind() == K::ConditionalElement)
        .and_then(|n| n.child_node(K::Expression))
        .map(|n| expression(&n));
    when.or_else(|| binding(element, "visible"))
        .is_some_and(|s| s.contains("has-hover"))
        && element.descendants().any(|n| {
            n.kind() == K::Element
                && matches!(kind(&n).as_str(), "Text" | "ChromeLabel")
                && binding(&n, "text").is_some_and(|t| !t.starts_with('"') || t.chars().count() > 3)
        })
}

// Text and the caret can share an inset on an enclosing clip. Check the
// narrowest branch (including the case with no search icon).
fn placeholder_clearance(text: &Node) -> bool {
    let inset = length("Space.medium").unwrap();
    [1., 2.].into_iter().all(|stroke| {
        let resolve = |s: &str| match s {
            "Design.input-inset" => Some(stroke + inset),
            "Design.stroke" => Some(stroke),
            _ => length(s),
        };
        let mut offset = 0.;
        for item in std::iter::once(text.clone()).chain(elements(text)) {
            if let Some(border) = binding(&item, "border-width").as_deref().and_then(resolve) {
                return border <= 0. || offset - border >= inset;
            }
            if let Some(x) = binding(&item, "x") {
                offset += x
                    .split(':')
                    .map(|branch| {
                        resolve(branch.rsplit('?').next().unwrap_or(branch)).unwrap_or_default()
                    })
                    .fold(f32::INFINITY, f32::min);
            }
        }
        true
    })
}

fn check_element(element: &Node, component: &str, report: &mut impl FnMut(&str)) {
    let ty = kind(element);
    let get = |key| binding(element, key);
    let parent = elements(element).next();
    if component == "Design" && get("input-inset").is_some_and(|p| p != "self.stroke+Space.medium")
    {
        report("H: input-inset must leave Space.medium beyond the painted stroke");
    }
    if ty == "PlainEditor" && component == "Composer" && get("placeholder-text").is_some() {
        let pad = elements(element).find_map(|p| binding(&p, "padding-left"));
        if pad.is_none_or(|v| !v.contains("!root.active?Design.input-inset:Design.frame-pad"))
            || get("cross-axis-self-alignment").as_deref() != Some("center")
        {
            report(
                "H: center the composer editor and reserve input-inset without the leading action",
            );
        }
    }
    if ty == "Text"
        && get("text")
            .is_some_and(|s| s.ends_with(".placeholder-text") || s.ends_with(".placeholder"))
    {
        if get("vertical-alignment").as_deref() != Some("center")
            || (component == "PlainEditor"
                && get("y").as_deref() != Some("root.line-y(root.height,self.height)"))
            || get("y")
                .as_deref()
                .and_then(length)
                .is_some_and(|v| v != 0.)
        {
            report("H: vertically center the placeholder in its line box");
        }
        if !placeholder_clearance(element) {
            report("H: leave at least Space.medium between placeholder and inner border");
        }
    }
    if ty == "PopupWindow"
        && get("height").is_none()
        && element
            .descendants()
            .any(|n| n.kind() == K::Element && kind(&n) == "ComposerModelMenuBody")
    {
        report("G: give the model popup the same height as its bounded body");
    }
    if let Some(row) = &parent
        && let Some(h) = get("height").as_deref().and_then(length)
        && h > 0.
        && get("y").is_none_or(|y| length(&y) == Some(0.))
        && get("cross-axis-self-alignment").as_deref() != Some("center")
        && row_height(row).is_some_and(|height| height > h)
    {
        report("B: center the shorter fixed-height child of HorizontalLayout");
    }
    if ty.ends_with("Layout")
        && let Some(container) = elements(element).find(|n| kind(n) != "FocusScope")
    {
        let surface = kind(&container);
        let stroke = binding(&container, "border-width").or_else(|| {
            matches!(surface.as_str(), "Panel" | "ComposerSurface").then(|| "Design.stroke".into())
        });
        if let Some(stroke) = stroke {
            let stroke = stroke.rsplit(':').next().unwrap_or(&stroke);
            let pad = get("padding");
            for key in [
                "padding-left",
                "padding-right",
                "padding-top",
                "padding-bottom",
            ] {
                let side = get(key).or_else(|| pad.clone());
                if side.as_deref().is_some_and(|v| no_clearance(v, stroke))
                    || (surface == "ComposerSurface"
                        && side
                            .as_deref()
                            .is_none_or(|v| !v.ends_with("Design.frame-pad")))
                {
                    report("A: padding must leave clear space inside the painted border");
                    break;
                }
            }
        }
    }
    if component == "Design"
        && get("frame-pad").is_some_and(|p| p != "Math.max(Space.small,self.stroke+self.inset)")
    {
        report("A: frame-pad must reserve the stroke and an inner gap");
    }
    if component == "Look"
        && get("header-height").is_some_and(|h| !h.contains("self.header-target+2*Space.normal"))
    {
        report("A: header controls need Space.normal above and below, including divider clearance");
    }
    if component == "Sidebar"
        && ty == "HorizontalLayout"
        && element
            .children()
            .filter_map(|n| n.child_node(K::Element))
            .any(|n| binding(&n, "accessible-id").as_deref() == Some("\"sidebar-new-chat\""))
        && ["padding-left", "padding-right"].iter().any(|key| {
            get(key)
                .or_else(|| get("padding"))
                .as_deref()
                .and_then(length)
                .is_none_or(|p| p < 6.)
        })
    {
        report("A: keep sidebar header buttons clear of the side dividers");
    }
    if ty != "PopupWindow" {
        for axis in ["x", "y"] {
            if let Some(offset) = get(axis).filter(|v| v.starts_with('-')) {
                if length(&offset[1..]).is_some_and(|px| crosses_clip(element, axis, px)) {
                    report("C: negative outset crosses its parent's clip");
                }
                if component == "AgentAvatar" && offset != "-AvatarArt.ring-outset" {
                    report("C: use the same ring-outset for the mask and its containing row");
                }
            }
        }
    }
    if component == "AvatarArt"
        && get("ring-clearance").is_some_and(|s| s != "self.ring-outset+Design.stroke+Space.pin")
    {
        report("C: separate the Story ring from the inside edge of the row border");
    }
    if component == "AgentAvatar"
        && ty == "Image"
        && get("colorize").is_some_and(|s| s.contains("root.ring-color"))
        && (get("width").as_deref() != Some("self.source.width*Grid.device")
            || get("height").as_deref() != Some("self.width")
            || get("source").is_none_or(|s| !s.contains("root.size+2*AvatarArt.ring-outset")))
    {
        report("C: draw the complete Story mask at its rasterized device size");
    }
    if ty == "AgentAvatar" && get("ringed").is_some() {
        for clip in elements(element).filter(|p| binding(p, "clip").as_deref() == Some("true")) {
            if binding(&clip, "top-height").is_none_or(|s| {
                !s.starts_with("Math.max(")
                    || !s.ends_with(",root.avatar-size+2*AvatarArt.ring-clearance)")
            }) || get("y").as_deref() != Some("(root.top-height-self.height)/2")
                || get("size").as_deref() != Some("root.avatar-size")
                || binding(&clip, "height")
                    .is_none_or(|s| !s.contains("root.top-height") || s.contains("density-pad"))
            {
                report("C: clipped row must reserve both outsets after applying density");
            }
        }
    }
    if (component == "Pane"
        && ty == "Composer"
        && get("width").is_none_or(|w| !w.ends_with("Look.column-width(transcript.width)")))
        || (component == "TranscriptRow"
            && element.parent().is_some_and(|p| p.kind() == K::Component)
            && get("column-width").as_deref() != Some("Look.column-width(root.list-width)"))
    {
        report("D: share Look.column-width between the composer frame and transcript");
    }
    if component == "Row"
        && get("color").is_some_and(|s| {
            (s.contains("root.chat.busy?") && !s.contains("root.chat.busy?Palette.accent:"))
                || (s.contains("self.glow") && !s.starts_with("Palette.accent.mix("))
        })
    {
        report("E: busy names and their shimmer use the primary accent");
    }
    if get("ring-color").is_some_and(|s| {
        (s.contains("story-unseen") || s.contains(".unseen"))
            && !s.contains("unseen?Palette.accent:")
    }) {
        report("E: unseen Story rings use the primary accent");
    }
    if matches!(ty.as_str(), "Rectangle" | "Panel") && is_tooltip(element) {
        report("F: send hover text to the window TooltipOverlay instead of an inline panel");
    }
    if matches!(ty.as_str(), "TipButton" | "TooltipArea")
        && elements(element).any(|n| kind(&n) == "ComposerSurface")
        && get("anchor-top").is_none()
    {
        report("F: anchor the tooltip above the composer frame, clear of its border");
    }
    if ty == "TooltipOverlay" && parent.as_ref().is_none_or(|p| kind(p) != "Window") {
        report("F: the tooltip overlay must be a direct child of the window");
    }
    if ty == "Window" {
        // Slint globals belong to the top-level component. A detached
        // player cannot borrow the main window's hover layer.
        let mut needs_overlay = false;
        let mut overlay = false;
        for child in element.descendants().filter(|n| n.kind() == K::Element) {
            if overlay {
                report("F: draw one TooltipOverlay last, above all window content");
                break;
            }
            match kind(&child).as_str() {
                "TooltipArea" | "TipButton" | "IconButton" | "NavRail" | "MediaPlayer" => {
                    needs_overlay = true;
                }
                "TooltipOverlay" => overlay = true,
                _ => {}
            }
        }
        if needs_overlay && !overlay {
            report("F: this window needs its own TooltipOverlay");
        }
    }
}

pub(super) fn inspect(root: &Node, source: &str, problems: &mut Vec<String>) {
    for component in root.descendants().filter(|n| n.kind() == K::Component) {
        let Some(name) = component.child_node(K::DeclaredIdentifier) else {
            continue;
        };
        let name = expression(&name);
        for node in component.descendants() {
            let mut report = |reason: &str| {
                let start: usize = node.node.text_range().start().into();
                let line = source[..start].bytes().filter(|&b| b == b'\n').count() + 1;
                problems.push(format!("{line} · {name} · {reason}"));
            };
            match node.kind() {
                K::Element => check_element(&node, &name, &mut report),
                K::RepeatedElement if unbounded_popup_list(&node, &name) => {
                    report("G: dynamic popup lists require a bounded scroll viewport")
                }
                _ => {}
            }
        }
    }
}
