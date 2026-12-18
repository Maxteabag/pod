//! Desktop release updates, independent of the connected Host's update state.
#[cfg(any(
    test,
    all(target_os = "macos", target_arch = "aarch64"),
    all(windows, target_arch = "x86_64")
))]
mod install;
#[cfg(any(
    test,
    all(target_os = "macos", target_arch = "aarch64"),
    all(windows, target_arch = "x86_64")
))]
mod release;
#[cfg(any(
    test,
    all(target_os = "macos", target_arch = "aarch64"),
    all(windows, target_arch = "x86_64")
))]
mod stage;

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(windows, target_arch = "x86_64")
))]
mod ui;
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(windows, target_arch = "x86_64")
))]
pub(crate) use ui::{action, row, start, stop};

#[cfg(not(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(windows, target_arch = "x86_64")
)))]
mod unsupported {
    pub(crate) fn start(_: &crate::AppWindow, _: bool) {}
    pub(crate) fn stop() {}
    pub(crate) fn row(_: bool) -> Option<crate::SettingRow> {
        None
    }
    pub(crate) fn action(_: &crate::App, _: &crate::AppWindow, _: &str) {}
}
#[cfg(not(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(windows, target_arch = "x86_64")
)))]
pub(crate) use unsupported::{action, row, start, stop};

pub(crate) const BUILD_SHA: &str = env!("POD_DESKTOP_SHA");
pub(crate) const CHECK: &str = "desktop-software-update";
pub(crate) const DOWNLOAD: &str = "desktop-update-download";
pub(crate) const RESTART: &str = "desktop-update-restart";
pub(crate) const AUTO: &str = "desktop-update-auto";
pub(crate) const AUTO_SETTING: &str = "desktop/autoDownloadUpdates";

pub(crate) fn short_sha(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

#[cfg(test)]
mod tests;
