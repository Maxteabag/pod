//! The window owns scheduling and presentation. All network and staging I/O runs off the UI thread.
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clarp_core::tr;
use slint::{ComponentHandle, Timer, TimerMode};

use super::install::Install;
use super::release::Checker;
use super::stage::{self, Outcome, Staged};
use super::{AUTO, AUTO_SETTING, BUILD_SHA, CHECK, DOWNLOAD, RESTART, short_sha};
use crate::{App, AppWindow, SettingRow, SoftwareUpdateCardData};

enum Status {
    Idle,
    Checking,
    Current,
    Available(String),
    Failed,
    RestartFailed,
    Restarting,
}

struct Update {
    install: Arc<Install>,
    cache: PathBuf,
    checker: Option<Checker>,
    staged: Option<Staged>,
    status: Status,
    poll_timer: Timer,
}

thread_local! {
    static UPDATE: RefCell<Option<Update>> = const { RefCell::new(None) };
}

pub(crate) fn start(window: &AppWindow, headless: bool) {
    if headless {
        return;
    }
    let weak = window.as_weak();
    std::thread::spawn(move || {
        let Some(install) = Install::detect() else {
            return;
        };
        let Some(cache) = clarp_core::media::cache_dir() else {
            return;
        };
        let checker = match Checker::github(Install::PACKAGE, BUILD_SHA) {
            Ok(checker) => checker,
            Err(error) => {
                eprintln!("pod-desktop: could not initialize updates: {error}");
                return;
            }
        };
        let _ = weak.upgrade_in_event_loop(move |window| {
            UPDATE.set(Some(Update {
                install: Arc::new(install),
                cache: cache.join("desktop-updates"),
                checker: Some(checker),
                staged: None,
                status: Status::Idle,
                poll_timer: Timer::default(),
            }));
            let poll = window.as_weak();
            Timer::single_shot(Duration::from_secs(10), move || {
                let Some(window) = poll.upgrade() else { return };
                check(&window, false);
                UPDATE.with_borrow(|state| {
                    if let Some(update) = state {
                        update.poll_timer.start(
                            TimerMode::Repeated,
                            Duration::from_secs(30 * 60),
                            move || {
                                if let Some(window) = poll.upgrade() {
                                    check(&window, false);
                                }
                            },
                        );
                    }
                });
            });
            refresh(&window);
        });
    });
}

pub(crate) fn stop() {
    UPDATE.set(None);
}

fn refresh(window: &AppWindow) {
    let ready =
        UPDATE.with_borrow(|state| state.as_ref().is_some_and(|update| update.staged.is_some()));
    window.set_desktop_update_ready(ready);
    if window.get_surface() == "settings"
        && let Some(app) = crate::app()
    {
        crate::settings_view::show(&app, window);
    }
}

fn check(window: &AppWindow, download_requested: bool) {
    let download = download_requested
        || crate::app()
            .is_some_and(|app| app.engine.borrow().settings().boolean(AUTO_SETTING, true));
    let task = UPDATE.with_borrow_mut(|state| {
        let update = state.as_mut()?;
        if matches!(update.status, Status::Restarting) {
            return None;
        }
        let checker = update.checker.take()?;
        update.status = Status::Checking;
        Some((
            checker,
            update.install.clone(),
            update.cache.clone(),
            update.staged.as_ref().map(|staged| staged.sha.clone()),
        ))
    });
    let Some((mut checker, install, cache, staged_sha)) = task else {
        return;
    };
    refresh(window);
    let weak = window.as_weak();
    std::thread::spawn(move || {
        let result = stage::check(
            &mut checker,
            &cache,
            staged_sha.as_deref(),
            download,
            |zip, folder| install.extract(zip, folder),
        );
        let _ = weak.upgrade_in_event_loop(move |window| {
            UPDATE.with_borrow_mut(|state| {
                let Some(update) = state.as_mut() else { return };
                update.checker = Some(checker);
                update.status = match result {
                    Ok(Outcome::Current) => {
                        update.staged = None;
                        Status::Current
                    }
                    Ok(Outcome::Available(sha)) => {
                        update.staged = None;
                        Status::Available(sha)
                    }
                    Ok(Outcome::AlreadyStaged) => Status::Idle,
                    Ok(Outcome::Ready(staged)) => {
                        update.staged = Some(staged);
                        Status::Idle
                    }
                    Err(error) => {
                        eprintln!("pod-desktop: update check or staging failed: {error}");
                        Status::Failed
                    }
                };
            });
            refresh(&window);
        });
    });
}

