//! Artifact file downloads and external file/directory opening.

use clarp_core::tr;
use clarp_engine::{Engine, MediaPairing, TranscriptImageReply, TranscriptImageRequest};
use serde_json::Value;
use slint::ComponentHandle;
use std::path::PathBuf;
use uuid::Uuid;

use super::copies::{self, StagedCopy};
use super::{pictures::settle_pictures, *};
use crate::App;

/// Pin the issuing Host and the displayed revision across both network
/// delivery and disk IO. Unqualified ids may collide across paired Hosts.
#[derive(PartialEq, Eq)]
struct FileSource {
    session: String,
    pairing: MediaPairing,
    scope: Option<String>,
    name: String,
    url: String,
    revision: [Value; 13],
}

impl FileSource {
    fn from_row(engine: &Engine, row: &Value) -> Option<Self> {
        let id = row["artifact_id"].as_str()?;
        clarp_core::links::validate_artifact_id(id).ok()?;
        let session = row["session"].as_str().unwrap_or_default();
        let (pairing, scope) = engine.artifact_preview_source(id)?;
        if !row["deleted_at"].is_null() {
            return None;
        }
        let file = clarp_presenter::artifact_panel::artifact_file_url(row).or_else(|| row["beside"]["url"].as_str())?;
        Some(Self {
            session: session.to_owned(),
            pairing,
            scope: scope.map(str::to_owned),
            name: name_of_file(row),
            url: kept_path(engine, id, file)?.to_owned(),
            revision: [
                "type",
                "agent_id",
                "asset_id",
                "mime_type",
                "content_sha256",
                "created_at",
                "updated_at",
                "version",
                "revision",
                "size_bytes",
                "sha256",
                "etag",
                "payload",
            ]
            .map(|k| row[k].clone()),
        })
    }

    fn current(&self, engine: &Engine, id: &str) -> bool {
        engine
            .artifact_row(id)
            .and_then(|row| Self::from_row(engine, &row))
            .as_ref()
            == Some(self)
    }
}

struct OpenFile {
    source: FileSource,
    request: Option<TranscriptImageRequest>,
    ticket: Uuid,
    video: bool,
    save: bool,
    transfer: Option<tokio::task::AbortHandle>,
    /// What its card says meanwhile.
    said: String,
}

thread_local! {
    static FETCHING: std::cell::RefCell<std::collections::HashMap<String, OpenFile>> = std::cell::RefCell::default();
}

/// What the file of an artifact is called on this computer. One that an
/// organization keeps can lie beside a text, or have only a title: then its
/// type says which extension it gets.
pub(super) fn name_of_file(row: &Value) -> String {
    let told = [&row["file_name"], &row["beside"]["file_name"]].into_iter().filter_map(Value::as_str).find(|name| !name.is_empty());
    let title = row["title"].as_str().unwrap_or_default();
    match told {
        Some(name) => name.to_owned(),
        None if row["artifact_id"].as_str().is_some_and(names_shared) => {
            clarp_core::attachments::file_name(title, row["mime_type"].as_str().unwrap_or_default())
        }
        None => title.to_owned(),
    }
}

/// Give every explicit revision a separate transport key. A fragment never
/// changes the path or query the HTTP server receives.
pub(super) fn tagged_path(url: &str, ticket: Uuid) -> String {
    let path = url.split('#').next().unwrap_or_default();
    format!("{path}#artifact-{}", ticket.simple())
}

pub fn settle_downloads(app: &App, session: &str) {
    settle_pictures(app);
    posters::settle(app, session);
}

/// The same for the card `name` of something that an organization shares.
pub(crate) fn settle_shared(app: &App, name: &str) {
    posters::settle(app, name);
}

