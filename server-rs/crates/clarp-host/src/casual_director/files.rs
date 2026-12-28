//! The files the agent works on, given whole where they are few and small enough: a question
//! about them is then answered without a look, which costs the user seconds. Where they are more
//! than that their names are given, for a copy of a session can open a file and not search for
//! one; and where even the names are too many, the folders with how many files each holds. What
//! the front desk reads is never a part that passes for the whole.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;

/// The most bytes all of them may come to together.
const WHOLE_MOST: u64 = 48 * 1024;

/// The most bytes their names may come to together.
const NAMES_MOST: usize = 32 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct File {
    path: String,
    /// Each line behind its number.
    text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub(super) struct Files {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    files: Vec<File>,
    /// Files that hold no text, or are hidden: by name only.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    files_by_name_only: Vec<String>,
    /// The name of every file here, where their text is too long to give.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    files_to_open: Vec<String>,
    /// The folders at the top with how many files each holds, where the names are too many.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    files_in_folders: BTreeMap<String, usize>,
}

/// The files of this checkout: those Git knows or would take. Nothing where there is no checkout.
pub(super) fn of_checkout(cwd: &Path) -> Files {
    let listed = clarp_child::command("git")
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .current_dir(cwd)
        .output();
    let Some(listed) = listed.ok().filter(|out| out.status.success()) else {
        return Files::default();
    };
    let listed = String::from_utf8_lossy(&listed.stdout).into_owned();
    let paths: Vec<&str> = listed.split('\0').filter(|path| !path.is_empty()).collect();
    let mut room = WHOLE_MOST;
    let mut found = Files::default();
    for path in &paths {
        // A link may lead out of the checkout, and a deleted file is not there.
        let Some(size) = std::fs::symlink_metadata(cwd.join(path))
            .ok()
            .filter(std::fs::Metadata::is_file)
            .map(|meta| meta.len())
        else {
            continue;
        };
        if size > room {
            return by_name(&paths);
        }
        room -= size;
        let hidden = path.split('/').any(|part| part.starts_with('.'));
        match std::fs::read_to_string(cwd.join(path)) {
            Ok(text) if !hidden && !text.contains('\0') => found.files.push(File {
                path: (*path).to_owned(),
                text: numbered(&text),
            }),
            _ => found.files_by_name_only.push((*path).to_owned()),
        }
    }
    found
}

fn by_name(paths: &[&str]) -> Files {
    let mut found = Files::default();
    if paths.iter().map(|path| path.len() + 3).sum::<usize>() <= NAMES_MOST {
        found.files_to_open = paths.iter().map(|path| (*path).to_owned()).collect();
        return found;
    }
    for path in paths {
        let folder = path.split_once('/').map_or(".", |(folder, _)| folder);
        *found.files_in_folders.entry(folder.to_owned()).or_default() += 1;
    }
    found
}

fn numbered(text: &str) -> String {
    let lines = text.lines().enumerate();
    let lines: Vec<String> = lines
        .map(|(n, line)| format!("{}: {line}", n + 1))
        .collect();
    lines.join("\n")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_checkout_is_given_whole_or_not_at_all() {
        let root = std::env::temp_dir().join(format!("clarp-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        assert_eq!(of_checkout(&root), Files::default());
        let git = clarp_child::command("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status();
        assert!(git.unwrap().success());
        std::fs::write(root.join("src/auth.py"), "def valid():\n    return True\n").unwrap();
        std::fs::write(root.join(".env"), "KEY=synthetic\n").unwrap();
        std::fs::write(root.join("logo.png"), [0u8, 159, 146, 150]).unwrap();
        let small = of_checkout(&root);
        assert_eq!(small.files.len(), 1);
        assert_eq!(small.files[0].path, "src/auth.py");
        assert_eq!(small.files[0].text, "1: def valid():\n2:     return True");
        assert_eq!(small.files_by_name_only, [".env", "logo.png"]);

        std::fs::write(root.join("big.txt"), "x".repeat(WHOLE_MOST as usize)).unwrap();
        let big = of_checkout(&root);
        assert!(big.files.is_empty() && big.files_by_name_only.is_empty());
        assert_eq!(
            big.files_to_open,
            [".env", "big.txt", "logo.png", "src/auth.py"]
        );

        let long = "n".repeat(200);
        let many: Vec<String> = (0..200).map(|n| format!("lib/{long}{n}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).chain(["top"]).collect();
        let folders = by_name(&many);
        assert!(folders.files_to_open.is_empty());
        assert_eq!(folders.files_in_folders["lib"], 200);
        assert_eq!(folders.files_in_folders["."], 1);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
