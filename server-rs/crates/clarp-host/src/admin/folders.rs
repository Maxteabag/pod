//! Local commands. A path here always belongs to the caller's own machine.
use super::{ToolOutcome, turn_request};
use crate::agent_folders::{Reviewed, decode, initial, materialize};
use crate::features::plugins::package;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::io::Write;
use std::path::Path;

const HELP: &str = "pod-admin agent-folder
  make SESSION | show SESSION | removal SESSION
  init FOLDER NAME
  check PATH | pack FOLDER OUT.podagent
  export SESSION DIGEST OUT.podagent
  preview PATH
  add PATH DIGEST REQUEST_ID BACKEND [NAME]";

pub(super) fn run(
    address: &str,
    token: &str,
    owner: bool,
    turn: Option<&str>,
    args: &[String],
) -> ToolOutcome {
    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
    if matches!(args.as_slice(), [] | ["help" | "--help" | "-h"]) {
        return ToolOutcome {
            exit: 0,
            stdout: format!("{HELP}\n"),
            stderr: String::new(),
        };
    }
    let call = |method: &str, path: &str, body: Option<Value>| {
        let (status, result) = turn_request(
            method,
            address,
            &format!("/agent-folders/{path}"),
            token,
            owner,
            turn,
            body.as_ref(),
        )?;
        if status != 200 {
            return Err(format!("HTTP {status} {result}"));
        }
        Ok(result)
    };
    match command(&args, call) {
        Ok(answer) => ToolOutcome {
            exit: 0,
            stdout: format!("{answer}\n"),
            stderr: String::new(),
        },
        Err(why) => ToolOutcome {
            exit: 1,
            stdout: String::new(),
            stderr: format!("{why}\n"),
        },
    }
}
type Result<T> = std::result::Result<T, String>;
fn archive(input: &str) -> Result<Value> {
    let path = Path::new(input);
    if path.is_symlink() {
        return Err("Expected an ordinary folder or file".into());
    }
    if path.is_dir() {
        return Ok(json!({"files":crate::agent_folders::folder(path)?}));
    }
    if input.ends_with(".podagent") && path.is_file() {
        return Ok(
            json!({"archive":STANDARD.encode(std::fs::read(path).map_err(|e|e.to_string())?)}),
        );
    }
    Err(HELP.into())
}
fn save(path: &str, digest: &str, data: &[u8]) -> Result<Value> {
    if !path.ends_with(".podagent") {
        return Err(HELP.into());
    }
    let mut file = std::fs::File::create_new(path).map_err(|e| e.to_string())?;
    file.write_all(data)
        .and_then(|()| file.sync_all())
        .map_err(|e| e.to_string())?;
    Ok(json!({"path":path,"digest":digest}))
}
fn command(
    args: &[&str],
    call: impl Fn(&str, &str, Option<Value>) -> Result<Value>,
) -> Result<Value> {
    let reason = |e: crate::edge::ApiError| e.message().to_string();
    let session = |key: &str| clarp_janitors::percent_encode(key);
    match args {
        ["init", folder, name] => {
            let files = initial(name, "", "").map_err(reason)?;
            let source = Reviewed::parse(files).map_err(reason)?;
            materialize(Path::new(folder), &source.files).map_err(reason)?;
            Ok(json!({"path":folder,"digest":source.digest}))
        }
        ["check", path] => {
            let files = if Path::new(path).is_dir() {
                crate::agent_folders::folder(Path::new(path))?
            } else {
                crate::agent_folders::unzip(archive(path)?["archive"].as_str().ok_or(HELP)?)
                    .map_err(reason)?
            };
            Ok(Reviewed::parse(files).map_err(reason)?.view())
        }
        ["pack", folder, out] => {
            let source = Reviewed::parse(crate::agent_folders::folder(Path::new(folder))?)
                .map_err(reason)?;
            save(out, &source.digest, &package::archive(source.files)?)
        }
        ["make", key] => call("POST", &format!("{}/make", session(key)), Some(json!({}))),
        ["removal", key] => call(
            "POST",
            &format!("{}/removal", session(key)),
            Some(json!({})),
        ),
        ["show", key] => call("GET", &session(key), None),
        ["export", key, digest, out] => {
            let answer = call(
                "POST",
                &format!("{}/export", session(key)),
                Some(json!({"digest":digest})),
            )?;
            let bytes = decode(answer["archive"].as_str().ok_or(HELP)?).map_err(reason)?;
            save(out, digest, &bytes)
        }
        ["preview", path] => call("POST", "preview", Some(archive(path)?)),
        ["add", path, digest, request_id, backend]
        | ["add", path, digest, request_id, backend, _] => {
            let mut body = archive(path)?;
            body["digest"] = json!(digest);
            body["request_id"] = json!(request_id);
            body["backend"] = json!(backend);
            body["name"] = json!(args.get(5));
            call("POST", "add", Some(body))
        }
        _ => Err(HELP.into()),
    }
}
