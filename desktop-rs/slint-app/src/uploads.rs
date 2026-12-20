//! Primary Host directory. Chat downloads use the pane's own pairing.
use crate::{App, AppWindow, UploadRow, UploadsBridge, control::bindings::*, platform};
use clarp_engine::MediaPairing;
use clarp_net::uploads::{Library, Record, Uploads};
use slint::{ComponentHandle, SharedString};
use std::{cell::RefCell, rc::Rc};

#[derive(Default)]
struct Directory {
    pairing: Option<MediaPairing>,
    library: Library,
    sessions: Vec<String>,
    revision: u64,
}

thread_local! {
    static STATE: RefCell<Directory> = RefCell::default();
    // OS viewers may read asynchronously. Remove the private downloads on exit.
    static DOWNLOADS: RefCell<Vec<tempfile::TempDir>> = const { RefCell::new(Vec::new()) };
}

fn size(n: u64) -> String {
    for (unit, scale) in [("GB", 1_000_000_000), ("MB", 1_000_000), ("KB", 1000)] {
        if n >= scale {
            let rounded = format!("{:.1}", n as f64 / scale as f64);
            return format!("{} {unit}", rounded.trim_end_matches(".0"));
        }
    }
    format!("{n} B")
}

fn matches(file: &Record, query: &str, session: &str, kind: i32) -> bool {
    let category = match file.kind.as_str() {
        "audio" => 1,
        "image" => 2,
        "document" => 3,
        "video" => 4,
        _ => 5,
    };
    (kind == 0 || category == kind)
        && (session.is_empty() || file.session == session)
        && (query.is_empty()
            || [&file.filename, &file.agent_name, &file.session]
                .iter()
                .any(|s| s.to_lowercase().contains(query)))
}

fn filter(w: &AppWindow) {
    let b = w.global::<UploadsBridge>();
    b.set_confirming("".into());
    let query = b.get_query().trim().to_lowercase();
    let rows = STATE.with_borrow(|state| {
        let session = state
            .sessions
            .get(b.get_agent() as usize)
            .map_or("", String::as_str);
        state
            .library
            .uploads
            .iter()
            .filter(|f| matches(f, &query, session, b.get_kind()))
            .map(|f| UploadRow {
                key: f.id.as_str().into(),
                filename: f.filename.as_str().into(),
                detail: format!("{} · {} · {}", f.agent_name, f.session, size(f.size_bytes)).into(),
                badge: clarp_presenter::transcript::badge(&f.filename).into(),
            })
            .collect::<Vec<_>>()
    });
    if !b.get_busy() {
        b.set_status(
            if rows.is_empty() {
                "No matching uploads"
            } else {
                ""
            }
            .into(),
        );
    }
    b.set_files(Rc::new(slint::VecModel::from(rows)).into());
}

fn publish(w: &AppWindow, library: Library) {
    let b = w.global::<UploadsBridge>();
    let count = library.total;
    b.set_totals(
        format!(
            "{count} {} · {}",
            if count == 1 { "file" } else { "files" },
            size(library.total_bytes)
        )
        .into(),
    );
    let mut agents = library
        .uploads
        .iter()
        .map(|r| {
            (
                r.session.clone(),
                format!("{} · {}", r.agent_name, r.session),
            )
        })
        .collect::<std::collections::BTreeMap<_, _>>();
    agents.insert(String::new(), "All agents".into());
    let (sessions, labels): (Vec<_>, Vec<SharedString>) = agents
        .into_iter()
        .map(|(s, label)| (s, label.into()))
        .unzip();
    let selected = STATE.with_borrow_mut(|state| {
        let index = state
            .sessions
            .get(b.get_agent() as usize)
            .and_then(|old| sessions.iter().position(|s| s == old))
            .unwrap_or(0);
        state.sessions = sessions;
        state.library = library;
        index
    });
    b.set_agents(Rc::new(slint::VecModel::from(labels)).into());
    b.set_agent(selected as i32);
    filter(w);
}

