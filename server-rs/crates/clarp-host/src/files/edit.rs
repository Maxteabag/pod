//! Mutations use the same opened parent for validation, staging and publication.
use std::io::Write;

use axum::body::Bytes;
use axum::extract::Extension;
use axum::http::HeaderMap;
use rustix::fs::{self, AtFlags, FileType, RenameFlags};
use rustix::io::Errno;
use serde::Deserialize;

use super::*;
use crate::controls::MutationCaller;
use crate::edge::Principal;

#[derive(Deserialize)]
struct Target {
    session: String,
    root: Option<String>,
    path: String,
}

#[derive(Deserialize)]
struct Save {
    #[serde(flatten)]
    target: Target,
    content: String,
    create: Option<bool>,
}

fn parse<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, ApiError> {
    serde_json::from_slice(body).map_err(|_| refused(StatusCode::BAD_REQUEST, "bad json"))
}

/// An agent writes in its own name, and only beneath an agent it may read.
async fn may_write(
    app: &App,
    principal: &Principal,
    headers: &HeaderMap,
    target: &Target,
) -> Result<(), ApiError> {
    if *principal != Principal::Tools {
        return Ok(());
    }
    let what = format!("write {} of {}", target.path, target.session);
    crate::controls::acting(app, crate::edge::turn_of(headers), &what).await?;
    let session = &target.session;
    MutationCaller::changing(app, principal, headers, session, "write a file").await?;
    Ok(())
}

pub(super) async fn save(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let Save {
        target,
        content,
        create,
    } = parse(&body)?;
    may_write(&app, &principal, &headers, &target).await?;
    change(&app, target, move |parent, name, reply| {
        let saved = write_file(parent, name, &content, create.unwrap_or(false))?;
        reply["size"] = json!(saved.len());
        reply["modified_ms"] = json!(saved.mtime() * 1000 + saved.mtime_nsec() / 1_000_000);
        Ok(())
    })
    .await
}

pub(super) async fn mkdir(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let target: Target = parse(&body)?;
    may_write(&app, &principal, &headers, &target).await?;
    change(&app, target, |parent, name, _| {
        fs::mkdirat(parent, name, Mode::RWXU).map_err(failure)
    })
    .await
}

async fn change(
    app: &App,
    target: Target,
    apply: impl FnOnce(&File, &str, &mut Value) -> Result<(), ApiError> + Send + 'static,
) -> Result<Json<Value>, ApiError> {
    let session = target.session.trim();
    if session.is_empty() || target.path.is_empty() {
        return Err(refused(
            StatusCode::BAD_REQUEST,
            "session and path required",
        ));
    }
    let cwd = working_dir(app, session)?;
    tokio::task::spawn_blocking(move || {
        let root = root_of(cwd, target.root.unwrap_or_default())?;
        let named = parts(&target.path)?;
        let Some((name, parents)) = named.split_last() else {
            return Err(refused(StatusCode::BAD_REQUEST, "path required"));
        };
        let (resolved, parent) = open_beneath(&root, &parents.join("/"), true)?;
        let mut reply =
            json!({"ok":true, "path":named.join("/"), "root_path":resolved.display().to_string()});
        apply(&parent, name, &mut reply)?;
        Ok(Json(reply))
    })
    .await
    .map_err(|_| refused(StatusCode::INTERNAL_SERVER_ERROR, "workspace change failed"))?
}

fn failure(err: Errno) -> ApiError {
    match err {
        Errno::EXIST => refused(StatusCode::CONFLICT, "path already exists"),
        Errno::NOENT => refused(StatusCode::NOT_FOUND, "path not found"),
        Errno::ACCESS | Errno::PERM | Errno::ROFS => {
            refused(StatusCode::FORBIDDEN, "path is not writable")
        }
        _ => refused(StatusCode::BAD_REQUEST, &err.to_string()),
    }
}

