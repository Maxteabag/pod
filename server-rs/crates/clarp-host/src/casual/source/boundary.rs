//! Read a very small, explicit subset of unit assertions as data. Never
//! import a workspace module or execute a test to answer a side question.
use super::{Path, identifier, read_source};

struct Boundary<'a> {
    function: &'a str,
    key: Option<&'a str>,
    guard: Option<&'a str>,
    inclusive: bool,
}

fn quoted_key(s: &str) -> Option<&str> {
    let quote = s.chars().next()?;
    if !matches!(quote, '\'' | '"') {
        return None;
    }
    let key = s.strip_prefix(quote)?.strip_suffix(quote)?;
    identifier(key).then_some(key)
}

fn boundary<'a>(source: &'a str, number: usize, line: &'a str) -> Option<Boundary<'a>> {
    let mut lines = source
        .lines()
        .filter(|s| !s.trim().is_empty() && !s.trim().starts_with('#'));
    let signature = lines.next()?.strip_prefix("def ")?;
    let (function, args) = signature.strip_suffix("):")?.split_once('(')?;
    let (first, second) = args.split_once(',')?;
    let (first, second) = (first.trim(), second.trim());
    if ![function, first, second].into_iter().all(identifier) || first == second {
        return None;
    }
    let expr = line.strip_prefix("return ")?;
    let (left, op) = expr.split_at(expr.find(['<', '>'])?);
    let op = op.strip_suffix(second)?.trim();
    if !matches!(op, "<" | ">" | "<=" | ">=") {
        return None;
    }
    let key = match left.trim().strip_prefix(first)? {
        "" => None,
        subscript => {
            let subscript = subscript.strip_prefix('[')?.strip_suffix(']')?;
            Some(quoted_key(subscript)?)
        }
    };
    // Reject reassignments, extra functions, branches and earlier exits except
    // a single guard that rejects a missing field, checked against the input below.
    let body: Vec<_> = lines.collect();
    if body.last().copied()? != format!("    {line}")
        || source.lines().nth(number - 1)?.trim() != line
    {
        return None;
    }
    let guard = match body.as_slice() {
        [_] => None,
        [condition, "        return False", _] => {
            let field = condition
                .strip_prefix(&format!("    if not {first}.get("))?
                .strip_suffix("):")?;
            Some(quoted_key(field)?)
        }
        _ => return None,
    };
    Some(Boundary {
        function,
        key,
        guard,
        inclusive: op.ends_with('='),
    })
}

fn literal_equal(args: &str, key: Option<&str>, guard: Option<&str>) -> bool {
    let Some((left, right)) = args.rsplit_once(',') else {
        return false;
    };
    let right = right.trim();
    if right.starts_with('0') && right.len() > 1 {
        return false;
    }
    if right.is_empty() || !right.bytes().all(|c| c.is_ascii_digit()) {
        return false;
    }
    let Some(key) = key else {
        return guard.is_none() && left.trim() == right;
    };
    let Some(fields) = left
        .trim()
        .strip_prefix("dict(")
        .and_then(|s| s.strip_suffix(')'))
    else {
        return false;
    };
    let mut seen = std::collections::BTreeSet::new();
    let mut matched = false;
    let mut guarded = guard.is_none();
    for field in fields.split(',') {
        let Some((name, value)) = field.trim().split_once('=') else {
            return false;
        };
        let (name, value) = (name.trim(), value.trim());
        if !identifier(name)
            || !seen.insert(name)
            || value.is_empty()
            || !(value.bytes().all(|b| b.is_ascii_digit()) || quoted_key(value).is_some())
        {
            return false;
        }
        if name == key {
            matched = value == right;
        }
        if Some(name) == guard {
            guarded = value.bytes().any(|b| b != b'0');
        }
    }
    matched && guarded
}

/// Recognize a narrow subset of test bodies without importing the file.
/// An example in a helper, a disabled test or a shadowed module reference
/// cannot establish the expected result of the requested function.
fn assertions<'a>(tests: &'a str, stem: &str) -> Option<Vec<(usize, &'a str)>> {
    use std::collections::HashSet;
    if tests.contains(['\\', '\t', '\r', ';']) || tests.contains("load_tests") {
        return None;
    }
    let mut imports = HashSet::new();
    let mut definitions = HashSet::new();
    let mut class = None;
    let mut body = None;
    let mut evidence = Vec::new();
    for (i, line) in tests.lines().enumerate() {
        let code = line.trim_start();
        if code.is_empty() || code.starts_with('#') {
            continue;
        }
        let indent = line.len() - code.len();
        if indent == 0 {
            body = None;
            class = None;
            if let Some(names) = code.strip_prefix("import ") {
                for name in names.split(',').map(str::trim) {
                    if !identifier(name) || !imports.insert(name) {
                        return None;
                    }
                }
                continue;
            }
            if let Some(name) = code
                .strip_prefix("class ")
                .and_then(|s| s.strip_suffix("(unittest.TestCase):"))
            {
                if !imports.contains("unittest")
                    || !identifier(name)
                    || imports.contains(name)
                    || !definitions.insert((None, name))
                {
                    return None;
                }
                class = Some(name);
                continue;
            }
        }
        let header = if class.is_some() { 4 } else { 0 };
        if indent == header {
            let signature = if class.is_some() { "(self):" } else { "():" };
            let name = code.strip_prefix("def ")?.strip_suffix(signature)?;
            if !identifier(name)
                || !definitions.insert((class, name))
                || (class.is_none() && imports.contains(name))
            {
                return None;
            }
            body = (name.starts_with("test") && imports.contains(stem)).then_some(header + 4);
            continue;
        }
        // Only direct assertions, with no intervening assignments or control
        // flow. Fall back to the worker for more complex Python.
        if let Some(expected) = body {
            if indent != expected
                || !(code.starts_with("assert ")
                    || (class.is_some() && code.starts_with("self.assert")))
            {
                return None;
            }
            evidence.push((i, code));
        }
    }
    Some(evidence)
}

