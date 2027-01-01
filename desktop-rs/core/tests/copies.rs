//! Copies of artifacts that another program opens, and when they go.

use std::path::{Path, PathBuf};

use clarp_core::copies::{self, Copies};
use clarp_core::org_client::OrgKey;

const TABLE: &[u8] = b"lake,birds\nnorth,12\n";

/// A folder of the test's own, which goes with it.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("pod-copies-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn alpha() -> OrgKey {
    OrgKey::new("org_alpha", "https://alpha.example.test")
}

fn beta() -> OrgKey {
    OrgKey::new("org_beta", "https://beta.example.test")
}

fn write(copies: &Copies, name: &str, bytes: &[u8]) -> PathBuf {
    let path = copies.place(name, bytes).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, bytes).unwrap();
    path
}

fn files_in(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    let paths = entries.map(|entry| entry.unwrap().path());
    paths.flat_map(|path| if path.is_dir() { files_in(&path) } else { vec![path] }).collect()
}

#[test]
fn every_copy_has_a_place_of_its_own() {
    let cache = Path::new("/cache");
    let copies = Copies::shared(cache, &alpha(), "art_1");
    let place = copies.place("../../Birds by lake.csv", TABLE).unwrap();
    assert!(place.starts_with(copies.folder()) && copies.folder().starts_with(cache), "{}", place.display());
    assert_eq!(place.file_name().unwrap(), "Birds by lake.csv");
    assert_eq!(copies.place("Birds by lake.csv", TABLE).unwrap(), place);
    assert_ne!(copies.place("Birds by lake.csv", b"another version").unwrap(), place);
    for other in [Copies::shared(cache, &alpha(), "art_2"), Copies::shared(cache, &beta(), "art_1")] {
        assert_ne!(other.folder(), copies.folder());
    }
    // The folders say neither where it is kept nor which one it is.
    let folder = copies.folder().to_str().unwrap();
    assert!(!folder.contains("alpha") && !folder.contains("art_1"), "{folder}");
}

/// A file that is still on its way has said what will be in it.
#[test]
fn a_file_that_comes_piece_by_piece_has_the_same_place() {
    let copies = Copies::shared(Path::new("/cache"), &alpha(), "art_1");
    let sum = clarp_core::org_client::sha256_hex(TABLE);
    assert_eq!(copies.place_of("Birds by lake.csv", &sum), Some(copies.place("Birds by lake.csv", TABLE).unwrap()));
    assert_eq!(copies.place_of("../../Birds by lake.csv", &sum), copies.place_of("Birds by lake.csv", &sum));
    for odd in ["", "abc", "../../../../../../../../../../../../../../etc", &"g".repeat(64)] {
        assert_eq!(copies.place_of("a.csv", odd), None, "{odd}");
    }
    let own = Copies::Own { cache: "/cache".into(), owner: "host-a".into(), id: "clip".into() };
    assert_eq!(own.place_of("a.csv", &sum), None);
}

/// What is one's own is filed as before.
#[test]
fn what_is_ones_own_has_the_place_it_had() {
    let copies = Copies::Own { cache: "/cache".into(), owner: "host-a".into(), id: "clip".into() };
    let before = clarp_core::links::artifact_copy_path(Path::new("/cache"), "host-a", "clip", "a.pdf", b"bytes");
    assert_eq!(copies.place("a.pdf", b"bytes"), before);
    assert_eq!(copies.folder(), Path::new("/cache"));
}

#[test]
fn nothing_of_an_artifact_is_left_once_it_is_over() {
    let root = Folder::new();
    let copies = Copies::shared(root.path(), &alpha(), "art_1");
    write(&copies, "Birds by lake.csv", TABLE);
    write(&copies, "Birds by lake.csv", b"the version before");
    // One that was opened from the side panel has a folder for each click.
    write(&copies.within(&copies.folder().join("clarp-open-1")), "Map.png", b"a picture");
    std::fs::create_dir_all(copies.films()).unwrap();
    std::fs::write(copies.films().join("video-1.mp4"), b"a film").unwrap();
    // The app ended while it wrote this one.
    std::fs::write(copies.folder().join(".tmpA1b2C3"), b"lake,bir").unwrap();
    let another = write(&Copies::shared(root.path(), &alpha(), "art_2"), "Notes.txt", b"notes");
    let elsewhere = write(&Copies::shared(root.path(), &beta(), "art_1"), "Notes.txt", b"notes");

    copies::end(root.path(), &alpha(), "art_1");
    assert!(!copies.folder().exists(), "{:?}", files_in(copies.folder()));
    assert!(another.exists() && elsewhere.exists());
}

/// Somebody opened a table and went on working in that copy.
#[test]
fn what_the_person_changed_in_it_is_theirs() {
    let root = Folder::new();
    let copies = Copies::shared(root.path(), &alpha(), "art_1");
    let changed = write(&copies, "Birds by lake.csv", TABLE);
    std::fs::write(&changed, b"lake,birds\nnorth,12\nsouth,3\n").unwrap();
    let beside = changed.with_file_name("My own notes.txt");
    std::fs::write(&beside, b"ask about the south").unwrap();
    let as_it_was = write(&copies, "Birds by lake.csv", b"the version before");

    copies::end(root.path(), &alpha(), "art_1");
    copies::keep_only(root.path(), &[]);
    assert_eq!(std::fs::read(&changed).unwrap(), b"lake,birds\nnorth,12\nsouth,3\n");
    assert!(beside.exists());
    assert!(!as_it_was.exists());
}

#[test]
fn an_organization_that_was_left_takes_its_copies_along() {
    let root = Folder::new();
    let here = write(&Copies::shared(root.path(), &alpha(), "art_1"), "Notes.txt", b"notes");
    let left = write(&Copies::shared(root.path(), &beta(), "art_1"), "Notes.txt", b"notes");
    let own = Copies::Own { cache: root.path().into(), owner: "host-a".into(), id: "clip".into() };
    let own = write(&own, "Notes.txt", b"notes");

    copies::keep_only(root.path(), &[alpha()]);
    assert!(here.exists() && !left.exists());
    copies::keep_only(root.path(), &[]);
    assert_eq!(files_in(root.path()), [own]);
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1, "no empty folder is left");
    // There is nothing to do on a computer that never had any.
    copies::keep_only(&root.path().join("nowhere"), &[]);
    copies::end(&root.path().join("nowhere"), &alpha(), "art_1");
}

#[cfg(unix)]
#[test]
fn a_link_out_of_the_folder_is_not_followed() {
    use std::os::unix::fs::symlink;

    let root = Folder::new();
    let mine = root.path().join("mine/video");
    std::fs::create_dir_all(&mine).unwrap();
    std::fs::write(mine.join("birthday.mp4"), b"mine").unwrap();
    let copies = Copies::shared(&root.path().join("cache"), &alpha(), "art_1");
    std::fs::create_dir_all(copies.folder()).unwrap();
    symlink(&mine, copies.films()).unwrap();
    symlink(mine.join("birthday.mp4"), copies.folder().join(".tmplink")).unwrap();

    copies::end(&root.path().join("cache"), &alpha(), "art_1");
    assert!(mine.join("birthday.mp4").exists());
}
