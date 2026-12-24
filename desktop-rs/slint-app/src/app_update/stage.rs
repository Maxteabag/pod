//! Download into private scratch, verify, then hand ownership of the payload to the UI.
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use tempfile::{Builder, TempDir};
use zip::ZipArchive;

use super::release::{Candidate, Checker, Result};

const MAX_ZIP_BYTES: u64 = 512 * 1024 * 1024;
const MAX_EXTRACTED_BYTES: u64 = 1024 * 1024 * 1024;

pub(super) struct Staged {
    pub(super) sha: String,
    pub(super) folder: TempDir,
    pub(super) payload: PathBuf,
}

pub(super) enum Outcome {
    Current,
    /// When the build came out, in epoch milliseconds.
    Available(i64),
    AlreadyStaged,
    Ready(Staged),
}

pub(super) fn check(
    checker: &mut Checker,
    folder: &Path,
    staged_sha: Option<&str>,
    download: bool,
    extract: impl FnOnce(&Path, &Path) -> Result<PathBuf>,
) -> Result<Outcome> {
    let Some(candidate) = checker.check()? else {
        return Ok(Outcome::Current);
    };
    if staged_sha == Some(&candidate.sha) {
        return Ok(Outcome::AlreadyStaged);
    }
    if !download {
        return Ok(Outcome::Available(candidate.released_at_ms));
    }
    stage(checker, candidate, folder, extract).map(Outcome::Ready)
}

fn stage(
    checker: &Checker,
    candidate: Candidate,
    root: &Path,
    extract: impl FnOnce(&Path, &Path) -> Result<PathBuf>,
) -> Result<Staged> {
    fs::create_dir_all(root)?;
    let folder = Builder::new().prefix("update-").tempdir_in(root)?;
    let checksum_name = format!("{}.sha256", candidate.filename);
    let checksum = folder.path().join(&checksum_name);
    let archive = folder.path().join(&candidate.filename);
    download(checker, &checksum_name, &checksum, 4096)?;
    download(checker, &candidate.filename, &archive, MAX_ZIP_BYTES)?;
    verify(&archive, &fs::read_to_string(&checksum)?)?;
    let payload = extract(&archive, folder.path())?;
    fs::remove_file(archive)?;
    fs::remove_file(checksum)?;
    Ok(Staged {
        sha: candidate.sha,
        folder,
        payload,
    })
}

fn download(checker: &Checker, name: &str, path: &Path, limit: u64) -> Result<()> {
    let response = checker
        .client
        .get(checker.download_url(name)?)
        .send()?
        .error_for_status()?;
    if response.status() != reqwest::StatusCode::OK {
        return Err("unexpected Desktop asset response".into());
    }
    let partial = path.with_extension("part");
    let mut output = File::create(&partial)?;
    if io::copy(&mut response.take(limit + 1), &mut output)? > limit {
        return Err("Desktop update download is too large".into());
    }
    output.sync_all()?;
    drop(output);
    fs::rename(partial, path)?;
    Ok(())
}

pub(super) fn verify(archive: &Path, checksum: &str) -> Result<()> {
    let expected = checksum.split_ascii_whitespace().next().unwrap_or_default();
    if expected.len() != 64 || !expected.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("invalid Desktop update checksum".into());
    }
    let mut hash = Sha256::new();
    io::copy(&mut File::open(archive)?, &mut hash)?;
    if !format!("{:x}", hash.finalize()).eq_ignore_ascii_case(expected) {
        return Err("Desktop update checksum mismatch".into());
    }
    Ok(())
}

/// Release archives contain regular files and directories with portable names.
/// Validate all entries before handing the archive to a platform extractor.
pub(super) fn open_zip(path: &Path) -> Result<ZipArchive<File>> {
    let mut zip = ZipArchive::new(File::open(path)?)?;
    zip.validate_header_consistency()?;
    let mut size = 0u64;
    let mut names = HashSet::new();
    for index in 0..zip.len() {
        let entry = zip.by_index_raw(index)?;
        let name = entry.name()?;
        let safe = entry.name_raw() == name.as_bytes()
            && name.trim_end_matches('/').split('/').all(|part| {
                !part.is_empty()
                    && !part.ends_with(['.', ' '])
                    && part
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"._- ".contains(&byte))
            });
        let regular = entry.unix_mode().is_none_or(|mode| {
            mode & 0o7000 == 0 && matches!(mode & 0o170000, 0 | 0o040000 | 0o100000)
        });
        if !safe || !regular || !names.insert(name.trim_end_matches('/').to_ascii_lowercase()) {
            return Err("unsafe path or entry type in Desktop update archive".into());
        }
        size = size.saturating_add(entry.size());
        if size > MAX_EXTRACTED_BYTES {
            return Err("Desktop update expands beyond the size limit".into());
        }
    }
    Ok(zip)
}

#[cfg(any(windows, test))]
pub(super) fn extract_windows(archive: &Path, folder: &Path) -> Result<PathBuf> {
    let mut zip = open_zip(archive)?;
    let path = folder.join("pod-desktop.exe");
    let mut binary = zip.by_name("pod-desktop.exe")?;
    if !binary.is_file() || binary.size() == 0 {
        return Err("Desktop update has no executable".into());
    }
    let size = binary.size();
    let mut output = File::options().write(true).create_new(true).open(&path)?;
    if io::copy(&mut binary.by_ref().take(size + 1), &mut output)? != size {
        return Err("Desktop executable size differs from its archive entry".into());
    }
    output.sync_all()?;
    Ok(path)
}
