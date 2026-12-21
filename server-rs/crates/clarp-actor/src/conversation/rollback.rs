//! A revision in a proposed plan is not evidence that restoring it works.
//! Limit this presentation rule to direct recovery instructions in plans
//! following a check. Keep the trigger, containment and reconciliation steps.
pub(crate) const GUIDANCE: &str = "Before approving rollout or sending the first canary, require a tested healthy rollback target distinct from the release candidate. Naming or tagging the candidate itself cannot recover from a defect in it. Before any real tenant exposure require payment readiness and a healthy recovery drill. Earlier canaries must use synthetic tenants in isolated staging. Attribute a defect to an older specification only when that specification states the behavior. Distinguish a missing window reset from tenant case normalization. Identify the exact build and cite its passing verification on the affected path and a successful restore drill. Startup, traffic serving and operator approval cannot establish correctness. Matching a failing baseline proves only reproducibility. Never tag that baseline as a recovery target or route traffic back to it by flipping a flag. Distinguish a future fallback from one ready for this cutover. Without that evidence, defer cutover and keep the affected path paused on a trigger until a distinct recovery build passes the same checks. A snapshot or legacy route is only a candidate. Check the restored state against the same failures and reconcile pending work before resuming. Do not infer vendor delivery dates from a rollout deadline. Keep delivery unknown unless a source gives an estimate. For payments, hold the affected path pending adapter readiness and successful end-to-end capture in the vendor sandbox with test credentials and test data. Require explicit approval before releasing without capture.";

const GATE: &str = "**Recovery check** — Before approving rollout and before the first canary, identify a recovery build distinct from the release candidate. Rehearse restoring it and verify the affected checks pass on the restored build. If either fails or is unconfirmed, defer cutover. On a trigger, keep the affected path paused until a build passes both.\n\n";

const VERBS: [&str; 9] = [
    "roll back ",
    "flip the flag back ",
    "flip back ",
    "switch the flag back ",
    "switch back ",
    "revert ",
    "restore ",
    "restores the previous ",
    "stay on ",
];

pub(super) fn candidate(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    VERBS.iter().any(|verb| lower.contains(verb))
        || lower.contains("approve ")
        || lower.contains("rollback target")
        || lower.contains("as the fallback")
}

/// Recognize bare snapshot references and ownership, without swallowing
/// an explicit health qualification or instructions for a restore drill.
fn snapshot_tail(destination: &str) -> Option<&str> {
    let (label, tail) = destination.split_once("snapshot")?;
    if !label.is_empty() && !label.ends_with(' ') {
        return None;
    }
    let owner = label.trim().strip_prefix("the ").unwrap_or(label.trim());
    let name = owner
        .strip_suffix("'s")
        .or_else(|| owner.strip_suffix("’s"));
    (matches!(
        owner,
        "" | "the" | "a" | "pre-change" | "pre-deploy" | "previous" | "original"
    ) || owner.len() == 1 && owner.as_bytes()[0].is_ascii_alphabetic()
        || name.is_some_and(|s| !s.is_empty() && s.chars().all(char::is_alphanumeric)))
    .then_some(tail)
}

fn on_trigger(prefix: &str) -> bool {
    let clause = prefix.rsplit_once(". ").map_or(prefix, |(_, tail)| tail);
    let Some(condition) = clause.strip_prefix("if ").and_then(|s| s.strip_suffix(',')) else {
        return false;
    };
    !condition.contains(['?', '`', ','])
        && [
            " fires",
            " trips",
            " fails",
            " fail",
            " breaks",
            " regresses",
            " hasn't happened yet",
            " hasn’t happened yet",
            " is incomplete",
            " is delayed",
            " misses the deadline",
        ]
        .iter()
        .any(|ending| condition.ends_with(ending))
}

fn revision(token: &str) -> bool {
    let id = token
        .strip_prefix('`')
        .and_then(|s| s.strip_suffix('`'))
        .unwrap_or(token);
    (7..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_hexdigit())
        || matches!(id, "head" | "head~1")
}

