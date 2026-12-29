//! The browser keeps its own sandbox. Bubblewrap also isolates all network
//! interfaces (including Host loopback), process IDs, home, session sockets,
//! profile, and temporary files. No unsandboxed retry.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::OnceLock,
    time::{Duration, Instant},
};

use super::Pixels;

pub(super) fn browser() -> Option<&'static Path> {
    static BROWSER: OnceLock<Option<PathBuf>> = OnceLock::new();
    BROWSER
        .get_or_init(|| {
            if !Path::new("/usr/bin/bwrap").is_file() {
                return None;
            }
            #[cfg(feature = "e2e")]
            if let Some(path) = std::env::var_os("CLARP_TEST_PREVIEW_BROWSER") {
                return Some(path.into());
            }
            [
                "/usr/lib/chromium/chromium",
                "/opt/google/chrome/chrome",
                "/usr/lib64/chromium/chromium",
            ]
            .into_iter()
            .map(PathBuf::from)
            .find(|path| path.is_file())
        })
        .as_deref()
}

fn document(html: &str, light: bool) -> String {
    // srcdoc has an opaque origin. Only inline code and bundled assets
    // needed to draw the initial state are allowed inside the frame.
    let scheme = if light { "light" } else { "dark" };
    let source = html
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;");
    format!(
        r#"<!doctype html><meta charset="utf-8">
<style>body{{margin:0;color-scheme:{scheme}}}iframe{{display:block;width:100vw;height:100vh;border:0}}</style>
<iframe sandbox="allow-scripts" srcdoc="&lt;!doctype html>&lt;meta http-equiv='Content-Security-Policy' content=&quot;default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; img-src data:; font-src data:; media-src data:; form-action 'none'; base-uri 'none'&quot;>&lt;meta name='color-scheme' content='{scheme}'>{source}"></iframe>"#
    )
}

pub(super) fn render(html: &str, light: bool) -> Option<Pixels> {
    let exe = browser()?;
    let dir = tempfile::tempdir().ok()?;
    let input = dir.path().join("page.html");
    let output = dir.path().join("card.png");
    fs::write(&input, document(html, light)).ok()?;
    fs::File::create(&output).ok()?;
    let mut cmd = Command::new("/usr/bin/bwrap");
    cmd.env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .args([
            "--unshare-all",
            "--die-with-parent",
            "--new-session",
            "--setenv",
            "HOME",
            "/tmp",
            "--setenv",
            "PATH",
            "/usr/bin",
            "--setenv",
            "LANG",
            "C.UTF-8",
            "--ro-bind",
            "/usr",
            "/usr",
            "--tmpfs",
            "/usr/local",
            "--ro-bind",
            "/lib",
            "/lib",
            "--ro-bind-try",
            "/lib64",
            "/lib64",
            "--ro-bind",
            "/etc/fonts",
            "/etc/fonts",
            "--ro-bind-try",
            "/var/cache/fontconfig",
            "/var/cache/fontconfig",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--tmpfs",
            "/tmp",
            "--ro-bind",
        ])
        .arg(exe.parent()?)
        .arg("/browser")
        .arg("--ro-bind")
        .arg(&input)
        .arg("/page.html")
        .arg("--bind")
        .arg(&output)
        .arg("/card.png")
        .args(["--chdir", "/tmp"])
        .arg(Path::new("/browser").join(exe.file_name()?))
        .args([
            "--headless",
            "--no-first-run",
            "--disable-gpu",
            "--disable-dev-shm-usage",
            "--disable-background-networking",
            "--disable-extensions",
            "--disable-sync",
            "--disable-crash-reporter",
            "--disable-breakpad",
            "--user-data-dir=/tmp/profile",
            "--no-default-browser-check",
            "--hide-scrollbars",
            "--window-size=640,480",
            "--force-device-scale-factor=2",
            "--virtual-time-budget=500",
            "--screenshot=/card.png",
        ]);
    if !light {
        cmd.arg("--force-dark-mode");
    }
    let mut child = cmd.arg("file:///page.html").spawn().ok()?;
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return None,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(40)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    if fs::metadata(&output).ok()?.len() > 6 << 20
        || image::image_dimensions(&output).ok()? != (1280, 960)
    {
        return None;
    }
    let rgba = image::open(output).ok()?.into_rgba8();
    Some(Pixels::clone_from_slice(rgba.as_raw(), 1280, 960))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_keeps_untrusted_markup_in_the_opaque_frame() {
        let page = document(
            r#"" ></iframe><img src="https://example.invalid">&quot;"#,
            false,
        );
        assert_eq!(page.matches("</iframe>").count(), 1);
        assert!(page.contains("sandbox=\"allow-scripts\""));
        assert!(page.contains("default-src 'none'"));
        assert!(page.contains("&lt;img src=&quot;"));
        assert!(page.contains("&amp;quot;"));
    }
}
