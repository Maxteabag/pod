mod bindings;
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn main() {
    bindings::generate();
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=POD_DESKTOP_SHA");
    let sha = std::env::var_os("POD_DESKTOP_SHA")
        .map(|sha| sha.to_string_lossy().trim().to_owned())
        .or_else(|| {
            if let Some(head) = git(&["rev-parse", "--git-path", "HEAD"]) {
                println!("cargo:rerun-if-changed={head}");
                if let Some(branch) = git(&["symbolic-ref", "-q", "HEAD"])
                    && let Some(path) = git(&["rev-parse", "--git-path", &branch])
                    && std::path::Path::new(&path).is_file()
                {
                    println!("cargo:rerun-if-changed={path}");
                }
            }
            git(&["log", "-1", "--format=%H", "--", "."])
        })
        .filter(|sha| sha.len() == 40 && sha.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .unwrap_or_default()
        .to_ascii_lowercase();
    println!("cargo:rustc-env=POD_DESKTOP_SHA={sha}");
    // The generated nested Slint component tree needs room on the initial
    // thread, especially in debug builds. Reserve the usual 8 MiB desktop
    // stack on MSVC. Windows commits the pages on demand.
    if std::env::var("TARGET").as_deref() == Ok("x86_64-pc-windows-msvc") {
        println!("cargo:rustc-link-arg-bin=clarp-slint=/STACK:8388608");
    }
}
