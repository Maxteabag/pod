//! File Explorer reads, atomic text saves and folder creation.
//! Each path component is opened relative to its open parent without following links.
//! The owner may choose a root by absolute path. Paired full devices and agents may write.

mod edit;

use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use axum::extract::{RawQuery, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use nix::libc;
use rustix::fs::{Mode, OFlags, openat};
use serde_json::{Value, json};

use crate::edge::{ApiError, App};

/// The largest file that is handed over.
const FILE_MOST: u64 = 2 * 1024 * 1024;
/// How many entries of a directory one page lists, and how many are read to put them in order:
/// what bounds the memory one request takes.
const PAGE: usize = 1000;
const ENTRIES_READ_MOST: usize = 200_000;

fn refused(status: StatusCode, why: &str) -> ApiError {
    ApiError::new(status, why)
}

/// The parts of a path beneath an agent's directory. Refused: a path from the root, a part
/// that climbs out, a sign no name has. A part that is nothing or a dot does not count.
fn parts(relative: &str) -> Result<Vec<&str>, ApiError> {
    let invalid = || refused(StatusCode::FORBIDDEN, "invalid workspace-relative path");
    if relative.contains('\0') || relative.starts_with('/') {
        return Err(invalid());
    }
    let named: Vec<&str> = relative
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    if named.contains(&"..") {
        return Err(invalid());
    }
    Ok(named)
}

/// Opens a directory, or what is in an opened directory under one name, following no link.
pub(crate) fn open(at: &Path, directory: bool) -> std::io::Result<File> {
    let kind = if directory {
        libc::O_DIRECTORY
    } else {
        libc::O_NONBLOCK
    };
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | kind)
        .open(at)
}

/// Path to an open directory file descriptor, portable across Linux and macOS.
pub(crate) fn fd_path(directory: &File) -> PathBuf {
    #[cfg(target_os = "linux")]
    {
        PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd()))
    }
    #[cfg(target_os = "macos")]
    {
        let mut out = PathBuf::new();
        if nix::fcntl::fcntl(
            directory.as_raw_fd(),
            nix::fcntl::FcntlArg::F_GETPATH(&mut out),
        )
        .is_ok()
        {
            out
        } else {
            PathBuf::from(format!("/dev/fd/{}", directory.as_raw_fd()))
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        PathBuf::from(format!("/dev/fd/{}", directory.as_raw_fd()))
    }
}

/// What is under a name in a directory that is open: named by the opened directory, not by
/// the directory's own name.
pub(crate) fn beneath(directory: &File, name: &str) -> PathBuf {
    fd_path(directory).join(name)
}

/// Names what an opened file holds: a file that takes its place has another inode.
pub(crate) fn etag(meta: &std::fs::Metadata) -> String {
    let (modified, nanos) = (meta.mtime(), meta.mtime_nsec());
    format!(
        "\"{:x}-{modified:x}-{nanos:x}-{:x}\"",
        meta.ino(),
        meta.len()
    )
}

/// Opens what a path names beneath a root, part by part, and answers the root as it really
/// is called.
pub(crate) fn open_beneath(
    root: &Path,
    relative: &str,
    directory: bool,
) -> Result<(PathBuf, File), ApiError> {
    let gone = || {
        refused(
            StatusCode::NOT_FOUND,
            "agent working directory is unavailable",
        )
    };
    let resolved = std::fs::canonicalize(root).map_err(|_| gone())?;
    if !resolved.is_dir() {
        return Err(gone());
    }
    let named = parts(relative)?;
    let failed = |error: std::io::Error| {
        let missing = error.kind() == std::io::ErrorKind::NotFound
            || error.raw_os_error() == Some(libc::ENOTDIR);
        if missing {
            refused(StatusCode::NOT_FOUND, "path not found")
        } else {
            refused(StatusCode::FORBIDDEN, "path cannot be opened safely")
        }
    };
    let mut at = open(&resolved, true).map_err(failed)?;
    for (index, part) in named.iter().enumerate() {
        let last = index + 1 == named.len();
        let kind = if !last || directory {
            OFlags::DIRECTORY
        } else {
            OFlags::NONBLOCK
        };
        at = openat(
            &at,
            *part,
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | kind,
            Mode::empty(),
        )
        .map(File::from)
        .map_err(|e| failed(e.into()))?;
    }
    Ok((resolved, at))
}

/// When something was last changed, in seconds, as Python reads it off a file.
fn changed_at(found: &std::fs::Metadata) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let (seconds, nanos) = (found.mtime() as f64, found.mtime_nsec() as f64);
    seconds + 1e-9 * nanos
}

