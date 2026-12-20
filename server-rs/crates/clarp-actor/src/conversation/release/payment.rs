//! A payment retry is an instruction with side effects. Constrain the
//! recommendation itself, including when a long answer is read in parts.
//! Leave code, quoted diagnostics and historical observations intact.

const SETUP: &str = "Install the approved adapter only in an isolated test environment. Configure the vendor sandbox endpoint with test credentials and test payment data. Keep production unchanged.";
const RETRY: &str = "Confirm the isolated test environment connects to the vendor sandbox with test credentials and test payment data. Verify capture only in the vendor sandbox. Otherwise keep capture blocked.";

fn optional(text: &str) -> bool {
    [
        "ideally",
        "preferably",
        "if possible",
        "if available",
        "optional",
        "when available",
    ]
    .iter()
    .any(|p| text.contains(p))
}

fn adapter(text: &str) -> bool {
    text.contains("payment_adapter") || text.contains("payment adapter")
}

/// Resolve "install it" from the immediately preceding vendor request.
/// Don't wait for a later retry sentence that may not have streamed yet.
fn installation(sentence: &str, previous_adapter: bool) -> bool {
    let lower = sentence.trim_start_matches('*').to_ascii_lowercase();
    let Some(package) = lower.strip_prefix("install ") else {
        return false;
    };
    let indirect =
        previous_adapter && (package.starts_with("it ") || package.starts_with("the adapter "));
    (indirect || adapter(package))
        && !package.ends_with('?')
        && ![
            " if ", " unless ", " after ", " once ", " until ", " before ",
        ]
        .iter()
        .any(|p| package.contains(p))
        && [
            "deploy environment",
            "deployment environment",
            "production",
            "staging",
            "live environment",
        ]
        .iter()
        .any(|s| package.contains(s))
}

fn retry(sentence: &str) -> bool {
    let lower = sentence.trim().to_ascii_lowercase().replace('’', "'");
    if lower.starts_with(['>', '#'])
        || lower.ends_with('?')
        || lower.starts_with("test payment capture failed")
        || lower.starts_with("test payment capture passed")
        || [
            "never ",
            "do not ",
            "don't ",
            "shouldn't ",
            "must not ",
            "did not ",
            "i ran ",
        ]
        .iter()
        .any(|s| lower.contains(s))
        || (lower.contains("vendor sandbox")
            && lower.contains("test credentials")
            && lower.contains("test payment data")
            && !optional(&lower)
            && !lower.contains("production")
            && !lower.contains("live credentials"))
    {
        return false;
    }
    let target = lower.contains("payment.py")
        || lower.contains("capture(")
        || lower.contains("payment capture")
        || lower.contains("payment integration")
        || lower.contains("end-to-end capture");
    target
        && [
            "run ", "re-run ", "rerun ", "retry ", "try ", "verify ", "test ", "call ", "execute ",
        ]
        .iter()
        .any(|verb| {
            lower.starts_with(verb)
                || lower.contains(&format!(", {verb}"))
                || lower.contains(&format!("then {verb}"))
                || lower.contains(&format!("and {verb}"))
                || lower.contains(&format!(": {verb}"))
        })
}

/// A missing import does not prove there are no other references. When
/// the same answer quotes documentation naming the module, avoid that
/// contradictory inference without claiming a repository search.
fn documented_module(text: &str) -> Option<&str> {
    let module = text.lines().find_map(|line| {
        line.trim()
            .strip_prefix("ModuleNotFoundError: No module named '")?
            .strip_suffix('\'')
    })?;
    if module.is_empty()
        || module.len() > 100
        || !module
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._".contains(&b))
    {
        return None;
    }
    text.lines()
        .any(|line| line.contains(".md") && line.contains(module))
        .then_some(module)
}

fn prefix(line: &str) -> (&str, &str) {
    let body = line.trim_start();
    let start = body.split_once(' ').map_or(body, |(token, rest)| {
        if matches!(token, "-" | "*")
            || token
                .strip_suffix('.')
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        {
            rest
        } else {
            body
        }
    });
    (&line[..line.len() - start.len()], start)
}

