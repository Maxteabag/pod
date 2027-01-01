//! Copies of artifacts that are made for another program to open.
//!
//! Those of one's own stay, because they may have been edited there. What an
//! organization keeps has a folder here for each artifact. It is emptied when
//! the person may not read the artifact any more, when they leave the
//! organization, and when the app starts. What they changed in the other
//! program stays there too: that is their own work.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::artifact_summary::sha256_hex;
use crate::links::{artifact_copy_path, safe_cache_filename};
use crate::org_client::OrgKey;

/// In the app's cache folder.
const SHARED: &str = "shared";
/// Films are written here while they arrive, under names of their own. No
/// player changes them.
const FILMS: &str = "video";
/// What the name of a file begins with that is not all written yet.
const UNFINISHED: &str = ".tmp";

/// Where the copies of one artifact go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Copies {
    Own { cache: PathBuf, owner: String, id: String },
    /// The artifact's own folder.
    Shared(PathBuf),
}

impl Copies {
    /// Of artifact `id`. `keeper` is the organization that keeps it, and the
    /// ID it has there. Without one it is one's own, and `owner` says whose.
    pub fn of(cache: &Path, keeper: Option<&(OrgKey, String)>, owner: &str, id: &str) -> Self {
        match keeper {
            Some((org, id)) => Self::shared(cache, org, id),
            None => Self::Own { cache: cache.to_owned(), owner: owner.to_owned(), id: id.to_owned() },
        }
    }

    /// Of artifact `id`, which `org` keeps.
    pub fn shared(cache: &Path, org: &OrgKey, id: &str) -> Self {
        Self::Shared(cache.join(SHARED).join(org.local_name()).join(&sha256_hex(id)[..24]))
    }

    /// The same copies in another folder.
    pub fn within(&self, folder: &Path) -> Self {
        match self {
            Self::Own { owner, id, .. } => Self::Own { cache: folder.to_owned(), owner: owner.clone(), id: id.clone() },
            Self::Shared(_) => Self::Shared(folder.to_owned()),
        }
    }

    pub fn folder(&self) -> &Path {
        match self {
            Self::Own { cache: folder, .. } | Self::Shared(folder) => folder,
        }
    }

    pub fn films(&self) -> PathBuf {
        self.folder().join(FILMS)
    }

    /// Where a copy goes that holds `bytes`. Nothing else has the same place.
    pub fn place(&self, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
        match self {
            Self::Own { cache, owner, id } => artifact_copy_path(cache, owner, id, name, bytes),
            // The folder says what was written there.
            Self::Shared(folder) => Ok(folder.join(sum(bytes)?).join(safe_cache_filename(name, "artifact"))),
        }
    }

    /// The same place for a file of an organization that is still on its way,
    /// by its checksum.
    pub fn place_of(&self, name: &str, checksum: &str) -> Option<PathBuf> {
        let Self::Shared(folder) = self else { return None };
        let sum = checksum.get(..NAMED_BY).filter(|sum| sum.bytes().all(|b| b.is_ascii_hexdigit()))?;
        Some(folder.join(sum.to_ascii_lowercase()).join(safe_cache_filename(name, "artifact")))
    }
}

/// The person may not read artifact `id` of `org` any more.
pub fn end(cache: &Path, org: &OrgKey, id: &str) {
    clear(Copies::shared(cache, org, id).folder());
}

/// Those of every organization but `orgs` go.
pub fn keep_only(cache: &Path, orgs: &[OrgKey]) {
    let kept: Vec<String> = orgs.iter().map(OrgKey::local_name).collect();
    let shared = cache.join(SHARED);
    for entry in fs::read_dir(&shared).into_iter().flatten().flatten() {
        if !kept.iter().any(|kept| entry.file_name() == kept.as_str()) {
            clear(&entry.path());
        }
    }
    // Fails while anything is left in it.
    let _ = fs::remove_dir(shared);
}

/// Removes what this app wrote below `folder`, and the folders that leaves
/// empty. No link is followed.
fn clear(folder: &Path) {
    if !fs::symlink_metadata(folder).is_ok_and(|folder| folder.is_dir()) {
        return;
    }
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| !kind.is_file()) {
            clear(&path);
        } else if is_as_written(&path)
            && let Err(error) = fs::remove_file(&path)
        {
            // Its name says what it is, and belongs in no log.
            eprintln!("clarp: a copy of a shared artifact could not be removed: {error}");
        }
    }
    let _ = fs::remove_dir(folder);
}

fn is_as_written(path: &Path) -> bool {
    let name = |path: Option<&Path>| path.and_then(Path::file_name).unwrap_or_default().to_string_lossy().into_owned();
    let folder = name(path.parent());
    folder == FILMS || name(Some(path)).starts_with(UNFINISHED) || File::open(path).is_ok_and(|file| sum(file).is_ok_and(|sum| sum == folder))
}

/// So many digits of its checksum name a file.
const NAMED_BY: usize = 32;

/// What names a file by all that is in it.
fn sum(mut file: impl Read) -> Result<String, String> {
    let mut sum = Sha256::new();
    io::copy(&mut file, &mut sum).map_err(|error| error.to_string())?;
    Ok(sum.finalize().iter().take(NAMED_BY / 2).map(|byte| format!("{byte:02x}")).collect())
}