/// An explicit external open can originate outside the visible chat.
pub(crate) fn settle_files(app: &App) {
    if FETCHING.with_borrow(|pending| pending.is_empty()) {
        return;
    }
    let mut engine = app.engine.borrow_mut();
    FETCHING.with_borrow_mut(|pending| {
        pending.retain(|id, file| {
            if !file.source.current(&engine, id) {
                if let Some(transfer) = file.transfer.take() {
                    transfer.abort();
                }
                if let Some(request) = file.request.take() {
                    engine.abandon_transcript_image(&request);
                }
                if engine.artifact_preview_source(id).is_some_and(|(p, _)| p == file.source.pairing) && engine.artifact_status(id) == file.said {
                    engine.set_artifact_status(id, "");
                }
                return false;
            }
            let Some(request) = &file.request else {
                return true;
            };
            match engine.take_artifact_preview(id, request) {
                TranscriptImageReply::Pending => true,
                TranscriptImageReply::Abandoned => {
                    engine.set_artifact_status(id, "");
                    false
                }
                TranscriptImageReply::Received(Err(error)) => {
                    // i18n: artifact card status: the file could not be downloaded from the computer; {} is the reason
                    let said = tr!("Couldn't download it: {}", error);
                    engine.set_artifact_status(id, &said);
                    if let Some(window) = crate::window().filter(|_| file.save) {
                        crate::artifact_panel::show_save_toast(&window, &said);
                    }
                    false
                }
                TranscriptImageReply::Received(Ok(bytes)) => {
                    file.request = None;
                    let id = id.clone();
                    let name = file.source.name.clone();
                    let ticket = file.ticket;
                    let save = file.save;
                    let owner = file.source.scope.clone().unwrap_or_else(|| ticket.to_string());
                    let copies = copies::of(&id, &owner);
                    crate::platform::runtime::handle().spawn_blocking(move || {
                        if save {
                            let result = stage_download(&name, &bytes);
                            let _ = slint::invoke_from_event_loop(move || finish_save(&id, ticket, result));
                        } else {
                            let staged = copies.and_then(|copies| StagedCopy::write(&copies, &name, &bytes)).map(openable);
                            let _ = slint::invoke_from_event_loop(move || finish_open(&id, ticket, || staged?()));
                        }
                    });
                    true
                }
            }
        })
    });
}

fn stage_download(name: &str, bytes: &[u8]) -> Result<(tempfile::TempPath, PathBuf), String> {
    stage_in(clarp_core::dirs::downloads(), name, bytes)
}

fn stage_in(directory: PathBuf, name: &str, bytes: &[u8]) -> Result<(tempfile::TempPath, PathBuf), String> {
    use std::io::Write;

    std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    let path = directory.join(clarp_core::links::safe_cache_filename(name, "artifact"));
    let mut file = tempfile::NamedTempFile::new_in(directory).map_err(|error| error.to_string())?;
    file.write_all(bytes).map_err(|error| error.to_string())?;
    Ok((file.into_temp_path(), path))
}

/// Puts a staged file in its place, never over a file that is there: that
/// may be an older save the user has edited since. Answers with its path.
fn publish(staged: tempfile::TempPath, path: PathBuf, ticket: Uuid) -> Result<PathBuf, String> {
    match staged.persist_noclobber(&path) {
        Ok(()) => Ok(path),
        Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
            let stem = path.file_stem().and_then(|name| name.to_str()).unwrap_or("artifact");
            let mut name = format!("{stem}-{}", ticket.simple());
            if let Some(extension) = path.extension().and_then(|ext| ext.to_str()) {
                name.push('.');
                name.push_str(extension);
            }
            let path = path.with_file_name(name);
            error.path.persist_noclobber(&path).map_err(|error| error.to_string())?;
            Ok(path)
        }
        Err(error) => Err(error.to_string()),
    }
}

/// Saves `bytes` in Downloads as `name`, or beside a file of that name.
/// Answers with the name it got.
pub fn save_new_file(name: &str, bytes: &[u8]) -> Result<String, String> {
    let (staged, path) = stage_download(name, bytes)?;
    let path = publish(staged, path, Uuid::new_v4())?;
    Ok(path.file_name().unwrap_or_default().to_string_lossy().into_owned())
}

fn finish_save(id: &str, ticket: Uuid, result: Result<(tempfile::TempPath, PathBuf), String>) {
    let Some(app) = crate::app() else { return };
    let file = FETCHING.with_borrow_mut(|pending| {
        pending.get(id).filter(|job| job.ticket == ticket)?;
        pending.remove(id)
    });
    let Some(file) = file else { return };
    if !file.source.current(&app.engine.borrow(), id) {
        return;
    }
    let result = result.and_then(|(staged, path)| publish(staged, path, ticket));
    let message = match result {
        Ok(path) => tr!("Saved {}", path.file_name().unwrap_or_default().to_string_lossy()),
        Err(error) => tr!("Couldn't download it: {}", error),
    };
    app.engine.borrow_mut().set_artifact_status(id, &message);
    if let Some(window) = crate::window() {
        crate::artifact_panel::show_save_toast(&window, &message);
    }
    crate::pump_now(&app);
}

