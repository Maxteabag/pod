//! The faces agents are shown with: the pictures this Host ships, and where an app fetches
//! them.
//!
//! Which picture an agent has follows from its name, its tool and its model
//! ([`clarp_kernel::portraits`]). Here is what needs a disk: whether a picture is there,
//! what is in it, and handing it out. A picture's address carries its content, so an app
//! that fetched it keeps it until it is another picture; asked for under that address it
//! may be kept for a year, asked for without it is checked each time.
//!
//! The pictures are files beside the Host (`--static`, the directory that holds `avatars/`).
//! A Host that was given none shows its agents without a face.

use std::collections::HashMap;
use std::path::{Path as FilePath, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::SystemTime;

use clarp_kernel::portraits;
use sha2::{Digest, Sha256};

pub struct Faces {
    /// The directory that holds `avatars/`. `None`: this Host ships no pictures.
    root: Option<PathBuf>,
    /// What is in each file, for as long as the file is the same: when it was written, how
    /// long it is, and sixteen signs of its SHA-256.
    versions: Mutex<HashMap<PathBuf, (SystemTime, u64, String)>>,
    /// The pictures as they were when a list of agents was last made.
    shelf: Mutex<Arc<Shelf>>,
}

/// The directories an agent's picture is looked for in, under the root.
const AVATARS: &str = "avatars";
const ON_MODELS: &str = "avatars/models";
const OF_JANITORS: &str = "janitor-avatars";

/// Every picture that is there at one moment, each directory listed once: a list of agents
/// asks for a few pictures of each, most of which are not there, and a look on the disk for
/// every one of them costs more than the rest of the row.
#[derive(Default)]
pub(crate) struct Shelf {
    root: PathBuf,
    /// By directory and name: when it was written and how long it is, and what is in it once
    /// somebody asked.
    pictures: HashMap<(&'static str, String), (SystemTime, u64, OnceLock<String>)>,
}

impl Shelf {
    fn listed(root: PathBuf) -> Self {
        let mut pictures = HashMap::new();
        for under in [AVATARS, ON_MODELS, OF_JANITORS] {
            for entry in std::fs::read_dir(root.join(under)).into_iter().flatten() {
                // By its path, not by the entry: a link counts as the file it leads to.
                let Ok(entry) = entry else { continue };
                let Ok(found) = std::fs::metadata(entry.path()) else {
                    continue;
                };
                if let (true, Ok(written), Ok(name)) = (
                    found.is_file(),
                    found.modified(),
                    entry.file_name().into_string(),
                ) {
                    let picture = (written, found.len(), OnceLock::new());
                    pictures.insert((under, name), picture);
                }
            }
        }
        Self { root, pictures }
    }

    fn same_as(&self, other: &Self) -> bool {
        self.root == other.root
            && self.pictures.len() == other.pictures.len()
            && self.pictures.iter().all(|(name, (written, length, _))| {
                let known = other.pictures.get(name);
                known.is_some_and(|(at, long, _)| (at, long) == (written, length))
            })
    }

    /// The first of these files that is there, with what is in it.
    fn first(
        &self,
        faces: &Faces,
        under: &'static str,
        files: Vec<String>,
    ) -> Option<(String, String)> {
        files.into_iter().find_map(|file| {
            let key = (under, file);
            let (_, _, version) = self.pictures.get(&key)?;
            let known = match version.get() {
                Some(known) => known.clone(),
                None => {
                    let read = faces.version(&self.root.join(under).join(&key.1))?;
                    version.get_or_init(|| read).clone()
                }
            };
            Some((key.1, known))
        })
    }
}

/// Where the pictures of agents are looked up: on one [`Shelf`] for a list of agents, or each on
/// the disk for a row alone, which asks for a few.
#[derive(Clone)]
pub(crate) struct Lookup<'a> {
    faces: &'a Faces,
    shelf: Option<Arc<Shelf>>,
}

impl Lookup<'_> {
    pub(crate) fn shelf(&self) -> Option<&Arc<Shelf>> {
        self.shelf.as_ref()
    }

    fn first(&self, under: &'static str, files: Vec<String>) -> Option<(String, String)> {
        match &self.shelf {
            Some(shelf) => shelf.first(self.faces, under, files),
            None => self.faces.first(under, files),
        }
    }

    /// Where the picture of an agent that chose none is fetched: the one of its name, else
    /// the one of its tool. Empty: there is neither.
    pub(crate) fn of(&self, persona: &str, backend: &str) -> String {
        match self.first(AVATARS, portraits::files(persona, backend)) {
            Some((file, version)) => portraits::address(portraits::AVATARS, &file, &version),
            None => String::new(),
        }
    }

    /// Where the picture a janitor is shown with is fetched: the one of its job, else the
    /// one every janitor has. Empty: this Host ships neither.
    pub(crate) fn janitor(&self, file: &str) -> String {
        let files = vec![file.to_string(), "janitor-default.jpg".to_string()];
        match self.first(OF_JANITORS, files) {
            Some((file, version)) => format!("/static/janitor-avatars/{file}?v={version}"),
            None => String::new(),
        }
    }

    /// Where the picture of an agent on the model it runs is fetched, for a name that has
    /// one drawn for that family of model. Empty: it has none.
    pub(crate) fn on_model(
        &self,
        persona: &str,
        backend: &str,
        model: &str,
        default_model: &str,
    ) -> String {
        let files = portraits::model_files(persona, backend, model, default_model);
        match self.first(ON_MODELS, files) {
            Some((file, version)) => format!("{}/{file}?v={version}", portraits::MODEL_AVATARS),
            None => String::new(),
        }
    }
}

