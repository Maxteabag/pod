//! Count only plain, uniquely named definitions in one visible Python
//! test file. This is source evidence, never a claim about execution.
use std::path::Path;

pub(crate) fn question(text: &str) -> bool {
    matches!(
        text,
        "how many tests are there"
            | "how many tests do we have"
            | "how many tests are in the suite"
            | "how many tests are defined"
    )
}

#[cfg(any(target_os = "linux", test))]
fn definitions(source: &str) -> Option<usize> {
    use std::collections::HashSet;
    if ["\"\"\"", "'''", "load_tests", "\\", "\t", "\r"]
        .iter()
        .any(|s| source.contains(s))
    {
        return None;
    }
    let mut classes = HashSet::new();
    let mut tests = HashSet::new();
    let mut class = None;
    for line in source.lines() {
        let code = line.trim_start();
        if code.is_empty() || code.starts_with('#') {
            continue;
        }
        let indent = line.len() - code.len();
        if indent == 0 {
            class = None;
            if code.starts_with("import ") || code.starts_with("from ") {
                continue;
            }
            let (name, base) = code.strip_prefix("class ")?.split_once('(')?;
            if !matches!(base.trim_end(), "unittest.TestCase):" | "TestCase):")
                || !super::identifier(name)
                || !classes.insert(name)
            {
                return None;
            }
            class = Some(name);
            continue;
        }
        if indent == 4 {
            let (name, signature) = code.strip_prefix("def ")?.split_once('(')?;
            if !super::identifier(name) || !signature.starts_with("self):") {
                return None;
            }
            if name.starts_with("test") && !tests.insert((class?, name)) {
                return None;
            }
        } else if indent < 8 || code.starts_with("def ") || code.starts_with("class ") {
            return None;
        }
    }
    (!tests.is_empty()).then_some(tests.len())
}

#[cfg(target_os = "linux")]
pub(crate) fn count(cwd: &Path) -> Option<String> {
    if !cwd.is_absolute() || cwd.canonicalize().ok()? != cwd {
        return None;
    }
    let mut file = None;
    for (index, entry) in std::fs::read_dir(cwd).ok()?.enumerate() {
        if index >= 128 {
            return None;
        }
        let name = entry.ok()?.file_name().into_string().ok()?;
        let Some(stem) = name.strip_suffix(".py") else {
            continue;
        };
        if (stem.starts_with("test") || stem.ends_with("_test"))
            && (!super::identifier(stem) || file.replace(name).is_some())
        {
            return None;
        }
    }
    let name = file?;
    let source = super::read_source(cwd, &name)?;
    let n = definitions(&source)?;
    if super::read_source(cwd, &name)? != source || !super::super::chatter::clean(&name) {
        return None;
    }
    let noun = if n == 1 { "test" } else { "tests" };
    Some(format!("I count {n} {noun} defined in `{name}`."))
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn count(_: &Path) -> Option<String> {
    None
}

#[test]
fn casual_count_is_not_a_claim_about_test_execution() {
    let a = "class Example(unittest.TestCase):\n    def test_one(self): pass\n";
    assert_eq!(definitions(a), Some(1));
    assert_eq!(definitions(&format!("{a}{a}")), None);
    assert_eq!(
        definitions(&format!("{a}    def test_one(self): pass")),
        None
    );
    assert_eq!(
        definitions(&format!("{a}        def test_nested(self): pass")),
        None
    );
    assert_eq!(
        definitions(&format!("{a}    @skip\n    def test_skip(self): pass")),
        None
    );
    assert_eq!(
        definitions("class Other:\n    def test_one(self): pass"),
        None
    );
    assert!(!question("how many tests passed"));
    assert!(!question("how many tests are there? add one"));
}
