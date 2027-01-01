//! Copies of artifacts that another program opens. Those of what an
//! organization keeps go when the person may not read it any more.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use clarp_core::copies::{self, Copies};
use clarp_core::org_client::OrgKey;
use clarp_core::tr;

use crate::people_view::things;

/// A cancelled handoff owns only its staging file. In particular it cannot
/// unlink a previous, successful open of the very same bytes.
pub(crate) struct StagedCopy {
    temporary: tempfile::TempPath,
    pub path: PathBuf,
}

impl StagedCopy {
    pub(crate) fn write(copies: &Copies, name: &str, bytes: &[u8]) -> Result<Self, String> {
        let (copy, mut file) = Self::begin(copies.place(name, bytes)?)?;
        file.write_all(bytes).map_err(|e| e.to_string())?;
        Ok(copy)
    }

    /// One that is still empty, and where to write it.
    pub(crate) fn begin(path: PathBuf) -> Result<(Self, File), String> {
        Self::begun(path, &tempfile::Builder::new())
    }

    /// The same in the person's own folder of downloads. Its name says what it
    /// is, in case the app ends before all of it is there.
    pub(crate) fn begin_download(folder: &Path, name: &str) -> Result<(Self, File), String> {
        let name = clarp_core::links::safe_cache_filename(name, "artifact");
        let begins: String = name.chars().take(60).chain(['.']).collect();
        Self::begun(folder.join(name), tempfile::Builder::new().prefix(&begins).suffix(".part"))
    }

    fn begun(path: PathBuf, unfinished: &tempfile::Builder) -> Result<(Self, File), String> {
        let folder = path.parent().ok_or("invalid cache path")?;
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        let (file, temporary) = unfinished.tempfile_in(folder).map_err(|e| e.to_string())?.into_parts();
        Ok((Self { temporary, path }, file))
    }

    pub(crate) fn into_parts(self) -> (tempfile::TempPath, PathBuf) {
        (self.temporary, self.path)
    }

    /// Whether another program may open it. Of anything else the folder is
    /// shown, so that somebody can look at a script without running it.
    pub(crate) fn opens(&self) -> bool {
        let mut head = Vec::new();
        let read = File::open(&self.temporary).and_then(|file| file.take(4096).read_to_end(&mut head));
        let name = self.path.file_name().and_then(|name| name.to_str());
        read.is_ok() && name.is_some_and(|name| clarp_core::links::is_safe_openable_artifact(name, &head))
    }

    /// Publish only a complete, closed file, in one same-directory rename.
    pub(crate) fn publish(self) -> Result<PathBuf, String> {
        self.temporary.persist(&self.path).map_err(|e| e.error.to_string())?;
        Ok(self.path)
    }
}

/// Where copies of artifact `id` go. `owner` is whose it is among one's own.
pub(crate) fn of(id: &str, owner: &str) -> Result<Copies, String> {
    // i18n: artifact card status after "Couldn't open it:": this computer has no cache folder (lowercase)
    let cache = clarp_core::media::cache_dir().ok_or_else(|| tr!("no cache folder"))?;
    Ok(Copies::of(&cache, things::named(id).as_ref(), owner, id))
}

/// The person may not read artifact `id` any more. Whatever is still on its
/// way to another program must have been given up before.
pub(crate) fn end(org: &OrgKey, id: &str) {
    let (org, id) = (org.clone(), id.to_owned());
    in_the_background(move |cache| copies::end(cache, &org, &id));
}

/// The person is in `orgs`, and in no other organization any more.
pub(crate) fn keep_only(orgs: Vec<OrgKey>) {
    in_the_background(move |cache| copies::keep_only(cache, &orgs));
}

fn in_the_background(work: impl FnOnce(&Path) + Send + 'static) {
    if let Some(cache) = clarp_core::media::cache_dir() {
        crate::platform::runtime::handle().spawn_blocking(move || work(&cache));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A large file takes its time, and the app may be closed meanwhile.
    #[test]
    fn a_download_that_is_not_complete_says_what_it_is() {
        let folder = tempfile::tempdir().unwrap();
        let (copy, mut file) = StagedCopy::begin_download(folder.path(), "../Bird trips.zip").unwrap();
        file.write_all(b"half of it").unwrap();
        let there = || std::fs::read_dir(folder.path()).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect::<Vec<_>>();
        let [name] = &there()[..] else { panic!("{:?}", there()) };
        assert!(name.starts_with("Bird trips.zip.") && name.ends_with(".part"), "{name}");
        let (temporary, path) = copy.into_parts();
        assert_eq!(path, folder.path().join("Bird trips.zip"));
        // Whoever gives it up leaves nothing.
        drop(temporary);
        assert!(there().is_empty());
    }

    #[test]
    fn a_script_is_shown_and_not_opened() {
        let folder = tempfile::tempdir().unwrap();
        for (name, begins, opens) in [("trips.pdf", &b"%PDF-1.7"[..], true), ("trips.pdf", b"#!/bin/sh", false), ("trips.sh", b"echo", false)] {
            let (copy, mut file) = StagedCopy::begin(folder.path().join(name)).unwrap();
            file.write_all(begins).unwrap();
            assert_eq!(copy.opens(), opens, "{name}");
        }
    }
}
