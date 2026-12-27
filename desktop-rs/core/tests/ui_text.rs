//! The visual rubric over the desktop's own text (issue #888): every string
//! the `.slint` files draw and every prose string in the Rust that builds
//! screen text is read through `ui_text::breaks`, and the check fails on
//! internal words, raw ids, HTTP statuses and the error catalogue's phrasing
//! (CL-070, CL-071, CL-077, CL-078, CL-079). Where such a word must stay (a search
//! alias, a shell line, a log header), the line or the line above carries
//! `ui-text: allow (<why>)`; an allow without a reason fails too. Strings on
//! today's screen that break a rule and whose fix waits for the owner's
//! approval are named in `WAITING`, so the check holds new text to the rubric
//! without changing what the app shows; an entry no string matches any more
//! fails, so each approved fix takes its entry out.

use std::fs;
use std::path::{Path, PathBuf};

use fancy_regex::Regex;

use clarp_core::ui_text::{breaks, breaks_copy};

/// The desktop's crates, from `core/`.
fn desktop() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

/// Where screen text is written: the crates' sources and the Slint UI.
const SOURCES: &[&str] = &["core/src", "engine/src", "input/src", "net/src", "presenter/src", "slint-app/src", "slint-app/ui"];

/// Files that draw nothing: the headless checks and their driver.
fn draws_nothing(path: &Path) -> bool {
    if path.components().any(|c| c.as_os_str() == "e2e") {
        return true;
    }
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    name == "tests.rs"
        || name.ends_with("_tests.rs")
        || name.ends_with("_checks.rs")
        || matches!(name, "driver.rs" | "headless.rs" | "ui_text.rs")
}

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(&path, out);
        } else if matches!(path.extension().and_then(|e| e.to_str()), Some("rs" | "slint")) && !draws_nothing(&path) {
            out.push(path);
        }
    }
}

/// A string literal and the line it starts on.
struct Literal {
    line: usize,
    text: String,
    /// Handed to a translation call, so a reader meets it.
    copy: bool,
    /// The context it is translated in, for the text of a translation call.
    context: Option<String>,
}

/// Whether the literal between `before` and `after` is an argument of `tr!`
/// or `@tr`: its text, the text after a context, or its plural. The context
/// itself is a note for translators.
fn translated(before: &str, after: &str) -> bool {
    if after.trim_start().starts_with("=>") {
        return false;
    }
    let before = before.trim_end();
    if before.ends_with("tr(") || before.ends_with("tr!(") {
        return true;
    }
    before
        .strip_suffix("=>")
        .or_else(|| before.strip_suffix('|'))
        .and_then(|head| head.trim_end().strip_suffix('"'))
        .and_then(|head| head.rfind('"').map(|quote| &head[..quote]))
        .is_some_and(|head| translated(head, ""))
}

/// The context of the literal after `before` when it is the text of `tr!` or
/// `@tr` (empty when the call has none), which with the text is its key in
/// the catalogs. `None` for a plural, a context or any other literal.
fn key_context(before: &str, after: &str) -> Option<String> {
    // Not the end of another macro's name, as in `include_str!(`.
    let opens = |head: &str| {
        head.ends_with("@tr(") || head.strip_suffix("tr!(").is_some_and(|h| !h.ends_with(|c: char| c.is_alphanumeric() || c == '_'))
    };
    let before = before.trim_end();
    if after.trim_start().starts_with("=>") {
        return None;
    }
    if opens(before) {
        return Some(String::new());
    }
    let head = before.strip_suffix("=>")?.trim_end().strip_suffix('"')?;
    let quote = head.rfind('"')?;
    opens(head[..quote].trim_end()).then(|| head[quote + 1..].to_owned())
}

