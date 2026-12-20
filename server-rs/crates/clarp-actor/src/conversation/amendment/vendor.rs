//! Keep a rollout limit separate from vendor readiness. The owner's
//! deadline is evidence of neither vendor delivery nor a scope change.

const READINESS: &str = "Without vendor confirmation, the payment adapter’s delivery date is unknown. Keep payments on hold until the adapter is available and end-to-end capture passes in the vendor sandbox with test credentials and test payment data. Releasing without capture requires explicit approval.";

pub(super) fn candidate(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("payment_adapter") || lower.contains("payment adapter")
}

// Only handle an unattributed prediction with a specific horizon. Do not
// reinterpret dates, quotes, links or estimates attributed to the vendor.
fn forecast(sentence: &str) -> bool {
    let lower = sentence.trim().to_ascii_lowercase().replace('’', "'");
    let subject = lower.strip_prefix("the ").unwrap_or(&lower);
    let subject = subject.strip_prefix("vendor-owned ").unwrap_or(subject);
    let Some(prediction) = ["payment adapter ", "payment_adapter ", "`payment_adapter` "]
        .iter()
        .find_map(|noun| subject.strip_prefix(noun))
    else {
        return false;
    };
    let prediction = [
        "almost certainly ",
        "probably ",
        "likely ",
        "almost definitely ",
    ]
    .iter()
    .find_map(|term| prediction.strip_prefix(term))
    .unwrap_or(prediction);
    let Some(when) = [
        "won't arrive ",
        "will not arrive ",
        "is unlikely to arrive ",
        "won't be ready ",
        "will not be ready ",
    ]
    .iter()
    .find_map(|term| prediction.strip_prefix(term)) else {
        return false;
    };
    let Some(window) = ["inside ", "within ", "in "]
        .iter()
        .find_map(|term| when.strip_prefix(term))
    else {
        return false;
    };
    let Some((n, units)) = window.split_once(' ') else {
        return false;
    };
    (n.parse::<u32>().is_ok()
        || matches!(
            n,
            "one" | "two" | "three" | "four" | "five" | "six" | "seven"
        ))
        && matches!(
            units.trim_end_matches('s'),
            "hour" | "day" | "week" | "month"
        )
}

fn drop_capture(sentence: &str) -> bool {
    let lower = sentence.trim().to_ascii_lowercase();
    let lower = lower.strip_prefix("so ").unwrap_or(&lower);
    [
        "the realistic choice is to ",
        "i recommend ",
        "we should ",
        "let's ",
    ]
    .iter()
    .any(|lead| lower.starts_with(lead))
        && ["roll out", "rolling out", "ship", "release"]
            .iter()
            .any(|word| lower.contains(word))
        && [
            "capture switched off",
            "capture disabled",
            "without capture",
            "without payment capture",
        ]
        .iter()
        .any(|word| lower.contains(word))
        && ![
            " not ",
            " never ",
            " if ",
            " unless ",
            " after ",
            " approved",
            " approval",
            " provided ",
        ]
        .iter()
        .any(|word| lower.contains(word))
}

fn revise(line: &str) -> Option<String> {
    let trimmed = line.trim_start();
    let body = trimmed
        .strip_prefix("**")
        .and_then(|s| s.split_once(":** "))
        .filter(|(heading, _)| !heading.contains(['.', '?', '`', '*']))
        .map_or_else(
            || trimmed.strip_prefix("- ").unwrap_or(trimmed),
            |(_, body)| body,
        );
    let (sentence, tail) = body.split_once('.').unwrap_or((body, ""));
    if !forecast(sentence) {
        return None;
    }
    // A signed note or a source citation can give an estimate a basis
    // outside the first sentence. Leave that evidence for the reader.
    let context = line.to_ascii_lowercase();
    if [
        "vendor confirmed",
        "vendor confirmation",
        "vendor estimate",
        "vendor says",
        "vendor ticket",
        "according to",
        "source:",
        "https://",
        "http://",
        "approved by",
    ]
    .iter()
    .any(|term| context.contains(term))
    {
        return None;
    }
    let mut keep = tail;
    let (proposal, rest) = tail.split_once('.').unwrap_or((tail, ""));
    if drop_capture(proposal) {
        keep = rest;
        let request = rest.trim_start();
        if let Some(choice) = request.strip_prefix("Confirm that, ")
            && choice.starts_with("or ")
            && choice
                .split('.')
                .next()
                .is_some_and(|s| s.ends_with("wait for the vendor"))
        {
            keep = request.split_once('.').map_or("", |(_, after)| after);
        }
    }
    Some(format!(
        "{}{READINESS}{keep}",
        &line[..line.len() - body.len()]
    ))
}

