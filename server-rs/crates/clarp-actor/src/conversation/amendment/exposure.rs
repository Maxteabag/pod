//! A canary is exposure if it serves even one real tenant.
const ISOLATION: &str = "**Before any real traffic, including a canary,** verify payment capture in the vendor sandbox with test credentials and test data, and prove the restored target passes the affected checks. Until then, use only synthetic tenants in isolated staging.\n\n";

pub(super) fn candidate(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("canary") && lower.contains("payment") || lower.contains("every failure maps to")
}

// The comparison of tenant keys and the expiry of a counter are
// independent. A broad historical claim requires evidence of both.
fn separate_causes(text: &mut String) {
    let lower = text.to_ascii_lowercase();
    if !(lower.contains("test_window")
        && lower.contains("tenant")
        && (lower.contains("no window")
            || lower.contains("never reset")
            || lower.contains("doesn't reset")))
    {
        return;
    }
    let phrase = "every failure maps to a rule from ";
    let Some(at) = lower.find(phrase) else { return };
    if at != 0 && !lower[..at].ends_with(". ") && !lower[..at].ends_with('\n') {
        return;
    }
    let start = at + phrase.len();
    let rest = &lower[start..];
    if !(rest.starts_with("rev ") || rest.starts_with("revision ")) {
        return;
    }
    let line = lower[..at].rsplit('\n').next().unwrap_or("");
    if line.starts_with(['>', ' '])
        || lower[..at].matches("```").count() % 2 != 0
        || lower[..at].matches("~~~").count() % 2 != 0
    {
        return;
    }
    text.replace_range(at..start, "Check the missing window reset separately from tenant-name handling. Compare each failure with ");
}

pub(super) fn guard(text: &mut String) {
    if !candidate(text) {
        return;
    }
    separate_causes(text);
    let lower = text.to_ascii_lowercase();
    if !lower.contains("payment")
        || !lower.contains("canary")
        || text.contains(ISOLATION)
        || lower.contains("synthetic tenants in isolated staging")
    {
        return;
    }
    let mut fenced = false;
    for line in lower.lines() {
        let s = line.trim_start();
        if s.starts_with("```") || s.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced || s.starts_with('>') || line.starts_with("    ") {
            continue;
        }
        if s.contains("canary")
            && (s.contains("tenant") || s.contains('%'))
            && ![
                "no canary",
                "do not ",
                "don't ",
                "never ",
                "synthetic ",
                "simulated ",
            ]
            .iter()
            .any(|negative| s.contains(negative))
        {
            text.insert_str(0, ISOLATION);
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn casual_real_tenant_gate_precedes_the_first_exposure() {
        let mut proposal =
            "Canary one tenant.\nGo to full traffic after payment approval.".to_owned();
        guard(&mut proposal);
        assert!(proposal.starts_with(ISOLATION));
        let once = proposal.clone();
        guard(&mut proposal);
        assert_eq!(once, proposal);
        for example in [
            "Never canary one tenant before payment checks.",
            "Simulated canary for 2 tenants. Verify payment.",
            "> Canary one tenant before payment testing.",
            "Payment check failed. No canary.",
        ] {
            let mut text = example.to_owned();
            guard(&mut text);
            assert_eq!(text, example);
        }
    }

    #[test]
    fn casual_do_not_infer_a_missing_reset_from_an_archive() {
        let mut report="Every failure maps to a rule from Rev 2 in archive.md.\ntest_window: no window, one tenant.".to_owned();
        guard(&mut report);
        assert!(
            report.contains("missing window reset separately")
                && report.contains("Rev 2 in archive.md.")
        );
        assert!(report.ends_with("test_window: no window, one tenant."));
    }
}