fn write_file(
    parent: &File,
    name: &str,
    content: &str,
    create: bool,
) -> Result<std::fs::Metadata, ApiError> {
    let too_large = || refused(StatusCode::PAYLOAD_TOO_LARGE, "file is larger than 2 MB");
    if content.len() as u64 > FILE_MOST {
        return Err(too_large());
    }
    if content.contains('\0') {
        return Err(refused(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "binary files cannot be saved",
        ));
    }
    // Inspect without opening a device or waiting for a FIFO.
    let previous = match fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => {
            match FileType::from_raw_mode(stat.st_mode) {
                FileType::RegularFile => (),
                FileType::Symlink => {
                    return Err(refused(
                        StatusCode::FORBIDDEN,
                        "path cannot be opened safely",
                    ));
                }
                _ => return Err(refused(StatusCode::BAD_REQUEST, "path is not a file")),
            }
            if stat.st_size > FILE_MOST as i64 {
                return Err(too_large());
            }
            Some(stat)
        }
        Err(Errno::NOENT) if create => None,
        Err(err) => return Err(failure(err)),
    };

    let temp = format!(".pod-{}.tmp", crate::ids::hex(16));
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut file =
        File::from(openat(parent, temp.as_str(), flags, Mode::RUSR | Mode::WUSR).map_err(failure)?);
    let result = (|| {
        let io = |e: std::io::Error| refused(StatusCode::BAD_REQUEST, &e.to_string());
        file.write_all(content.as_bytes()).map_err(io)?;
        if let Some(old) = &previous {
            // Copy access bits without introducing set-id privileges on a new inode.
            fs::fchmod(&file, Mode::from_raw_mode(old.st_mode & 0o777)).map_err(failure)?;
        }
        file.sync_all().map_err(io)?;
        let saved = file.metadata().map_err(io)?;
        let written = fs::fstat(&file).map_err(failure)?;
        let staged =
            fs::statat(parent, temp.as_str(), AtFlags::SYMLINK_NOFOLLOW).map_err(failure)?;
        if (staged.st_dev, staged.st_ino) != (written.st_dev, written.st_ino) {
            return Err(refused(
                StatusCode::CONFLICT,
                "temporary file changed during save",
            ));
        }
        let flags = if let Some(old) = previous {
            let now = fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).map_err(failure)?;
            if (old.st_dev, old.st_ino) != (now.st_dev, now.st_ino) {
                return Err(refused(StatusCode::CONFLICT, "file changed during save"));
            }
            RenameFlags::empty()
        } else {
            RenameFlags::NOREPLACE
        };
        fs::renameat_with(parent, temp.as_str(), parent, name, flags).map_err(failure)?;
        Ok(saved)
    })();
    if result.is_err() {
        let _ = fs::unlinkat(parent, temp.as_str(), AtFlags::empty());
    }
    result
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn replacement_is_atomic_and_preserves_access_bits() {
        let dir = std::env::temp_dir().join(crate::ids::hex(16));
        fs::create_dir(&dir).unwrap();
        let parent = open(&dir, true).unwrap();
        let path = dir.join("run");
        fs::write(&path, "old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o751)).unwrap();
        let mut original = File::open(&path).unwrap();
        let saved = write_file(&parent, "run", "new", false).unwrap();
        assert_eq!(saved.mode() & 0o777, 0o751);
        let mut before = String::new();
        original.read_to_string(&mut before).unwrap();
        assert_eq!(before, "old");
        assert_eq!(fs::read_to_string(path).unwrap(), "new");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn refuses_special_files_and_enforces_both_size_limits() {
        let dir = std::env::temp_dir().join(crate::ids::hex(16));
        fs::create_dir(&dir).unwrap();
        let parent = open(&dir, true).unwrap();
        nix::unistd::mkfifo(&dir.join("pipe"), nix::sys::stat::Mode::S_IRUSR).unwrap();
        let status = |name: &str, text: &str| {
            write_file(&parent, name, text, true)
                .unwrap_err()
                .status()
                .as_u16()
        };
        assert_eq!(status("pipe", "no"), 400);
        assert_eq!(status("binary", "a\0b"), 415);
        let full = "x".repeat(FILE_MOST as usize);
        write_file(&parent, "note", &full, true).unwrap();
        assert_eq!(status("note", &(full + "!")), 413);
        assert_eq!(dir.join("note").metadata().unwrap().len(), FILE_MOST);
        File::create(dir.join("huge"))
            .unwrap()
            .set_len(FILE_MOST + 1)
            .unwrap();
        assert_eq!(status("huge", "small"), 413);
        assert_eq!(dir.join("huge").metadata().unwrap().len(), FILE_MOST + 1);
        fs::remove_dir_all(dir).unwrap();
    }
}
