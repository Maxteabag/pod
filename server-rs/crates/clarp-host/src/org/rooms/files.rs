//! The files the owner shares with a room: a folder of its own in the Host's data. What stands
//! there may be told to everybody in the room.

use std::fs;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

use crate::org::Orgs;

/// The largest file an agent is given to read in a room, and how many it is told of.
const MOST_BYTES: u64 = 256 * 1024;
const MOST_FILES: usize = 200;
/// How deep the folder is looked through.
const DEEPEST: usize = 6;

/// The room's folder, where the Host keeps data at all.
pub(super) fn folder(orgs: &Orgs, org_id: &str, room_id: &str) -> Option<PathBuf> {
    if !super::valid_room_id(room_id) {
        return None;
    }
    let org = orgs.folder(org_id)?;
    Some(org.join("rooms").join(room_id).join("files"))
}

/// Makes the room's folder, that nobody else on this computer reads.
pub(super) fn make(folder: &Path) -> io::Result<()> {
    crate::crash_hook::ensure_private_dir(folder)
}

/// The files of the room by their names in its folder, each with its size.
pub(super) fn list(folder: &Path) -> Vec<(String, u64)> {
    let mut found = Vec::new();
    look_in(folder, folder, 0, &mut found);
    found.sort();
    found.truncate(MOST_FILES);
    found
}

fn look_in(folder: &Path, at: &Path, deep: usize, found: &mut Vec<(String, u64)>) {
    let Ok(entries) = fs::read_dir(at) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        // The entry itself, and not what a link points at.
        let Ok(what) = fs::symlink_metadata(&path) else {
            continue;
        };
        if what.is_dir() && deep < DEEPEST {
            look_in(folder, &path, deep + 1, found);
        }
        let name = path.strip_prefix(folder).ok().and_then(Path::to_str);
        let name = name.and_then(clarp_org::room_file_name);
        if let Some(name) = name.filter(|_| what.is_file()) {
            found.push((name, what.len()));
        }
    }
}

/// A file's text. `name` is one [`clarp_org::room_file_name`] passed; one that is a link out of
/// the folder is not the room's either.
pub(super) fn read(folder: &Path, name: &str) -> Result<String, String> {
    let none = || format!("There is no file {name} in this room.");
    let within = folder.canonicalize().map_err(|_| none())?;
    let path = within.join(name).canonicalize().map_err(|_| none())?;
    if !path.starts_with(&within) || !path.is_file() {
        return Err(none());
    }
    let mut bytes = Vec::new();
    fs::File::open(&path)
        .and_then(|file| file.take(MOST_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|_| none())?;
    if bytes.len() as u64 > MOST_BYTES {
        return Err(format!("{name} is too large to be read here."));
    }
    String::from_utf8(bytes).map_err(|_| format!("{name} is not text."))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_room_has_the_files_of_its_folder_and_no_other() {
        let root = crate::org::testing::Scratch::new("room-files");
        let folder = root.path().join("files");
        make(&folder).unwrap();
        fs::write(root.path().join("secret.txt"), "not the room's").unwrap();
        fs::write(folder.join("plan.md"), "the plan").unwrap();
        fs::create_dir(folder.join("notes")).unwrap();
        fs::write(folder.join("notes/one.md"), "one").unwrap();
        fs::write(folder.join(".hidden"), "hidden").unwrap();
        fs::write(folder.join("large.txt"), vec![b'a'; 300 * 1024]).unwrap();
        fs::write(folder.join("picture.png"), [0xff, 0xd8, 0xff]).unwrap();
        let out = root.path().join("secret.txt");
        std::os::unix::fs::symlink(out, folder.join("link.txt")).unwrap();
        std::os::unix::fs::symlink(root.path(), folder.join("up")).unwrap();

        let names: Vec<String> = list(&folder).into_iter().map(|(name, _)| name).collect();
        assert_eq!(
            names,
            ["large.txt", "notes/one.md", "picture.png", "plan.md"]
        );
        assert_eq!(read(&folder, "plan.md").unwrap(), "the plan");
        assert_eq!(read(&folder, "notes/one.md").unwrap(), "one");
        for name in [
            "link.txt",
            "up/secret.txt",
            "../secret.txt",
            "notes",
            "none",
        ] {
            let none = format!("There is no file {name} in this room.");
            assert_eq!(read(&folder, name).unwrap_err(), none);
        }
        assert!(
            read(&folder, "large.txt")
                .unwrap_err()
                .contains("too large")
        );
        assert!(
            read(&folder, "picture.png")
                .unwrap_err()
                .contains("not text")
        );
    }
}
