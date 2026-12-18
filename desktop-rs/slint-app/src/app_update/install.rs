//! Installation eligibility and the native handoff after verification.
use std::path::Path;
#[cfg(any(target_os = "macos", windows))]
use std::path::PathBuf;

#[cfg(any(target_os = "macos", windows))]
use super::release::{Package, Result};

#[cfg(any(target_os = "macos", test))]
pub(super) fn mac_bundle(exe: &Path) -> Option<&Path> {
    let binaries = exe.parent()?;
    let contents = binaries.parent()?;
    let bundle = contents.parent()?;
    (exe.is_absolute()
        && exe.file_name()? == "clarp-slint"
        && binaries.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle.extension()? == "app")
        .then_some(bundle)
}

#[cfg(any(target_os = "macos", windows))]
pub(super) struct Install {
    target: PathBuf,
}

#[cfg(any(target_os = "macos", windows))]
impl Install {
    pub(super) fn detect() -> Option<Self> {
        if cfg!(debug_assertions)
            || super::BUILD_SHA.is_empty()
            || std::env::var("CLARP_TEST_INSTANCE").as_deref() == Ok("1")
            || std::env::var("CLARP_SETTINGS").as_deref() == Ok("off")
            || std::env::var("POD_DESKTOP_AUTO_UPDATE").as_deref() == Ok("0")
        {
            return None;
        }
        let exe = std::env::current_exe().ok()?;
        #[cfg(target_os = "macos")]
        let target = mac_bundle(&exe)?.to_owned();
        #[cfg(windows)]
        let target = (exe
            .file_name()?
            .to_str()?
            .eq_ignore_ascii_case("pod-desktop.exe"))
        .then_some(exe)?;
        // A real write probe covers permissions, read-only volumes and app translocation.
        tempfile::Builder::new()
            .prefix(".pod-update-probe-")
            .tempfile_in(target.parent()?)
            .ok()?;
        Some(Self { target })
    }
}

#[cfg(target_os = "macos")]
impl Install {
    pub(super) const PACKAGE: Package = Package::Mac;

    pub(super) fn extract(&self, archive: &Path, folder: &Path) -> Result<PathBuf> {
        use std::{fs, process::Command};

        super::stage::open_zip(archive)?;
        let unpacked = folder.join("unpacked");
        if !Command::new("/usr/bin/ditto")
            .args(["-x", "-k"])
            .arg(archive)
            .arg(&unpacked)
            .status()?
            .success()
        {
            return Err("could not extract Desktop application bundle".into());
        }
        let mut bundles = Vec::new();
        for entry in fs::read_dir(unpacked)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() && path.extension().is_some_and(|ext| ext == "app") {
                bundles.push(path);
            }
        }
        let [bundle] = bundles.as_slice() else {
            return Err("Desktop archive must contain one application bundle".into());
        };
        if !bundle.join("Contents/MacOS/clarp-slint").is_file() {
            return Err("Desktop application bundle is missing its executable".into());
        }
        let requirement = self.signing_requirement()?;
        if !Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(format!("-R={requirement}"))
            .arg(bundle)
            .status()?
            .success()
        {
            return Err("Desktop application signature verification failed".into());
        }
        Ok(bundle.clone())
    }

    fn signing_requirement(&self) -> Result<String> {
        // Developer ID installs accept updates satisfying their existing designated
        // requirement. Ad-hoc builds have no certificate identity to carry forward.
        let output = std::process::Command::new("/usr/bin/codesign")
            .args(["--display", "--verbose=4", "-r-"])
            .arg(&self.target)
            .output()?;
        if !output.status.success() {
            return Err("could not read the installed Desktop signing requirement".into());
        }
        let identifier = r#"identifier "com.maxteabag.Clarp""#;
        let details = String::from_utf8_lossy(&output.stderr);
        if details.lines().any(|line| line == "Signature=adhoc") {
            return Ok(identifier.to_owned());
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let requirement = details
            .lines()
            .chain(stdout.lines())
            .find_map(|line| line.strip_prefix("designated => "))
            .ok_or("installed Desktop application has no designated requirement")?;
        Ok(format!("({requirement}) and {identifier}"))
    }

    pub(super) fn launch_helper(&self, source: &Path, staging: &Path) -> Result<()> {
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};

        Command::new("/bin/sh")
            .args([
                "-c",
                include_str!("install_macos.sh"),
                "pod-desktop-update",
                &std::process::id().to_string(),
            ])
            .arg(&self.target)
            .arg(source)
            .arg(staging)
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(helper_log(staging)?)
            .process_group(0)
            .spawn()?;
        Ok(())
    }
}

#[cfg(windows)]
impl Install {
    pub(super) const PACKAGE: Package = Package::Windows;

    pub(super) fn extract(&self, archive: &Path, folder: &Path) -> Result<PathBuf> {
        super::stage::extract_windows(archive, folder)
    }

    pub(super) fn launch_helper(&self, source: &Path, staging: &Path) -> Result<()> {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};

        use base64::Engine as _;
        use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS};

        let script: Vec<u8> = include_str!("install_windows.ps1")
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let encoded = base64::engine::general_purpose::STANDARD.encode(script);
        let system_root =
            std::env::var_os("SystemRoot").ok_or("Windows SystemRoot is unavailable")?;
        let powershell =
            PathBuf::from(system_root).join("System32/WindowsPowerShell/v1.0/powershell.exe");
        Command::new(powershell)
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-EncodedCommand",
                &encoded,
            ])
            .env("POD_UPDATE_PID", std::process::id().to_string())
            .env("POD_UPDATE_TARGET", &self.target)
            .env("POD_UPDATE_SOURCE", source)
            .env("POD_UPDATE_STAGING", staging)
            .current_dir(
                self.target
                    .parent()
                    .ok_or("Desktop has no install directory")?,
            )
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(helper_log(staging)?)
            .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
            .spawn()?;
        Ok(())
    }
}

#[cfg(any(target_os = "macos", windows))]
fn helper_log(staging: &Path) -> Result<std::fs::File> {
    let path = staging
        .parent()
        .ok_or("Desktop has no update cache")?
        .join("install.log");
    Ok(std::fs::File::options()
        .create(true)
        .append(true)
        .open(path)?)
}