/// A literal as the app reads it: its escapes resolved.
fn unescaped(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('u') => {
                let code: String = chars.by_ref().skip(1).take_while(|c| *c != '}').collect();
                out.extend(u32::from_str_radix(&code, 16).ok().and_then(char::from_u32));
            }
            // A line that goes on: the break and the indent are not text.
            Some('\n') => while chars.next_if(|c| c.is_whitespace()).is_some() {},
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

/// The string literals of Rust or Slint source, comments skipped. Raw
/// strings (`r#"…"#`) and escapes are read; char literals are stepped over.
fn literals(source: &str) -> Vec<Literal> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let (mut i, mut line) = (0, 1);
    let ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\n' {
            line += 1;
            i += 1;
        } else if source[i..].starts_with("//") {
            i = source[i..].find('\n').map_or(bytes.len(), |n| i + n);
        } else if source[i..].starts_with("/*") {
            let end = source[i + 2..].find("*/").map_or(bytes.len(), |n| i + 2 + n + 2);
            line += source[i..end].matches('\n').count();
            i = end;
        } else if b == b'r' && (i == 0 || !ident(bytes[i - 1])) && matches!(bytes.get(i + 1), Some(b'"' | b'#')) {
            let hashes = source[i + 1..].bytes().take_while(|c| *c == b'#').count();
            if bytes.get(i + 1 + hashes) != Some(&b'"') {
                i += 1;
                continue;
            }
            let start = i + 2 + hashes;
            let close = format!("\"{}", "#".repeat(hashes));
            let end = source[start..]
                .find(&close)
                .map_or(bytes.len(), |n| start + n);
            out.push(Literal {
                line,
                text: source[start..end].to_owned(),
                copy: translated(&source[..i], &source[(end + close.len()).min(source.len())..]),
                context: key_context(&source[..i], &source[(end + close.len()).min(source.len())..]),
            });
            line += source[start..end].matches('\n').count();
            i = end + close.len();
        } else if b == b'\'' {
            // A char literal ('a', '\n', '\u{2026}'); a lifetime has no closing quote.
            let rest = &source[i + 1..];
            let len = if rest.starts_with('\\') { rest.find('\'').filter(|n| *n <= 10) } else { rest.chars().next().filter(|c| rest[c.len_utf8()..].starts_with('\'')).map(char::len_utf8) };
            i += len.map_or(1, |n| n + 2);
        } else if b == b'"' {
            let mut text = String::new();
            let mut j = i + 1;
            while j < bytes.len() && bytes[j] != b'"' {
                let c = source[j..].chars().next().expect("a char");
                if c == '\\' {
                    let next = source[j + 1..].chars().next().unwrap_or(' ');
                    text.push(c);
                    text.push(next);
                    j += 1 + next.len_utf8();
                } else {
                    text.push(c);
                    j += c.len_utf8();
                }
            }
            out.push(Literal {
                line,
                text: text.clone(),
                copy: translated(&source[..i], &source[(j + 1).min(source.len())..]),
                context: key_context(&source[..i], &source[(j + 1).min(source.len())..]),
            });
            line += text.matches('\n').count();
            i = j + 1;
        } else {
            i += source[i..].chars().next().map_or(1, char::len_utf8);
        }
    }
    out
}

/// Words a reader could meet: a string with a space in it, or one word that
/// starts with a capital ("Spool", "HARNESS"). A lone lowercase token is a
/// key or an id the code reads, never text it draws.
fn prose(text: &str) -> bool {
    let text = text.trim();
    text.contains(' ')
        || (text.len() > 1
            && text.starts_with(|c: char| c.is_ascii_uppercase())
            && (text[1..].chars().all(|c| c.is_ascii_lowercase())
                || text.chars().all(|c| c.is_ascii_uppercase())))
}

/// A line that only logs or asserts: the reader never sees it.
fn logs_only(line: &str) -> bool {
    ["eprintln!", "println!", "panic!", "debug!(", "info!(", "warn!(", "error!(", "trace!(", "log::", ".expect(", "assert", "unreachable!", "tracing::"]
        .iter()
        .any(|m| line.contains(m))
}

/// The line's allow, if any: `Some(true)` with a reason, `Some(false)` without.
fn allowed(lines: &[&str], line: usize) -> Option<bool> {
    let marked = |l: &str| l.split_once("ui-text: allow").map(|(_, why)| why.trim().trim_start_matches('(').trim_end_matches(')').trim().len() > 3);
    lines.get(line - 1).and_then(|l| marked(l)).or_else(|| line.checked_sub(2).and_then(|p| lines.get(p)).and_then(|l| marked(l)))
}

