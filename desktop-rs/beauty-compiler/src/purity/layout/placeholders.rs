//! Check the shortest path from text to a painted edge, even if the
//! intervening wrapper or the current theme has no stroke of its own.
use super::{K, Node, binding, elements, expression, kind, length};

fn branch_length(expr: &str, stroke: f32, fold: fn(f32, f32) -> f32) -> Option<f32> {
    let resolve = |part: &str| match part.rsplit('?').next()? {
        "Design.input-inset" => Some(stroke.max(1.) + length("Space.medium")?),
        "Design.stroke" => Some(stroke),
        other => length(other),
    };
    let mut branches = expr.split(':').map(resolve);
    let first = branches.next()??;
    branches.try_fold(first, |v, next| Some(fold(v, next?)))
}

fn clear_of_borders(label: &Node) -> bool {
    let gap = length("Space.medium").unwrap();
    [0., 1., 2.].into_iter().all(|stroke| {
        let mut offset = Some(0.);
        for item in std::iter::once(label.clone()).chain(elements(label)) {
            if let Some(edge) = binding(&item, "border-width") {
                let Some(line) = branch_length(&edge, stroke, f32::max) else {
                    return false;
                };
                if line > 0. && offset.is_none_or(|x| x - line < gap) {
                    return false;
                }
            }
            if let Some(x) = binding(&item, "x") {
                offset = offset
                    .zip(branch_length(&x, stroke, f32::min))
                    .map(|(current, dx)| current + dx);
            }
        }
        true
    })
}

fn composer_editor(editor: &Node) -> bool {
    // In a narrow split, Attach still exists but moves to another line.
    // Protect the text against its own well as well as the outer frame.
    let Some(well) = elements(editor).next() else {
        return false;
    };
    let padded = elements(editor).any(|layout| {
        ["padding-left", "padding-right"].iter().all(|key| {
            binding(&layout, key).as_deref() == Some("Design.clearance+root.composer-side-air")
        })
    });
    let centered = elements(editor).any(|slot| {
        binding(&slot, "cross-axis-self-alignment").as_deref() == Some("center")
            && binding(&slot, "height").as_deref()
                == Some("root.stack-actions?root.action-size:editor.height")
    });
    padded
        && centered
        && binding(editor, "x").as_deref() == Some("editor-well.text-inset")
        && binding(editor, "width").as_deref()
            == Some("Math.max(0px,editor-well.width-2*editor-well.text-inset)")
        && binding(editor, "y").as_deref() == Some("0px")
        && binding(editor, "center-single-line").as_deref() == Some("true")
        && binding(&well, "bare-line").as_deref()
            == Some("(!root.active||root.stack-actions)")
        && binding(&well, "text-inset").as_deref()
            == Some(
                "self.bare-line?Math.max(Look.editor-air,Design.input-inset-Design.clearance-root.composer-side-air):Look.editor-air",
            )
}

// Inspect names in the expression, including conditional hints. Translated
// string contents and comments containing the same words are not bindings.
fn references_hint(element: &Node) -> bool {
    element.children().any(|binding| {
        binding.kind() == K::Binding
            && binding.child_text(K::Identifier).as_deref() == Some("text")
            && binding.descendants().any(|part| {
                part.kind() == K::QualifiedName
                    && matches!(
                        expression(&part).rsplit('.').next(),
                        Some("placeholder" | "placeholder-text")
                    )
            })
    })
}

