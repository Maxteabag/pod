//! Client-side packaging. No path in these commands is interpreted by the server.
use super::{ToolOutcome, turn_request};
use crate::features::plugins::package;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{io::Write, path::Path};
const HELP: &str = "pod-admin plugin pack FOLDER OUTPUT.podplugin
  preview|diff FOLDER_OR_ARCHIVE | preview-own NAME
  install DIGEST REVISION [--reuse-data] [--own-dashboard]
  update|rollback ID DIGEST REVISION [--own-dashboard]
  list | show ID | source DIGEST
  enable|disable|rebuild ID REVISION
  settings ID REVISION JSON
  instructions ID JANITOR REVISION FILE | restore ID JANITOR REVISION
  scheduled ID | cancel ID KEY REVISION
  export ID | release-notes ID REVISION INDEX APPROVED_FILE
  import ID REVISION NOTEBOOK STATE --paused --allowed-only
  remove ID REVISION --keep-data|--delete-data";
pub(super) fn run(
    address: &str,
    token: &str,
    owner: bool,
    turn: Option<&str>,
    args: &[String],
) -> ToolOutcome {
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    match command(address, token, owner, turn, &args) {
        Ok(stdout) => ToolOutcome {
            exit: 0,
            stdout: format!("{stdout}\n"),
            stderr: String::new(),
        },
        Err(why) => ToolOutcome {
            exit: 1,
            stdout: String::new(),
            stderr: format!("{why}\n"),
        },
    }
}
fn read(path: &str) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| e.to_string())
}
fn revision(s: &str) -> Result<u64, String> {
    s.parse()
        .map_err(|_| "Expected a revision number".to_owned())
}
fn segment(s: &str) -> Result<&str, String> {
    if !s.is_empty()
        && !s.starts_with('.')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
    {
        Ok(s)
    } else {
        Err("Invalid identifier".into())
    }
}
fn command(
    address: &str,
    token: &str,
    owner: bool,
    turn: Option<&str>,
    args: &[&str],
) -> Result<String, String> {
    if matches!(args, [] | ["--help" | "help" | "-h"]) {
        return Ok(HELP.into());
    }
    if let ["pack", folder, out] = args {
        if !out.ends_with(".podplugin") {
            return Err("Expected a .podplugin file".into());
        }
        let (bytes, digest) = package::pack(package::folder(Path::new(folder))?)?;
        let mut file = std::fs::File::create_new(out).map_err(|e| e.to_string())?;
        file.write_all(&bytes)
            .and_then(|()| file.sync_all())
            .map_err(|e| e.to_string())?;
        return Ok(json!({"digest":digest,"path":out}).to_string());
    }
    let call = |method: &str, path: String, body: Option<Value>| {
        let (status, value) =
            turn_request(method, address, &path, token, owner, turn, body.as_ref())?;
        if status != 200 {
            return Err(format!("HTTP {status} {value}"));
        }
        serde_json::to_string_pretty(&value).map_err(|e| e.to_string())
    };
    let post = |path: String, body: Value| call("POST", path, Some(body));
    match args {
        ["preview-own", name] => post("/plugins/preview".into(), json!({"own_folder":name})),
        ["list"] => call("GET", "/functions".into(), None),
        ["show", id] => call("GET", format!("/functions/{}", segment(id)?), None),
        ["source", digest] => call("GET", format!("/plugins/source/{}", segment(digest)?), None),
        ["preview" | "diff", name] => {
            let path = Path::new(name);
            let body = if path.is_dir() {
                json!({"files":package::folder(path)?})
            } else if name.ends_with(".podplugin") && !path.is_symlink() && path.is_file() {
                json!({"archive":STANDARD.encode(std::fs::read(path).map_err(|e|e.to_string())?)})
            } else {
                return Err("Expected a folder or .podplugin".into());
            };
            post("/plugins/preview".into(), body)
        }
        ["install", digest, rev, opts @ ..]
            if opts
                .iter()
                .all(|o| matches!(*o, "--reuse-data" | "--own-dashboard")) =>
        {
            post(
                "/plugins/install".into(),
                json!({"digest":digest,"revision":revision(rev)?,"reuse_data":opts.contains(&"--reuse-data"),"own_dashboard":opts.contains(&"--own-dashboard")}),
            )
        }
        [act @ ("update" | "rollback"), id, digest, rev]
        | [
            act @ ("update" | "rollback"),
            id,
            digest,
            rev,
            "--own-dashboard",
        ] => post(
            format!("/plugins/{}/{act}", segment(id)?),
            json!({"digest":digest,"revision":revision(rev)?,"own_dashboard":args.len()==5}),
        ),
        [act @ ("enable" | "disable" | "rebuild"), id, rev] => post(
            format!("/plugins/{}/{act}", segment(id)?),
            json!({"revision":revision(rev)?}),
        ),
        ["settings", id, rev, data] => {
            let mut body: Value = serde_json::from_str(data).map_err(|e| e.to_string())?;
            if !body.is_object() {
                return Err(HELP.into());
            }
            body["revision"] = json!(revision(rev)?);
            call(
                "PATCH",
                format!("/plugins/{}/settings", segment(id)?),
                Some(body),
            )
        }
        ["restore", id, key, rev] | ["instructions", id, key, rev, _] => {
            let prompt = args.get(4).map(|file| read(file)).transpose()?;
            call(
                "PATCH",
                format!("/plugins/{}/janitors/{}", segment(id)?, segment(key)?),
                Some(json!({"revision":revision(rev)?,"prompt":prompt})),
            )
        }
        ["export", id] => call("GET", format!("/plugins/{}/export", segment(id)?), None),
        ["release-notes", id, rev, index, file] => post(
            format!("/plugins/{}/release-notes", segment(id)?),
            json!({"revision":revision(rev)?,"index":revision(index)?,"approved":read(file)?}),
        ),
        ["scheduled", id] => call("GET", format!("/plugins/{}/scheduled", segment(id)?), None),
        ["cancel", id, key, rev] => call(
            "DELETE",
            format!(
                "/plugins/{}/scheduled/{}?revision={}",
                segment(id)?,
                segment(key)?,
                revision(rev)?
            ),
            None,
        ),
        ["remove", id, rev, mode @ ("--keep-data" | "--delete-data")] => call(
            "DELETE",
            format!(
                "/plugins/{}?revision={}&keep_data={}",
                segment(id)?,
                revision(rev)?,
                *mode == "--keep-data"
            ),
            None,
        ),
        [
            "import",
            id,
            rev,
            notebook,
            state,
            "--paused",
            "--allowed-only",
        ] => {
            let state: Value = serde_json::from_str(&read(state)?).map_err(|e| e.to_string())?;
            post(
                format!("/plugins/{}/import", segment(id)?),
                json!({"revision":revision(rev)?,"notebook":read(notebook)?,"state":state,"paused":true,"allowed_only":true}),
            )
        }
        _ => Err(HELP.into()),
    }
}
