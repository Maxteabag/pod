//! Follow Omarchy without changing shell hooks or polling. Quattro stages
//! a replacement directory, moves it into current/ and then writes theme.name.
//! Older installs can instead replace a symlink to the active theme.
use clarp_core::{
    dirs,
    reading_theme::{OMARCHY_ID, omarchy::Snapshot},
};
use clarp_engine::Change;
use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
use std::{
    io,
    os::fd::OwnedFd,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::io::unix::AsyncFd;

pub(super) fn discover() -> Option<PathBuf> {
    let home = dirs::home();
    let roots = [
        dirs::state_home(),
        home.as_ref().map(|p| p.join(".local/state")),
        dirs::config_home(),
        home.map(|p| p.join(".config")),
    ];
    let current = roots
        .into_iter()
        .flatten()
        .map(|root| root.join("omarchy/current"))
        .find(|path| path.is_dir())?;
    // Before normalizing a saved selection for the first frame.
    if let Some(theme) = Snapshot::load(&current) {
        theme.publish();
    }
    Some(current)
}

fn watch(current: &Path) -> io::Result<AsyncFd<OwnedFd>> {
    let fd = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?;
    let changes =
        WatchFlags::CLOSE_WRITE | WatchFlags::MOVE | WatchFlags::DELETE | WatchFlags::CREATE;
    inotify::add_watch(&fd, current, changes)?;
    // Also handle in-place edits, including the legacy light.mode marker.
    // The parent stays watched even between removal and installation.
    match inotify::add_watch(&fd, current.join("theme"), changes) {
        Ok(_) | Err(rustix::io::Errno::NOENT) => (),
        Err(error) => return Err(error.into()),
    }
    AsyncFd::new(fd)
}

async fn follow(current: &Path) -> io::Result<()> {
    loop {
        // One descriptor per burst. Arm both watches *before* the snapshot,
        // including on first entry, so a racing switch always wakes us again.
        // Dropping the descriptor releases watches on old symlink targets.
        let events = watch(current)?;
        if let Some(theme) = Snapshot::load(current)
            && slint::invoke_from_event_loop(move || {
                if theme.publish()
                    && let Some(app) = crate::app()
                {
                    if app.engine.borrow().reading_theme() == OMARCHY_ID {
                        app.refresh(&[Change::Panes, Change::Preferences]);
                    } else if let Some(window) = crate::window() {
                        crate::commands::refresh_switcher(&app, &window);
                    }
                }
            })
            .is_err()
        {
            return Ok(());
        }
        events.readable().await?.retain_ready();
        drop(events);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

pub(super) fn start(current: PathBuf) {
    crate::platform::runtime::handle().spawn(async move {
        if let Err(error) = follow(&current).await {
            eprintln!("Omarchy theme watcher {current:?}: {error}");
        }
    });
}
