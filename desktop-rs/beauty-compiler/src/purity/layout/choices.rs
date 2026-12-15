//! A host can supply more choices than fit on one line. Elision is only
//! the fallback for a single pathological label, never the packing policy.
use super::{K, Node, ancestors, binding, elements, kind, length};

pub(super) fn check(element: &Node, component: &str, ty: &str, report: &mut impl FnMut(&str)) {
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
            if !scroller && !shares && !bounded {
                report(
                    "dynamic choices need wrapping rows or a bounded scroller instead of one shrinking horizontal strip",
                );
            }
        }
    }
    if component == "PickerOption" && ty == "Text" {
        let inset = binding(element, "x").and_then(|s| length(&s));
        if !inset.is_some_and(|x| x >= 8.)
            || binding(element, "width").as_deref() != Some("Math.max(0px,parent.width-2*self.x)")
            || binding(element, "overflow").as_deref() != Some("elide")
        {
            report("picker labels need at least 8px on both sides and bounded overflow");
        }
    }
}
