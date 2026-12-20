//! Count only plain, uniquely named definitions in visible top-level
//! Python test files. This is source evidence, never a claim about execution.
use clarp_kernel::chat_view::TestInventory;
use std::path::Path;

pub(crate) fn question(text: &str) -> bool {
    let text = text.strip_prefix("please ").unwrap_or(text);
    let text = text.strip_suffix(" right now").unwrap_or(text);
    matches!(
        text,
        "how many tests are there"
            | "how many tests are there now"
            | "how many tests do we have"
            | "how many tests do we have now"
            | "how many tests are in the suite"
            | "how many tests are defined"
    )
}

#[cfg(any(target_os = "linux", test))]
fn names(source: &str) -> Option<std::collections::HashSet<(&str, &str)>> {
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
    (!tests.is_empty()).then_some(tests)
}

#[cfg(test)]
fn definitions(source: &str) -> Option<usize> {
    Some(names(source)?.len())
}

#[cfg(target_os = "linux")]
fn files(cwd: &Path) -> Option<std::collections::BTreeSet<String>> {
    let mut files = std::collections::BTreeSet::new();
    for (index, entry) in std::fs::read_dir(cwd).ok()?.enumerate() {
        if index >= 128 {
            return None;
        }
        let name = entry.ok()?.file_name().into_string().ok()?;
        let Some(stem) = name.strip_suffix(".py") else {
            continue;
        };
        if stem.starts_with("test") || stem.ends_with("_test") {
            if !super::identifier(stem) || files.len() >= 8 || !super::super::chatter::clean(&name)
            {
                return None;
            }
            files.insert(name);
        }
    }
    (!files.is_empty()).then_some(files)
}

#[cfg(target_os = "linux")]
pub(crate) fn count(cwd: &Path) -> Option<(TestInventory, String)> {
    use sha2::{Digest, Sha256};
    if !cwd.is_absolute() || cwd.canonicalize().ok()? != cwd {
        return None;
    }
    let paths = files(cwd)?;
    let mut tests = std::collections::BTreeSet::new();
    let mut sources = Vec::new();
    for file in &paths {
        let source = super::read_source(cwd, file)?;
        for (class, method) in names(&source)? {
            if tests.len() >= 512 {
                return None;
            }
            tests.insert(Sha256::digest(format!("{file}:{class}.{method}")).into());
        }
        sources.push((file, source));
    }
    // No torn reads if a test is added, moved or edited during the scan.
    for (file, source) in sources {
        if super::read_source(cwd, file)? != source {
            return None;
        }
    }
    if files(cwd)? != paths {
        return None;
    }
    let n = tests.len();
    let noun = if n == 1 { "test" } else { "tests" };
    let location = if paths.len() == 1 {
        format!("`{}`", paths.first()?)
    } else {
        format!("{} top-level Python test files", paths.len())
    };
    let directory = Sha256::digest(cwd.as_os_str().as_encoded_bytes()).into();
    let verb = if n == 1 { "was" } else { "were" };
    Some((
        TestInventory { directory, tests },
        format!("When you asked, there {verb} {n} {noun} defined in {location}."),
    ))
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn count(_: &Path) -> Option<(TestInventory, String)> {
    None
}

pub(crate) fn recount(cwd: &Path, expected: [u8; 32]) -> Option<TestInventory> {
    use sha2::{Digest, Sha256};
    let directory: [u8; 32] = Sha256::digest(cwd.as_os_str().as_encoded_bytes()).into();
    if directory != expected {
        return None;
    }
    count(cwd).map(|(snapshot, _)| snapshot)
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