pub(super) fn witness(
    cwd: &Path,
    stem: &str,
    source: &str,
    number: usize,
    line: &str,
) -> Option<String> {
    let Boundary {
        function,
        key,
        guard,
        inclusive,
    } = boundary(source, number, line)?;
    let call = format!("{stem}.{function}(");
    let mut found = None;
    let mut count = 0;
    for (index, entry) in std::fs::read_dir(cwd).ok()?.enumerate() {
        if index == 128 {
            return None;
        }
        let name = entry.ok()?.file_name().into_string().ok()?;
        let Some(module) = name.strip_suffix(".py") else {
            continue;
        };
        if !identifier(module) || !(module.starts_with("test_") || module.ends_with("_test")) {
            continue;
        }
        count += 1;
        if count > 8 {
            return None;
        }
        let tests = read_source(cwd, &name)?;
        if tests.contains("'''") || tests.contains("\"\"\"") {
            return None;
        }
        if !tests.lines().any(|s| {
            s.strip_prefix("import ")
                .is_some_and(|items| items.split(',').any(|item| item.trim() == stem))
        }) {
            continue;
        }
        for (i, s) in assertions(&tests, stem)? {
            let (expected, body) = if let Some(b) = s
                .strip_prefix("self.assertFalse(")
                .and_then(|b| b.strip_suffix(')'))
            {
                (false, b)
            } else if let Some(b) = s
                .strip_prefix("self.assertTrue(")
                .and_then(|b| b.strip_suffix(')'))
            {
                (true, b)
            } else if let Some(b) = s.strip_prefix("assert not ") {
                (false, b)
            } else if let Some(b) = s.strip_prefix("assert ") {
                (true, b)
            } else {
                continue;
            };
            let Some(args) = body.strip_prefix(&call).and_then(|b| b.strip_suffix(')')) else {
                continue;
            };
            if literal_equal(args, key, guard) {
                if expected == inclusive {
                    return None;
                }
                // Use synthetic inputs in the illustration. Never copy a
                // tenant identifier or numeric test value into the chat.
                let example = match (guard, key) {
                    (Some(field), Some(value)) if field != value => format!(
                        " For example, `{stem}.{function}({{\"{field}\": \"example\", \"{value}\": 7}}, 7)` reaches the comparison."
                    ),
                    _ => String::new(),
                };
                found = Some((name.clone(), i + 1, tests.clone(), example));
            }
        }
    }
    let (path, line, snapshot, example) = found?;
    (read_source(cwd, &path)? == snapshot)
        .then(|| format!("{path}:{line} expects the opposite.{example}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn casual_boundary_requires_a_direct_test_assertion() {
        let assertion = "    assert not orders.valid(4,4)";
        let module = |head: &str| format!("import orders\n{head}\n{assertion}\n");
        let valid = module("def test_order():");
        assert_eq!(
            assertions(&valid, "orders").unwrap(),
            vec![(2, assertion.trim())]
        );
        for head in [
            "def helper():",
            "def test_order(orders):",
            "def test_order():\n    return",
            "def test_order():\n    orders = other",
            "@skip\ndef test_order():",
            "def test_order():\n    pass\ndef test_order():",
            "if False:",
        ] {
            assert!(
                assertions(&module(head), "orders")
                    .unwrap_or_default()
                    .is_empty(),
                "{head}"
            );
        }
    }

    #[test]
    fn casual_boundary_requires_the_actual_equal_inputs() {
        assert!(literal_equal(
            "dict(shop=\"Q\",ends=7),7",
            Some("ends"),
            Some("shop")
        ));
        assert!(!literal_equal(
            "dict(shop=\"Q\",ends=7),6",
            Some("ends"),
            Some("shop")
        ));
        assert!(!literal_equal("dict(ends=7),7", Some("ends"), Some("shop")));
        for invalid in ["00", "0", "\"\"", "''", "None"] {
            assert!(!literal_equal(
                &format!("dict(shop={invalid},ends=7),7"),
                Some("ends"),
                Some("shop")
            ));
        }
        assert!(!literal_equal("dict(limit=7),7", Some("ends"), None));
        assert!(literal_equal("12,12", None, None));
    }
}