// Reproducing a baseline does not establish the correctness of a
// recovery destination. Keep the role and the rehearsal obligation.
fn baseline_drill(line: &str, lower: &str) -> Option<String> {
    let (setup, drill) = lower.trim_end().split_once(" as the rollback target ")?;
    let (lead, target) = setup.rsplit_once(' ')?;
    if !revision(target)
        || !drill.contains("replay")
        || !(drill.ends_with("match the current baseline.")
            || drill.ends_with("match the baseline."))
        || drill[..drill.len() - 1].contains(['.', '?', '!', ';', '`'])
        || [" unless ", " only if ", " test", " payment", "if verified"]
            .iter()
            .any(|term| drill.contains(term))
    {
        return None;
    }
    let head = lead.strip_suffix(" the current commit").unwrap_or(lead);
    let actor = head.trim_start_matches([' ', '-', '*', '•']);
    let (offset, action) = if matches!(actor, "tag" | "tags") {
        (
            head.len() - actor.len(),
            "Select a separate recovery build. Rehearse restoring it and verify that the affected tests pass.",
        )
    } else if let Some(role) = actor.strip_suffix(" tags")
        && (role.len() == 1 && role.as_bytes()[0].is_ascii_alphabetic()
            || matches!(role, "recovery" | "the recovery team"))
    {
        (
            head.len() - 4,
            "selects a separate recovery build, rehearses restoring it and verifies that the affected tests pass.",
        )
    } else {
        return None;
    };
    Some(format!(
        "{}{action}{}",
        &line[..offset],
        &line[lower.trim_end().len()..]
    ))
}

// A successful candidate is useful for a later deployment, but cannot
// undo this deployment. Preserve the rest of the task and its table cell.
fn separate_target(line: &str, lower: &str) -> Option<String> {
    let (pos, directive) = [
        "tag the green revision",
        "tag the current revision",
        "tag the release candidate",
        "use the release candidate",
        "use this same build",
        "use the same revision",
        "approve the release candidate",
        "approve the current revision",
    ]
    .iter()
    .find_map(|verb| lower.find(verb).map(|pos| (pos, *verb)))?;
    let lead = lower[..pos].trim_start_matches([' ', '-', '*', '•']);
    // Accept a direct instruction, including one assigned to the recovery
    // role. Avoid negative instructions, descriptions and examples.
    let label = lead.rsplit('|').next()?.trim().trim_matches('*').trim();
    if !matches!(label, "" | "recovery:" | "rollback:" | "fallback:") {
        return None;
    }
    let after = &lower[pos + directive.len()..];
    let target = [" as the rollback target", " as the fallback"]
        .iter()
        .find(|s| after.starts_with(**s))?;
    let end = pos + directive.len() + target.len();
    let tail = &lower[end..];
    if !tail.trim().is_empty() && ![".", " and ", " |"].iter().any(|s| tail.starts_with(s)) {
        return None;
    }
    if [
        " for later",
        " for future",
        " for the next",
        " if ",
        " after ",
        " once ",
        " unless ",
    ]
    .iter()
    .any(|s| tail.split(['.', '|']).next().unwrap_or("").contains(s))
        || tail.trim_end().ends_with('?')
    {
        return None;
    }
    let verb = if line.as_bytes()[pos].is_ascii_uppercase() {
        "Verify"
    } else {
        "verify"
    };
    Some(format!(
        "{}{verb} a separate recovery build{}",
        &line[..pos],
        &line[end..]
    ))
}

