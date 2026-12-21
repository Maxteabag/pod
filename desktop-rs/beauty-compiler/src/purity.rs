//! Use Slint's parser, including for files not imported by the entry point.
//! Strings, SVG paths and comments are data. Interpolations remain expressions.
use i_slint_compiler::{
    diagnostics::BuildDiagnostics,
    parser::{self, SyntaxKind as K},
};
use std::{fs, path::Path};

pub(crate) mod layout;
use crate::surfaces::SurfaceAudit;

pub fn inspect(source: &str) -> Result<(), String> {
    let mut surfaces = SurfaceAudit::default();
    let mut problems = vec![];
    inspect_file(
        Path::new("snippet.slint"),
        source,
        &mut surfaces,
        &mut problems,
    );
    surfaces.finish(&mut problems, false);
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("\n"))
    }
}

fn inspect_file(
    path: &Path,
    source: &str,
    surfaces: &mut SurfaceAudit,
    problems: &mut Vec<String>,
) {
    let mut diag = BuildDiagnostics::default();
    let root = parser::parse(source.to_owned(), None, &mut diag);
    if diag.has_errors() {
        problems.extend(diag.to_string_vec());
        return;
    }
    surfaces.record(path, &root, source);
    crate::dense::inspect(&root, problems);
    layout::inspect(&root, source, problems);
    for node in root.descendants() {
        for item in node.children_with_tokens() {
            let Some(token) = item.as_token() else {
                continue;
            };
            let value = token.text();
            let rule = match token.kind() {
                K::ColorLiteral => "use a semantic palette role",
                K::NumberLiteral if raw_length(value) => "use a spacing, radius or layout token",
                K::Identifier
                    if matches!(
                        value,
                        "rgb" | "rgba" | "hsv" | "hsva" | "hsl" | "hsla" | "Colors"
                    ) =>
                {
                    "create colours in the verified palette"
                }
                K::Identifier
                    if node.kind() == K::QualifiedName
                        && value != "transparent"
                        && i_slint_compiler::lookup::named_colors().contains_key(value)
                        && node.text().to_string().trim() == value =>
                {
                    "use a semantic palette role"
                }
                _ => continue,
            };
            let offset: usize = item.text_range().start().into();
            let prefix = &source[..offset];
            let line = prefix.bytes().filter(|b| *b == b'\n').count() + 1;
            let column = prefix.rsplit('\n').next().unwrap().chars().count() + 1;
            problems.push(format!("{line}:{column} · {value} · {rule}"));
        }
        if node.kind() == K::PropertyDeclaration
            && let Some(expr) = node.child_node(K::BindingExpression)
        {
            let value = expr.text().to_string();
            let simple = value
                .trim()
                .trim_end_matches(';')
                .trim()
                .trim_matches(['(', ')'])
                .trim();
            let name = node
                .child_node(K::DeclaredIdentifier)
                .map(|id| id.text().to_string());
            if matches!(simple, "Grid.pixel" | "Look.unit")
                && !matches!(name.as_deref().map(str::trim), Some("unit" | "stroke"))
            {
                problems.push(format!("pixel unit alias · {}", node.text()));
            }
        }
        if node.kind() == K::BinaryExpression && node.child_token(K::Star).is_some() {
            // Look.unit is reserved for type and Grid.pixel for converting
            // measured coordinates. Reject constant pixel arithmetic even
            // when hidden behind a local property or an alias.
            let operands: Vec<_> = node
                .children()
                .map(|child| child.text().to_string())
                .collect();
            if operands.iter().any(|s| s.trim() == "Grid.pixel")
                && operands.iter().any(|s| s.trim().parse::<f64>().is_ok())
            {
                problems.push(format!("literal pixel multiplier · {}", node.text()));
            }
        }
        if node.kind() == K::PropertyAnimation
            && !node.children().any(|n| {
                n.kind() == K::Binding && n.child_text(K::Identifier).as_deref() == Some("duration")
            })
        {
            problems.push(format!(
                "animation must declare a motion token · {}",
                node.text()
            ));
        }
        if node.kind() != K::Binding {
            continue;
        }
        let Some(key) = node.child_text(K::Identifier) else {
            continue;
        };
        let Some(expression) = node.child_node(K::BindingExpression) else {
            continue;
        };
        let text = expression.text().to_string();
        let value = text.trim().trim_end_matches(';').trim();
        match key.as_str() {
            "font-family" | "default-font-family"
                if value.split(['?', ':']).any(|branch| {
                    let result =
                        branch.trim_matches(|c: char| c.is_whitespace() || c == '(' || c == ')');
                    result.starts_with('"') && result.ends_with('"')
                }) =>
            {
                problems.push(format!(
                    "typeface · use the resolved theme family for {key}"
                ));
            }
            "duration" => {
                let duration = value.split_once("? 0ms :").map_or(value, |(condition, v)| {
                    if condition.contains('?') {
                        value
                    } else {
                        v.trim()
                    }
                });
                if !matches!(
                    duration,
                    "Look.t-fast"
                        | "Look.t-normal"
                        | "Look.t-panel"
                        | "Design.duration"
                        | "Design.feedback"
                ) {
                    problems.push(format!("animation needs a reduced-motion token · {value}"));
                }
            }
            "easing" if !monotonic(value) => {
                problems.push(format!(
                    "use a monotone easing curve with bounded control points · {value}"
                ));
            }
            "spacing" | "padding" | "padding-left" | "padding-right" | "padding-top"
            | "padding-bottom" | "border-radius"
                if value.contains("Look.unit") || value.contains("Grid.pixel") =>
            {
                problems.push(format!("{key} must use a semantic length · {value}"));
            }
            _ => {}
        }
    }
}