/// Known, waiting for approval: screen text today's app draws that the
/// rubric refuses, each kept as it is until its fix is approved one by one
/// (issue #888). File, the literal as written, the catalogue entry.
const WAITING: &[(&str, &str, &str)] = &[];

#[test]
fn the_desktop_draws_no_text_the_rubric_refuses() {
    let root = desktop();
    let mut paths = Vec::new();
    for dir in SOURCES {
        files(&root.join(dir), &mut paths);
    }
    paths.sort();
    assert!(paths.len() > 50, "the sources were found: {}", paths.len());
    let mut found = Vec::new();
    let mut waited = vec![false; WAITING.len()];
    for path in &paths {
        let source = fs::read_to_string(path).expect("source reads");
        // A Rust file's tests draw nothing.
        let source = source.split("#[cfg(test)]").next().unwrap_or_default();
        let lines: Vec<&str> = source.lines().collect();
        // WAITING uses repository-relative paths on every platform.
        let name = path.strip_prefix(&root).unwrap_or(path).to_string_lossy().replace('\\', "/");
        for literal in literals(source) {
            if !(literal.copy || prose(&literal.text))
                || lines.get(literal.line - 1).is_some_and(|l| logs_only(l))
            {
                continue;
            }
            let mut wrong = breaks(&literal.text);
            if literal.copy {
                wrong.extend(breaks_copy(&literal.text));
            }
            match allowed(&lines, literal.line) {
                Some(true) => {}
                Some(false) => found.push(format!("{name}:{}: an allow needs its reason in the allow", literal.line)),
                None if !wrong.is_empty() => match WAITING.iter().position(|(file, text, _)| name == *file && literal.text == *text) {
                    Some(at) => waited[at] = true,
                    None => found.push(format!("{name}:{}: {} in {:?}", literal.line, wrong.join(", "), literal.text)),
                },
                None => {}
            }
        }
    }
    for ((file, text, id), seen) in WAITING.iter().zip(waited) {
        if !seen {
            found.push(format!("{file}: {text:?} ({id}) is in WAITING but no longer on screen: take its entry out"));
        }
    }
    assert!(found.is_empty(), "screen text the rubric refuses:\n{}", found.join("\n"));
}

/// Every text the desktop draws is in the Norwegian catalog, so a new string
/// comes with its translation and none is shown in English between the rest.
#[test]
fn every_text_has_a_norwegian_translation() {
    use clarp_core::i18n::has_translation;
    let root = desktop();
    let mut paths = Vec::new();
    for dir in SOURCES {
        files(&root.join(dir), &mut paths);
    }
    paths.sort();
    let (mut read, mut missing) = (0, Vec::new());
    for path in &paths {
        let source = fs::read_to_string(path).expect("source reads");
        let source = source.split("#[cfg(test)]").next().unwrap_or_default();
        let name = path.strip_prefix(&root).unwrap_or(path).display();
        for literal in literals(source) {
            let Some(context) = &literal.context else { continue };
            read += 1;
            let text = unescaped(&literal.text);
            if !has_translation("nb", &unescaped(context), &text) {
                missing.push(format!("{name}:{}: {text:?}", literal.line));
            }
        }
    }
    // The themes' names and descriptions are texts too, one of them a product's name.
    for file in ["reading_themes.json", "personalities.json"] {
        let themes = fs::read_to_string(root.join("core/src").join(file)).expect("the themes read");
        let themes: Vec<serde_json::Value> = serde_json::from_str(&themes).expect("a list of themes");
        for text in themes.iter().flat_map(|t| [&t["label"], &t["detail"]]).filter_map(|v| v.as_str()) {
            read += 1;
            if !text.is_empty() && text != "Teams" && !has_translation("nb", "", text) {
                missing.push(format!("core/src/{file}: {text:?}"));
            }
        }
    }
    assert!(read > 3000, "the texts were found: {read}");
    assert!(
        missing.is_empty(),
        "{} texts have no Norwegian translation (docs/i18n.md says how to add them):\n{}",
        missing.len(),
        missing.join("\n")
    );
}