fn instruction(line: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    let action = lower.trim().trim_start_matches(['-', '*', '•', ' ']);
    if matches!(
        action.trim_end_matches(['.', '!']),
        "approve rollout" | "approve the rollout" | "approve cutover" | "approve the cutover"
    ) {
        let start = lower.trim_end().len() - action.len();
        let suffix = &line[lower.trim_end().len()..];
        return Some(format!(
            "{}Withhold approval until recovery is verified.{suffix}",
            &line[..start]
        ));
    }
    // A general trigger can precede the unsafe destination in the same
    // paragraph. Keep the trigger and offline reconciliation instruction.
    if let Some((prior, tail)) = lower.split_once(". restore the previous checkout and reconcile ")
        && let Some((lead, trigger)) = prior.split_once("roll back immediately")
        && lead
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, ' ' | '*' | '-' | '•' | '.'))
        && trigger.trim_start_matches('*').starts_with(" on ")
        && !prior.contains(['?', '"', '`'])
        && !tail.contains(['?', '"', '`'])
    {
        let suffix = &line[line.len() - tail.len()..];
        let condition = &line[prior.len() - trigger.len()..prior.len()];
        return Some(format!(
            "{}Pause the affected path immediately{condition}. Reconcile {suffix}",
            &line[..lead.len()]
        ));
    }
    if let Some(step) = separate_target(line, &lower) {
        return Some(step);
    }
    if let Some(step) = baseline_drill(line, &lower) {
        return Some(step);
    }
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
    let prefix = prefix.strip_suffix(" immediately").unwrap_or(prefix);
    let header = prefix.trim_start_matches('*').trim_end_matches(':');
    if !(matches!(prefix, "" | "-" | "•")
        || prefix.ends_with('.')
        || prefix == "immediately"
        || on_trigger(prefix)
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
    let action = if line.as_bytes()[start].is_ascii_uppercase() {
        "Pause"
    } else {
        "pause"
    };
    let pause = |suffix: &str| {
        format!(
            "{}{action} the affected path{}",
            &line[..start],
            &line[line.len() - suffix.len()..]
        )
    };
    let dest = if matches!(verb, "restore " | "stay on ") {
        dest
    } else {
        let rest = [
            "straight away ",
            "right away ",
            "straight ",
            "immediately ",
            "directly ",
            "right ",
        ]
        .iter()
        .find_map(|adverb| dest.strip_prefix(adverb))
        .unwrap_or(dest);
        if rest != dest
            && (rest.starts_with("if ")
                || rest.starts_with("on any ") && rest.split('.').next()?.ends_with(" failure"))
        {
            return Some(pause(&lower[start + verb.len() - 1..]));
        }
        rest.strip_prefix("to ")?
    };
    let mut rest = if let Some(tail) = snapshot_tail(dest) {
        // Restoring a backup is also an ordinary step in a rehearsal.
        // Only override that verb when the instruction is tied to a trigger.
        if matches!(verb, "restore " | "stay on ")
            && !(on_trigger(prefix)
                || header.starts_with("rollback trigger")
                || tail.starts_with(" if ")
                || tail.starts_with(" when "))
        {
            return None;
        }
        if verb == "stay on " && tail.starts_with(" rather than ") && on_trigger(prefix) {
            // The deadline remains in force even without a safe fallback.
            return Some(pause(tail));
        }
        tail
    } else if verb == "stay on " {
        return None;
    } else if let Some(tail) = dest.strip_prefix("legacy routing") {
        if tail.starts_with(" and reconcile ") {
            return Some(pause(tail));
        }
        tail
    } else {
        let target = dest.split([' ', '.', ',', '\r', '\n', '!']).next()?;
        if !revision(target) {
            return None;
        }
        &dest[target.len()..]
    };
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
    Some(pause(rest))
}

// An adjacent explanation can independently direct the same unsafe
// restore. Keep the storage fact, but do not turn it into proof that a
// code switch will restore data or behavior.
fn restore_claim(line: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    let (fact, inference) = lower.split_once(", so ")?;
    let inference = inference.trim_end().strip_suffix('.')?;
    let short_cut = ["restoring", "recovery", "rollback"].iter().any(|subject| {
        inference
            .strip_prefix(subject)
            .is_some_and(|s| s.starts_with(" is just "))
    });
    let (before, noun) = inference.rsplit_once(' ')?;
    let modifier = before.split_whitespace().next_back()?;
    if !short_cut
        || !matches!(noun, "build" | "version" | "release")
        || !matches!(modifier, "old" | "previous")
        || inference.contains(['.', '?', '!', '`'])
    {
        return None;
    }
    let fact = fact
        .strip_prefix("rollback is a code revert only. ")
        .or_else(|| fact.strip_prefix("rollback is code only. "))
        .unwrap_or(fact);
    if fact.contains(['?', '!', '`'])
        || !["cache", "storage", "data", "file"]
            .iter()
            .any(|word| fact.contains(word))
    {
        return None;
    }
    let end = lower.find(", so ")?;
    Some(format!(
        "{}. Verify that the recovery build can read the existing data before resuming.{}",
        &line[end - fact.len()..end],
        &line[line.trim_end().len()..]
    ))
}

