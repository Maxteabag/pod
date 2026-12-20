//! Exact decimal percentages for a complete, standalone question. No
//! evaluation of code, ambiguous units, or fragments of larger requests.

fn decimal(text: &str) -> Option<(u128, usize)> {
    let text = text.trim();
    let (whole, fraction) = match text.split_once('.') {
        Some((_, "")) => return None,
        Some(pair) => pair,
        None => (text, ""),
    };
    if whole.is_empty()
        || text.len() > 19
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|c| c.is_ascii_digit())
    {
        return None;
    }
    Some((format!("{whole}{fraction}").parse().ok()?, fraction.len()))
}

pub(super) fn percentage(question: &str) -> Option<String> {
    if !question.contains('%') && !question.to_ascii_lowercase().contains("percent") {
        return None;
    }
    let normalized = question
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
        .replace('’', "'");
    let text = normalized.strip_suffix('?').unwrap_or(&normalized);
    let text = [
        "quick unrelated one,",
        "quick question,",
        "unrelated,",
        "quick one,",
    ]
    .iter()
    .find_map(|prefix| text.strip_prefix(prefix))
    .unwrap_or(text)
    .trim();
    let text = text.strip_prefix("please ").unwrap_or(text);
    let expr = ["what's ", "what is ", "how much is ", "calculate "]
        .iter()
        .find_map(|prefix| text.strip_prefix(prefix))
        .unwrap_or(text);
    let (percent, base) = expr
        .split_once("% of ")
        .or_else(|| expr.split_once(" percent of "))?;
    let (p, ps) = decimal(percent)?;
    let (b, bs) = decimal(base)?;
    let scale = ps + bs + 2;
    let value = p.checked_mul(b)?;
    let mut result = format!("{value:0width$}", width = scale + 1);
    result.insert(result.len() - scale, '.');
    Some(
        result
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn casual_percentages_are_exact_and_never_consume_a_second_request() {
        for (q, expected) in [
            ("quick unrelated one, what’s 17% of 2460?", "418.2"),
            ("quick unrelated one, what's 17% of 2460?", "418.2"),
            ("Quick question,   what is 17.5% of 8?", "1.4"),
            ("what's 12.5% of 0.04?", "0.005"),
            ("What is 20% of 500?", "100"),
            ("how much is 0% of 1?", "0"),
            ("17% of 2460", "418.2"),
            ("17 % of 2460?", "418.2"),
            ("please calculate 6 percent of 80", "4.8"),
            ("what’s 17% of 2460", "418.2"),
            ("how much is 12.5% of 0.04", "0.005"),
        ] {
            assert_eq!(percentage(q).as_deref(), Some(expected));
        }
        for q in [
            "What's 5% of 40 and update the tax?",
            "What is 5% of 1,500?",
            "What's 1% of 1.?",
            "What is 5% of 40? Edit invoice.py?",
            "quick unrelated one, what’s 17% of 2460? Actually leave tax alone.",
            "What is 1% of 2% of 40?",
            "What is 2% of 4 EUR?",
            "17% of 2460 and patch auth.py",
            "calculate 6 percent of 80 then save it",
            "17% of 2460\nstop that",
            "replace 17% of 2460",
        ] {
            assert!(percentage(q).is_none());
        }
    }
}
