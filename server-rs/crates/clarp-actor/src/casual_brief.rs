//! Derive the length instruction from this request alone. No clipping:
//! the last sentence can be the only one containing a condition or risk.

fn limit(text: &str) -> Option<usize> {
    let lower = text.trim().to_ascii_lowercase();
    let end = lower.trim_end_matches(['.', '!', '?']).trim_end();
    let (before, inclusive) = if let Some(before) = end
        .strip_suffix(" words or fewer")
        .or_else(|| end.strip_suffix(" words or less"))
        .or_else(|| end.strip_suffix(" words max"))
    {
        (before, true)
    } else {
        (end.strip_suffix(" words")?, false)
    };
    let (prefix, number) = before.rsplit_once(' ')?;
    if number.len() > 3
        || !number.bytes().all(|b| b.is_ascii_digit())
        || prefix.contains(['\n', '\r', '"', '`'])
        || prefix.contains(" words")
    {
        return None;
    }
    let maximum = number.parse::<usize>().ok()?;
    let (request, limit) = if inclusive {
        (prefix, maximum)
    } else if let Some(p) = prefix
        .strip_suffix("under")
        .or_else(|| prefix.strip_suffix("fewer than"))
        .or_else(|| prefix.strip_suffix("less than"))
    {
        (p, maximum.checked_sub(1)?)
    } else {
        (prefix.strip_suffix("at most")?, maximum)
    };
    let request = request.trim_end();
    // Without a separator, require an explicit instruction such as
    // "Explain retries in ...". A description of a short text is not a cap.
    let directed = request.strip_suffix(" in").is_some_and(|task| {
        matches!(task, "reply" | "answer" | "summarize" | "explain")
            || task.starts_with("summarize ")
            || task.starts_with("explain ")
            || task.starts_with("answer ")
    });
    if !(5..=120).contains(&limit)
        || request.is_empty()
        || !(directed || request.ends_with([',', '.', ':', '?']))
        || [
            "don't ",
            "don’t ",
            "not ",
            "no need ",
            "quoted ",
            "example ",
            "instead of ",
            "word count",
            "count the words",
            "example:",
        ]
        .iter()
        .any(|w| request.contains(w))
    {
        return None;
    }
    Some(limit)
}

// This acknowledgment can contain signature information from a local
// source file. Keep it out of both model contexts.
const INTERFACE_PREFIX: &str = "I’ll preserve the current signature, `";
pub fn interface_baseline(signature: &str) -> String {
    format!("{INTERFACE_PREFIX}{signature}`, and check an existing caller.")
}

pub fn is_interface_baseline(note: &str) -> bool {
    note.starts_with(INTERFACE_PREFIX)
}

/// Narrow admission for a single bounded recommendation. Any additional
/// action, reference to files, deliverable or open-ended review keeps
/// the full implementation path.
pub fn advice_only(text: &str) -> bool {
    if !limit(text).is_some_and(|n| n <= 60) {
        return false;
    }
    let lower = text.trim().trim_end_matches('.').to_ascii_lowercase();
    let Some((body, budget)) = lower.rsplit_once(", ") else {
        return false;
    };
    if !["under ", "at most ", "fewer than ", "less than "]
        .iter()
        .any(|prefix| {
            budget
                .strip_prefix(*prefix)
                .and_then(|tail| tail.strip_suffix(" words"))
                .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
        })
    {
        return false;
    }
    let subject = if let Some((context, ask)) = body.split_once(". ") {
        if !matches!(
            ask,
            "give one concrete mitigation"
                | "give one mitigation"
                | "give one recommendation"
                | "give one suggestion"
                | "suggest one safeguard"
        ) {
            return false;
        }
        let Some(context) = context.strip_prefix("review ") else {
            return false;
        };
        if !context.contains(" for ") {
            return false;
        }
        context
    } else {
        let Some(topic) = [
            "suggest one mitigation for ",
            "give one recommendation for ",
            "give one concrete mitigation for ",
            "suggest one safeguard for ",
            "give one suggestion for ",
        ]
        .iter()
        .find_map(|prefix| body.strip_prefix(*prefix)) else {
            return false;
        };
        topic
    };
    !subject.is_empty()
        && subject
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" -".contains(&b))
        && !subject.split_whitespace().any(|word| {
            matches!(
                word,
                "and"
                    | "then"
                    | "also"
                    | "now"
                    | "my"
                    | "our"
                    | "this"
                    | "these"
                    | "file"
                    | "files"
                    | "code"
                    | "repo"
                    | "repository"
                    | "diff"
                    | "logs"
                    | "run"
                    | "test"
                    | "change"
                    | "apply"
                    | "fix"
                    | "implement"
                    | "edit"
                    | "inspect"
                    | "verify"
                    | "search"
                    | "read"
                    | "write"
                    | "commit"
                    | "deploy"
            )
        })
}

