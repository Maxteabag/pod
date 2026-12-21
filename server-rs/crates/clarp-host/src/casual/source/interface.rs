//! The user supplies the commitment. A plain Python definition supplies
//! parameter names only. Neither proves compatibility after an edit.
use super::{Path, identifier};

/// Preserve admission as work. Only enrich the acknowledgment if the
/// project itself documents the requested constraint.
#[derive(Clone, Copy)]
pub(crate) enum Boundary {
    Api,
    Dependencies,
}

impl Boundary {
    pub(crate) fn requested(text: &str) -> Option<Self> {
        let lower = text
            .trim()
            .trim_end_matches(['.', '!'])
            .to_ascii_lowercase()
            .replace('’', "'");
        match lower.as_str() {
            "keep the public api"
            | "preserve the public api"
            | "maintain the public api"
            | "keep the public api unchanged" => Some(Self::Api),
            "and no new dependencies" | "no new dependencies" | "don't add dependencies" => {
                Some(Self::Dependencies)
            }
            _ => None,
        }
    }

    pub(crate) fn commitment(self) -> &'static str {
        match self {
            Self::Api => "I’ll keep the public API unchanged.",
            Self::Dependencies => "I’ll stick to the existing dependencies.",
        }
    }

    fn documented(self, readme: &str) -> Option<String> {
        if readme.contains("<!--") || readme.contains("```") || readme.contains("~~~") {
            return None;
        }
        let lower = readme.to_ascii_lowercase();
        if [
            "obsolete",
            "superseded",
            "deprecated",
            "unless ",
            "except ",
            "draft",
            "example:",
        ]
        .iter()
        .any(|marker| lower.contains(marker))
        {
            return None;
        }
        let mut lines = lower.lines().enumerate().filter(|(_, line)| match self {
            Self::Api => line.contains("public api") || line.contains("public python api"),
            Self::Dependencies => line.contains("packages") || line.contains("dependencies"),
        });
        let (index, line) = lines.next()?;
        if lines.next().is_some() || line.starts_with(['>', ' ', '\t']) {
            return None;
        }
        let mut statements = line.split(". ").map(|s| s.trim_end_matches('.'));
        let evidence = match self {
            Self::Api
                if statements.any(|s| {
                    matches!(
                        s,
                        "keep the public python api" | "preserve the public python api"
                    )
                }) =>
            {
                "requires the public Python API to stay intact. I’ll keep the signatures and check existing calls."
            }
            Self::Dependencies
                if statements
                    .any(|s| matches!(s, "no external packages" | "no external dependencies")) =>
            {
                "rules out external packages. I’ll use the project code and standard library."
            }
            _ => return None,
        };
        Some(format!("`README.md:{}` {evidence}", index + 1))
    }

    pub(crate) fn verify(self, cwd: &Path) -> Option<String> {
        #[cfg(target_os = "linux")]
        {
            let readme = super::read_source(cwd, "README.md")?;
            let evidence = self.documented(&readme)?;
            (super::read_source(cwd, "README.md")? == readme).then_some(evidence)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = cwd;
            None
        }
    }
}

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

fn target(brief: &str) -> Option<(&str, &str)> {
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
    Some((module, name))
}

pub(crate) fn capture_requested(brief: &str) -> bool {
    let lower = brief.to_ascii_lowercase();
    clarp_kernel::chat_view::promises_test_report(brief)
        && (lower.contains("extract ") || lower.contains("refactor "))
        && target(brief).is_some()
}

pub(crate) fn declaration(cwd: &Path, brief: &str) -> Option<String> {
    let (module, name) = target(brief)?;
    #[cfg(target_os = "linux")]
    {
        let file = format!("{module}.py");
        if let Some(source) = super::read_source(cwd, &file)
            && let Some(sig) = signature(&source, name)
            && super::super::chatter::clean(&sig)
            && super::read_source(cwd, &file).as_ref() == Some(&source)
        {
            return Some(format!("{module}.{sig}"));
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (cwd, module, name);
    None
}

pub(crate) fn commitment(cwd: Option<&Path>, brief: &str, opening: Option<&str>) -> Option<String> {
    let (module, name) = target(brief)?;
    if let Some(current) = cwd.and_then(|root| declaration(root, brief)) {
        if opening
            .is_some_and(|note| note == clarp_actor::casual_brief::interface_baseline(&current))
        {
            return Some(format!(
                "Yes for the signature. I checked `{current}` again and it’s unchanged. The behavior still needs testing."
            ));
        }
        if opening.is_some_and(clarp_actor::casual_brief::is_interface_baseline) {
            return Some(format!(
                "The signature now reads `{current}`, which differs from the original. Compatibility is unverified."
            ));
        }
        return Some(format!(
            "The current signature is `{current}`. I’ll verify it with an existing caller. A bug fix can change the returned value."
        ));
    }
    Some(format!(
        "I’ll preserve `{module}.{name}`. I haven’t verified compatibility yet."
    ))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    #[test]
    fn casual_comparison_needs_the_matching_initial_declaration() {
        let brief = "Refactor the parser, run tests and report evidence. Preserve codec.parse.";
        assert!(capture_requested(brief));
        assert!(!capture_requested("Show me codec.parse."));
        let dir =
            std::env::temp_dir().join(format!("casual-sandbox-signature-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("codec.py");
        std::fs::write(&file, "def parse(data):\n    return data\n").unwrap();
        let opening =
            clarp_actor::casual_brief::interface_baseline(&declaration(&dir, brief).unwrap());
        assert!(
            commitment(Some(&dir), brief, Some(&opening))
                .unwrap()
                .contains("unchanged")
        );
        assert!(
            !commitment(Some(&dir), brief, None)
                .unwrap()
                .contains("unchanged")
        );
        std::fs::write(&file, "def parse(data, version):\n    return data\n").unwrap();
        let changed = commitment(Some(&dir), brief, Some(&opening)).unwrap();
        assert!(changed.contains("version") && !changed.contains("unchanged"));
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn casual_constraint_confirmation_is_cited_without_assuming_completion() {
        let readme = "Build notes.\nNo external packages. Keep the public Python API.";
        for (words, fragment) in [
            ("Keep the public API.", "signatures"),
            ("and no new dependencies", "standard library"),
        ] {
            let rule = Boundary::requested(words).unwrap();
            let answer = rule.documented(readme).unwrap();
            assert!(answer.contains("README.md:2") && answer.contains(fragment));
            for ambiguous in [
                format!("> {readme}").replace("\n", "\n> "),
                format!("{readme}\n{readme}"),
                format!("```\n{readme}\n```"),
            ] {
                assert!(rule.documented(&ambiguous).is_none());
            }
        }
        assert!(Boundary::requested("Keep the public API and deploy it").is_none());
    }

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
            commitment(None, "Refactor the parser, preserve codec.parse.", None)
                .unwrap()
                .contains("codec.parse")
        );
        for brief in [
            "Do not preserve bill.total.",
            "Fix tax, preserve ../service.x.",
            "Fix tax, preserve service.x and service.y.",
            "Fix tax, preserve service.x?",
        ] {
            assert!(commitment(None, brief, None).is_none());
        }
    }
}