#[test]
fn a_text_is_found_with_its_context_and_its_escapes_read() {
    let source = r#"a("no"); tr!("one\u{2026}"); @tr("verb" => "two"); tr!("three" | "no" % n); tr!("ctx" => "four \"x\"" | "no" % n); from_str("no"); include_str!("no")"#;
    let keys: Vec<(String, String)> = literals(source)
        .into_iter()
        .filter_map(|l| Some((l.context?, unescaped(&l.text))))
        .collect();
    let want = [("", "one\u{2026}"), ("verb", "two"), ("", "three"), ("ctx", "four \"x\"")];
    assert_eq!(keys, want.map(|(c, t)| (c.to_owned(), t.to_owned())));
}

/// The server's files whose sentences the app shows as they are.
const SERVER_SOURCES: &[&str] = &[
    "clarp-host/src/server_update/mod.rs",
    "clarp-host/src/server_update/release.rs",
    "clarp-host/src/server_update/runner.rs",
    "clarp-host/src/toolchain_update/mod.rs",
    "clarp-host/src/admin_ops/mod.rs",
    "clarp-host/src/heard/errors.rs",
    "clarp-host/src/router/routes.rs",
    "clarp-host/src/org/activity.rs",
    "clarp-kernel/src/voice_profile.rs",
    "clarp-kernel/src/turn_error.rs",
    "clarp-kernel/src/contacts.rs",
    "clarp-oracle/src/session.rs",
];

/// The server speaks of the computer too, in English and Norwegian, and
/// sends people to Settings, never to a file, a key or a log.
#[test]
fn the_server_s_sentences_say_computer_and_name_no_files() {
    let crates = desktop().join("../server-rs/crates");
    let refused = Regex::new(
        r"\bHost(?:en|s|ens)?\b|\bClarp\b|~/\.config|\bbearer\b|\blogs/|[A-Z]+_API_KEY",
    )
    .expect("static pattern");
    let mut found = Vec::new();
    for name in SERVER_SOURCES {
        let source = fs::read_to_string(crates.join(name)).expect("a listed file is there");
        let source = source.split("#[cfg(test)]").next().unwrap_or_default();
        let lines: Vec<&str> = source.lines().collect();
        for literal in literals(source) {
            // A sentence, not a key, a path or a name the code compares.
            if literal.text.trim().contains(' ')
                && !logs_only(lines[literal.line - 1])
                && allowed(&lines, literal.line) != Some(true)
                && refused.is_match(&literal.text).unwrap_or(false)
            {
                found.push(format!("{name}:{}: {:?}", literal.line, literal.text));
            }
        }
    }
    assert!(found.is_empty(), "sentences the app shows as they are:\n{}", found.join("\n"));
}

