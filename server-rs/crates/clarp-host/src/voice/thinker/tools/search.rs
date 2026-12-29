//! `search`: a text in the files of the agent's folder, and in their names.
//!
//! A folder may be somebody's whole home. So it is searched from the top down for a short time,
//! and the model is told what was not looked at and why, to ask for less.
use super::files::{binary, entries};
use super::root::Root;
use super::{MOST, bounded};
use regex::bytes::{Regex, RegexBuilder};
use std::collections::VecDeque;
use std::fs::FileType;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Folders that are made by a build or kept by a tool: large, and nobody wrote what is in them.
/// Searching them stalls the disk for everybody.
const NEVER: [&str; 3] = [".git", "target", "node_modules"];
/// How much is read of one file, and of all.
const OF_A_FILE: usize = 4 * 1024 * 1024;
const OF_ALL: usize = 256 * 1024 * 1024;
const HITS: usize = 100;
/// How much of a long line is shown around what was found, in characters on each side.
const AROUND: usize = 160;
/// How many of the folders that were left out are named.
const NAMED: usize = 12;

#[derive(Clone, Debug, Default)]
pub(super) struct Asked {
    pub text: String,
    pub path: String,
    pub regex: bool,
    pub ignore_case: bool,
}

#[derive(Default)]
struct Found {
    hits: Vec<String>,
    size: usize,
    files: usize,
    read: usize,
    /// Folders that are never searched, and those that could not be read.
    passed: Vec<String>,
    kept_out: usize,
    not_text: usize,
    links: usize,
    long: usize,
    /// Why it stopped before the end.
    cut: Option<String>,
}

pub(super) fn search(root: &Root, asked: &Asked, until: Instant) -> Result<String, String> {
    if asked.text.is_empty() {
        return Err("there is no text to search for".to_owned());
    }
    let pattern = if asked.regex {
        asked.text.clone()
    } else {
        regex::escape(&asked.text)
    };
    let pattern = RegexBuilder::new(&pattern)
        .case_insensitive(asked.ignore_case)
        .size_limit(1 << 20)
        .build()
        .map_err(|why| format!("the regular expression cannot be used: {why}"))?;
    let from = root.find(&asked.path)?;
    let inside = from.strip_prefix(&root.path).unwrap_or(&from);
    if let Some(never) = inside.iter().find(|name| never(&name.to_string_lossy())) {
        return Err(format!(
            "refused: {} is never searched. Read a file in it by its name.",
            never.to_string_lossy()
        ));
    }
    let mut found = Found::default();
    if from.is_dir() {
        walk(root, &from, &pattern, until, &mut found);
    } else {
        look(root, &from, &pattern, &mut found);
    }
    Ok(bounded(said(root, &from, &found)))
}

fn never(name: &str) -> bool {
    NEVER.contains(&name)
}

/// From the top down: where it has to stop, it has seen what lies nearest.
fn walk(root: &Root, from: &Path, pattern: &Regex, until: Instant, found: &mut Found) {
    let mut folders = VecDeque::from([from.to_owned()]);
    while let Some(folder) = folders.pop_front() {
        let Ok((inside, more)) = entries(&folder) else {
            found.passed.push(format!("{}/", root.shown(&folder)));
            continue;
        };
        if more {
            let shown = root.shown(&folder);
            found.passed.push(format!("part of {shown}/"));
        }
        for (name, kind) in inside {
            if Instant::now() >= until {
                found.cut = Some("the time for one search was up".to_owned());
            }
            if found.cut.is_some() {
                return;
            }
            let path = folder.join(&name);
            visit(root, path, (&name, kind), pattern, &mut folders, found);
        }
    }
}

fn visit(
    root: &Root,
    path: PathBuf,
    (name, kind): (&str, FileType),
    pattern: &Regex,
    folders: &mut VecDeque<PathBuf>,
    found: &mut Found,
) {
    if kind.is_symlink() {
        found.links += 1;
    } else if root.refusal(&path).is_some() {
        found.kept_out += 1;
    } else if kind.is_dir() {
        if never(name) {
            found.passed.push(format!("{}/", root.shown(&path)));
        } else {
            folders.push_back(path);
        }
    } else if kind.is_file() {
        look(root, &path, pattern, found);
    }
}

fn look(root: &Root, path: &Path, pattern: &Regex, found: &mut Found) {
    let shown = root.shown(path);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if pattern.is_match(name.as_bytes()) {
        found.add(format!("{shown}: the name of the file"));
    }
    let mut held = Vec::new();
    let read = root.file(path).and_then(|(file, about)| {
        found.long += usize::from(about.len() > OF_A_FILE as u64);
        let mut part = file.take(OF_A_FILE as u64);
        part.read_to_end(&mut held).map_err(|why| why.to_string())
    });
    if read.is_err() {
        found.passed.push(shown);
        return;
    }
    found.read += held.len();
    if binary(&held) {
        found.not_text += 1;
        return;
    }
    found.files += 1;
    for (at, line) in held.split(|byte| *byte == b'\n').enumerate() {
        if found.cut.is_some() {
            return;
        }
        if let Some(hit) = pattern.find(line) {
            found.add(format!("{shown}:{}: {}", at + 1, around(line, hit.range())));
        }
    }
    if found.read >= OF_ALL {
        found.cut = Some(format!("{} MB were read", OF_ALL >> 20));
    }
}

/// A line, or what stands around what was found in a long one.
fn around(line: &[u8], hit: std::ops::Range<usize>) -> String {
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let (before, after) = (text(&line[..hit.start]), text(&line[hit.end..]));
    let mut told = String::new();
    let skipped = before.chars().count().saturating_sub(AROUND);
    if skipped > 0 {
        told.push('…');
    }
    told.extend(before.chars().skip(skipped));
    // What was found may itself be the whole of a very long line.
    let middle = text(&line[hit]);
    told.extend(middle.chars().take(AROUND));
    if middle.chars().count() > AROUND {
        told.push('…');
        return told;
    }
    told.extend(after.trim_end().chars().take(AROUND));
    if after.trim_end().chars().count() > AROUND {
        told.push('…');
    }
    told
}

impl Found {
    fn add(&mut self, hit: String) {
        self.size += hit.len() + 1;
        self.hits.push(hit);
        if self.hits.len() >= HITS {
            self.cut = Some(format!("{HITS} places were found"));
        } else if self.size >= MOST / 2 {
            self.cut = Some("more was found than fits here".to_owned());
        }
    }
}

fn said(root: &Root, from: &Path, found: &Found) -> String {
    let mut told = String::new();
    // First, so that it is seen however much follows.
    if let Some(why) = &found.cut {
        told.push_str(&format!(
            "[CUT: {why}, and the rest was not searched. Search in a folder inside, or for \
             something more exact.]\n"
        ));
    }
    told.push_str(&format!(
        "{} places in {} text files under {}\n",
        found.hits.len(),
        found.files,
        root.shown(from)
    ));
    for hit in &found.hits {
        told.push_str(hit);
        told.push('\n');
    }
    let mut left: Vec<String> = found.passed.iter().take(NAMED).cloned().collect();
    if found.passed.len() > NAMED {
        left.push(format!("{} more", found.passed.len() - NAMED));
    }
    for (count, what) in [
        (found.kept_out, "kept out for what they may hold"),
        (found.not_text, "that are no text"),
        (found.links, "links, which are not followed"),
        (found.long, "read only at their beginning, being long"),
    ] {
        if count > 0 {
            left.push(format!("{count} {what}"));
        }
    }
    if !left.is_empty() {
        told.push_str(&format!("[Not searched: {}.]\n", left.join("; ")));
    }
    told
}
