//! A host can supply more choices than fit on one line. Elision is only
//! the fallback for a single pathological label, never the packing policy.
use super::{K, Node, ancestors, binding, elements, kind, length};

// A syntactic reference to the font size is insufficient. At 180% a
// 400px window has a 368px panel and a 27px body. The second line must
// actually be available at that width.
fn wraps_in_compact_panel(guard: &str) -> bool {
    let Some((em, inset)) = guard
        .strip_prefix("root.compact&&panel.width<")
        .and_then(|limit| limit.split_once("*ChromeText.body+"))
    else {
        return false;
    };
    em.parse::<f32>()
        .ok()
        .zip(length(inset))
        .is_some_and(|(em, inset)| {
            em.is_finite() && em > 0. && inset.is_finite() && em * 27. + inset > 368.
        })
}

pub(super) fn check(element: &Node, component: &str, ty: &str, report: &mut impl FnMut(&str)) {
    // A button can fit the pane and still crop its own descenders. The
    // scrolled group must also be tall enough to expose the measured row.
    if matches!(ty, "Rectangle" | "GlassSegment") && elements(element).next().is_none() {
        let bound = match component {
            "CanvasActionPill" => Some("content.preferred-height+Space.small"),
            "TabPill" => Some("pill-text.preferred-height+Space.small"),
            "AuxTabPill" => Some("inner.preferred-height+Space.small"),
            "ToolGroup" => Some("strip.natural-height"),
            _ => None,
        };
        if let Some(bound) = bound
            && !binding(element, "height")
                .is_some_and(|height| super::has_bound(&height, "Math.max(", bound))
        {
            report("canvas tools must reserve the measured row height and label clearance");
        }
    }
    // Both the warning and the name can have a complete accessible
    // value even when neither has room to show more than a few letters.
    if component == "Row"
        && matches!(ty, "Text" | "ChromeLabel")
        && binding(element, "text").as_deref() == Some("root.chat.watch")
        && (elements(element)
            .next()
            .is_none_or(|e| kind(&e) != "VerticalLayout")
            || binding(element, "wrap").as_deref() != Some("word-wrap")
            || binding(element, "height").is_some())
    {
        report("let the chat warning wrap on its own line without squeezing the name");
    }
    if component == "Switcher"
        && ty == "Field"
        && super::named(element, "search")
        && !super::matches(element, &[("follow-caret", "true")])
    {
        report("keep the switcher query caret in the visible text area");
    }
    // The leading mark and step hints have already taken their share.
    // Budgeting them again inside the value hides trailing qualifiers.
    if component == "Switcher"
        && ty == "SettingValue"
        && elements(element)
            .next()
            .is_some_and(|row| super::visible_when(&row).as_deref() == Some("result.below"))
        && (!super::matches(
            element,
            &[
                ("limit", "parent.width"),
                ("two-lines", "root.wrap-settings"),
            ],
        ) || !elements(element)
            .last()
            .and_then(|switcher| binding(&switcher, "wrap-settings"))
            .is_some_and(|guard| wraps_in_compact_panel(&guard)))
    {
        report("a stacked setting value needs its full column and a second line");
    }
    if component == "SettingValue"
        && ty == "Text"
        && binding(element, "text").as_deref() == Some("root.value")
        && (!super::matches(
            element,
            &[
                ("width", "Math.max(0px,parent.width-2*self.x)"),
                ("wrap", "root.two-lines?word-wrap:no-wrap"),
            ],
        ) || !binding(element, "x")
            .and_then(|x| length(&x))
            .is_some_and(|x| x >= 8.))
    {
        report("wrap a narrow setting value between two padded edges");
    }
    if matches!(component, "Switcher" | "SettingValue")
        && ty == "Rectangle"
        && let Some(width) = binding(element, "width")
    {
        // The same text that sizes the key or value horizontally also
        // determines vertical clearance when interface type is enlarged.
        for label in ["key-cap", "value-text"] {
            if width.contains(&format!("{label}.preferred-width"))
                && !binding(element, "height").is_some_and(|h| {
                    ["Space.small", "Space.normal", "Space.room"]
                        .iter()
                        .any(|gap| {
                            let need = format!("{label}.preferred-height+{gap}");
                            h == need || super::has_bound(&h, "Math.max(", &need)
                                || (component == "SettingValue" && label == "value-text"
                                    && super::has_bound(&h, "Math.max(",
                                        &format!("Math.min(value-text.preferred-height,3*ChromeText.note)+{gap}")))
                        })
                })
            {
                report("let switcher keycaps and values grow with their text");
            }
        }
    }
    // A repeated action is safe in a wrapping grid, in a scrolling strip
    // with an explicit content span, or when each width has a finite share.
    if ["Option", "Pill", "Chip", "Button", "Badge"]
        .iter()
        .any(|suffix| ty.ends_with(suffix))
    {
        let row = elements(element).next();
        if row.is_some_and(|parent| kind(&parent) == "HorizontalLayout")
            && ancestors(element)
                .take_while(|n| n.kind() != K::Element)
                .any(|n| n.kind() == K::RepeatedElement)
        {
            let scroller = elements(element).any(|e| {
                matches!(kind(&e).as_str(), "ScrollView" | "Flickable")
                    && binding(&e, "horizontal-scrollbar-policy").as_deref() != Some("always-off")
                    && binding(&e, "content-width").is_some_and(|v| v.contains("preferred-width"))
            });
            let shares = binding(element, "width")
                .is_some_and(|width| width.contains('/') && width.contains(".length"));
            let bounded = ancestors(element)
                .take_while(|n| n.kind() != K::Element)
                .any(|n| {
                    n.kind() == K::RepeatedElement
                        && super::expression(&n).split(':').next().is_some_and(|expr| {
                            // Literal tabs are a finite set. Dynamic options must be paged.
                            expr.contains("in[")
                                || (expr.contains("Math.min(") && expr.contains("capacity"))
                        })
                });
            // A measured strip with a stacked fallback is bounded by
            // construction. Require both branches to contain this control.
            let root = elements(element).last().unwrap();
            let stacked = binding(&root, "stack-actions")
                .is_some_and(|value| value.contains(".preferred-width>"))
                && ancestors(element).any(|n| {
                    n.kind() == K::ConditionalElement
                        && super::expression(&n)
                            .split(':')
                            .next()
                            .is_some_and(|guard| guard.contains("!root.stack-actions"))
                })
                && root.descendants().any(|n| {
                    n.kind() == K::ConditionalElement
                        && super::expression(&n).contains("&&root.stack-actions:VerticalLayout")
                        && n.descendants()
                            .any(|child| child.kind() == K::Element && kind(&child) == ty)
                });
            // An equal fraction of the available width still collapses
            // when a catalog grows. Picker options need actual shaping.
            if !scroller
                && !stacked
                && (matches!(ty, "PickerOption" | "CategoryPill") || (!shares && !bounded))
            {
                report(
                    "dynamic choices need wrapping rows or a bounded scroller instead of one shrinking horizontal strip",
                );
            }
        }
    }
    if matches!(
        (component, ty),
        ("PickerGrid", "PickerOption") | ("CategoryGrid", "CategoryPill")
    ) && let Some(grid) = elements(element).next()
    {
        let measured = binding(&grid, "minimum").is_some_and(|width| {
            width
                .split_once("measure.preferred-width+2*")
                .and_then(|(_, margin)| length(margin.trim_end_matches(')')))
                .is_some_and(|margin| margin >= 8.)
        });
        let counts = binding(&grid, "capacity").is_some_and(|value| {
            value.contains("Math.floor(") && value.contains("root.minimum+root.gap")
        });
        if !measured
            || !counts
            || binding(element, "width").as_deref() != Some("root.cell")
            || !binding(element, "y").is_some_and(|y| y.starts_with("root.offset("))
        {
            report("place the picker on a measured grid with two safe text insets");
        }
    }
    if component == "Composer"
        && ty == "ChromeLabel"
        && binding(element, "text").as_deref() == Some("option.about")
        && (binding(element, "wrap").as_deref() != Some("word-wrap")
            || !elements(element).any(|row| {
                kind(&row) == "Row"
                    && binding(&row, "height").is_some_and(|h| h.contains("preferred-height"))
            }))
    {
        report("the full delivery description must wrap inside a measured action row");
    }
    if matches!(component, "PickerOption" | "CategoryPill") && ty == "Text" {
        let inset = binding(element, "x").and_then(|s| length(&s));
        if !inset.is_some_and(|x| x >= 8.)
            || binding(element, "width").as_deref() != Some("Math.max(0px,parent.width-2*self.x)")
            || binding(element, "overflow").as_deref() != Some("elide")
        {
            report("picker labels need at least 8px on both sides and bounded overflow");
        }
    }
}