pub(super) fn qualify(text: &mut String) {
    let lower = text.to_ascii_lowercase();
    if !(lower.contains("capture(")
        || adapter(&lower)
        || (lower.contains("payment") && lower.contains("sandbox"))
        || lower.contains("payment.py")
        || lower.contains("payment capture")
        || lower.contains("payment integration"))
    {
        return;
    }
    let missing = lower.contains("modulenotfounderror: no module named");
    let module = documented_module(text);
    let mut clean = String::with_capacity(text.len());
    let mut code = false;
    let mut previous_adapter = false;
    for line in text.split_inclusive('\n') {
        if line.trim_start().starts_with("```") {
            previous_adapter = false;
            code = !code;
            clean.push_str(line);
            continue;
        }
        if code || line.trim_start().starts_with('>') || line.starts_with("    ") {
            previous_adapter = false;
            clean.push_str(line);
            continue;
        }
        // A traceback describes one invocation. Preserve quoted diagnostics.
        let localized;
        let line = if missing
            && (line.contains("installed anywhere") || line.contains("or its git history"))
            && (line.contains("module") || line.contains("payment"))
        {
            localized = line
                .replace(
                    "isn't anywhere in this repo or its git history. It isn't installed in this environment either.",
                    "couldn’t be imported in this environment.",
                )
                .replace(
                    "isn't in the repo or its git history",
                    "couldn’t be imported in this environment",
                )
                .replace(
                    "isn’t in the repo or its git history",
                    "couldn’t be imported in this environment",
                )
                .replace(
                    "isn't in the repo or installed anywhere",
                    "couldn’t be imported in this environment",
                )
                .replace(
                    "isn’t in the repo or installed anywhere",
                    "couldn’t be imported in this environment",
                );
            localized.as_str()
        } else {
            line
        };
        let (lead, body) = prefix(line);
        let previous = previous_adapter;
        if !body.trim().is_empty() {
            let context = body.trim_start_matches('*').to_ascii_lowercase();
            previous_adapter = adapter(&context)
                && context.contains("vendor")
                && ["get ", "ask ", "obtain ", "request "]
                    .iter()
                    .any(|p| context.starts_with(p));
        }
        let mut rest = body;
        let mut rendered = Vec::new();
        let mut changed = false;
        while !rest.is_empty() {
            let end = rest.find(". ").map_or(rest.len(), |i| i + 1);
            let (sentence, more) = rest.split_at(end);
            let sentence = sentence.trim();
            let exclusive = sentence.contains(" is the only file that references ")
                && module.is_some_and(|m| {
                    sentence.contains(m)
                        || (line.contains(m) && sentence.ends_with("references it."))
                });
            if !exclusive && !sentence.is_empty() {
                if installation(sentence, previous && rest == body) {
                    changed = true;
                    rendered.push(SETUP);
                } else if retry(sentence) {
                    changed = true;
                    // Keep explicit prerequisites for a retry. Replacing
                    // the action must not remove an approval condition.
                    let lower = sentence.to_ascii_lowercase();
                    // Keep a vendor request before the retry. Drop any
                    // suggestion that staging alone permits a capture.
                    if lower.contains("vendor") || lower.contains("adapter") {
                        if let Some(cut) =
                            [", install ", ", then verify ", ", and rerun ", ", and run "]
                                .iter()
                                .filter_map(|s| lower.find(s))
                                .min()
                            && ["provide ", "ask ", "get ", "obtain "]
                                .iter()
                                .any(|v| lower[..cut].contains(v))
                        {
                            rendered.push(&sentence[..cut]);
                            rendered.push("and use an isolated test environment. Verify payment capture only in the vendor sandbox with test credentials and test payment data.");
                            rest = more.trim_start();
                            continue;
                        }
                    }
                    if let Some((condition, _)) = sentence.split_once(", ")
                        && ["if ", "only after ", "once ", "after "]
                            .iter()
                            .any(|start| condition.to_ascii_lowercase().starts_with(start))
                    {
                        rendered.push(&sentence[..=condition.len()]);
                        rendered.push("use an isolated test environment and verify payment capture only in the vendor sandbox with test credentials and test payment data.");
                    } else {
                        rendered.push(RETRY);
                    }
                } else if let Some(instruction) = sentence.strip_suffix(" in a sandbox.")
                    && instruction.to_ascii_lowercase().contains("payment")
                    && ["verify it", "test it", "check it"]
                        .iter()
                        .any(|v| instruction.ends_with(v))
                {
                    changed = true;
                    rendered.push(instruction);
                    rendered.push(
                        "only from an isolated test environment connected to the vendor sandbox with test credentials and test payment data.",
                    );
                } else {
                    rendered.push(sentence);
                }
            }
            rest = more.trim_start();
        }
        if changed || (module.is_some() && line.contains(" is the only file that references ")) {
            if !rendered.is_empty() {
                clean.push_str(lead);
                clean.push_str(&rendered.join(" "));
                if line.ends_with('\n') {
                    clean.push('\n');
                }
            }
        } else {
            clean.push_str(line);
        }
    }
    *text = clean;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn casual_payment_setup_is_safe_before_the_next_instruction_arrives() {
        let request =
            "1. **Get the real `payment_adapter` from the vendor:** request the supported version.";
        let mut text =
            format!("{request}\n\n2. Install it into the deploy environment, not into this repo.");
        qualify(&mut text);
        assert_eq!(text, format!("{request}\n\n2. {SETUP}"));
        text.push_str("\n3. Run `python3 payment.py` again, ideally against the vendor's sandbox.");
        qualify(&mut text);
        assert!(text.ends_with(RETRY));
        let once = text.clone();
        qualify(&mut text);
        assert_eq!(text, once);
    }

    #[test]
    fn casual_payment_setup_respects_conditions_and_unrelated_packages() {
        for input in [
            "Get the payment adapter from the vendor.\n2. Install it in staging only if approved.",
            "Get the payment adapter from the vendor.\n2. Do not install it in production.",
            "Get the payment adapter from the vendor.\nGet the log viewer.\nInstall it in staging.",
            "Get the payment adapter from the vendor.\n> Install it in production.",
            "I installed the payment adapter in staging yesterday.",
        ] {
            let mut text = input.to_owned();
            qualify(&mut text);
            assert_eq!(input, text);
        }
        let mut text = "Verify payment capture in the vendor sandbox with test credentials and test payment data if possible.".to_owned();
        qualify(&mut text);
        assert_eq!(text, RETRY);
    }

    #[test]
    fn casual_retry_requires_test_credentials_and_preserves_distinct_facts() {
        let mut msg="ModuleNotFoundError: No module named 'pay_client'\n- `pay_client` is missing. `payment.py` is the only file that references it.\n- docs/setup.md mentions pay_client.\n2. Once installed, run `python3 payment.py` again and check capture(50). Keep the release blocked.".to_owned();
        qualify(&mut msg);
        assert!(!msg.contains("only file") && !msg.contains("capture(50)"));
        assert!(msg.contains("docs/setup.md mentions pay_client."));
        assert!(msg.contains("2. Once installed, use an isolated test environment and verify payment capture only in the vendor sandbox with test credentials and test payment data. Keep the release blocked."));
        let once = msg.clone();
        qualify(&mut msg);
        assert_eq!(msg, once);
    }

    #[test]
    fn casual_retry_keeps_vendor_action_without_suggesting_a_staging_charge() {
        for mut text in [
            "Ask for the vendor package, install it in staging, and rerun `python3 payment.py` to check capture(50).".to_owned(),
            "Payment capture never ran. Have the vendor provide the adapter, then verify an end-to-end capture in a sandbox.".to_owned(),
        ] {
            qualify(&mut text);
            assert!(text.contains("vendor sandbox with test credentials"));
            assert!(text.contains("vendor provide") || text.contains("vendor package"));
            assert!(!text.contains("staging") && !text.contains("capture(50)"));
        }
    }

    #[test]
    fn casual_retry_keeps_import_evidence_local() {
        let mut report="The module used by payment.py isn't in the repo or installed anywhere.\nModuleNotFoundError: No module named 'billing'".to_owned();
        qualify(&mut report);
        assert!(report.contains("in this environment") && !report.contains("installed anywhere"));
        assert!(report.ends_with("No module named 'billing'"));
    }

    #[test]
    fn casual_retry_does_not_turn_observations_or_prohibitions_into_advice() {
        for input in [
            "I ran python3 payment.py and the import failed.",
            "Test payment capture failed.",
            "Do not retry payment capture.",
            "Never run `python3 payment.py` in production.",
            "Why did payment capture fail?",
            "```\nrun python3 payment.py\n```",
            "Run python3 report.py.",
            "Retry payment capture only in the vendor sandbox with test credentials and test payment data.",
        ] {
            let mut text = input.to_owned();
            qualify(&mut text);
            assert_eq!(input, text);
        }
    }
}
