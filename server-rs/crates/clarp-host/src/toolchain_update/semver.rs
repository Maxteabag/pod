//! Pure semantic version parsing, CLI `--version` extraction, and directory-name validation
//! for managed CLI toolchains (`claude`, `codex`).

use std::cmp::Ordering;

/// Parsed `major.minor.patch` version with optional prerelease tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl SemVer {
    /// Parses a standalone version string such as `2.1.355`, `v0.177.1`, or `2.1.356-beta.1`.
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
        let (core_and_pre, _build) = trimmed.split_once('+').unwrap_or((trimmed, ""));
        let (core, pre) = match core_and_pre.split_once('-') {
            Some((c, p)) if !p.is_empty() => (c, Some(p.to_string())),
            Some(_) => return None,
            None => (core_and_pre, None),
        };
        let mut parts = core.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        let patch = parts.next()?.parse::<u64>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
            pre,
        })
    }

    /// Extracts the first `major.minor.patch` version token from CLI `--version` output
    /// (e.g. `2.1.355 (Claude Code)` or `codex-cli 0.177.1`).
    pub fn extract_from_output(output: &str) -> Option<Self> {
        for token in output.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | ',' | ';'))
        {
            let cleaned = token.trim_matches(|c: char| matches!(c, ':' | '[' | ']'));
            if let Some(ver) = Self::parse(cleaned) {
                return Some(ver);
            }
        }
        None
    }

    /// Canonical string representation (`major.minor.patch` plus optional `-pre`).
    pub fn canonical(&self) -> String {
        match &self.pre {
            Some(pre) => format!("{}.{}.{}-{pre}", self.major, self.minor, self.patch),
            None => format!("{}.{}.{}", self.major, self.minor, self.patch),
        }
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => compare_prerelease(a, b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn compare_prerelease(a: &str, b: &str) -> Ordering {
    for (pa, pb) in a.split('.').zip(b.split('.')) {
        let ord = match (pa.parse::<u64>(), pb.parse::<u64>()) {
            (Ok(na), Ok(nb)) => na.cmp(&nb),
            (Ok(_), Err(_)) => Ordering::Less,
            (Err(_), Ok(_)) => Ordering::Greater,
            (Err(_), Err(_)) => pa.cmp(pb),
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    a.split('.').count().cmp(&b.split('.').count())
}

/// Returns `true` when `latest` is strictly newer than `current` (comparing parsed SemVer).
pub fn is_newer(current: &str, latest: &str) -> bool {
    let (Some(cur), Some(lat)) = (SemVer::extract_from_output(current), SemVer::parse(latest))
    else {
        return false;
    };
    lat > cur
}

/// Returns `true` if `version` is safe to embed into a sibling toolchain directory name
/// `<tool>-<version>` and npm package spec (strict ASCII SemVer, zero path or shell chars).
pub fn is_safe_version_label(version: &str) -> bool {
    if version.is_empty() || version.len() > 64 {
        return false;
    }
    if SemVer::parse(version).is_none() {
        return false;
    }
    version
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        && !version.contains("..")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn parses_standalone_and_cli_version_strings() {
        assert_eq!(
            SemVer::extract_from_output("2.1.355 (Claude Code)\n")
                .unwrap()
                .canonical(),
            "2.1.355"
        );
        assert_eq!(
            SemVer::extract_from_output("codex-cli 0.177.1\n")
                .unwrap()
                .canonical(),
            "0.177.1"
        );
        assert_eq!(
            SemVer::parse("v2.1.356-rc.1").unwrap().canonical(),
            "2.1.356-rc.1"
        );
        assert!(SemVer::parse("not-a-version").is_none());
        assert!(SemVer::parse("1.2").is_none());
    }

    #[test]
    fn compares_versions_and_validates_safe_labels() {
        assert!(is_newer("2.1.355 (Claude Code)", "2.1.356"));
        assert!(is_newer("codex-cli 0.177.1", "0.178.0"));
        assert!(!is_newer("2.1.355 (Claude Code)", "2.1.355"));
        assert!(!is_newer("2.1.356 (Claude Code)", "2.1.355"));
        assert!(is_newer("2.1.356-rc.1", "2.1.356"));
        assert!(!is_newer("2.1.356", "2.1.356-rc.1"));

        assert!(is_safe_version_label("2.1.356"));
        assert!(is_safe_version_label("0.178.0-beta.2"));
        assert!(!is_safe_version_label("../2.1.356"));
        assert!(!is_safe_version_label("2.1.356;rm -rf /"));
        assert!(!is_safe_version_label(""));
    }
}