/// A directory beneath a root, as an app is told it: the directories first, then the files,
/// each kind by its name whatever the case of its letters. Links, and what is neither a file
/// nor a directory, are left out. A page of them, from `offset` on in that order: `total` is how
/// many there are, `truncated` whether some are left after it, `next_offset` where they begin.
pub(crate) fn listed(root: &Path, relative: &str, offset: usize) -> Result<Value, ApiError> {
    let (resolved, directory) = open_beneath(root, relative, true)?;
    let unreadable = |error: std::io::Error| refused(StatusCode::BAD_REQUEST, &error.to_string());
    let children = std::fs::read_dir(beneath(&directory, "")).map_err(unreadable)?;
    let prefix = parts(relative)?.join("/");
    let mut found: Vec<(bool, String, String, std::fs::DirEntry)> = Vec::new();
    let mut unread = false;
    for (index, child) in children.enumerate() {
        if index >= ENTRIES_READ_MOST {
            unread = true;
            break;
        }
        let Ok(child) = child else { continue };
        // The directory entry's own `d_type` says what it is without an `lstat` each;
        // `metadata()` below still re-verifies those that are listed.
        let Ok(kind) = child.file_type() else {
            continue;
        };
        if !(kind.is_dir() || kind.is_file()) {
            continue;
        }
        let name = child.file_name().to_string_lossy().into_owned();
        found.push((!kind.is_dir(), name.to_lowercase(), name, child));
    }
    found.sort_by(|a, b| (a.0, &a.1, &a.2).cmp(&(b.0, &b.1, &b.2)));
    let total = found.len();
    let next = offset.saturating_add(PAGE);
    let mut rows: Vec<Value> = Vec::new();
    for (_, _, name, child) in found.into_iter().skip(offset).take(PAGE) {
        let Ok(found) = child.metadata() else {
            continue;
        };
        let is_directory = found.is_dir();
        if found.file_type().is_symlink() || !(is_directory || found.is_file()) {
            continue;
        }
        let entry_path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        rows.push(json!({
            "name": name,
            "path": entry_path,
            "is_directory": is_directory,
            "size": if is_directory { 0 } else { found.len() },
            "modified_at": changed_at(&found),
        }));
    }
    let root_name = resolved.file_name().map_or_else(
        || resolved.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    Ok(json!({
        "root_name": root_name,
        "root_path": resolved.display().to_string(),
        "path": relative,
        "entries": rows,
        "total": total,
        "truncated": next < total || unread,
        "next_offset": (next < total).then_some(next),
    }))
}

/// A file of text beneath a root, whole. Refused: what is no file, a file over two
/// megabytes, and what is not text.
pub(crate) fn read(root: &Path, relative: &str) -> Result<Value, ApiError> {
    let (_, mut file) = open_beneath(root, relative, false)?;
    let unreadable = |error: std::io::Error| refused(StatusCode::BAD_REQUEST, &error.to_string());
    let found = file.metadata().map_err(unreadable)?;
    if !found.is_file() {
        return Err(refused(StatusCode::BAD_REQUEST, "path is not a file"));
    }
    let too_large = || refused(StatusCode::PAYLOAD_TOO_LARGE, "file is larger than 2 MB");
    if found.len() > FILE_MOST {
        return Err(too_large());
    }
    // One byte more than is taken: a file that grew while it was read is too large too.
    let initial_cap = usize::try_from(found.len().min(FILE_MOST))
        .unwrap_or(0)
        .saturating_add(1);
    let mut raw = Vec::with_capacity(initial_cap);
    let taken = (&mut file).take(FILE_MOST + 1).read_to_end(&mut raw);
    taken.map_err(unreadable)?;
    if raw.len() as u64 > FILE_MOST {
        return Err(too_large());
    }
    let unsupported = |why: &str| refused(StatusCode::UNSUPPORTED_MEDIA_TYPE, why);
    if raw.contains(&0) {
        return Err(unsupported("binary files cannot be previewed"));
    }
    let size = raw.len();
    let content = String::from_utf8(raw).map_err(|_| unsupported("file is not UTF-8 text"))?;
    let name = parts(relative)?.last().copied().unwrap_or("").to_string();
    Ok(json!({
        "path": relative,
        "name": name,
        "content": content,
        "size": size,
        "modified_at": changed_at(&found),
    }))
}

/// Decodes `%XX` escapes while preserving `+` literally (paths may contain `+`).
fn decode_percent(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = |index: usize| {
            bytes
                .get(index)
                .and_then(|byte| (*byte as char).to_digit(16))
        };
        match (bytes[at], hex(at + 1), hex(at + 2)) {
            (b'%', Some(high), Some(low)) => {
                out.push(u8::try_from(high * 16 + low).unwrap_or(b'?'));
                at += 3;
            }
            (byte, _, _) => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Extracts `(session, path, root)` in a single pass over the raw query string, preserving
/// first-occurrence precedence and literal `+` characters.
fn raw_query_fields(query: &str) -> (String, String, String) {
    let mut session: Option<String> = None;
    let mut path: Option<String> = None;
    let mut root: Option<String> = None;
    for field in query.split('&') {
        let Some((name, value)) = field.split_once('=') else {
            continue;
        };
        match decode_percent(name).as_str() {
            "session" if session.is_none() => session = Some(decode_percent(value)),
            "path" if path.is_none() => path = Some(decode_percent(value)),
            "root" if root.is_none() => root = Some(decode_percent(value)),
            _ => {}
        }
        if session.is_some() && path.is_some() && root.is_some() {
            break;
        }
    }
    (
        session.unwrap_or_default(),
        path.unwrap_or_default(),
        root.unwrap_or_default(),
    )
}

/// A root as it was asked for, with `~` as the home of whoever runs this Host.
fn expanded(root: &str) -> PathBuf {
    match root.strip_prefix('~') {
        Some("") => crate::config::home(),
        Some(under) if under.starts_with('/') => crate::config::home().join(&under[1..]),
        _ => PathBuf::from(root),
    }
}

/// The agent a request names, and the directory it works in.
fn working_dir(app: &App, session: &str) -> Result<String, ApiError> {
    let directory = app.fleet.directory();
    let member = directory.named(session);
    let member = member.ok_or_else(|| refused(StatusCode::NOT_FOUND, "agent not found"))?;
    Ok(member.record.cwd.clone())
}

/// The root a request operates beneath: the one it names, else the agent's own directory.
fn root_of(cwd: String, mut asked: String) -> Result<PathBuf, ApiError> {
    if asked.starts_with('@') {
        let (alias, under) = asked.split_once('/').unwrap_or((asked.as_str(), ""));
        let base = match alias {
            "@workspace" => PathBuf::from(&cwd),
            "@home" => crate::config::home(),
            _ => return Err(refused(StatusCode::BAD_REQUEST, "unknown directory root")),
        };
        // Where the name leads when every link and every `..` in it is taken: it has to be
        // beneath the base as that really is.
        let base = std::fs::canonicalize(&base).unwrap_or(base);
        let joined = base.join(under);
        let candidate = std::fs::canonicalize(&joined).map_err(|_| {
            if lexical(&joined).starts_with(&base) {
                refused(StatusCode::NOT_FOUND, "agent workspace unavailable")
            } else {
                refused(StatusCode::FORBIDDEN, "directory escapes root")
            }
        })?;
        if !candidate.starts_with(&base) {
            return Err(refused(StatusCode::FORBIDDEN, "directory escapes root"));
        }
        asked = candidate.display().to_string();
    }

    let chosen = if asked.is_empty() { &cwd } else { &asked };
    let unavailable = || refused(StatusCode::NOT_FOUND, "agent workspace unavailable");
    if chosen.is_empty() {
        return Err(unavailable());
    }
    let root = expanded(chosen);
    if !asked.is_empty() && !root.is_absolute() {
        return Err(refused(
            StatusCode::BAD_REQUEST,
            "root path must be absolute",
        ));
    }
    if !root.is_dir() {
        return Err(unavailable());
    }
    Ok(root)
}

/// Where the page a query asks for begins (`offset=`): at the first entry when it does not say.
fn page_offset(query: &str) -> Result<usize, ApiError> {
    let given = query
        .split('&')
        .find_map(|field| field.strip_prefix("offset="));
    given
        .filter(|given| !given.is_empty())
        .map_or(Ok(0), |given| {
            given.parse().map_err(|_| {
                refused(
                    StatusCode::BAD_REQUEST,
                    "offset must be a whole number from 0",
                )
            })
        })
}

/// `GET /agent-files?session=&path=&root=&offset=`: a directory beneath where an agent works, or
/// beneath a root the owner names: `@workspace/...` and `@home/...` for what is beneath the
/// agent's directory and the owner's home, or any directory by its whole path.
async fn files(State(app): State<App>, RawQuery(query): RawQuery) -> Result<Json<Value>, ApiError> {
    let query = query.unwrap_or_default();
    let (session, relative, asked) = raw_query_fields(&query);
    let session = session.trim();
    if session.is_empty() {
        return Err(refused(StatusCode::BAD_REQUEST, "session required"));
    }
    let offset = page_offset(&query)?;
    let cwd = working_dir(&app, session)?;
    let listed = tokio::task::spawn_blocking(move || {
        let root = root_of(cwd, asked)?;
        listed(&root, &relative, offset)
    })
    .await;
    listed
        .map_err(|_| refused(StatusCode::BAD_REQUEST, "the directory could not be read"))?
        .map(Json)
}

/// A path without its `.` and `..`, by its letters alone: where a name that is not there
/// would lead.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// `GET /agent-file?session=&path=&root=`: a file of text beneath where an agent works, or
/// beneath a directory the owner names by its whole path.
async fn file(State(app): State<App>, RawQuery(query): RawQuery) -> Result<Json<Value>, ApiError> {
    let query = query.unwrap_or_default();
    let (session, relative, asked) = raw_query_fields(&query);
    let session = session.trim();
    if session.is_empty() || relative.is_empty() {
        return Err(refused(
            StatusCode::BAD_REQUEST,
            "session and path required",
        ));
    }
    let cwd = working_dir(&app, session)?;
    let read = tokio::task::spawn_blocking(move || {
        let root = root_of(cwd, asked)?;
        read(&root, &relative)
    })
    .await;
    read.map_err(|_| refused(StatusCode::BAD_REQUEST, "the file could not be read"))?
        .map(Json)
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/agent-files", get(files))
        .route("/agent-file", get(file).post(edit::save))
        .route("/agent-files/mkdir", post(edit::mkdir))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn raw_value(query: &str, key: &str) -> String {
        for field in query.split('&') {
            if let Some((name, value)) = field.split_once('=')
                && decode_percent(name) == key
            {
                return decode_percent(value);
            }
        }
        String::new()
    }

    fn why<T: std::fmt::Debug>(result: Result<T, ApiError>) -> (u16, String) {
        let error = result.unwrap_err();
        (error.status().as_u16(), error.message().to_string())
    }

    #[test]
    fn a_large_directory_is_listed_whole_page_by_page_in_one_order() {
        let root = std::env::temp_dir().join(format!("clarp-many-files-{}", std::process::id()));
        std::fs::create_dir_all(root.join("zz-directory")).unwrap();
        for n in 0..2_300 {
            std::fs::write(root.join(format!("f{n:05}.txt")), "").unwrap();
            if n < 1_200 {
                // Links are not listed, and take nobody's place.
                std::os::unix::fs::symlink("nowhere", root.join(format!("a-link-{n}"))).unwrap();
            }
        }
        let mut names = Vec::new();
        let mut offset = Some(0);
        let mut pages = 0;
        while let Some(at) = offset {
            let page = listed(&root, "", at).unwrap();
            assert_eq!(page["total"], 2_301);
            let entries = page["entries"].as_array().unwrap();
            names.extend(
                entries
                    .iter()
                    .map(|row| row["name"].as_str().unwrap().to_owned()),
            );
            offset = page["next_offset"].as_u64().map(|next| next as usize);
            assert_eq!(page["truncated"], offset.is_some());
            pages += 1;
        }
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!((pages, names[0].as_str()), (3, "zz-directory"));
        let wanted: Vec<String> = (0..2_300).map(|n| format!("f{n:05}.txt")).collect();
        assert_eq!(names[1..], wanted);
        assert_eq!(page_offset("session=a&offset=1000").unwrap(), 1_000);
        assert_eq!(page_offset("session=a").unwrap(), 0);
        assert_eq!(why(page_offset("offset=-1")).0, 400);
    }

    #[test]
    fn a_directory_is_listed_and_a_file_is_read_and_no_link_is_followed() {
        let root = std::env::temp_dir().join(format!("clarp-files-{}", std::process::id()));
        let work = root.join("work");
        std::fs::create_dir_all(work.join("src/deep")).unwrap();
        std::fs::create_dir_all(work.join("Assets")).unwrap();
        std::fs::create_dir_all(root.join("outside")).unwrap();
        std::fs::write(work.join("b.txt"), "second\n").unwrap();
        std::fs::write(work.join("A.txt"), "first\n").unwrap();
        std::fs::write(work.join("src/deep/notes+plus.md"), "# Notes\n").unwrap();
        std::fs::write(work.join("binary.bin"), [1u8, 0, 2]).unwrap();
        std::fs::write(work.join("latin.txt"), [0xe6u8, 0xf8, 0xe5]).unwrap();
        std::fs::write(root.join("outside/secret.txt"), "not for this view\n").unwrap();
        std::os::unix::fs::symlink(root.join("outside"), work.join("link-out")).unwrap();
        std::os::unix::fs::symlink(work.join("b.txt"), work.join("link-file")).unwrap();

        // The directories first, then the files, each by its name whatever its case; links
        // are not there.
        let top = listed(&work, "", 0).unwrap();
        let names: Vec<&str> = top["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            ["Assets", "src", "A.txt", "b.txt", "binary.bin", "latin.txt"]
        );
        assert_eq!(top["root_name"], "work");
        assert_eq!(
            top["root_path"],
            std::fs::canonicalize(&work).unwrap().display().to_string()
        );
        assert_eq!(
            (&top["path"], &top["truncated"]),
            (&json!(""), &json!(false))
        );
        let first = &top["entries"][0];
        assert_eq!(
            (&first["path"], &first["is_directory"], &first["size"]),
            (&json!("Assets"), &json!(true), &json!(0))
        );
        let file = &top["entries"][3];
        assert_eq!(
            (&file["path"], &file["is_directory"], &file["size"]),
            (&json!("b.txt"), &json!(false), &json!(7))
        );
        assert!(file["modified_at"].as_f64().unwrap() > 1.5e9);
        // Beneath it, by a path with parts that do not count.
        let deep = listed(&work, "src//./deep", 0).unwrap();
        assert_eq!(deep["entries"][0]["path"], "src/deep/notes+plus.md");
        assert_eq!(deep["path"], "src//./deep");

        // A file of text, whole.
        let notes = read(&work, "src/deep/notes+plus.md").unwrap();
        assert_eq!(
            (
                &notes["name"],
                &notes["content"],
                &notes["size"],
                &notes["path"]
            ),
            (
                &json!("notes+plus.md"),
                &json!("# Notes\n"),
                &json!(8),
                &json!("src/deep/notes+plus.md")
            )
        );

        // What is refused, in the Python Host's words.
        for (path, status, said) in [
            ("../outside", 403, "invalid workspace-relative path"),
            ("src/../../outside", 403, "invalid workspace-relative path"),
            ("/etc", 403, "invalid workspace-relative path"),
            ("a\0b", 403, "invalid workspace-relative path"),
            ("nothing-of-the-kind", 404, "path not found"),
            ("A.txt/under-a-file", 404, "path not found"),
            ("A.txt", 404, "path not found"),
            // A link to a directory is no directory to one who follows no link: not found,
            // as on the Python Host, which opens with the same flags.
            ("link-out", 404, "path not found"),
        ] {
            assert_eq!(
                why(listed(&work, path, 0)),
                (status, said.to_string()),
                "{path:?}"
            );
        }
        for (path, status, said) in [
            ("link-file", 403, "path cannot be opened safely"),
            ("link-out/secret.txt", 404, "path not found"),
            ("src", 400, "path is not a file"),
            (".", 400, "path is not a file"),
            ("binary.bin", 415, "binary files cannot be previewed"),
            ("latin.txt", 415, "file is not UTF-8 text"),
            ("nothing.txt", 404, "path not found"),
        ] {
            assert_eq!(
                why(read(&work, path)),
                (status, said.to_string()),
                "{path:?}"
            );
        }
        let gone = (404, "agent working directory is unavailable".to_string());
        assert_eq!(why(listed(&root.join("no-such-root"), "", 0)), gone);
        // Two megabytes are handed over, a byte more is not.
        std::fs::write(work.join("large.txt"), vec![b'x'; 2 * 1024 * 1024]).unwrap();
        assert_eq!(read(&work, "large.txt").unwrap()["size"], 2 * 1024 * 1024);
        std::fs::write(work.join("too-large.txt"), vec![b'x'; 2 * 1024 * 1024 + 1]).unwrap();
        let too_large = (413, "file is larger than 2 MB".to_string());
        assert_eq!(why(read(&work, "too-large.txt")), too_large);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_query_is_read_as_it_was_written() {
        let query = "session=echo&path=src%2Fa+b%20c.md&root=%40home/x&empty=&path=second";
        assert_eq!(raw_value(query, "path"), "src/a+b c.md");
        assert_eq!(raw_value(query, "root"), "@home/x");
        assert_eq!(raw_value(query, "empty"), "");
        assert_eq!(raw_value(query, "nothing"), "");
        assert_eq!(
            raw_query_fields(query),
            (
                "echo".to_owned(),
                "src/a+b c.md".to_owned(),
                "@home/x".to_owned()
            )
        );
        assert_eq!(raw_value("path=100%25%zz", "path"), "100%%zz");
        assert_eq!(parts("a//./b/").unwrap(), ["a", "b"]);
        assert_eq!(parts("").unwrap(), Vec::<&str>::new());
        assert_eq!(lexical(Path::new("/a/b/../c/./d")), PathBuf::from("/a/c/d"));
    }
}
