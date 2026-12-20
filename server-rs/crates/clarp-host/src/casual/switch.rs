//! Stop and replace is a single request. An edit correction on its own
//! must keep any earlier required check running.
pub(super) fn replacement(text: &str) -> Option<String> {
    let normalized = text.trim().to_ascii_lowercase();
    let words = normalized.strip_prefix("please ").unwrap_or(&normalized);
    let after_stop = [
        "stop that",
        "stop this",
        "cancel that",
        "cancel this",
        "stop",
        "cancel",
    ]
    .iter()
    .find_map(|prefix| words.strip_prefix(prefix))?;
    let rest = after_stop
        .strip_prefix(" right now")
        .or_else(|| after_stop.strip_prefix(" now"))
        .unwrap_or(after_stop);
    let next = [", ", ". ", "! ", " and "]
        .iter()
        .find_map(|separator| rest.strip_prefix(separator))?;
    let next = next.strip_prefix("and ").unwrap_or(next);
    let work = next.strip_prefix("switch to ")?;
    if !work.chars().any(char::is_alphanumeric)
        || work.contains(['?', '\n', '\r'])
        || [
            "if ", "when ", "unless ", "after ", "once ", "don't ", "do not ",
        ]
        .iter()
        .any(|p| work.starts_with(p) || work.contains(&format!(" {p}")))
    {
        return None;
    }
    // Echo a restriction only when the user explicitly gave it.
    if let Some((task, file)) = work.rsplit_once(". only edit ") {
        let file = file.trim_end_matches('.').trim_matches('`');
        if !file.is_empty()
            && file.len() <= 80
            && file
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || b"._-".contains(&ch))
            && super::chatter::clean(file)
        {
            let start = normalized.rfind(file)?;
            let name = &text.trim()[start..start + file.len()];
            // Describe the accepted objective without claiming the previous
            // process exited, an edit landed, or a test already passed.
            if let Some(object) = task.strip_prefix("fixing ") {
                let object = object.strip_suffix(" instead").unwrap_or(object);
                if !object.is_empty()
                    && object.len() <= 72
                    && object
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b" -_".contains(&b))
                    && super::chatter::clean(object)
                {
                    let offset = normalized.len() - work.len() + "fixing ".len();
                    let target = &text.trim()[offset..offset + object.len()];
                    return Some(format!(
                        "I’ll switch to {target}, edit only `{name}`, and verify the fix."
                    ));
                }
            }
            return Some(format!("I’ll switch tasks and only edit `{name}`."));
        }
    }
    Some("I’ll switch to the new task.".into())
}

#[test]
fn casual_switch_requires_an_unconditional_stop_and_replacement() {
    for text in [
        "stop that right now, switch to fixing the rate limiter instead. Only edit limits.py.",
        "Please cancel this and switch to documentation. Only edit `Notes.md`.",
        "Stop now. Switch to testing.",
    ] {
        assert!(replacement(text).is_some(), "{text}");
    }
    assert!(
        replacement("Stop, switch to testing. Only edit Notes.md.")
            .unwrap()
            .contains("Notes.md")
    );
    let named =
        replacement("Stop this now. Switch to fixing the API proxy instead. Only edit Gateway.rs.")
            .unwrap();
    assert!(
        named.contains("the API proxy") && named.contains("Gateway.rs") && named.contains("verify")
    );
    for text in [
        "actually leave tax alone. Only edit limits.py.",
        "stop the replay after the next batch",
        "stop that, switch to fixing limits.py?",
        "stop that, switch to billing if this fails.",
        "please don't stop and switch to billing",
        "stop that, then tell me what happened",
        "switch to testing",
        "stop that and switch to ",
    ] {
        assert!(replacement(text).is_none(), "{text}");
    }
}