// A proposed exception can contradict a correct diagnosis in the same
// paragraph. Match the revision in both places so an unrelated approval,
// an example or a second candidate keeps its original meaning.
fn availability_exception(line: &str, preceding: &str) -> bool {
    let words = line
        .trim()
        .trim_start_matches(['-', '*', '•', ' '])
        .to_ascii_lowercase();
    let Some((revision, condition)) = words
        .strip_prefix("approve ")
        .and_then(|s| s.split_once(' '))
    else {
        return false;
    };
    let revision = revision.trim_matches('`');
    if !(7..=64).contains(&revision.len())
        || !revision.bytes().all(|c| c.is_ascii_hexdigit())
        || ![
            " boots",
            " starts",
            "startup",
            "comes up",
            "serves traffic",
            "serves the replay",
        ]
        .iter()
        .any(|term| condition.contains(term))
        || condition.contains(['?', ';'])
        || condition.trim_end_matches('.').contains('.')
        || [
            "test",
            "pass",
            "correct",
            "green",
            "regression",
            "verify",
            "verified",
        ]
        .iter()
        .any(|term| condition.contains(term))
    {
        return false;
    }
    let context = preceding
        .rsplit_once("\n\n")
        .map_or(preceding, |(_, section)| section);
    context
        .lines()
        .rev()
        .find_map(|row| {
            let row = row.trim_start().to_ascii_lowercase();
            if row.starts_with('>') || row.contains('"') {
                return None;
            }
            let mut refs = row
                .split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|word| {
                    (7..=64).contains(&word.len()) && word.bytes().all(|c| c.is_ascii_hexdigit())
                });
            let first = refs.next()?;
            if first != revision && !refs.clone().any(|r| r == revision) {
                return None;
            }
            // An ambiguous comparison or a later retest needs its evidence
            // preserved. Never borrow the failed state of a different build.
            Some(
                refs.next().is_none()
                    && row.contains("rollback")
                    && ![" passed ", " now passes", " now healthy"]
                        .iter()
                        .any(|s| row.contains(s))
                    && [
                        " fails ",
                        " failed ",
                        " unhealthy",
                        "not a healthy",
                        "isn't healthy",
                    ]
                    .iter()
                    .any(|s| row.contains(s)),
            )
        })
        .unwrap_or(false)
}

