//! What `pod-admin doctor` says of the histories of artifacts.

use std::collections::BTreeMap;
use std::path::Path;

use clarp_kernel::artifacts::history::REVISION_ENDING;
use serde::Serialize;

use crate::edge::App;

/// What the earlier versions of all artifacts take on the disk. Nothing takes them away, also not
/// discarding the artifact, so the owner can see what they weigh.
#[derive(Debug, Default, PartialEq, Serialize)]
pub(super) struct Status {
    /// What the artifacts said in each version.
    bytes: u64,
    /// Published files, recordings most of all, that only earlier versions use.
    earlier_files_bytes: u64,
}

impl Status {
    pub(super) fn line(&self) -> String {
        let mib = |bytes: u64| bytes as f64 / (1024.0 * 1024.0);
        format!(
            "OK    Artifact history: {:.1} MiB, and {:.1} MiB in files only earlier versions use",
            mib(self.bytes),
            mib(self.earlier_files_bytes)
        )
    }
}

pub(super) async fn status(app: &App) -> Status {
    let directory = app.fleet.directory();
    let mut files = BTreeMap::new();
    for member in directory.members.iter().chain(&directory.janitors) {
        let books = &member.agent.view().books;
        files.extend(books.artifacts.earlier_files(&books.media));
    }
    let media = app.config.data_dir.join("media");
    let bytes = tokio::task::spawn_blocking(move || weight(&media)).await;
    Status {
        bytes: bytes.unwrap_or(0),
        earlier_files_bytes: files.values().sum(),
    }
}

/// The weight of the kept payloads and pages, which lie in folders beside the published files.
fn weight(media: &Path) -> u64 {
    let of_a_version = |entry: &std::fs::DirEntry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        name.ends_with(REVISION_ENDING) || name.ends_with(".html")
    };
    let folders = std::fs::read_dir(media).into_iter().flatten().flatten();
    folders
        .filter_map(|folder| std::fs::read_dir(folder.path()).ok())
        .flat_map(|files| files.flatten().filter(of_a_version))
        .filter_map(|file| Some(file.metadata().ok()?.len()))
        .sum()
}
