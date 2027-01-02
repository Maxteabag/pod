//! Files a command saves where it was called (`pod-admin org artifact download`).
//!
//! The Host says which files and where it gives them out. Here they are fetched from it and
//! written with the rights of whoever called the command. All of them are here and whole before
//! the first one gets its name, and what does not come whole leaves nothing. The names are the
//! caller's own, or are made here: never one that somebody else gave a file. One that is there
//! already stays, unless the caller says otherwise.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use clarp_kernel::media;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use super::tool::ToolOutcome;
use crate::org::artifacts::SAID_TO_BE;
use crate::org::server::http;
use crate::tools::{Save, Saved};

/// The Host may have to fetch a file itself first, from far away.
const PATIENCE: Duration = Duration::from_secs(900);
/// The most that is read of a refusal.
const REFUSAL_MOST: u64 = 64 * 1024;
const BYTES: &str = "application/octet-stream";

/// The Host a command was called on, and as whom.
pub(super) struct Called<'a> {
    pub address: &'a str,
    pub token: &'a str,
    pub owner_mode: bool,
    /// The turn it was called in.
    pub turn: Option<&'a str>,
}

/// A file that is all here and has no name yet.
struct Fetched {
    part: Part,
    media_id: String,
    content_type: String,
    size_bytes: u64,
    sha256: String,
}

pub(super) fn save(host: &Called<'_>, asked: &Save) -> ToolOutcome {
    let (exit, stdout, stderr) = match saved(host, asked) {
        Ok(files) => {
            let mut said = json!({ "ok": true, "files": files });
            if !asked.note.is_empty() {
                said["note"] = json!(asked.note);
            }
            let said = serde_json::to_string_pretty(&said).unwrap_or_default();
            (0, format!("{said}\n"), String::new())
        }
        Err(why) => (1, String::new(), format!("pod-admin: {why}\n")),
    };
    ToolOutcome {
        exit,
        stdout,
        stderr,
    }
}

fn saved(host: &Called<'_>, asked: &Save) -> Result<Vec<Value>, String> {
    let output = Path::new(&asked.output);
    let at = |path: &Path, why: io::Error| format!("{}: {why}", path.display());
    if asked.folder {
        fs::create_dir_all(output).map_err(|why| at(output, why))?;
    }
    let folder = output.is_dir();
    let into = match output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        _ if folder => output,
        Some(parent) => parent,
        None => Path::new("."),
    };
    // What may not be written is not fetched.
    if !folder && !asked.force {
        is_free(output)?;
    }
    let mut fetched = Vec::new();
    for file in &asked.files {
        let one = fetch(host, file, into)?;
        let target = if folder {
            output.join(one.name())
        } else {
            output.to_owned()
        };
        if !asked.force {
            is_free(&target)?;
        }
        fetched.push((one, target));
    }
    let mut files = Vec::new();
    for (one, target) in fetched {
        one.part
            .named(&target, asked.force)
            .map_err(|why| at(&target, why))?;
        let path = std::path::absolute(&target).unwrap_or(target);
        files.push(json!({
            "path": path.display().to_string(),
            "media_id": one.media_id,
            "content_type": one.content_type,
            "size_bytes": one.size_bytes,
            "sha256": one.sha256,
        }));
    }
    Ok(files)
}

/// Refuses a name that something has already, a link that leads nowhere among it.
fn is_free(target: &Path) -> Result<(), String> {
    if fs::symlink_metadata(target).is_err() {
        return Ok(());
    }
    Err(format!(
        "{} is there already. Say --force to replace it.",
        target.display()
    ))
}

impl Fetched {
    /// The name it gets where the caller gave none: its id, and what its kind is called.
    fn name(&self) -> String {
        let of_kind = media::extension("", &self.content_type);
        let of_kind = if of_kind == ".img" {
            ".bin"
        } else {
            of_kind.as_str()
        };
        format!("{}{of_kind}", self.media_id)
    }
}

/// The type a file is said to have, where that is a type and nothing else.
fn plain_type(said: &str) -> &str {
    let plain = said.split(';').next().unwrap_or_default().trim();
    let word = |word: &str| {
        let fits = |ch: char| ch.is_ascii_alphanumeric() || "+.-".contains(ch);
        !word.is_empty() && word.len() <= 80 && word.chars().all(fits)
    };
    let is_one = plain
        .split_once('/')
        .is_some_and(|(kind, of)| word(kind) && word(of));
    if is_one { plain } else { BYTES }
}