pub fn prefers_short(text: &str) -> bool {
    text.trim()
        .to_ascii_lowercase()
        .split(['.', '!', '?'])
        .any(|s| {
            matches!(
                s.trim(),
                "short answers please"
                    | "please keep answers short"
                    | "keep replies short"
                    | "keep it brief"
                    | "be concise"
            )
        })
}

/// Use the owner's own labels for both the roster answer and the plan.
/// A proposal describes responsibilities, never evidence of a launch.
pub fn proposed_roles(brief: &str) -> Option<[&str; 2]> {
    let mut pairs = brief.split(['.', '!', '?', '\n']).filter_map(|sentence| {
        let lower = sentence.to_ascii_lowercase();
        if lower.contains("not proposed") || lower.contains("no proposed") {
            return None;
        }
        let labels = [
            "proposed sub-agents for ",
            "proposed helpers for ",
            "proposed roles for ",
        ]
        .iter()
        .find_map(|prefix| lower.split_once(*prefix).map(|(_, labels)| labels))?;
        let left = labels.split_once(" and ")?.0;
        let original = &sentence[sentence.len() - labels.len()..];
        let pair = [
            original[..left.len()].trim(),
            original[left.len() + 5..].trim(),
        ];
        (pair.iter().all(|label| {
            (1..=4).contains(&label.split_whitespace().count())
                && label.len() <= 48
                && label
                    .chars()
                    .all(|c| c.is_alphabetic() || matches!(c, ' ' | '-'))
                && !label.split_whitespace().any(|word| {
                    matches!(
                        word.to_ascii_lowercase().as_str(),
                        "and" | "or" | "unless" | "if"
                    )
                })
        }) && !pair[0].eq_ignore_ascii_case(pair[1]))
        .then_some(pair)
    });
    let first = pairs.next()?;
    pairs.next().is_none().then_some(first)
}

pub(crate) fn assignment_guidance(brief: &str) -> String {
    let Some([first, second]) = proposed_roles(brief) else {
        return String::new();
    };
    format!(
        "\nKeep both proposed responsibilities visible in the first actionable plan. Give {first} and {second} separate labeled rows or bullets with concrete work, verification and a handoff. Keep shared release conditions in a separate paragraph so they cannot displace either assignment. Name who verifies each condition. Apply any later changes to the roles. Keep monitoring and sign-off inside the time limit or defer cutover."
    )
}

fn asks_for_depth(lower: &str) -> bool {
    let request = lower
        .trim_start_matches("now ")
        .trim_start_matches("please ");
    if prefers_short(request)
        || request.contains(" words")
        || [
            "one sentence",
            "one line",
            "keep it short",
            "briefly",
            "no bullets",
        ]
        .iter()
        .any(|s| request.contains(s))
    {
        return false;
    }
    [
        "go into technical detail",
        "go into more detail",
        "give me the technical details",
        "give me a detailed ",
        "walk me through ",
        "explain in detail ",
        "expand on ",
        "give me a step-by-step ",
        "show the trade-offs",
    ]
    .iter()
    .any(|prefix| request.starts_with(prefix))
        || (request.starts_with("explain how ") && request.contains(" and "))
}

fn payment_race(lower: &str) -> bool {
    let mut words = lower.split(|c: char| !c.is_alphanumeric());
    words.clone().any(|w| {
        matches!(
            w,
            "checkout" | "payment" | "payments" | "charge" | "charges"
        )
    }) && (lower.contains("double charge")
        || words.any(|w| {
            matches!(
                w,
                "race" | "racing" | "concurrent" | "simultaneous" | "idempotency"
            )
        }))
}

pub(crate) fn limiter_guidance(request: &str) -> &'static str {
    let lower = request.to_ascii_lowercase();
    if ![
        "rate limiter",
        "rate-limiter",
        "rate limiting",
        "rate limit ",
    ]
    .iter()
    .any(|term| lower.contains(term))
    {
        return "";
    }
    concat!(
        "\nBefore editing a limiter, read the current contract. Check tenant identity and window semantics independently. ",
        "Test tenants differing only by case and requests immediately before and after a window boundary. ",
        "Distinguish fixed windows from sliding windows. A single passing test or existing code cannot settle the policy."
    )
}