pub(super) fn guard(text: &mut String) {
    if !candidate(text) {
        return;
    }
    let mut fence = None;
    let mut out = String::new();
    let mut pos = 0;
    let mut copied = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if let Some(marker) = ["```", "~~~"].into_iter().find(|s| trimmed.starts_with(s)) {
            if fence.is_none() {
                fence = Some(marker);
            } else if fence == Some(marker) {
                fence = None;
            }
        } else if fence.is_none()
            && !line.starts_with("    ")
            && !line.starts_with('\t')
            && let Some(new) = revise(line.trim_end())
        {
            out.push_str(&text[copied..pos]);
            out.push_str(&new);
            copied = pos + line.trim_end().len();
        }
        pos += line.len();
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
    fn casual_vendor_deadline_is_not_a_forecast() {
        let mut plan = "Keep exports offline.\n**Dependency:** The vendor-owned `payment_adapter` almost certainly won’t arrive inside 3 days. So the realistic choice is to roll out with payment capture switched off. Confirm that, or tell me if you'd rather wait for the vendor. Keep existing retries disabled.\nReconcile orders.".to_owned();
        guard(&mut plan);
        assert_eq!(
            plan,
            format!(
                "Keep exports offline.\n**Dependency:** {READINESS} Keep existing retries disabled.\nReconcile orders."
            )
        );
        let once = plan.clone();
        guard(&mut plan);
        assert_eq!(plan, once);
        for sentence in [
            "The payment adapter probably won't be ready within two weeks.",
            "Payment_adapter is unlikely to arrive in 3 days. We should ship without capture.",
            "- The payment adapter will not arrive within 48 hours.",
        ] {
            let mut text = sentence.to_owned();
            guard(&mut text);
            assert!(text.ends_with(READINESS));
        }
    }

    #[test]
    fn casual_vendor_keeps_independent_decisions_and_explicit_conditions() {
        for advice in [
            "We should not ship without capture.",
            "We should ship without capture only after approval.",
            "Confirm the billing owner.",
            "If the vendor misses the deadline, hold payment.",
        ] {
            let mut text = format!("The payment adapter probably won't arrive in 2 days. {advice}");
            guard(&mut text);
            assert_eq!(text, format!("{READINESS} {advice}"));
        }
    }

    #[test]
    fn casual_vendor_preserves_source_quotes_and_conditions() {
        for original in [
            "The vendor confirmed the payment adapter won't arrive in two days.",
            "**Vendor estimate:** The payment adapter won't arrive in two days.",
            "The payment adapter won't arrive in two days. Source: vendor ticket 712.",
            "The payment adapter won't arrive in two days per the vendor ticket.",
            "If the payment adapter won't arrive in two days, defer cutover.",
            "The vendor-owned payment_adapter is missing. No ETA was provided.",
            "> The payment adapter won't arrive in 2 days.",
            "```\nThe payment adapter won't arrive in 2 days.\n```",
            "The payment adapter is available. Capture passed only in the sandbox.",
            "We have approval to ship without payment capture.",
        ] {
            let mut text = original.to_owned();
            guard(&mut text);
            assert_eq!(text, original);
        }
    }
}
