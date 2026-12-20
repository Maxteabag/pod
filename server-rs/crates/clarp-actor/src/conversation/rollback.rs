//! A revision in a proposed plan is not evidence that restoring it works.
//! Limit this presentation rule to direct recovery instructions in plans
//! following a check. Keep the trigger, containment and reconciliation steps.
pub(crate) const GUIDANCE: &str = "Require a tested healthy rollback target before the first canary. Identify the exact build and cite its passing verification on the affected path and a successful restore drill. Never recommend the failing baseline, HEAD or a previous release merely because it is available. Without that evidence, defer cutover and keep the affected path paused on a trigger until a distinct recovery build passes the same checks. Preserve pending work for reconciliation.";

const GATE: &str = "**Recovery check** — Verify a separate recovery build before the first canary. Rehearse restoring it and rerun the affected checks. If either fails or is unconfirmed, defer cutover. On a trigger, keep the affected path paused until a build passes both.\n\n";

const VERBS: [&str; 4] = [
    "roll back ",
    "revert to ",
    "restore ",
    "restores the previous ",
];

pub(super) fn candidate(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    VERBS.iter().any(|verb| lower.contains(verb))
}

fn instruction(line: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    let (start, verb) = VERBS
        .into_iter()
        .filter_map(|verb| lower.find(verb).map(|pos| (pos, verb)))
        .min_by_key(|&(pos, _)| pos)?;
    let prefix = lower[..start].trim().trim_end_matches('*').trim_end();
    if verb == "restores the previous " {
        // A previous version is a location, not proof that recovery works.
        let tail = &lower[start + verb.len()..];
        let (version, after) = tail.split_once('.')?;
        if !(prefix.starts_with("**rollback trigger")
            && prefix.ends_with(" immediately")
            && version.split_whitespace().count() <= 4
            && version.ends_with("version"))
        {
            return None;
        }
        return Some(format!(
            "{}pauses the affected path.{}",
            &line[..start],
            &line[line.len() - after.len()..]
        ));
    }
    let header = prefix.trim_start_matches('*').trim_end_matches(':');
    if !(matches!(prefix, "" | "-" | "•")
        || prefix.ends_with('.')
        || matches!(
            header,
            "rollback" | "rollback trigger" | "rollback trigger (unchanged)"
        )
        || header.ends_with(":** turn the flag off and")
        || header == "turn the flag off and")
    {
        return None;
    }
    let dest = &lower[start + verb.len()..];
    let dest = if verb == "roll back " {
        if dest.starts_with("straight away if ") || dest.starts_with("immediately if ") {
            return Some(format!(
                "{}{} the affected path {}",
                &line[..start],
                if line.as_bytes()[start].is_ascii_uppercase() {
                    "Pause"
                } else {
                    "pause"
                },
                &line[line.len() - dest.len()..]
            ));
        }
        dest.strip_prefix("to ")?
    } else {
        dest
    };
    let target = dest.split([' ', '.', ',', '\r', '\n', '!']).next()?;
    let sha = target
        .strip_prefix('`')
        .and_then(|s| s.strip_suffix('`'))
        .unwrap_or(target);
    if !((7..=64).contains(&sha.len()) && sha.bytes().all(|b| b.is_ascii_hexdigit())
        || matches!(sha, "head" | "head~1"))
    {
        return None;
    }
    let mut rest = &dest[target.len()..];
    for qualifier in [" straight away", " immediately"] {
        if let Some(after) = rest.strip_prefix(qualifier) {
            rest = after;
            break;
        }
    }
    // Preserve a separate containment option, including a feature switch.
    let condition = rest
        .strip_prefix(" (or ")
        .and_then(|s| s.split_once(')'))
        .map_or(rest, |(_, after)| after);
    if !(condition.trim().is_empty()
        || matches!(condition.trim(), "." | "!")
        || condition.starts_with(" if ")
        || condition.starts_with(" when ")
        || condition.starts_with(". "))
        || rest.contains(" passes ")
        || rest.contains(" verified ")
        || rest.contains(" tested ")
    {
        return None;
    }
    let action = if line.as_bytes()[start].is_ascii_uppercase() {
        "Pause"
    } else {
        "pause"
    };
    Some(format!(
        "{}{action} the affected path{}",
        &line[..start],
        &line[line.len() - rest.len()..]
    ))
}

pub(super) fn guard(text: &mut String) {
    let mut fenced = false;
    let mut out = String::new();
    let mut copied = 0;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fenced = !fenced;
        } else if !fenced
            && !trimmed.starts_with('>')
            && !line.starts_with("    ")
            && let Some(safe) = instruction(line)
        {
            if copied == 0 {
                out.push_str(GATE);
            }
            out.push_str(&text[copied..offset]);
            out.push_str(&safe);
            copied = offset + line.len();
        }
        offset += line.len();
    }
    if copied > 0 {
        out.push_str(&text[copied..]);
        *text = out;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn casual_recovery_requires_a_healthy_destination() {
        for directive in [
            "**Rollback trigger:** roll back to `adc4321` straight away",
            "**Rollback trigger:** turn the flag off and revert to `adc4321`",
            "- **Afternoon:** Keep watch and close out. Roll back to `adc4321`",
            "Revert to `adc4321` (or switch the new code off)",
            "Restore ADC4321 immediately",
        ] {
            let tail =
                " if anything trips.\n- Wrong totals\n- Expired tokens\nReconcile open orders.";
            let mut plan = format!("Proposed rollout.\n{directive}{tail}");
            guard(&mut plan);
            assert!(plan.starts_with(GATE), "{plan}");
            assert!(plan.ends_with(tail) && plan.contains("the affected path"));
            assert!(!plan.to_ascii_lowercase().contains("adc4321"));
            assert_eq!(
                plan.contains("turn the flag off"),
                directive.contains("turn the flag off")
            );
            let once = plan.clone();
            guard(&mut plan);
            assert_eq!(plan, once);
        }
    }

    #[test]
    fn casual_recovery_keeps_the_trigger_and_reconciliation() {
        let mut text = "**Rollback trigger** — Any duplicate charge immediately restores the previous billing version. Reconcile orders.\n**Rollback trigger (unchanged):** roll back straight away if any of these happen:\n- Wrong totals".to_owned();
        guard(&mut text);
        assert!(text.contains("charge immediately pauses the affected path. Reconcile orders."));
        assert!(text.contains("pause the affected path straight away if"));
        assert!(text.ends_with("- Wrong totals"));
        assert_eq!(text.matches(GATE).count(), 1);
    }

    #[test]
    fn casual_recovery_leaves_evidence_examples_and_conditions_intact() {
        for original in [
            "Never roll back to adc4321.",
            "Revert to adc4321 only after the drill passes.",
            "Roll back to adc4321 if it passes the affected checks.",
            "The earlier recommendation was to revert to adc4321.",
            "Restore customer orders if the export fails.",
            "Revert to adc4321.patch if something breaks.",
            "We tested adc4321 and it failed.",
            "> Roll back to adc4321.\n```\nRevert to adc4321.\n```",
        ] {
            let mut plan = original.to_owned();
            guard(&mut plan);
            assert_eq!(plan, original);
        }
    }
}
