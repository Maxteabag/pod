//! Only an imported definition owns executable pages. The fleet's durable
//! tombstone stops them immediately, even while disk cleanup needs a retry.
use super::*;
use clarp_dashboards::Dashboard;
use std::{fs, path::Path as Dir};

fn receipt(root: &Dir, id: &str) -> PathBuf {
    root.join("agent-folder-receipts").join(id)
}

fn attached(root: &Dir, id: &str, page: &Dashboard) -> bool {
    let receipt = receipt(root, id);
    let folder = format!("agent-folders/{id}");
    let references = [page.manifest.command(), page.manifest.action_command()]
        .into_iter()
        .flatten()
        .any(|s| {
            s.match_indices(&folder).any(|(i, _)| {
                let tail = &s[i + folder.len()..];
                tail.is_empty() || tail.starts_with(['/', ' ', '\'', '"'])
            })
        });
    if !references && page.id != format!("agent-{id}") {
        return false;
    }
    receipt.join("approval").is_file() && (references || receipt.join("dashboard").is_file())
}

pub(crate) fn stopped(app: &App, page: &Dashboard) -> bool {
    let directory = app.fleet.directory();
    let dir = &app.config.data_dir;
    directory.gone.keys().any(|id| attached(dir, id, page))
}

fn pages(root: &Dir, id: &str) -> Vec<String> {
    let dashboards = root.join("dashboards");
    if dashboards.is_symlink() {
        return vec![];
    }
    clarp_dashboards::discover_all(&dashboards)
        .into_iter()
        .filter(|p| attached(root, id, p))
        .map(|p| p.id)
        .collect()
}

pub(super) async fn preview(c: Caller, Path(session): Path<String>) -> Reply {
    let id = record(&c, &session)?.agent_id;
    tokio::task::spawn_blocking(move||{
        let root=&c.0.config.data_dir;
        let imported=receipt(root,&id).join("approval").is_file();
        let pages=if imported {pages(root,&id)}else{Vec::new()};
        let question=if !imported{"Remove this agent?"}else if pages.is_empty(){
            "Remove this agent, its schedule and its files?"
        }else{
            "Remove this agent, its schedule, its files and the dashboards listed here? Your other dashboards stay."
        };
        Ok(Json(json!({"question":question,"imported":imported,"dashboards":pages})))
    }).await.map_err(disk)?
}

// On retry, restore traversal and deletion rights only on directories we
// own. Work from open descriptors so a symlink cannot redirect a chmod.
fn repair_directories(parent: &Dir, id: &str) -> rustix::io::Result<()> {
    use rustix::fs::{Dir as Entries, FileType, Mode, OFlags, fchmod, fstat, open, openat};
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let root = open(parent, flags, Mode::empty())?;
    let mut stack = vec![openat(&root, id, flags, Mode::empty())?];
    while let Some(dir) = stack.pop() {
        let info = fstat(&dir)?;
        if info.st_uid != nix::unistd::geteuid().as_raw() {
            continue;
        }
        let mode = Mode::from_raw_mode(info.st_mode);
        let owner = Mode::RUSR | Mode::WUSR | Mode::XUSR;
        if !mode.contains(owner) {
            fchmod(&dir, mode | owner)?;
        }
        for entry in Entries::read_from(&dir)? {
            let entry = entry?;
            let name = entry.file_name();
            if name.to_bytes() == b"."
                || name.to_bytes() == b".."
                || entry.file_type() != FileType::Directory
            {
                continue;
            }
            stack.push(openat(&dir, name, flags, Mode::empty())?);
        }
    }
    Ok(())
}

async fn attempt(app: &App, id: &str, retry: bool) -> Vec<String> {
    let mut pending = Vec::new();
    if let Err(why) = app
        .schedules
        .ask(app, |book, _| {
            let own = book
                .rows()
                .iter()
                .filter(|r| r.agent_id == id)
                .map(|r| r.schedule_id.clone())
                .collect::<Vec<_>>();
            for key in own {
                book.delete(&key);
            }
        })
        .await
    {
        pending.push(format!("schedules: {}", why.0));
    }
    let root = app.config.data_dir.clone();
    let id = id.to_string();
    let work = tokio::task::spawn_blocking(move || {
        let mut rest = vec![];
        let parent = root.join("agent-folders");
        let folder = parent.join(&id);
        if !parent.is_symlink() && folder.is_dir() && !folder.is_symlink() {
            let repair = retry
                .then(|| repair_directories(&parent, &id).err())
                .flatten();
            if let Err(why) = fs::remove_dir_all(&folder) {
                rest.push(format!(
                    "agent folder: {}",
                    repair.map(std::io::Error::from).unwrap_or(why)
                ));
            }
        }
        for page in pages(&root, &id) {
            if let Err(why) = clarp_dashboards::store::delete(&root.join("dashboards"), &page) {
                rest.push(format!("dashboard {page}: {why:?}"));
            }
        }
        rest
    })
    .await;
    match work {
        Ok(items) => pending.extend(items),
        Err(why) => pending.push(format!("agent files: {why}")),
    }
    pending
}

pub(crate) async fn removed(app: &App, id: &str) -> Vec<String> {
    cleanup(app, id, false).await
}

async fn cleanup(app: &App, id: &str, retry: bool) -> Vec<String> {
    if !package::valid_path(id)
        || id.contains('/')
        || !receipt(&app.config.data_dir, id).join("approval").is_file()
    {
        return Vec::new();
    }
    let pending = attempt(app, id, retry).await;
    if !pending.is_empty() {
        eprintln!("Removed agent {id}, retrying cleanup: {pending:?}");
        let app = app.clone();
        let id = id.to_owned();
        tokio::spawn(async move {
            let mut delay = std::time::Duration::from_secs(60);
            loop {
                tokio::time::sleep(delay).await;
                delay = delay
                    .saturating_mul(2)
                    .min(std::time::Duration::from_secs(86400));
                if !app.fleet.directory().gone.contains_key(&id) {
                    break;
                }
                let left = attempt(&app, &id, true).await;
                if left.is_empty() {
                    break;
                }
                eprintln!("Removed agent {id}, retrying cleanup: {left:?}");
            }
        });
    }
    pending
}
pub(crate) fn recover(app: &App) {
    let app = app.clone();
    tokio::spawn(async move {
        let directory = app.fleet.directory();
        for id in directory.gone.keys() {
            cleanup(&app, id, true).await;
        }
    });
}