/// `publish` puts the file in its place. That is done only for somebody who
/// still waits for it.
fn finish_open(id: &str, ticket: Uuid, publish: impl FnOnce() -> Result<PathBuf, String>) {
    let Some(app) = crate::app() else { return };
    let file = FETCHING.with_borrow_mut(|pending| {
        if pending.get(id).is_some_and(|job| job.ticket == ticket) {
            pending.remove(id)
        } else {
            None
        }
    });
    let Some(file) = file else { return };
    if !file.source.current(&app.engine.borrow(), id) {
        return;
    }
    let said = match publish().and_then(|path| crate::platform::opener::open_path(&path)) {
        Ok(()) if file.video => {
            // i18n: artifact card status after opening a video in the computer's player
            tr!("Opened in your video player")
        }
        Ok(()) => {
            // i18n: artifact card status after opening its file (past participle)
            tr!("artifact" => "Opened")
        }
        // i18n: artifact card status: the file could not be opened; {} is the reason
        Err(error) => tr!("Couldn't open it: {}", error),
    };
    app.engine.borrow_mut().set_artifact_status(id, &said);
    crate::pump_now(&app);
}

/// Takes a complete file, since two revisions of the same artifact cannot
/// replace each other's already-open files. The answer publishes its name,
/// and says what to open.
fn openable(copy: StagedCopy) -> impl FnOnce() -> Result<PathBuf, String> + Send {
    let safe = copy.opens();
    move || {
        let path = copy.publish()?;
        Ok(if safe { path } else { path.parent().ok_or("invalid cache path")?.to_owned() })
    }
}

/// What an organization keeps may be very large. It goes to the disk as it
/// comes, and its card says how much of it is there.
fn fetch_shared(engine: &Engine, id: &str, source: &FileSource, ticket: Uuid, save: bool) -> Option<tokio::task::AbortHandle> {
    // An earlier version of one's own is on a computer.
    if crate::people_view::things::own(id).is_some() {
        return None;
    }
    let files = engine.shared_keeper(id)?.files.clone()?;
    let copies = if save { None } else { Some(copies::of(id, "").ok()?) };
    let (name, path, id) = (source.name.clone(), source.url.clone(), id.to_owned());
    let begin = move |sum: &str| {
        let begun = match copies {
            Some(copies) => StagedCopy::begin(copies.place_of(&name, sum).ok_or("invalid cache path")?),
            None => StagedCopy::begin_download(&clarp_core::dirs::downloads(), &name),
        };
        begun.map(|(copy, file)| (file, copy))
    };
    let (waits, mut said) = (id.clone(), 0);
    let told = move |here: u64, size: Option<u64>| {
        let percent = size.filter(|size| *size >= LARGE).map_or(0, |size| here * 100 / size);
        if percent != said {
            said = percent;
            let id = waits.clone();
            let _ = slint::invoke_from_event_loop(move || so_far(&id, ticket, percent));
        }
    };
    let task = crate::platform::runtime::handle().spawn(async move {
        let fetched = files.save(&path, begin, told).await;
        let _ = slint::invoke_from_event_loop(move || match fetched {
            Err(error) => not_fetched(&id, ticket, &error.message()),
            Ok(copy) if save => finish_save(&id, ticket, Ok(copy.into_parts())),
            Ok(copy) => finish_open(&id, ticket, openable(copy)),
        });
    });
    Some(task.abort_handle())
}

/// From this size on it is said how much of a file is there.
const LARGE: u64 = 4 << 20;

fn so_far(id: &str, ticket: Uuid, percent: u64) {
    let Some(app) = crate::app() else { return };
    // i18n: artifact card status while a large file downloads; {} is how much of it is there
    let said = tr!("Downloading… {}%", percent);
    let waits = FETCHING.with_borrow_mut(|pending| {
        let file = pending.get_mut(id).filter(|file| file.ticket == ticket)?;
        file.said.clone_from(&said);
        Some(())
    });
    if waits.is_some() {
        app.engine.borrow_mut().set_artifact_status(id, &said);
        crate::pump_now(&app);
    }
}

fn not_fetched(id: &str, ticket: Uuid, error: &str) {
    let Some(app) = crate::app() else { return };
    let file = FETCHING.with_borrow_mut(|pending| {
        pending.get(id).filter(|file| file.ticket == ticket)?;
        pending.remove(id)
    });
    let Some(file) = file.filter(|file| file.source.current(&app.engine.borrow(), id)) else { return };
    // i18n: artifact card and message at the edge of the window: a file could not be fetched; {} is the reason, a sentence of its own
    let said = tr!("Couldn't download it: {}", error);
    app.engine.borrow_mut().set_artifact_status(id, &said);
    if let Some(window) = crate::window().filter(|_| file.save) {
        crate::artifact_panel::show_save_toast(&window, &said);
    }
    crate::pump_now(&app);
}