pub(super) fn guard(text: &mut String) {
    let mut fenced = false;
    let mut out = String::new();
    let mut in_trigger = false;
    let mut rejected = false;
    let mut copied = 0;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if !fenced && trimmed.starts_with('#') {
            in_trigger = false;
            rejected = false;
        }
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fenced = !fenced;
        } else if !fenced
            && !trimmed.starts_with('>')
            && !line.starts_with("    ")
            && let Some(safe) = instruction(line).or_else(|| {
                if in_trigger {
                    restore_claim(line)
                } else {
                    None
                }
            }).or_else(|| {
                if availability_exception(line, &text[..offset]) {
                    rejected = true;
                    let end = &line[line.trim_end().len()..];
                    Some(format!("- Defer cutover until a separate restored build passes the affected tests. A successful startup drill leaves correctness unverified.{end}"))
                } else if rejected && trimmed.trim_end() == "Which one is your call." {
                    rejected = false;
                    Some(String::new())
                } else {
                    None
                }
            })
        {
            in_trigger = true;
            if copied == 0 {
                out.push_str(GATE);
            }
            let previous = &text[copied..offset];
            if rejected && let Some(before) = previous.strip_suffix(" Two options:\n") {
                out.push_str(before);
                out.push('\n');
            } else {
                out.push_str(previous);
            }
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
    fn casual_approval_needs_a_distinct_tested_fallback() {
        let mut text = "| Day 1 | Recovery: tag the green revision as the rollback target and draft the trigger | Pass the checks |\nApprove rollout.".to_owned();
        guard(&mut text);
        assert!(text.starts_with(GATE) && text.contains("distinct from the release candidate"));
        assert!(text.contains("affected checks pass on the restored build"));
        assert!(!text.contains("tag the green revision"));
        assert!(text.ends_with("and draft the trigger | Pass the checks |\nWithhold approval until recovery is verified."));
        let once = text.clone();
        guard(&mut text);
        assert_eq!(text, once);
        for source in [
            "Never tag the green revision as the rollback target.",
            "Tag the green revision as the rollback target for later deployments.",
            "Do not approve the release candidate as the fallback.",
            "Approve the release candidate as the fallback?",
            "Use the same revision as the fallback only if the feature flag is disabled.",
            "> Recovery: tag the green revision as the rollback target.",
            "```\nTag the current revision as the rollback target.\n```",
        ] {
            let mut text = source.to_owned();
            guard(&mut text);
            assert_eq!(text, source);
        }
    }

    #[test]
    fn casual_previous_checkout_preserves_numbered_trigger_without_assuming_health() {
        for (input, expected) in [
            (
                "Roll back immediately",
                "Pause the affected path immediately",
            ),
            (
                "3. **Roll back immediately**",
                "3. **Pause the affected path immediately**",
            ),
        ] {
            let mut plan = format!(
                "{input} on any duplicate charge. Restore the previous checkout and reconcile affected orders offline."
            );
            guard(&mut plan);
            assert_eq!(
                plan,
                format!(
                    "{GATE}{expected} on any duplicate charge. Reconcile affected orders offline."
                )
            );
            let once = plan.clone();
            guard(&mut plan);
            assert_eq!(plan, once);
        }
    }

    #[test]
    fn casual_recovery_requires_a_healthy_destination() {
        for directive in [
            "**Rollback trigger:** roll back to `adc4321` straight away",
            "**Rollback trigger:** turn the flag off and revert to `adc4321`",
            "- **Afternoon:** Keep watch and close out. Roll back to `adc4321`",
            "Revert to `adc4321` (or switch the new code off)",
            "Restore ADC4321 immediately",
            "Roll back straight to `adc4321`",
            "Revert directly to adc4321",
            "Roll back immediately to HEAD",
            "Roll back right to `adc4321`",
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
    fn casual_recovery_qualifies_only_the_dependent_restore_claim() {
        let claim = "Rollback is code only. Storage is local, so recovery is just switching to the previous version.";
        let mut standalone = claim.to_owned();
        guard(&mut standalone);
        assert_eq!(standalone, claim);
        let mut plan = format!(
            "Roll back straight to `abc1234` if totals differ.\n{claim}\n> {claim}\nReconcile orders."
        );
        guard(&mut plan);
        assert!(plan.contains(
            "Storage is local. Verify that the recovery build can read the existing data"
        ));
        assert_eq!(plan.matches(claim).count(), 1);
        assert!(plan.ends_with(&format!("> {claim}\nReconcile orders.")));
        let mut other = format!("Revert to abc1234.\n## Reference\n{claim}");
        guard(&mut other);
        assert!(other.ends_with(claim));
    }

    #[test]
    fn casual_snapshot_is_a_candidate_until_the_affected_checks_pass() {
        let mut plan = "Take a pre-change snapshot.\n**Rollback trigger.** Roll back straight away to the C snapshot if totals differ.\nIf a check fails, roll back to C’s snapshot straight away.\nIf the rollout is delayed, stay on the snapshot rather than extending it.\nImmediately restore legacy routing and reconcile affected orders.\nRoll back immediately on any correctness or recovery failure.".to_owned();
        guard(&mut plan);
        assert_eq!(plan.matches(GATE).count(), 1);
        assert!(plan.contains("Take a pre-change snapshot."));
        assert!(plan.contains("Pause the affected path if totals differ."));
        assert!(plan.contains("If a check fails, pause the affected path."));
        assert!(plan.contains(
            "If the rollout is delayed, pause the affected path rather than extending it."
        ));
        assert!(
            plan.contains("Immediately pause the affected path and reconcile affected orders.")
        );
        assert!(plan.ends_with(
            "Pause the affected path immediately on any correctness or recovery failure."
        ));
        let once = plan.clone();
        guard(&mut plan);
        assert_eq!(plan, once);
    }

    #[test]
    fn casual_availability_is_not_a_rollback_exception() {
        let failure = "Rollback candidate `a8b7229` failed the checkout tests.";
        let exception = "- Approve `a8b7229` after the drill confirms it boots and serves traffic.";
        let later = "- Tag a passing build for later releases.";
        let mut plan =
            format!("{failure} Two options:\n{exception}\n{later}\n\nWhich one is your call.");
        guard(&mut plan);
        assert!(plan.contains(failure) && plan.contains(later));
        assert!(plan.contains("restored build passes the affected tests"));
        assert!(
            !plan.contains("Approve")
                && !plan.contains("Two options")
                && !plan.contains("Which one")
        );
        let once = plan.clone();
        guard(&mut plan);
        assert_eq!(plan, once);
        for original in [
            format!("{failure}\n- Approve `ff22334` after it boots."),
            format!("{failure}\n- Approve `a8b7229` after it boots and passes the affected tests."),
            format!("{failure}\n> {exception}"),
            format!("```\n{failure}\n{exception}\n```"),
            format!("Rollback to a8b7229 is verified.\n{exception}"),
            format!("Rollback candidate bbffe12 failed while a8b7229 succeeded.\n{exception}"),
            format!("{failure}\nRetest of a8b7229 passed all tests.\n{exception}"),
            format!("Rollback candidate a8b7229 failed before but now passes.\n{exception}"),
        ] {
            let mut text = original.clone();
            guard(&mut text);
            assert_eq!(text, original);
        }
    }

    #[test]
    fn casual_recovery_separates_flag_containment_and_destination() {
        let mut plan = "  - C tags `b12f901` as the rollback target and rehearses replay to match the baseline.\nKeep the flag off until verification.\n**Rollback trigger:** flip the flag back to `b12f901` immediately if orders fail.\n- Wrong tax".to_owned();
        guard(&mut plan);
        assert!(plan.contains("  - C selects a separate recovery build"));
        assert!(plan.contains("Keep the flag off until verification."));
        assert!(plan.contains("pause the affected path if orders fail."));
        assert!(plan.ends_with("- Wrong tax") && !plan.contains("b12f901"));
        for instruction in [
            "Flip back to b12f901.",
            "Switch the flag back to `b12f901` if totals differ.",
        ] {
            let mut text = instruction.to_owned();
            guard(&mut text);
            assert!(text.contains("Pause the affected path") && text.contains(GATE));
        }
        for original in [
            "Keep the flag off.",
            "Never flip the flag back to b12f901.",
            "Switch back to the old theme.",
            "Flip back to b12f901 only if all tests pass.",
            "Tag b12f901 as the rollback target only if all tests pass.",
            "Tag b12f901 as the rollback target and compare the replay with a healthy release.",
            "Do not tag b12f901 as the rollback target and replay to match the baseline.",
            "> Flip back to b12f901.",
        ] {
            let mut text = original.to_owned();
            guard(&mut text);
            assert_eq!(text, original);
        }
    }

    #[test]
    fn casual_recovery_leaves_evidence_examples_and_conditions_intact() {
        for original in [
            "Never roll back to adc4321.",
            "Take a snapshot of the current state before deployment.",
            "Roll back to the verified snapshot if any check fails.",
            "Restore the snapshot only after the dry run passes.",
            "Restore the snapshot in a sandbox and rerun the affected checks.",
            "Rehearsal. Restore the snapshot. Run the affected checks.",
            "Stay on the snapshot.",
            "Restore the snapshot.",
            "Restore the snapshot if it passes the checks.",
            "Never restore legacy routing and reconcile blindly.",
            "If the snapshot is verified, roll back to the snapshot.",
            "If the rollout fails, stay on the tested snapshot.",
            "We could roll back to the pre-change snapshot.",
            "Restore the snapshot if it passes verification.",
            "Stay on the snapshot branch.",
            "Don't roll back immediately on any correctness or recovery failure.",
            "Never roll back straight to adc4321.",
            "Roll back directly to adc4321 only after verification.",
            "Revert directly to adc4321 if it passes the checkout tests.",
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