// Ordered control points make both cubic coordinates nondecreasing for
// t in [0,1] by the Bernstein form of the first derivative.
fn monotonic(value: &str) -> bool {
    if matches!(value, "linear" | "ease-out" | "ease-in" | "ease-in-out") {
        return true;
    }
    let Some(points) = value
        .strip_prefix("cubic-bezier(")
        .and_then(|v| v.strip_suffix(')'))
    else {
        return false;
    };
    let Ok(values) = points
        .split(',')
        .map(|v| v.trim().parse::<f64>())
        .collect::<Result<Vec<_>, _>>()
    else {
        return false;
    };
    matches!(values.as_slice(), [x1, y1, x2, y2] if 0. <= *x1 && x1 <= x2 && *x2 <= 1. && 0. <= *y1 && y1 <= y2 && *y2 <= 1.)
}

fn raw_length(value: &str) -> bool {
    ["px", "phx", "pt", "rem", "mm", "cm", "in"]
        .iter()
        .any(|unit| {
            value
                .strip_suffix(unit)
                .is_some_and(|n| n.parse::<f64>() != Ok(0.))
        })
}

pub fn audit(dir: &Path) {
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut problems = vec![];
    let mut surfaces = SurfaceAudit::default();
    scan(dir, &mut surfaces, &mut problems);
    surfaces.finish(&mut problems, true);
    problems.sort();
    assert!(
        problems.is_empty(),
        "Slint theme violations\n{}",
        problems.join("\n")
    );
}

fn scan(dir: &Path, surfaces: &mut SurfaceAudit, problems: &mut Vec<String>) {
    for file in fs::read_dir(dir).unwrap() {
        let entry = file.unwrap();
        let path = entry.path();
        let kind = entry.file_type().unwrap();
        assert!(
            !kind.is_symlink(),
            "untracked Slint input {}",
            path.display()
        );
        if kind.is_dir() {
            scan(&path, surfaces, problems);
        } else if path.extension().is_some_and(|ext| ext == "slint") {
            let source = fs::read_to_string(&path).unwrap();
            let mut errors = vec![];
            inspect_file(&path, &source, surfaces, &mut errors);
            problems.extend(
                errors
                    .iter()
                    .map(|error| format!("{}:{error}", path.display())),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_theme_bypasses_even_in_nested_expressions() {
        for binding in [
            "background: #abc;",
            "color: #010203ff;",
            r#"font-family: "Unbundled";"#,
            r#"default-font-family: root.log ? "Unbundled" : Palette.body-family;"#,
            "color: red;",
            "color: rebeccapurple;",
            "padding: 7 * Look.unit;",
            "property <length> gap: 7 * Grid.pixel; spacing: self.gap;",
            "property <length> px-unit: Grid.pixel; property <length> gap: 7 * self.px-unit; spacing: self.gap;",
            "animate x { duration: Design.duration; easing: cubic-bezier(0, -1, 1, 2); }",
            "animate x { easing: ease-out; }",
            "color: rgb(0, 1, 2);",
            "spacing: Math.max(6px, root.width);",
            "padding-left: /* token */ 2pt;",
            "border-radius: 0.5px;",
            "property <length> rogue: 12px;",
            "animate x { duration: 401ms; }",
        ] {
            let source = format!("component Bad inherits Rectangle {{ {binding} }}");
            assert!(inspect(&source).is_err(), "{source}");
        }
    }

    #[test]
    fn content_is_not_a_color_or_dimension() {
        inspect(
            r##"component Good inherits Text {
            // #abc 8px
            text: "#fff or 42px"; x: 0px; color: Palette.text;
            animate x { duration: Look.t-fast; }
        }"##,
        )
        .unwrap();
    }
}
