//! Fixed Git plumbing only. Model text is a literal search needle or a
//! repository-relative blob name. Never open a working tree path or follow a link.
use std::process::Stdio;
use tokio::io::AsyncReadExt;

async fn git(cwd: &str, args: &[&str]) -> Result<String, String> {
    let mut child = crate::child::one_off("git", Some(&["PATH"]))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env(
            "GIT_CEILING_DIRECTORIES",
            std::path::Path::new(cwd)
                .parent()
                .unwrap_or_else(|| std::path::Path::new("/")),
        )
        .current_dir(cwd)
        .args([
            "--no-pager",
            "--no-replace-objects",
            "-c",
            "core.fsmonitor=false",
        ])
        .args(args)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "git unavailable")?;
    let mut bytes = Vec::new();
    child
        .stdout
        .take()
        .ok_or("missing pipe")?
        .take(65537)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| "git read failed")?;
    if bytes.len() > 65536 {
        return Err("result exceeds 64 KiB, narrow the search".into());
    }
    let status = child.wait().await.map_err(|_| "git wait failed")?;
    if !(status.success() || args.first() == Some(&"grep") && status.code() == Some(1)) {
        return Err("committed source unavailable".into());
    }
    String::from_utf8(bytes).map_err(|_| "binary content".into())
}

pub(super) async fn head(cwd: &str) -> Result<String, String> {
    let sha = git(cwd, &["rev-parse", "--verify", "HEAD^{commit}"]).await?;
    let sha = sha.trim();
    if !matches!(sha.len(), 40 | 64) || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("invalid commit".into());
    }
    Ok(sha.into())
}

pub(super) async fn lookup(cwd: &str, sha: &str, kind: &str, arg: &str) -> Result<String, String> {
    match kind {
        "read" if arg.split('/').all(|part| !matches!(part, "" | "." | "..")) => {
            git(cwd, &["cat-file", "blob", &format!("{sha}:{arg}")]).await
        }
        "search" if !arg.is_empty() => {
            git(
                cwd,
                &["grep", "--no-textconv", "-nIF", "-e", arg, sha, "--"],
            )
            .await
        }
        _ => Err("only committed file reads and literal searches are available".into()),
    }
}