fn restart(window: &AppWindow) {
    let spawned = UPDATE.with_borrow_mut(|state| {
        let Some(update) = state.as_mut() else {
            return false;
        };
        if update.checker.is_none() || matches!(update.status, Status::Restarting) {
            return false;
        }
        let Some(staged) = update.staged.as_ref() else {
            return false;
        };
        if let Err(error) = update
            .install
            .launch_helper(&staged.payload, staged.folder.path())
        {
            eprintln!("pod-desktop: could not start the update installer: {error}");
            update.status = Status::RestartFailed;
            return false;
        }
        if let Some(staged) = update.staged.take() {
            let _ = staged.folder.keep();
        }
        update.status = Status::Restarting;
        true
    });
    if spawned {
        let _ = slint::quit_event_loop();
    } else {
        refresh(window);
    }
}

pub(crate) fn action(app: &App, window: &AppWindow, action: &str) {
    match action {
        CHECK => check(window, false),
        DOWNLOAD => check(window, true),
        RESTART => restart(window),
        AUTO => {
            let mut engine = app.engine.borrow_mut();
            let enabled = !engine.settings().boolean(AUTO_SETTING, true);
            engine.settings_mut().set(AUTO_SETTING, enabled);
            drop(engine);
            if enabled {
                check(window, false);
            }
            refresh(window);
        }
        _ => {}
    }
}

pub(crate) fn row(auto_download: bool) -> Option<SettingRow> {
    use clarp_presenter::settings_layout::SettingScope;

    UPDATE.with_borrow(|state| {
        let update = state.as_ref()?;
        let ready = update.staged.is_some();
        let checking = matches!(update.status, Status::Checking);
        let available = ready || matches!(update.status, Status::Available(_));
        let message = match &update.status {
            Status::Checking => {
                // i18n: Settings > About, status while checking or downloading a desktop update.
                tr!("Checking for desktop updates…")
            }
            Status::Failed => {
                // i18n: Settings > About, desktop update check or download failed.
                tr!("Could not check for or download the desktop update.")
            }
            Status::RestartFailed => {
                // i18n: Settings > About, the desktop update installer could not start.
                tr!("Could not start the desktop update installer.")
            }
            Status::Restarting => String::new(),
            _ if ready => {
                // i18n: Settings > About, an update is verified and can be installed by restarting.
                tr!("Update ready — Restart Pod")
            }
            Status::Available(sha) => {
                // i18n: Settings > About, status for an available desktop build; {} is a short commit SHA.
                tr!("Build {} is available", short_sha(sha))
            }
            Status::Current => {
                // i18n: Settings > About, no new desktop version is available.
                tr!("Pod Desktop is up to date")
            }
            Status::Idle => String::new(),
        };
        let current = format!("{} · {}", env!("CARGO_PKG_VERSION"), short_sha(BUILD_SHA));
        Some(SettingRow {
            id: CHECK.into(),
            kind: CHECK.into(),
            // i18n: Settings > About, title of the desktop app's software update card.
            label: tr!("Desktop Update").into(),
            scope: SettingScope::Client.wire().into(),
            scope_label: SettingScope::Client.badge_label().into(),
            software_update: SoftwareUpdateCardData {
                current: current.into(),
                release: update
                    .staged
                    .as_ref()
                    .map_or("", |staged| short_sha(&staged.sha))
                    .into(),
                message: message.into(),
                available: ready,
                checking,
                can_check: !checking,
                can_update: available && !checking,
                show_update: available,
                restart_ready: ready,
                show_auto_update: true,
                auto_update: auto_download,
                can_auto_update: !checking,
                ..SoftwareUpdateCardData::default()
            },
            ..SettingRow::default()
        })
    })
}