impl Faces {
    pub fn new(root: Option<PathBuf>) -> Self {
        Self {
            root,
            versions: Mutex::new(HashMap::new()),
            shelf: Mutex::default(),
        }
    }

    /// For a list of agents: the pictures there are now. As long as no picture changes it is the
    /// same shelf, and every answer is the same.
    pub(crate) fn listed(&self) -> Lookup<'_> {
        let now = self.root.clone().map(Shelf::listed).unwrap_or_default();
        let mut kept = self.shelf.lock().unwrap_or_else(PoisonError::into_inner);
        if !kept.same_as(&now) {
            *kept = Arc::new(now);
        }
        Lookup {
            faces: self,
            shelf: Some(kept.clone()),
        }
    }

    /// For an agent's row alone.
    pub(crate) fn alone(&self) -> Lookup<'_> {
        Lookup {
            faces: self,
            shelf: None,
        }
    }

    /// What is in a file, read once for every time the file changes. `None`: no file that
    /// can be read.
    fn version(&self, path: &FilePath) -> Option<String> {
        let found = std::fs::metadata(path)
            .ok()
            .filter(std::fs::Metadata::is_file)?;
        let written = found.modified().ok()?;
        let key = (written, found.len());
        {
            let versions = self.versions.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some((at, length, version)) = versions.get(path)
                && (*at, *length) == key
            {
                return Some(version.clone());
            }
        }
        let bytes = std::fs::read(path).ok()?;
        let digest = Sha256::digest(&bytes);
        let version: String = digest
            .iter()
            .take(8)
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let mut versions = self.versions.lock().unwrap_or_else(PoisonError::into_inner);
        versions.insert(path.to_path_buf(), (key.0, key.1, version.clone()));
        Some(version)
    }

    /// The first of these files that is there, with what is in it.
    fn first(&self, under: &str, files: Vec<String>) -> Option<(String, String)> {
        let root = self.root.as_ref()?.join(under);
        files.into_iter().find_map(|file| {
            let version = self.version(&root.join(&file))?;
            Some((file, version))
        })
    }

    /// [`Lookup::of`].
    pub fn of(&self, persona: &str, backend: &str) -> String {
        self.alone().of(persona, backend)
    }

    /// [`Lookup::janitor`].
    pub fn janitor(&self, file: &str) -> String {
        self.alone().janitor(file)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_has_the_picture_of_its_name_else_of_its_tool_and_none_where_none_is_shipped() {
        let root = std::env::temp_dir().join(format!("clarp-faces-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("avatars/models")).unwrap();
        std::fs::write(root.join("avatars/claire.png"), b"claire").unwrap();
        std::fs::write(root.join("avatars/default-codex.png"), b"codex").unwrap();
        std::fs::write(
            root.join("avatars/models/claire.opus.png"),
            b"claire on opus",
        )
        .unwrap();
        let faces = Faces::new(Some(root.clone()));
        // sha256("claire") begins 0bb5...: what is in the file is in its address.
        let claire = faces.of("Claire", "claude");
        assert!(
            claire.starts_with("/static/avatars/claire.png?v="),
            "{claire}"
        );
        assert_eq!(claire.len(), "/static/avatars/claire.png?v=".len() + 16);
        assert_eq!(
            faces.of("Claire", "claude"),
            claire,
            "read once, said the same"
        );
        assert!(
            faces
                .of("Nobody", "codex")
                .starts_with("/static/avatars/default-codex.png?v=")
        );
        assert_eq!(
            faces.of("Nobody", "claude"),
            "",
            "no picture of the name, none of the tool"
        );
        assert!(
            faces
                .listed()
                .on_model("Claire", "claude", "claude-opus-5-5", "")
                .starts_with("/static/avatars/models/claire.opus.png?v=")
        );
        assert_eq!(
            faces
                .listed()
                .on_model("Claire", "claude", "claude-sonnet-5-5", ""),
            ""
        );
        assert_eq!(
            faces.listed().on_model("Claire", "claude", "", ""),
            "",
            "Claude Code names no family"
        );
        // A list looks once at what is there, and says the same of every agent.
        let listed = faces.listed();
        for (name, tool) in [
            ("Claire", "claude"),
            ("Nobody", "codex"),
            ("Nobody", "claude"),
        ] {
            assert_eq!(
                listed.of(name, tool),
                faces.of(name, tool),
                "{name} on {tool}"
            );
        }
        let same = |one: &Lookup<'_>, other: &Lookup<'_>| {
            Arc::ptr_eq(one.shelf().unwrap(), other.shelf().unwrap())
        };
        assert!(same(&faces.listed(), &listed), "no picture changed");
        // Another picture under the same name has another address.
        std::fs::write(root.join("avatars/claire.png"), b"claire, drawn again").unwrap();
        assert_ne!(faces.of("Claire", "claude"), claire);
        let again = faces.listed();
        assert!(!same(&again, &listed));
        assert_eq!(again.of("Claire", "claude"), faces.of("Claire", "claude"));
        // A Host that ships none shows no face.
        let none = Faces::new(None);
        assert_eq!(
            (
                none.of("Claire", "claude"),
                none.listed().on_model("Claire", "claude", "opus", "")
            ),
            (String::new(), String::new())
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
