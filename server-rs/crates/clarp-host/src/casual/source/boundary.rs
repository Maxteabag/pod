//! Read a very small, explicit subset of unit assertions as data. Never
//! import a workspace module or execute a test to answer a side question.
use super::{Path, identifier, read_source};

struct Boundary<'a> {
    function: &'a str,
    key: Option<&'a str>,
    inclusive: bool,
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
            let key = subscript
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .or_else(|| {
                    subscript
                        .strip_prefix('\'')
                        .and_then(|s| s.strip_suffix('\''))
                })?;
            if !identifier(key) {
                return None;
            }
            Some(key)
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
    if body.len() != 1
        && !(body.len() == 3
            && body[0].starts_with(&format!("    if not {first}.get("))
            && body[0].ends_with("):")
            && body[1] == "        return False")
    {
        return None;
    }
    Some(Boundary {
        function,
        key,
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
            || !(value.bytes().all(|b| b.is_ascii_digit())
                || (value.starts_with('"')
                    && value.ends_with('"')
                    && identifier(value.trim_matches('"'))))
        {
            return false;
        }
        if name == key {
            matched = value == right;
        }
        if Some(name) == guard {
            guarded = value != "0" && !value.is_empty();
        }
    }
    matched && guarded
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
        inclusive,
    } = boundary(source, number, line)?;
    let guard = if let Some(s) = source.lines().find(|s| s.starts_with("    if not ")) {
        let name = s
            .split_once(".get(")?
            .1
            .strip_suffix("):")?
            .trim_matches(['"', '\'']);
        if !identifier(name) {
            return None;
        }
        Some(name)
    } else {
        None
    };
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
        for (i, s) in tests.lines().enumerate() {
            let s = s.trim();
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
                found = Some((name.clone(), i + 1, tests.clone()));
            }
        }
    }
    let (path, line, snapshot) = found?;
    (read_source(cwd, &path)? == snapshot).then(|| format!("{path}:{line}"))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(!literal_equal("dict(limit=7),7", Some("ends"), None));
        assert!(literal_equal("12,12", None, None));
    }
}
