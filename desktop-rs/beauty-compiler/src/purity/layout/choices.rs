//! A host can supply more choices than fit on one line. Elision is only
//! the fallback for a single pathological label, never the packing policy.
use super::{K, Node, ancestors, binding, elements, kind, length};

pub(super) fn check(element: &Node, component: &str, ty: &str, report: &mut impl FnMut(&str)) {
    if ty == "PickerOption" {
        let row = elements(element).next();
        if row.is_some_and(|parent| kind(&parent) == "HorizontalLayout")
            && ancestors(element)
                .take_while(|n| n.kind() != K::Element)
                .any(|n| n.kind() == K::RepeatedElement)
        {
            report("dynamic choices need wrapping rows instead of one shrinking horizontal strip");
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