fn fetch(host: &Called<'_>, file: &Saved, into: &Path) -> Result<Fetched, String> {
    let plain = |ch: char| ch.is_ascii_alphanumeric() || "_-".contains(ch);
    let is_id = !file.media_id.is_empty() && file.media_id.chars().all(plain);
    if !is_id || !file.path.starts_with('/') {
        return Err("the Host named a file in a way this program does not understand".to_owned());
    }
    let address = host
        .address
        .trim_start_matches("http://")
        .trim_end_matches('/');
    let agent = http(Some(PATIENCE));
    // It is compared as it was sent.
    let mut request = agent
        .get(format!("http://{address}{}", file.path))
        .header("Accept-Encoding", "identity");
    if !host.token.is_empty() {
        request = request.header("Authorization", format!("Bearer {}", host.token));
        if host.owner_mode {
            request = request.header(crate::OWNER_MODE_HEADER, "1");
        }
    }
    if let Some(turn) = host.turn {
        request = request.header(crate::turn_identity::HEADER, turn);
    }
    let mut answered = request
        .call()
        .map_err(|why| format!("the Host at {address} does not answer: {why}"))?;
    let status = answered.status().as_u16();
    if status != 200 {
        let mut said = String::new();
        let body = answered.body_mut().as_reader();
        let _ = body.take(REFUSAL_MOST).read_to_string(&mut said);
        return Err(format!("HTTP {status}: {}", said.trim()));
    }
    let field = |name: &str| {
        let value = answered.headers().get(name)?.to_str().ok()?;
        Some(value.trim().to_owned())
    };
    let promised = field("etag").map(|tag| tag.trim_matches('"').to_owned());
    let length = field("content-length").and_then(|said| said.parse::<u64>().ok());
    let content_type = field(SAID_TO_BE).unwrap_or_default();
    let content_type = plain_type(&content_type).to_owned();
    let not_whole = || {
        format!(
            "the file {} did not come whole. Nothing was saved",
            file.media_id
        )
    };
    let not_written = |why: io::Error| format!("{}: {why}", into.display());
    let part = Part::new(into).map_err(not_written)?;
    let mut to = part.open().map_err(not_written)?;
    let mut from = answered.body_mut().as_reader();
    let (mut size_bytes, mut digest) = (0_u64, Sha256::new());
    let mut piece = vec![0; 64 * 1024];
    loop {
        let read = from.read(&mut piece).map_err(|_| not_whole())?;
        if read == 0 {
            break;
        }
        size_bytes += read as u64;
        digest.update(&piece[..read]);
        to.write_all(&piece[..read]).map_err(not_written)?;
    }
    let sha256 = format!("{:x}", digest.finalize());
    let is_whole = match file.given_on {
        true => length == Some(size_bytes),
        false => promised.as_deref() == Some(sha256.as_str()),
    };
    if !is_whole {
        return Err(not_whole());
    }
    Ok(Fetched {
        part,
        media_id: file.media_id.clone(),
        content_type,
        size_bytes,
        sha256,
    })
}

/// A file while it has no name of its own. Unless it gets one it is gone again.
struct Part {
    path: PathBuf,
}

impl Part {
    fn new(into: &Path) -> io::Result<Self> {
        let path = into.join(format!(".pod-{}.part", crate::ids::hex(8)));
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        Ok(Self { path })
    }

    fn open(&self) -> io::Result<File> {
        OpenOptions::new().write(true).open(&self.path)
    }

    /// Gives it this name. What has the name already is replaced only by `force`: a link then
    /// goes itself, and not what it leads to.
    fn named(self, target: &Path, force: bool) -> io::Result<()> {
        if force {
            return fs::rename(&self.path, target);
        }
        match fs::hard_link(&self.path, target) {
            Ok(()) => Ok(()),
            Err(why) if why.kind() == io::ErrorKind::AlreadyExists => Err(why),
            // Not every disk knows of two names for a file.
            Err(_) if fs::symlink_metadata(target).is_ok() => {
                Err(io::ErrorKind::AlreadyExists.into())
            }
            Err(_) => fs::rename(&self.path, target),
        }
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
