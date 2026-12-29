//! The agent's folder, and the way to anything in it.
use clarp_privacy::kept_out::{KeptOut, kept_out};
use std::fs::{File, Metadata};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Component, Path, PathBuf};

const OUTSIDE: &str = "refused: it is outside the agent's folder";

pub(super) struct Root {
    /// With every link followed.
    pub path: PathBuf,
    /// This Host's own folders, which hold every agent's words and its keys.
    hosts: Vec<PathBuf>,
}

impl Root {
    pub fn open(cwd: &str, hosts: &[PathBuf]) -> Result<Self, String> {
        let gone = |why: std::io::Error| format!("the agent's folder cannot be read: {why}");
        let path = Path::new(cwd).canonicalize().map_err(gone)?;
        if !path.is_dir() {
            return Err("the agent's folder is no folder".to_owned());
        }
        let hosts = hosts.iter().filter_map(|host| host.canonicalize().ok());
        // An agent may have been given a place of its own inside one.
        let hosts = hosts.filter(|host| path == *host || !path.starts_with(host));
        Ok(Self {
            hosts: hosts.collect(),
            path,
        })
    }

    /// Why this is not shown. The path is the whole one, with every link in it followed.
    pub fn refusal(&self, path: &Path) -> Option<&'static str> {
        if self.hosts.iter().any(|host| path.starts_with(host)) {
            return Some("this Host's own files are never read");
        }
        kept_out(path).map(KeptOut::words)
    }

    /// Where something the model names is, with every link followed: inside the folder, and
    /// nothing that is kept out.
    pub fn find(&self, asked: &str) -> Result<PathBuf, String> {
        let named = self.named(asked)?;
        let found = named
            .canonicalize()
            .map_err(|why| format!("{asked:?} cannot be read: {why}"))?;
        if !found.starts_with(&self.path) {
            return Err(format!(
                "{OUTSIDE}: {asked:?} is a link that leads out of it"
            ));
        }
        match self.refusal(&found) {
            Some(why) => Err(format!("refused: {why}")),
            None => Ok(found),
        }
    }

    /// The path as it is written, before anything is looked up: what is refused by its name is
    /// refused whether it is there or not.
    pub fn named(&self, asked: &str) -> Result<PathBuf, String> {
        let mut named = self.path.clone();
        for part in Path::new(asked).components() {
            match part {
                Component::RootDir => named = PathBuf::from("/"),
                Component::ParentDir => {
                    named.pop();
                }
                Component::Normal(name) => named.push(name),
                Component::CurDir | Component::Prefix(_) => {}
            }
        }
        if !named.starts_with(&self.path) {
            // The folder may have been reached by a link, and be named that way.
            let real = named.canonicalize().ok();
            named = real
                .filter(|real| real.starts_with(&self.path))
                .ok_or(OUTSIDE)?;
        }
        match self.refusal(&named) {
            Some(why) => Err(format!("refused: {why}")),
            None => Ok(named),
        }
    }

    /// Opens a plain file that [`Self::find`] found. Nothing that was put in its place since is
    /// opened: no link, and no pipe that would never end.
    pub fn file(&self, found: &Path) -> Result<(File, Metadata), String> {
        let failed = |why: std::io::Error| format!("it cannot be read: {why}");
        let file = File::options()
            .read(true)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
            .open(found)
            .map_err(failed)?;
        let opened = file.metadata().map_err(failed)?;
        if !opened.is_file() {
            return Err("it is no plain file".to_owned());
        }
        let there = found.symlink_metadata().map_err(failed)?;
        let same = (opened.dev(), opened.ino()) == (there.dev(), there.ino())
            && found.canonicalize().is_ok_and(|now| now == found);
        if !same {
            return Err("it changed while it was opened".to_owned());
        }
        Ok((file, opened))
    }

    /// A path as the model is shown it: from the folder on.
    pub fn shown(&self, path: &Path) -> String {
        let inside = path.strip_prefix(&self.path).unwrap_or(path);
        if inside.as_os_str().is_empty() {
            return ".".to_owned();
        }
        one_line(&inside.to_string_lossy())
    }
}

/// A name with what would break its line written out.
pub(super) fn one_line(name: &str) -> String {
    name.chars()
        .flat_map(|c| {
            let (plain, written) = if c.is_control() {
                (None, Some(c.escape_default()))
            } else {
                (Some(c), None)
            };
            plain.into_iter().chain(written.into_iter().flatten())
        })
        .collect()
}
