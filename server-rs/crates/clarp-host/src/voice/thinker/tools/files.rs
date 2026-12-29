//! What is in the agent's folder as it is now: `list` and `read`.
use super::root::{Root, one_line};
use super::{MOST, bounded};
use std::fs::FileType;
use std::io::{BufRead as _, BufReader, Read as _};
use std::path::Path;
use std::time::Instant;

/// How many entries of one folder are looked at, and how many of them are told.
const ENTRIES: usize = 20_000;
const LISTED: usize = 400;
/// How much of a file is looked at to tell text from other things.
const SNIFFED: usize = 8_192;

pub(super) const TOO_LONG: &str = "it took too long";

/// The entries of a folder by their names. `true`: it has more than were looked at.
pub(super) fn entries(folder: &Path) -> Result<(Vec<(String, FileType)>, bool), String> {
    let read =
        std::fs::read_dir(folder).map_err(|why| format!("the folder cannot be read: {why}"))?;
    let mut read = read.flatten();
    let mut found: Vec<_> = read
        .by_ref()
        .take(ENTRIES)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            Some((name, entry.file_type().ok()?))
        })
        .collect();
    found.sort_by(|one, other| one.0.cmp(&other.0));
    Ok((found, read.next().is_some()))
}

pub(super) fn list(root: &Root, asked: &str) -> Result<String, String> {
    let folder = root.find(asked)?;
    if !folder.is_dir() {
        return Err(format!("{asked:?} is a file; read it instead"));
    }
    let (found, more) = entries(&folder)?;
    let mut told = format!("{}, {} entries\n", root.shown(&folder), found.len());
    for (name, kind) in found.iter().take(LISTED) {
        let path = folder.join(name);
        let shown = one_line(name);
        let line = if root.refusal(&path).is_some() {
            format!("kept out  {shown}")
        } else if kind.is_dir() {
            format!("folder  {shown}/")
        } else if kind.is_symlink() {
            format!("link  {shown}")
        } else {
            let size = path.symlink_metadata().map_or(0, |file| file.len());
            format!("file  {shown}  {size} bytes")
        };
        told.push_str(&line);
        told.push('\n');
    }
    if more || found.len() > LISTED {
        let of = if more { "more than " } else { "" };
        told.push_str(&format!(
            "[CUT: only the first {LISTED} of {of}{} entries by name are listed. Search for a \
             name, or list a folder inside.]\n",
            found.len()
        ));
    }
    Ok(bounded(told))
}

/// Whether what a file begins with is no text.
pub(super) fn binary(begins: &[u8]) -> bool {
    begins[..begins.len().min(SNIFFED)].contains(&0)
}

/// `lines` lines of a file from the line `from` on, which counts from 1.
pub(super) fn read(
    root: &Root,
    asked: &str,
    (from, lines): (usize, Option<usize>),
    until: Instant,
) -> Result<String, String> {
    let path = root.find(asked)?;
    if path.is_dir() {
        return Err(format!("{asked:?} is a folder; list it instead"));
    }
    let (file, about) = root.file(&path)?;
    let mut file = BufReader::with_capacity(64 * 1024, file);
    let failed = |why: std::io::Error| format!("it cannot be read: {why}");
    if binary(file.fill_buf().map_err(failed)?) {
        return Err(format!(
            "it is no text: a file of {} bytes that cannot be read here",
            about.len()
        ));
    }
    let from = from.max(1);
    let mut at = 1;
    while at < from {
        if Instant::now() >= until {
            return Err(format!("{TOO_LONG}: line {at} was reached"));
        }
        let held = file.fill_buf().map_err(failed)?;
        if held.is_empty() {
            return Err(format!("it ends before line {from}"));
        }
        let ends = held.iter().position(|byte| *byte == b'\n');
        let used = ends.map_or(held.len(), |end| end + 1);
        file.consume(used);
        at += usize::from(ends.is_some());
    }
    let mut held = Vec::new();
    let most = MOST as u64 + 1;
    file.by_ref()
        .take(most)
        .read_to_end(&mut held)
        .map_err(failed)?;
    let whole = held.len() <= MOST;
    let text = String::from_utf8_lossy(&held[..held.len().min(MOST)]).into_owned();
    let mut shown: Vec<&str> = text.split_inclusive('\n').collect();
    // The last one was cut in the middle, unless it is all there is to show.
    let half = !whole && shown.len() > 1 && !text.ends_with('\n');
    if half {
        shown.pop();
    }
    let most = lines.unwrap_or(usize::MAX).max(1);
    let more = !whole || shown.len() > most;
    shown.truncate(most);
    let last = from + shown.len().saturating_sub(1);
    let mut told = format!(
        "{}, lines {from} to {last} of a file of {} bytes\n{}",
        root.shown(&path),
        about.len(),
        shown.concat()
    );
    if more {
        if !told.ends_with('\n') {
            told.push('\n');
        }
        let long = !whole && !half && shown.len() == 1 && !text.ends_with('\n');
        told.push_str(&if long {
            format!("[CUT: line {last} is longer than fits here. Search in the file instead.]\n")
        } else {
            format!(
                "[CUT: the file goes on. Read on from line {}, or search in it.]\n",
                last + 1
            )
        });
    }
    Ok(told)
}
