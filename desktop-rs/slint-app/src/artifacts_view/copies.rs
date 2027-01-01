//! Copies of artifacts that another program opens. Those of what an
//! organization keeps go when the person may not read it any more.

use std::io::Write;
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
        let path = copies.place(name, bytes)?;
        let folder = path.parent().ok_or("invalid cache path")?;
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        let mut file = tempfile::NamedTempFile::new_in(folder).map_err(|e| e.to_string())?;
        file.write_all(bytes).map_err(|e| e.to_string())?;
        Ok(Self { temporary: file.into_temp_path(), path })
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
