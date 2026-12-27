//! Where the code in a message is: fenced blocks and inline code. Read in one
//! pass, so a long message takes as long as it is long.

/// How many times `mark` is written at the start of `text`.
fn run(text: &str, mark: char) -> usize {
    text.len() - text.trim_start_matches(mark).len()
}

/// A line without the quote marks and spaces before its text.
fn unquoted(line: &str) -> &str {
    line.trim_start_matches([' ', '\t', '>'])
}

/// The mark and its count, when `line` opens a fenced block.
fn fence(line: &str) -> Option<(char, usize)> {
    let line = unquoted(line);
    let mark = line.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let count = run(line, mark);
    // "```a``` b" is inline code, not a fence.
    (count >= 3 && (mark == '~' || !line[count..].contains('`'))).then_some((mark, count))
}

fn closes(line: &str, mark: char, count: usize) -> bool {
    let line = unquoted(line);
    run(line, mark) >= count && line.trim_start_matches(['`', '~']).trim().is_empty()
}

/// Where the fenced block starting with the line at `start` ends. One that is
/// still open runs to the end.
fn block_end(text: &str, start: usize) -> Option<usize> {
    let first = start + text[start..].find('\n')? + 1;
    let (mark, count) = fence(&text[start..first])?;
    let mut at = first;
    for line in text[first..].split_inclusive('\n') {
        let shown = line.strip_suffix('\n').unwrap_or(line);
        if closes(shown, mark, count) {
            return Some(at + shown.len());
        }
        at += line.len();
    }
    Some(text.len())
}

/// Where inline code opened by the `count` marks at `start` ends: after as
/// many again on the same line.
fn inline_end(text: &str, start: usize, count: usize) -> Option<usize> {
    let line = text[start..].split('\n').next().unwrap_or_default();
    let mut at = count;
    while let Some(next) = line[at..].find('`') {
        at += next;
        let marks = run(&line[at..], '`');
        at += marks;
        if marks == count {
            return Some(start + at);
        }
    }
    None
}

/// `text` with each piece of code replaced by what `kept` makes of it.
pub(super) fn replace(text: &str, mut kept: impl FnMut(&str) -> String) -> String {
    let mut out = String::with_capacity(text.len());
    let (mut at, mut copied) = (0, 0);
    let mut line_start = true;
    while let Some(byte) = text.as_bytes().get(at) {
        let mut end = if line_start { block_end(text, at) } else { None };
        let mut step = 1;
        if end.is_none() && *byte == b'`' {
            step = run(&text[at..], '`');
            end = inline_end(text, at, step);
        }
        line_start = *byte == b'\n';
        if let Some(end) = end {
            out.push_str(&text[copied..at]);
            out.push_str(&kept(&text[at..end]));
            (at, copied, line_start) = (end, end, false);
        } else {
            at += step;
        }
    }
    out.push_str(&text[copied..]);
    out
}

#[cfg(test)]
mod tests {
    fn code(text: &str) -> Vec<String> {
        let mut found = Vec::new();
        let marked = super::replace(text, |code| {
            found.push(code.to_owned());
            "§".into()
        });
        assert_eq!(marked.matches('§').count(), found.len());
        found
    }

    #[test]
    fn fences_and_inline_code_are_found_and_nothing_else() {
        assert_eq!(code("a `b` c ``d ` e`` f"), ["`b`", "``d ` e``"]);
        assert_eq!(code("a ` b\nc ` d `` e ``` f"), Vec::<String>::new(), "never closed, or on another line");
        assert_eq!(code("x\n```rust\nlet a = `b`;\n```\ny `z`"), ["```rust\nlet a = `b`;\n```", "`z`"]);
        assert_eq!(code("> ```\n> a\n> ```\nb"), ["> ```\n> a\n> ```"], "in a quote");
        assert_eq!(code("````\n```\n````\nb"), ["````\n```\n````"], "a shorter fence does not close it");
        assert_eq!(code("~~~\n```\n~~~  \nb"), ["~~~\n```\n~~~  "]);
        assert_eq!(code("```\næ\n"), ["```\næ\n"], "still open");
        assert_eq!(code("```a``` b\nc"), ["```a```"], "on one line");
        assert_eq!(code("æ `ø` å"), ["`ø`"]);
        assert_eq!(super::replace("æ `ø` å\n", |_| "x".into()), "æ x å\n");
    }
}