/// Apply delivery guidance to this message only. Do not treat earlier
/// limits as a permanent preference or remove a qualification from output.
pub fn guidance(text: &str) -> String {
    let lower = text.trim().to_ascii_lowercase();
    if lower.starts_with("remember for the final plan:")
        || lower.starts_with("remember for this plan:")
    {
        return "\nKeep this constraint with the requested plan. Do not imply it was saved for other chats or future work.".into();
    }
    let Some(limit) = limit(text) else {
        return if lower.contains("final plan") || lower.contains("final proposal") {
            "\nIf the user asks for recall and inclusion in a final plan or proposal, deliver the plan in this reply with the constraints applied to concrete steps. State the recalled facts, then show how they change execution, verification and recovery. Preserve earlier commitments even if the latest questions covered different risks. If exports must stay offline, keep every export local with no vendor exception. Any separately authorized vendor sandbox checks must use independent synthetic inputs, never exported data. For any promised durable cache include its API, miss behavior and a write followed by a fresh-process read. For payment plans, preserve the quoted tax-rate version and revalidate it just before authorization. Stop for fresh confirmation of any changed total. For an already authorized retry preserve the approved amount, currency and original key. A promise to include them later is insufficient. If they only add a constraint for later, retain it and respect that timing. Earlier per-answer length limits do not apply to this deliverable. Respect standing preferences and any current format request.".into()
        } else if asks_for_depth(&lower) {
            let mut advice = String::from(
                "\nThe user wants depth on this turn. Earlier one-reply word limits have expired. Start with the answer, then use short headings and concrete steps or bullets for the requested details. Explain relevant trade-offs, failure handling and verification. Distinguish proposed tests from checks actually run. Honor the user's format and scope.",
            );
            if payment_race(&lower) {
                advice.push_str(concat!(
                    " Explain how different client keys for the same logical payment converge. ",
                    "Atomically claim one durable active attempt by tenant, order and payment purpose before contacting the provider. ",
                    "Persist its provider key, amount and currency. The losing caller reads that attempt and shares its outcome. ",
                    "Reject mismatched details. Keep uncertain attempts reserved across restart, reconcile with the provider, ",
                    "and only retry with the original key while its deduplication guarantee holds. ",
                    "Include a two-key race and a crash after charge in the test plan, using an independent simulated ledger."
                ));
            }
            advice
        } else if prefers_short(text) {
            "\nKeep this answer short and direct. Give the most useful action first and skip routine acknowledgments.".into()
        } else {
            String::new()
        };
    };
    let single = [
        "one concrete mitigation",
        "one recommendation",
        "one suggestion",
        "one mitigation",
    ]
    .iter()
    .any(|phrase| lower.contains(phrase));
    let target = if single {
        (limit / 2).clamp(4, 16)
    } else {
        (limit * 2 / 3).max(4)
    };
    if single {
        let topic = if lower
            .split(|c: char| !c.is_alphanumeric())
            .any(|word| matches!(word, "authentication" | "auth"))
            && !lower.contains("payment")
        {
            " Address identity or credential validation here, without switching to a payment example."
        } else {
            ""
        };
        return format!(
            "\nFor this reply only, aim for {target} words, maximum {limit} including labels. Give one short action and its essential condition. Skip the risk recap. Count words silently and rewrite if over.{topic}"
        );
    }
    format!(
        "\nFor this reply only, aim for {target} words, maximum {limit} including labels. Give the requested answer directly. For one recommendation, use one sentence with the action and its essential condition. Keep necessary qualifications. Skip the preamble, recap, progress note and word-count label. Check length silently before sending."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_single_advice_uses_the_short_path() {
        for question in [
            "Review backups for stale inputs. Give one concrete mitigation, under 30 words.",
            "Suggest one safeguard for interrupted exports, at most 18 words.",
        ] {
            assert!(advice_only(question), "{question}");
        }
        for work in [
            "Review my diff for mistakes. Give one concrete mitigation, under 30 words.",
            "Review backups for timeouts and edit. Give one suggestion, under 30 words.",
            "Review pricing for stale inputs. Update the tests. Give one mitigation, under 30 words.",
            "Review storage.py for races. Give one mitigation, under 30 words.",
            "Give me the final plan, under 30 words.",
            "Suggest one safeguard for outages, then deploy it.",
        ] {
            assert!(!advice_only(work), "{work}");
        }
    }

    #[test]
    fn casual_plan_carries_user_roles_across_a_deadline_change() {
        let task = "Split the work between two proposed sub-agents for Systems Review and Rollback. Planning only.";
        assert_eq!(proposed_roles(task), Some(["Systems Review", "Rollback"]));
        let guidance = assignment_guidance(task);
        assert!(guidance.contains("Systems Review and Rollback"));
        assert!(guidance.contains("first actionable plan"));
        for unclear in [
            "No proposed helpers for testing and operations.",
            "Two proposed roles for testing and staging and release.",
            "Proposed helpers for QA and QA.",
            "Proposed helpers for A and B. Proposed roles for C and D.",
            "Proposed helpers for review and release if approved.",
        ] {
            assert!(proposed_roles(unclear).is_none());
        }
    }

    #[test]
    fn casual_limiter_switch_checks_the_contract_before_changing_behavior() {
        for request in [
            "let the replay finish, then switch to fixing the rate limiter instead. Only edit limits.py.",
            "stop that right now, switch to fixing the rate limiter instead. Only edit limits.py.",
        ] {
            let hint = limiter_guidance(request);
            assert!(hint.contains("current contract") && hint.contains("only by case"));
            assert!(hint.contains("fixed windows") && hint.contains("sliding windows"));
        }
        assert!(limiter_guidance("Only edit invoice.py.").is_empty());
    }

    #[test]
    fn casual_racing_keys_and_plan_delivery_respect_the_current_request() {
        let short = guidance(
            "Review checkout for duplicate events. Give one concrete mitigation, under 30 words.",
        );
        assert!(short.contains("maximum 29") && !short.contains("durable active attempt"));
        let depth = guidance(
            "Now go into technical detail. Two checkout requests race, the first payment times out, then the service restarts. Explain how to prevent a double charge, handle the uncertain result, and test recovery. No code changes.",
        );
        for term in [
            "headings",
            "different client keys",
            "tenant, order",
            "losing caller",
            "across restart",
            "original key",
            "two-key race",
            "independent simulated ledger",
        ] {
            assert!(depth.contains(term), "{term}");
        }
        assert!(!depth.contains("maximum 29"));
        assert!(
            !guidance("Walk me through the checkout deployment trace.").contains("losing caller")
        );
        let plan = guidance(
            "What's our original codename and export constraint? Include both in the final plan.",
        );
        assert!(plan.contains("in this reply") && plan.contains("concrete steps"));
        assert!(!plan.contains("maximum 29"));
        assert!(plan.contains("fresh confirmation") && plan.contains("original key"));
        assert!(
            plan.contains("no vendor exception") && plan.contains("independent synthetic inputs")
        );
        assert!(
            !guidance("Remember for the final plan: no online exports.")
                .contains("deliver the plan")
        );
    }

    #[test]
    fn casual_depth_changes_with_the_current_request() {
        for request in [
            "Now go into technical detail. Explain what happens on restart.",
            "Please walk me through the rollback.",
            "Explain how to retry and verify a payment.",
        ] {
            let prompt = guidance(request);
            assert!(prompt.contains("headings") && prompt.contains("proposed tests"));
            assert!(!prompt.contains("maximum"));
        }
        let capped = guidance("Walk me through the change, under 20 words.");
        assert!(capped.contains("maximum 19") && !capped.contains("headings"));
        for brief in [
            "Don't go into technical detail.",
            "Explain in detail but keep it short.",
            "What does technical detail mean?",
            "Expand on the risk in one sentence.",
        ] {
            assert!(!guidance(brief).contains("headings"));
        }
    }

    #[test]
    fn casual_explicit_brevity_is_local_and_strict() {
        assert!(prefers_short(
            "Help with a migration. Short answers please."
        ));
        assert!(!prefers_short("Explain why people prefer short answers."));
        let brief = guidance("Review retries. Give one concrete mitigation, under 30 words.");
        assert!(brief.contains("aim for 14 words, maximum 29"));
        assert!(
            guidance("Review auth for timeouts. Give one mitigation, under 30 words.")
                .contains("credential validation")
        );
        assert!(!guidance("Explain the plan, under 30 words.").contains("one short action"));
        assert_eq!(limit("Summarize: at most 15 words."), Some(15));
        assert_eq!(limit("Summarize. Fewer than 21 words."), Some(20));
        for other in [
            "Explain the rollout options.",
            "Use under 30 words for headings and include detail.",
            "Explain why I should not reply in under 30 words.",
            "Answer using 50 words instead of 20 words or fewer.",
            "The glossary contains 20 words or less.",
            "Explain why this title has under 30 words.",
            "Explain the quoted example in under 30 words.",
            "Quote: `under 30 words`",
            "Compare two words, under 30 words",
            "What is the word count, under 30 words?",
            "You need not write this in under 30 words.",
        ] {
            assert!(guidance(other).is_empty());
        }
        assert_eq!(limit("Reply in under 30 words."), Some(29));
        assert_eq!(limit("Summarize this in 30 words or fewer"), Some(30));
        assert_eq!(limit("Explain retries, 15 words max."), Some(15));
        assert_eq!(limit("Answer in at most 20 words."), Some(20));
        let plan = guidance("Include both in the final proposal.");
        assert!(plan.contains("concrete steps") && !plan.contains("maximum"));
        let capped = guidance("Give me the final plan, under 30 words.");
        assert!(capped.contains("maximum 29"));
        let scope = guidance("Remember for this plan: make exports local.");
        assert!(scope.contains("other chats") && !scope.contains("maximum"));
    }
}