pub(super) fn check(element: &Node, component: &str, ty: &str, report: &mut impl FnMut(&str)) {
    let get = |key| binding(element, key);
    if component == "Design"
        && get("input-inset").is_some_and(|p| p != "Math.max(self.stroke,Grid.pixel)+Space.medium")
    {
        report("H: reserve Space.medium beyond both panel strokes and fixed field hairlines");
    }
    if component == "Look"
        && get("editor-air")
            .is_some_and(|p| p != "Design.tactile?Design.input-inset:0px")
    {
        report("H: the recessed editor needs the full input inset inside its own frame");
    }
    match ty {
        "Panel"
            if component == "Composer"
                && element.parent().is_some_and(|p| p.kind() == K::Component)
                && get("border-width").is_some_and(|width| {
                    [0., 1., 2.].into_iter().any(|stroke| {
                        branch_length(&width, stroke, f32::max).is_none_or(|v| v > stroke.max(1.))
                    })
                }) =>
        {
            report("H: a painted composer edge cannot exceed the stroke reserved by input-inset");
        }
        "TextInput"
            if component == "PlainEditor"
                && (get("y").as_deref()
                    != Some(
                        "root.center-single-line?root.line-y(scroll.height,self.preferred-height):0px",
                    )
                    || get("x").as_deref() != Some("0px")
                    || get("width").as_deref() != Some("scroll.width")) =>
        {
            report(
                "H: share the placeholder line origin with the caret and keep multiline editing top aligned",
            );
        }
        "TextInput" if component == "Field" => {
            // A soft break changes the block origin only for a populated value
            // wider than its editor. Empty and one-line fields keep the hint shift.
            let aligned = super::matches(element, &[
                ("wrapped", r#"root.wrap-value&&root.text!=""&&self.preferred-width>self.width"#),
                ("wrap", "root.wrap-value?word-wrap:no-wrap"),
                ("single-line", "true"),
                ("vertical-alignment", "self.wrapped?top:center"),
                ("height", "self.wrapped?parent.height-self.y:parent.height"),
                ("y", concat!(
                    "self.wrapped?Math.max(0px,(parent.height-self.preferred-height)/2):",
                    "Look.field-shift(root.placeholder-text,self.font-size,parent.height,",
                    "self.font-metrics.ascent,self.font-metrics.descent)"
                )),
            ]);
            if !aligned {
                report("H: keep the hint shift for single lines and center the entire wrapped value");
            }
        }
        "TextInput" if component == "FormLeafView" => {
            let position = "root.leaf.multiline?Grid.optical5:Look.field-shift(root.leaf.placeholder,self.font-size,parent.height,self.font-metrics.ascent,self.font-metrics.descent)";
            if get("y").as_deref() != Some(position) {
                report(
                    "H: center single-line fields by the hint's ink and keep multiline fields top aligned",
                );
            }
        }
        "PlainEditor" if get("placeholder-text").is_some() => {
            if component == "Composer" {
                if !composer_editor(element) {
                    report(
                        "H: center the editor and keep the input inset when the leading action is absent or stacked",
                    );
                }
            } else if !clear_of_borders(element) {
                report("H: keep the editor away from its nearest painted edge");
            }
        }
        "Text" if references_hint(element) => {
            let centered = match component {
                "PlainEditor" => {
                    get("y").as_deref() == Some("root.line-y(root.height,self.height)")
                        && get("height").as_deref()
                            == Some("Math.min(root.height,self.preferred-height)")
                        && get("x").as_deref() == Some("scroll.x")
                        && get("width").as_deref() == Some("scroll.width")
                        && get("wrap").as_deref() == Some("no-wrap")
                }
                "Field"
                    if elements(element).next().is_some_and(|container| {
                        container
                            .descendants()
                            .any(|child| child.kind() == K::Element && kind(&child) == "TextInput")
                    }) =>
                {
                    get("y").as_deref() == Some("inner.y")
                        && get("height").as_deref() == Some("parent.height")
                }
                "FormLeafView" => {
                    get("y").as_deref() == Some("input.y")
                        && get("height").as_deref()
                            == Some("root.leaf.multiline?self.preferred-height:parent.height")
                }
                _ => match get("y").as_deref() {
                    None | Some("0px" | "0") => {
                        matches!(get("height").as_deref(), None | Some("parent.height"))
                    }
                    _ => false,
                },
            };
            if get("vertical-alignment").as_deref() != Some("center") || !centered {
                report("H: vertically center the placeholder in its line box");
            }
            if !clear_of_borders(element) {
                report("H: leave at least Space.medium between placeholder and inner border");
            }
        }
        _ => {}
    }
}
