//! The user supplies the commitment. A plain Python definition supplies
//! parameter names only. Neither proves compatibility after an edit.
use super::{Path, identifier};

pub(crate) fn question(text: &str) -> bool {
    matches!(
        text.trim()
            .trim_end_matches('?')
            .to_ascii_lowercase()
            .as_str(),
        "still compatible"
            | "is it still compatible"
            | "will it still be compatible"
            | "still backwards compatible"
            | "still backward compatible"
    )
}

#[cfg(target_os = "linux")]
fn signature(source: &str, name: &str) -> Option<String> {
    if source.contains("\"\"\"") || source.contains("'''") || source.contains('\r') {
        return None;
    }
    // Avoid describing a decorated or rebound definition as the public signature.
    if source.contains(['@', '\\'])
        || source.lines().any(|line| {
            line.trim_start()
                .strip_prefix(name)
                .is_some_and(|s| s.trim_start().starts_with('='))
                || line.trim_start().starts_with(&format!("async def {name}("))
        })
    {
        return None;
    }
    let prefix = format!("def {name}(");
    let mut definitions = source.lines().filter(|s| s.starts_with(&prefix));
    let args = definitions
        .next()?
        .strip_prefix(&prefix)?
        .strip_suffix("):")?;
    if definitions.next().is_some()
        || args.len() > 100
        || (!args.is_empty() && !args.split(',').all(|s| identifier(s.trim())))
    {
        return None;
    }
    Some(format!("{name}({args})"))
}

pub(crate) fn commitment(cwd: Option<&Path>, brief: &str) -> Option<String> {
    let text = brief.trim().trim_end_matches('.');
    let lower = text.to_ascii_lowercase();
    let (before, _) = lower
        .rsplit_once(", preserve ")
        .or_else(|| lower.rsplit_once(". preserve "))?;
    if lower.matches("preserve ").count() != 1
        || text.contains(['\n', '?', ';', '…'])
        || before.contains("unless ")
        || [
            "if ", "instead ", "not ", "don’t ", "don't ", "without ", "except ",
        ]
        .iter()
        .any(|s| before.contains(s))
    {
        return None;
    }
    let target = text
        .get(before.len() + ", preserve ".len()..)?
        .trim_matches('`');
    let (module, name) = target.split_once('.')?;
    if !identifier(module) || !identifier(name) || !super::super::chatter::clean(target) {
        return None;
    }
    #[cfg(target_os = "linux")]
    {
        let file = format!("{module}.py");
        if let Some(cwd) = cwd
            && let Some(source) = super::read_source(cwd, &file)
            && let Some(sig) = signature(&source, name)
            && super::super::chatter::clean(&sig)
            && super::read_source(cwd, &file).as_ref() == Some(&source)
        {
            return Some(format!(
                "I’ll keep `{module}.{sig}` callable the same way. I haven’t verified compatibility yet."
            ));
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = cwd;
    Some(format!(
        "I’ll preserve `{target}`. I haven’t verified compatibility yet."
    ))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    #[test]
    fn casual_compatibility_requires_an_explicit_interface_and_plain_parameters() {
        assert_eq!(
            signature("def charge(amount, currency):\n    return 0", "charge").as_deref(),
            Some("charge(amount, currency)")
        );
        for s in [
            "def charge(secret='x'):",
            "def charge(x):\ndef charge(y):",
            "    def charge(x):",
            "def charge(x: float):",
            "@wrapper\ndef charge(x):",
            "def charge(x):\n    return x\ncharge = replacement",
        ] {
            assert!(signature(s, "charge").is_none());
        }
        assert!(question("Still compatible?"));
        assert!(!question("Still compatible? Replace the wrapper."));
        assert!(
            commitment(None, "Refactor the parser, preserve codec.parse.")
                .unwrap()
                .contains("codec.parse")
        );
        for brief in [
            "Do not preserve bill.total.",
            "Fix tax, preserve ../service.x.",
            "Fix tax, preserve service.x and service.y.",
            "Fix tax, preserve service.x?",
        ] {
            assert!(commitment(None, brief).is_none());
        }
    }
}