pub fn wire(w: &AppWindow) {
    let b = w.global::<UploadsBridge>();
    b.bind_upload_action(|op, id| {
        if let (Some(app), Some(w)) = (crate::app(), crate::window())
            && let Err(error) = action(&app, &w, &op, &id)
        {
            w.global::<UploadsBridge>().set_status(error.into());
        }
    });
    b.bind_open_upload(|session, route| {
        if let Some(app) = crate::app() {
            let name = route
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .splitn(3, '-')
                .nth(2)
                .unwrap_or_default();
            if let Err(error) = download(&app, &session, &route, name) {
                app.engine.borrow_mut().report_error(&error);
            }
        }
    });
}

fn client(app: &App, session: &str) -> Result<(MediaPairing, Uploads), String> {
    let engine = app.engine.borrow();
    if !engine.uploads_supported(session) {
        return Err("Uploads require a Host with uploads_library (281 or later).".into());
    }
    let pairing = engine
        .media_pairing_for(session)
        .ok_or("Connect to a Host first")?;
    Ok((
        pairing,
        Uploads::new(engine.endpoint_for(session).ok_or("Host unavailable")?)?,
    ))
}

fn download(app: &App, session: &str, reference: &str, name: &str) -> Result<(), String> {
    let (pairing, api) = client(app, session)?;
    if name.is_empty()
        || name.starts_with('.')
        || name.contains(['/', '\\', ':'])
        || name.chars().any(char::is_control)
    {
        return Err("Invalid upload filename".into());
    }
    let session = session.to_owned();
    let reference = reference.to_owned();
    let name = name.to_owned();
    platform::runtime::handle().spawn(async move {
        let result = async {
            let dir = tempfile::tempdir().map_err(|_| "Cannot create download folder")?;
            let path = dir.path().join(&name);
            let prefix = api.download(&reference, &path).await?;
            // As with artifacts, reveal unfamiliar files without executing them.
            let path = if clarp_core::links::is_safe_openable_artifact(&name, &prefix) {
                path
            } else {
                dir.path().to_owned()
            };
            Ok::<_, String>((dir, path))
        }
        .await;
        let _ = slint::invoke_from_event_loop(move || {
            let Some(app) = crate::app() else { return };
            if app.engine.borrow().media_pairing_for(&session).as_ref() != Some(&pairing) {
                return;
            }
            if let Err(error) = result.and_then(|(dir, path)| {
                platform::opener::open_path(&path)?;
                DOWNLOADS.with_borrow_mut(|dirs| dirs.push(dir));
                Ok(())
            }) {
                app.engine.borrow_mut().report_error(&error);
                if let Some(w) = crate::window() {
                    w.global::<UploadsBridge>().set_status(error.into())
                }
            }
        });
    });
    Ok(())
}

pub fn open(app: &App, w: &AppWindow) {
    w.set_surface("uploads".into());
    crate::updates_view::clear_if_hidden(w);
    crate::artifacts_library_view::clear_if_hidden(w);
    crate::intentions_view::clear_if_hidden(w);
    crate::dashboards_view::clear_if_hidden(w);
    crate::org_view::clear_if_hidden(w);
    crate::motion::sync(app, w);
    load(app, w, None);
}

pub fn reconcile(app: &App, w: &AppWindow) {
    if w.get_surface() != "uploads" {
        return;
    }
    let engine = app.engine.borrow();
    let current = engine
        .media_pairing_for("")
        .filter(|_| engine.uploads_supported(""));
    drop(engine);
    if STATE.with_borrow(|s| s.pairing != current) {
        load(app, w, None)
    }
}