fn save_video(engine: &Engine, id: &str, source: &FileSource, ticket: Uuid) -> Option<tokio::task::AbortHandle> {
    use crate::playback::video_source::VideoSource;

    let media = kept_media(engine, id)?;
    if engine.artifact_preview_source(id)?.0 != source.pairing {
        return None;
    }
    let runtime = crate::platform::runtime::handle();
    let video = VideoSource::new(media, source.url.clone(), source.name.clone());
    let folder = copies::of(id, "").ok()?.films();
    let id = id.to_owned();
    let weak = crate::window()?.as_weak();
    let task = runtime.spawn(async move {
        let result = video.save(folder).await;
        let _ = weak.upgrade_in_event_loop(move |_| {
            finish_open(&id, ticket, || result?.keep().map_err(|error| error.to_string()));
        });
    });
    Some(task.abort_handle())
}

pub(super) fn download(app: &App, row: &Value, purpose: &str) {
    let id = text(row, "artifact_id");
    let mut engine = app.engine.borrow_mut();
    let Some(source) = FileSource::from_row(&engine, row).filter(|s| s.current(&engine, &id))
    else {
        drop(engine);
        unavailable(app);
        return;
    };
    let save = purpose == "save";
    FETCHING.with_borrow_mut(|pending| {
        if pending.get(&id).is_some_and(|file| file.source == source && file.save == save) {
            return;
        }
        if let Some(old) = pending.remove(&id) {
            if let Some(request) = old.request {
                engine.abandon_transcript_image(&request);
            }
            if let Some(transfer) = old.transfer {
                transfer.abort();
            }
        }
        let ticket = Uuid::new_v4();
        let video = purpose == "video";
        let film = video && cfg!(any(target_os = "macos", windows));
        let transfer = if film { save_video(&engine, &id, &source, ticket) } else { fetch_shared(&engine, &id, &source, ticket, save) };
        let request = if transfer.is_none() {
            engine.fetch_artifact_preview(&id, &source.pairing, &tagged_path(&source.url, ticket))
        } else {
            None
        };
        if request.is_none() && transfer.is_none() {
            return;
        }
        // i18n: artifact card status while its file downloads from the computer
        let said = tr!("Downloading…");
        engine.set_artifact_status(&id, &said);
        pending.insert(
            id,
            OpenFile {
                source,
                request,
                ticket,
                video,
                save,
                transfer,
                said,
            },
        );
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_save_never_replaces_a_file_that_is_there() {
        let dir = std::env::temp_dir().join(format!("clarp-save-{}", uuid::Uuid::new_v4()));
        let save = |bytes: &[u8]| {
            let (staged, path) = super::stage_in(dir.clone(), "Plan.md", bytes).unwrap();
            super::publish(staged, path, uuid::Uuid::new_v4()).unwrap()
        };
        let first = save(b"first");
        assert_eq!(first, dir.join("Plan.md"));
        std::fs::write(&first, "edited since").unwrap();
        let second = save(b"second");
        assert_ne!(first, second);
        assert_eq!(std::fs::read(&first).unwrap(), b"edited since");
        assert_eq!(std::fs::read(&second).unwrap(), b"second");
        assert!(second.extension().is_some_and(|e| e == "md"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_new_file_request_only_changes_the_fragment() {
        let url = "/media/assets/a?crop=1%2F2#old";
        let a = super::tagged_path(url, uuid::Uuid::new_v4());
        let b = super::tagged_path(url, uuid::Uuid::new_v4());
        assert_ne!(a, b);
        for candidate in [a, b] {
            assert_eq!(
                candidate.split('#').next(),
                Some("/media/assets/a?crop=1%2F2")
            );
        }
    }
}

pub(crate) fn save_artifact_file(app: &App, id: &str) {
    if let Some(row) = artifact(app, id) {
        download(app, &row, "save");
    }
}

/// Explicitly opens a file/video/directory/workflow artifact outside the side
/// panel when the user clicks "Open in external app".
pub(crate) fn open_artifact_externally(app: &App, id: &str) {
    let Some(artifact) = artifact(app, id) else { return };
    match text(&artifact, "type").as_str() {
        "file" | "story" | "media" if clarp_presenter::artifact_panel::inline_media_kind(&artifact)
            == Some(clarp_presenter::artifact_panel::MediaKind::Video) => download(app, &artifact, "video"),
        "file" | "audio" | "podcast" | "story" | "media" | "image" | "pdf" => download(app, &artifact, "file"),
        "video" => download(app, &artifact, "video"),
        "directory" => {
            // The engine is let go of before the folder is opened, which says in it where that is.
            let folder = on_its_computer(&app.engine.borrow(), artifact);
            open_directory(app, &folder);
        }
        "workflow_run" => crate::open_link(&text(&artifact, "run_url")),
        _ => {
            let _ = open_in_browser(app, id);
        }
    }
}

/// An earlier version of a folder names a place on the computer that has the
/// artifact now.
fn on_its_computer(engine: &Engine, mut folder: Value) -> Value {
    let own = crate::people_view::things::own(&text(&folder, "artifact_id"));
    if let Some((own, now)) = own.and_then(|own| Some((own.clone(), engine.artifact_row(&own)?))) {
        folder["session"] = now["session"].clone();
        folder["artifact_id"] = own.into();
    }
    folder
}

/// A directory's path stays under its root: relative, no "..".
pub(super) fn relative_ok(path: &str) -> bool {
    !path.is_empty() && !path.starts_with('/') && !path.starts_with('~') && std::path::Path::new(path).components().all(|c| matches!(c, std::path::Component::Normal(_)))
}

#[derive(PartialEq, Eq)]
struct Folder {
    scope: String,
    pairing: Option<MediaPairing>,
    root: Option<PathBuf>,
}

impl Folder {
    fn selected(engine: &Engine, row: &Value) -> Option<Self> {
        let id = row["artifact_id"].as_str()?;
        if row["type"] != "directory" || !can_use_id(engine, id, row) {
            return None;
        }
        let owner = engine.form_owner(id)?;
        let root = if !owner.shared_filesystem() {
            None
        } else if row["root"] == "home" {
            clarp_core::dirs::home()
        } else {
            let session = row["session"].as_str().unwrap_or_default();
            let local = clarp_core::all_hosts::split(session).map_or(session, |(_, local)| local);
            owner.roster().find(local).map(|a| PathBuf::from(&a.working_directory)).filter(|p| p.is_absolute())
        };
        Some(Self { scope: owner.native_scope(), pairing: owner.media_pairing_for(""), root })
    }
}

fn local_folder(base: &std::path::Path, relative: &str) -> Option<url::Url> {
    if !base.is_absolute() || !relative_ok(relative) { return None; }
    let root = std::fs::canonicalize(base).ok()?;
    let folder = std::fs::canonicalize(base.join(relative)).ok()?;
    if !folder.starts_with(root) || !folder.is_dir() { return None; }
    url::Url::from_file_path(folder).ok()
}

fn remote_folder(app: &App, row: &Value) {
    let id = text(row, "artifact_id");
    let relative = text(row, "relative_path");
    // i18n: folder card status, in place of the agent's working folder in a path ("On the computer: the agent's folder/docs")
    let root = if row["root"] == "home" {
        "~".to_owned()
    } else {
        tr!("the agent's folder")
    };
    // i18n: folder card status: the folder is only on the computer; {0} is its root ("~" or the agent's folder), {1} the path under it
    app.engine
        .borrow_mut()
        .set_artifact_status(&id, &tr!("On the computer: {0}/{1}", root, relative));
}

/// Only the publishing Host can authorize local path resolution. A slow
/// filesystem must not block the event loop or publish after a re-pair.
pub(super) fn open_directory(app: &App, artifact: &Value) {
    let relative = text(artifact, "relative_path");
    if !relative_ok(&relative) { return; }
    let Some(source) = Folder::selected(&app.engine.borrow(), artifact) else { return };
    let Some(root) = source.root.clone() else {
        remote_folder(app, artifact);
        return;
    };
    let row = artifact.clone();
    crate::platform::runtime::handle().spawn_blocking(move || {
        let local = local_folder(&root, &relative);
        let _ = slint::invoke_from_event_loop(move || {
            let Some(app) = crate::app() else { return };
            if Folder::selected(&app.engine.borrow(), &row).as_ref() != Some(&source) {
                return;
            }
            if let Some(url) = local {
                crate::profile_view::open_file_url(url.as_str());
                app.engine.borrow_mut().set_artifact_status(&text(&row, "artifact_id"), "");
            } else {
                remote_folder(&app, &row);
            }
        });
    });
}

#[cfg(test)]
#[test]
fn folder_resolution_rejects_a_sibling_a_file_and_an_escaping_link() {
    let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let root = dir.join("root");
    std::fs::create_dir_all(root.join("documents")).unwrap();
    std::fs::create_dir(dir.join("elsewhere")).unwrap();
    std::fs::write(root.join("summary"), b"sample").unwrap();
    assert!(local_folder(&root, "documents").is_some());
    assert!(local_folder(&root, "../elsewhere").is_none());
    assert!(local_folder(&root, "summary").is_none());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(dir.join("elsewhere"), root.join("linked")).unwrap();
        assert!(local_folder(&root, "linked").is_none());
    }
    std::fs::remove_dir_all(dir).unwrap();
}
