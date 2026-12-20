//! Exact, read-only citations for a named module with a single simple
//! comparison return. Ambiguous evidence cannot justify a claim about a specific line.
use std::path::Path;

fn identifier(s: &str) -> bool {
    s.len() <= 64
        && s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn operand(s: &str) -> bool {
    if let Some((name, index)) = s.split_once('[') {
        return identifier(name)
            && index.strip_suffix(']').is_some_and(|key| {
                ['"', '\''].into_iter().any(|quote| {
                    key.strip_prefix(quote)
                        .and_then(|v| v.strip_suffix(quote))
                        .is_some_and(identifier)
                })
            });
    }
    s.split('.').all(identifier)
}

/// Restrict answers to the literal boundary semantics. No guessed patch,
/// code execution, string literals as values, or pasted comments.
fn comparison(source: &str) -> Option<(usize, &str, &'static str)> {
    if source.contains("\"\"\"") || source.contains("'''") || source.contains('\r') {
        return None;
    }
    let mut found = None;
    for (i, line) in source.lines().enumerate() {
        let line = line.trim();
        let Some(expr) = line.strip_prefix("return ") else {
            continue;
        };
        if !expr.contains(['<', '>']) {
            continue;
        }
        let at = expr.find(['<', '>'])?;
        let (left, rest) = expr.split_at(at);
        let (op, right) = rest.split_at(if rest.as_bytes().get(1) == Some(&b'=') {
            2
        } else {
            1
        });
        let (left, right) = (left.trim(), right.trim());
        let equality = match op {
            ">=" | "<=" => "includes equality",
            ">" | "<" => "excludes equality",
            _ => continue,
        };
        if found.is_some() || !operand(left) || !operand(right) || line.len() > 180 {
            return None;
        }
        found = Some((i + 1, line, equality));
    }
    found
}

#[cfg(target_os = "linux")]
fn read_source(cwd: &Path, file: &str) -> Option<String> {
    use rustix::fs::{Mode, OFlags, openat};
    use std::fs::File;
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;

    if !cwd.is_absolute() || cwd.canonicalize().ok()? != cwd {
        return None;
    }
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let dir = rustix::fs::openat2(
        rustix::fs::CWD,
        cwd,
        flags | OFlags::DIRECTORY,
        Mode::empty(),
        rustix::fs::ResolveFlags::NO_SYMLINKS,
    )
    .ok()?;
    let path = cwd.join(file);
    let named = std::fs::symlink_metadata(&path).ok()?;
    if !named.is_file() || named.nlink() != 1 {
        return None;
    }
    let mut handle = File::from(openat(&dir, file, flags, Mode::empty()).ok()?);
    let before = handle.metadata().ok()?;
    const LIMIT: u64 = 64 * 1024;
    if named.dev() != before.dev()
        || named.ino() != before.ino()
        || !before.is_file()
        || before.nlink() != 1
        || before.len() > LIMIT
    {
        return None;
    }
    let mut source = String::new();
    handle
        .by_ref()
        .take(LIMIT + 1)
        .read_to_string(&mut source)
        .ok()?;
    let after = std::fs::symlink_metadata(cwd.join(file)).ok()?;
    if source.len() as u64 != before.len()
        || before.dev() != after.dev()
        || before.ino() != after.ino()
        || before.modified().ok()? != after.modified().ok()?
        || before.len() != after.len()
        || after.nlink() != 1
    {
        return None;
    }
    Some(source)
}

#[cfg(target_os = "linux")]
fn lookup(cwd: &Path, stem: &str) -> Option<String> {
    let file = format!("{stem}.py");
    let source = read_source(cwd, &file)?;
    // Examine each function separately so an unrelated comparison earlier
    // in the file can neither win nor hide the function named by the test.
    if source.contains("\"\"\"") || source.contains("'''") || source.contains(['\r', '\\']) {
        return None;
    }
    let mut candidates = Vec::new();
    let mut names = std::collections::HashSet::new();
    let lines: Vec<_> = source.lines().collect();
    let mut start = 0;
    while start < lines.len() {
        let head = lines[start];
        if head.trim().is_empty() || head.starts_with('#') {
            start += 1;
            continue;
        }
        let function = head.strip_prefix("def ")?.split_once('(')?.0;
        if !identifier(function) || !names.insert(function) || names.len() > 16 {
            return None;
        }
        let mut stop = start + 1;
        while stop < lines.len() && (lines[stop].starts_with(' ') || lines[stop].is_empty()) {
            stop += 1;
        }
        let body = lines[start..stop].join("\n");
        if let Some((number, line, equality)) = comparison(&body)
            && let Some(witness) = boundary::witness(cwd, stem, &body, number, line)
        {
            candidates.push((start + number, line.to_owned(), equality, witness));
        }
        start = stop;
    }
    if candidates.len() != 1 {
        return None;
    }
    let (number, line, equality, witness) = candidates.pop()?;
    if read_source(cwd, &file)? != source {
        return None;
    }
    Some(format!(
        "{file}:{number} — `{line}`. This comparison {equality}, but {witness} expects the opposite."
    ))
}

#[cfg(target_os = "linux")]
mod boundary;

pub(super) fn observation(text: &str) -> bool {
    let words = text.trim().to_ascii_lowercase();
    let question = words
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>();
    matches!(
        question.first().copied(),
        Some(
            "what"
                | "which"
                | "where"
                | "why"
                | "how"
                | "is"
                | "are"
                | "did"
                | "does"
                | "can"
                | "could"
                | "quote"
                | "show"
                | "please"
        )
    ) && (words.contains('?') || question.contains(&"quote"))
        && !question.iter().any(|w| {
            matches!(
                *w,
                "fix"
                    | "change"
                    | "edit"
                    | "patch"
                    | "replace"
                    | "update"
                    | "implement"
                    | "write"
                    | "stop"
                    | "cancel"
                    | "delete"
                    | "remove"
                    | "run"
                    | "commit"
                    | "push"
                    | "deploy"
                    | "install"
                    | "restart"
                    | "switch"
                    | "revert"
                    | "modify"
                    | "add"
                    | "apply"
                    | "correct"
                    | "repair"
                    | "launch"
                    | "create"
                    | "rewrite"
            )
        })
}

pub(super) fn quote(cwd: &Path, text: &str) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let lower = text.to_ascii_lowercase();
        let words: Vec<_> = lower
            .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
            .filter(|w| !w.is_empty())
            .collect();
        if words.len() <= 32
            && words.contains(&"line")
            && words.contains(&"quote")
            && words.contains(&"file")
            && !text.contains(['/', '\\'])
            && observation(text)
        {
            // Require an explicit module name or a single named issue.
            // Never probe every word in a sentence as a file path.
            let mut names = words.windows(2).filter_map(|pair| {
                (matches!(pair[1], "py" | "bug" | "issue" | "module" | "error")
                    && !matches!(pair[0], "the" | "a" | "this" | "that" | "an" | "py")
                    && identifier(pair[0]))
                .then_some(pair[0])
            });
            let name = names.next()?;
            if names.all(|other| other == name) {
                return lookup(cwd, name);
            }
        }
    }
    None
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    #[test]
    fn casual_quotes_only_unique_simple_comparisons() {
        let dir = std::env::temp_dir().join(format!("casual-sandbox-quote-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let file = dir.join("inventory.py");
        let q =
            "What exact file and line is causing the inventory bug? Can you quote the line now?";
        fs::write(
            &file,
            "def in_stock(item, limit):\n    return item['count'] >= limit\n",
        )
        .unwrap();
        assert!(quote(&dir, q).is_none());
        fs::write(dir.join("test_orders.py"), "import inventory\ndef test_stock():\n    assert not inventory.in_stock(dict(count=8), 8)\n").unwrap();
        assert_eq!(
            quote(&dir, q).unwrap(),
            "inventory.py:2 — `return item['count'] >= limit`. This comparison includes equality, but test_orders.py:3 expects the opposite."
        );
        fs::write(&file, "def retry_ok(attempts, maximum):\n    return attempts < maximum\ndef in_stock(item, limit):\n    return item['count']>=limit\n").unwrap();
        let quoted = quote(&dir, q).unwrap();
        assert!(quoted.contains("inventory.py:4") && !quoted.contains("attempts"));
        for question in [
            "what file and line? quote inventory.py and fix it",
            "what file and line? quote inventory.py then replace the check",
            "what file and line? quote inventory.py, then stop",
        ] {
            assert!(quote(&dir, question).is_none());
        }
        assert_eq!(
            quote(&dir, "What file and line? Quote it and fix inventory.py"),
            None
        );
        assert_eq!(
            quote(&dir, "What file and line? Quote ../inventory.py"),
            None
        );
        assert_eq!(
            quote(&dir, "What file and line? Quote inventory.py and orders.py"),
            None
        );
        assert!(comparison("def retry_ok(attempts, maximum):\n    return attempts < maximum\ndef valid(token, now):\n    return token[\"expires\"]>=now").is_none());
        for source in [
            "return a > b\nreturn a < c",
            "return a > b # private",
            "return x >= 'secret'",
            "return get() > b",
            "'''\nreturn a > b\n'''",
        ] {
            fs::write(&file, source).unwrap();
            assert_eq!(quote(&dir, q), None);
        }
        fs::write(&file, "return total > minimum").unwrap();
        let link = dir.join("other.py");
        fs::hard_link(&file, &link).unwrap();
        assert_eq!(quote(&dir, q), None);
        fs::remove_file(&file).unwrap();
        symlink(&link, &file).unwrap();
        assert_eq!(quote(&dir, q), None);
        fs::remove_dir_all(dir).unwrap();
    }
}
