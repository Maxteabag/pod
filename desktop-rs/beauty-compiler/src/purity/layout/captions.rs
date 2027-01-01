//! A narrow sidebar must leave the queued count, live activity and real preview legible.
use super::{K, Node, binding, elements, kind, matches, named, visible_when};

// Inspect the entire row. A per-label rule alone would let a deleted
// preview, activity or queue pass because the element was never visited.
pub(super) fn check(row: &Node, report: &mut impl FnMut(&str)) {
    let children = || row.descendants().filter(|n| n.kind() == K::Element);
    let in_stack = |n: &Node| elements(n).next().is_some_and(|p| named(&p, "captions"));
    let mut previews = Vec::new();
    let mut activity = Vec::new();
    let mut queue = Vec::new();
    for child in children() {
        match (kind(&child).as_str(), binding(&child, "text").as_deref()) {
            ("Text", Some("root.chat.preview")) => previews.push(child),
            ("Text", Some("root.chat.activity")) => activity.push(child),
            ("RevealText", Some("queue-size.text")) => queue.push(child),
            _ => {}
        }
    }
    let separate = previews.iter().any(|p| {
        in_stack(p) && visible_when(p).as_deref() == Some("root.show-preview&&root.captions-below")
    });
    let companion = previews
        .iter()
        .find(|p| visible_when(p).as_deref() == Some("root.show-preview&&!root.captions-below"))
        .and_then(|p| elements(p).next())
        .filter(|line| {
            in_stack(line)
                && kind(line) == "HorizontalLayout"
                && visible_when(line).as_deref()
                    == Some(
                        "root.show-preview||root.chat.muted||root.chat.queued>0||root.chat.team",
                    )
        });
    if previews.len() != 2
        || !separate
        || companion.is_none()
        || !matches!(activity.as_slice(), [a] if in_stack(a)
            && visible_when(a).as_deref() == Some(r#"root.chat.activity!="""#)
            && binding(a, "wrap").as_deref() == Some("root.captions-below?word-wrap:no-wrap"))
        || binding(row, "show-preview").as_deref()
            != Some(r#"root.chat.preview!=""&&!root.status-preview"#)
        || binding(row, "status-preview").as_deref()
            != Some(
                r#"root.chat.busy&&root.chat.activity!=""&&root.chat.activity==root.chat.preview"#,
            )
    {
        report("C: show the busy status once at full width, clear of queue and mute labels");
    }
    if binding(row, "has-captions").as_deref()
        != Some(
            r#"root.show-preview||root.chat.muted||root.chat.queued>0||root.chat.moved!=""||root.chat.activity!=""||root.separate-stamp||root.chat.team"#,
        )
    {
        report("C: center a lone name and keep all sidebar indicators visible");
    }
    let arranged = matches!(queue.as_slice(), [label] if
        visible_when(label).as_deref() == Some("root.chat.queued>0")
            && matches(label, &[("min-width", "0px"), ("wrap", "word-wrap")])
            && binding(label, "visible").is_none_or(|v| v == "true")
            && elements(label).next().zip(companion).is_some_and(|(line, slot)| line.node == slot.node));
    let clear = children().any(|n| {
        named(&n, "title-line")
            && binding(&n, "min-height").as_deref()
                == Some(
                    "root.captions-below?root.top-height-2*root.row-pad+AvatarArt.ring-outset:0px",
                )
    });
    let span = children().any(|n| {
        named(&n, "captions")
            && matches(
                &n,
                &[
                    ("portrait-column", "root.avatar-size+root.column-gap"),
                    (
                        "x",
                        "root.captions-below?-Math.clamp(root.queue-width-root.column-room,self.portrait-column,self.portrait-column+root.indent):0px",
                    ),
                    ("width", "parent.width-self.x"),
                ],
            )
            && elements(&n)
                .next()
                .and_then(|p| visible_when(&p))
                .as_deref()
                == Some("!root.compact&&root.has-captions")
    });
    if !arranged
        || !clear
        || !span
        || !matches(
            row,
            &[
                (
                    "queue-width",
                    "queue-size.preferred-width+(root.chat.muted?ChromeText.detail+Space.small:0px)",
                ),
                (
                    "captions-below",
                    "!root.compact&&root.chat.queued>0&&root.column-room<root.queue-width+(root.show-preview?Grid.u24+Space.small:0px)",
                ),
            ],
        )
    {
        report("C: give a crowded queue the portrait column and wrap its full label");
    }
}