fn load(app: &App, w: &AppWindow, delete: Option<String>) {
    let b = w.global::<UploadsBridge>();
    let conn = client(app, "");
    let owner = conn.as_ref().ok().map(|(p, _)| p.clone());
    let changed = STATE.with_borrow(|s| s.pairing != owner);
    if changed {
        b.set_query("".into());
        b.set_kind(0);
        b.set_agent(0);
        b.set_busy(false);
        publish(w, Library::default());
        b.set_totals("".into());
    }
    if b.get_busy() {
        return;
    }
    let revision = STATE.with_borrow_mut(|s| {
        s.pairing = owner;
        s.revision = s.revision.wrapping_add(1);
        s.revision
    });
    b.set_confirming("".into());
    let (pairing, api) = match conn {
        Ok(c) => c,
        Err(e) => {
            b.set_status(e.into());
            return;
        }
    };
    b.set_busy(true);
    b.set_status("Loading uploads…".into());
    platform::runtime::handle().spawn(async move {
        let result = async {
            if let Some(id) = delete {
                api.delete(&id).await?;
            }
            api.list().await
        }
        .await;
        let _ = slint::invoke_from_event_loop(move || {
            let (Some(app), Some(w)) = (crate::app(), crate::window()) else {
                return;
            };
            if STATE.with_borrow(|s| s.revision != revision) {
                return;
            }
            let b = w.global::<UploadsBridge>();
            b.set_busy(false);
            if app.engine.borrow().media_pairing_for("").as_ref() != Some(&pairing) {
                reconcile(&app, &w);
                return;
            }
            match result {
                Ok(library) => publish(&w, library),
                Err(e) => b.set_status(e.into()),
            }
        });
    });
}

pub fn action(app: &Rc<App>, w: &AppWindow, op: &str, id: &str) -> Result<(), String> {
    if w.get_surface() != "uploads" {
        return Err("Open Uploads first".into());
    }
    let b = w.global::<UploadsBridge>();
    if op == "refresh" {
        load(app, w, None);
        return Ok(());
    }
    let engine = app.engine.borrow();
    if !engine.uploads_supported("")
        || STATE.with_borrow(|s| s.pairing != engine.media_pairing_for(""))
    {
        return Err("Uploads unavailable on this Host".into());
    }
    drop(engine);
    if op == "filter" {
        filter(w);
        return Ok(());
    }
    if op == "cancel" {
        b.set_confirming("".into());
        return Ok(());
    }
    if b.get_busy() {
        return Err("Wait for uploads to finish loading".into());
    }
    let file = STATE
        .with_borrow(|s| s.library.uploads.iter().find(|r| r.id == id).cloned())
        .ok_or("Unknown upload")?;
    match op {
        "open" => download(app, "", id, &file.filename)?,
        "send" => {
            let session = app.active_session();
            app.engine
                .borrow_mut()
                .attach_upload(&session, &file.path)?;
            crate::commands::run(app, w, "chats");
            app.focus_composer();
        }
        "delete" => b.set_confirming(id.into()),
        "confirm" if b.get_confirming() == id && !id.is_empty() => load(app, w, Some(id.into())),
        _ => return Err("Unknown or unconfirmed upload action".into()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filters_combine_and_sizes_use_consistent_units() {
        let file = Record {
            id: "one".into(),
            session: "anna".into(),
            agent_name: "Anna".into(),
            filename: "Notes.PDF".into(),
            path: "".into(),
            kind: "document".into(),
            size_bytes: 420_000_000,
        };
        assert!(matches(&file, "notes", "anna", 3));
        assert!(!matches(&file, "notes", "bob", 3));
        assert!(!matches(&file, "notes", "anna", 1));
        assert!(matches(&file, "anna", "", 0));
        assert_eq!(size(file.size_bytes), "420 MB");
    }

    #[test]
    fn transcript_file_card_has_no_storage_path_in_text() {
        let path = "/home/a/data/uploads/anna/u-0123456789abcdef01234567-voice-note.m4a";
        let block = clarp_engine::blocks::Block::Prose(format!("Listen {path}"));
        let rows = crate::artifacts_view::with_images(&block, true, "@remote/anna", None, false);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].text, "Listen");
        assert_eq!(rows[1].text, "voice-note.m4a");
        assert_eq!(rows[1].upload_badge, "Audio");
        assert_eq!(rows[1].upload_session, "@remote/anna");
        assert_eq!(
            rows[1].upload_route,
            "/upload-file/anna/u-0123456789abcdef01234567-voice-note.m4a"
        );
    }
}