/// Status, error and notice lines go through `tr!`, and only a clock or an
/// amount pads its numbers.
#[test]
fn status_lines_are_translated_and_only_times_pad_their_digits() {
    let status = Regex::new(
        r#"set_(?:\w+_)?(?:status|error|notice)(?:_message)?\(\s*(?:&?format!\(\s*)?"[A-Z][a-z]+ "#,
    )
    .expect("static pattern");
    let mut found = Vec::new();
    for dir in ["presenter/src", "slint-app/src"] {
        let mut paths = Vec::new();
        files(&desktop().join(dir), &mut paths);
        for path in paths {
            let source = fs::read_to_string(&path).expect("source reads");
            let source = source.split("#[cfg(test)]").next().unwrap_or_default();
            let name = path.display();
            for hit in status.find_iter(source).flatten() {
                let line = source[..hit.start()].matches('\n').count() + 1;
                found.push(format!("{name}:{line}: untranslated {}", hit.as_str()));
            }
            for literal in literals(source) {
                let text = &literal.text;
                let zero_padded = text.match_indices(":02}").any(|(at, pad)| {
                    let open = text[..at].rfind('{').unwrap_or(at);
                    !text[..open].ends_with([':', '.', '-'])
                        && !text[at + pad.len()..].starts_with([':', '.', '-'])
                });
                if zero_padded {
                    found.push(format!("{name}:{}: padded number {text:?}", literal.line));
                }
            }
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[test]
fn copy_does_not_shout_join_facts_with_dots_or_use_the_code_s_words() {
    for wrong in [
        "YOUR AGENTS",
        "{0} \u{b7} {1}",
        "Files \u{2022} Media",
        "Default backend",
        "Group slug",
        "Zero-token rules",
        "Debounce (seconds)",
        "Connected Host",
        "Saved Hosts",
        "Client settings",
        "Add server…",
        "New contact",
    ] {
        assert!(!breaks_copy(wrong).is_empty(), "refused: {wrong:?}");
    }
    for fine in [
        "Open JSON or TOML\u{2026}",
        "MCP server HTTPS: {}",
        "No MCP servers yet",
        "On this computer",
        "{0}, {1}",
        "AI",
    ] {
        assert_eq!(breaks_copy(fine), Vec::<String>::new(), "allowed: {fine:?}");
    }
    let read = |source: &str| {
        literals(source)
            .into_iter()
            .map(|l| l.copy)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        read(
            r#"a("no"); tr!("yes"); @tr("no" => "yes"); tr!("yes" | "yes" % n); tr!("no" => "yes" | "yes" % n)"#
        ),
        [false, true, false, true, true, true, false, true, true]
    );
    assert!(prose("HARNESS") && !prose("harness") && !breaks("HARNESS").is_empty());
}

#[test]
fn the_literal_reader_reads_strings_and_skips_comments_and_chars() {
    let source = "let a = 'x'; // \"not this\"\nlet b = \"one {name}\"; /* \"nor this\" */ let c = r#\"raw \"two\"\"#;\nfn f<'a>(s: &'a str) {}\nText { text: \"Slint\"; }";
    let read: Vec<(usize, String)> = literals(source).into_iter().map(|l| (l.line, l.text)).collect();
    assert_eq!(read, [(2, "one {name}".to_owned()), (2, "raw \"two\"".to_owned()), (4, "Slint".to_owned())]);
}

#[test]
fn the_rules_refuse_internal_words_raw_ids_statuses_and_the_catalogue_s_phrasing() {
    for wrong in [
        "Lane memory",
        "Reading the spool",
        "Missed events after lseq {n}",
        "A new epoch",
        "Harness default",
        "Open the trace",
        "Stop for {name}: Stop acknowledged · Queue paused · No active goals paused · Actor: user (verified)",
        "{persona} is working",
        "Thinking: We need to write",
        "Thought for 0s: The user wants me to run s",
        "{message} (HTTP {status})",
        "Pairing failed with HTTP 409",
        "the Host answered 500",
        "Missing turn_id",
        "Agent 7bb2db18b7f94888 left",
        "Chat 3f2a9c1e-77b0-4d1a-9e0e-1b2c3d4e5f60",
        "Off \u{2014} no background requests",
        "Showing cached messages: refresh pending",
        "Showing cached messages \u{2014} refresh pending",
    ] {
        assert!(!breaks(wrong).is_empty(), "refused: {wrong:?}");
    }
    for fine in [
        "Stopped.",
        "Worked for 11s · 3 tools",
        "Thought for 4s: Finding the flaky test",
        "Thinking",
        "Working",
        "Change provider",
        "Queue paused",
        "{lanes} · {busy} busy · {idle} idle",
        "Draws the chats at 100% again.",
        "Could not load the plan: Gateway Timeout",
        "Default",
        "Off: no background requests",
    ] {
        assert_eq!(breaks(fine), Vec::<String>::new(), "allowed: {fine:?}");
    }
}

#[test]
fn a_bare_code_is_not_shown_as_an_error() {
    use clarp_core::ui_text::is_sentence;
    for code in ["", "not found", "timeout", "HTTP 404", "404 Not Found", "Unauthorized", "Gateway Timeout"] {
        assert!(!is_sentence(code), "refused: {code:?}");
    }
    for words in [
        "The agent's terminal closed.",
        "128 files were sent.",
        "终端已关闭。",
        "टर्मिनल बंद हो गया।",
    ] {
        assert!(is_sentence(words), "shown as it is: {words:?}");
    }
    assert!(is_sentence(&"The server's own words. ".repeat(60_000)), "a long one is read to its end");
}
