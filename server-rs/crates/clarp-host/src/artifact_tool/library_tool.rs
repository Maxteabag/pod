//! `library ...`: the artifact libraries, through the routes the apps use
//! ([`crate::library::libraries`]), asked in the caller's own name.

use axum::http::Method;

use super::*;
use crate::edge::{own_ask, path_segment};

const USAGE: &str = "library {list [ARTIFACT_ID] | create NAME [--parent ID] [--id ID] [--description D] [--icon I] [--color C] | \
rename ID NAME | edit ID [--description D] [--icon I] [--color C] | \
move ID (--parent ID | --top) | delete ID | add LIBRARY_ID ARTIFACT_ID (move primary) | \
include LIBRARY_ID ARTIFACT_ID (keep primary) | remove LIBRARY_ID ARTIFACT_ID --if-revision REVISION (remove extra) | \
set ARTIFACT_ID [LIBRARY_ID ...] [--if-revision REVISION] (replace all placements)}";

type Ask = (Method, String, Option<Value>);

fn looks(parsed: &Parsed, body: &mut Value) {
    for (option, key) in [
        ("--description", "description"),
        ("--icon", "icon"),
        ("--color", "color"),
    ] {
        if let Some(said) = parsed.option(option) {
            body[key] = json!(said);
        }
    }
}

/// What a command line asks of the Host.
fn asked(args: &[String]) -> Result<Ask, String> {
    let Some((verb, rest)) = args.split_first() else {
        return Err(format!("usage: agent_artifacts.py {USAGE}"));
    };
    let at = |id: &str| format!("/artifact-libraries/{}", path_segment(id));
    Ok(match verb.as_str() {
        "list" if rest.is_empty() => (Method::GET, "/artifact-libraries".to_owned(), None),
        "list" => {
            let parsed = parse(rest, &[], &[], &["artifact_id"])?;
            let id = path_segment(&parsed.positional[0]);
            (Method::GET, format!("/artifacts/{id}?memberships=1"), None)
        }
        "set" => {
            let (revisions, args) = extract_repeated(rest, "--if-revision")?;
            let Some((artifact, ids)) = args.split_first() else {
                return Err("library set needs an artifact ID".into());
            };
            if args
                .iter()
                .any(|id| id.trim().is_empty() || id.starts_with("--"))
            {
                return Err("expected an artifact ID and zero or more library IDs".into());
            }
            let mut body = json!({"action":"set","library_ids":ids});
            match revisions.as_slice() {
                [] => {}
                [revision] if !revision.trim().is_empty() => body["if_revision"] = json!(revision),
                _ => return Err("give one nonempty --if-revision value".into()),
            }
            (
                Method::POST,
                format!("/artifacts/{}/libraries", path_segment(artifact)),
                Some(body),
            )
        }
        "include" | "remove" => {
            let remove = verb == "remove";
            let valued: &[&str] = if remove { &["--if-revision"] } else { &[] };
            let parsed = parse(rest, valued, &[], &["library_id", "artifact_id"])?;
            let library = &parsed.positional[0];
            if library.trim().is_empty() {
                return Err("an extra placement needs a library ID".to_owned());
            }
            let id = path_segment(&parsed.positional[1]);
            let mut body =
                json!({"library_id":library,"action": if remove {"remove"} else {"add"}});
            if remove {
                let revision = parsed
                    .option("--if-revision")
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| {
                        "use --if-revision with the revision from library list ARTIFACT_ID"
                            .to_owned()
                    })?;
                body["if_revision"] = json!(revision);
            }
            (
                Method::POST,
                format!("/artifacts/{id}/libraries"),
                Some(body),
            )
        }
        "create" => {
            let valued = ["--parent", "--id", "--description", "--icon", "--color"];
            let parsed = parse(rest, &valued, &[], &["name"])?;
            let mut body = json!({ "name": parsed.positional[0] });
            looks(&parsed, &mut body);
            if let Some(parent) = parsed.option("--parent") {
                body["parent_library_id"] = json!(parent);
            }
            if let Some(id) = parsed.option("--id") {
                body["library_id"] = json!(id);
            }
            (Method::POST, "/artifact-libraries".to_owned(), Some(body))
        }
        "rename" => {
            let parsed = parse(rest, &[], &[], &["library_id", "name"])?;
            let body = json!({ "name": parsed.positional[1] });
            (Method::PATCH, at(&parsed.positional[0]), Some(body))
        }
        "edit" => {
            let valued = ["--description", "--icon", "--color"];
            let parsed = parse(rest, &valued, &[], &["library_id"])?;
            let mut body = json!({});
            looks(&parsed, &mut body);
            if body.as_object().is_some_and(Map::is_empty) {
                return Err("one of --description, --icon, --color is required".to_owned());
            }
            (Method::PATCH, at(&parsed.positional[0]), Some(body))
        }
        "move" => {
            let parsed = parse(rest, &["--parent"], &["--top"], &["library_id"])?;
            let parent = match (parsed.option("--parent"), parsed.flags.contains("--top")) {
                (Some(parent), false) if !parent.trim().is_empty() => json!(parent),
                (None, true) => Value::Null,
                _ => return Err("exactly one of --parent ID, --top is required".to_owned()),
            };
            let body = json!({ "parent_library_id": parent });
            (Method::PATCH, at(&parsed.positional[0]), Some(body))
        }
        "delete" => {
            let parsed = parse(rest, &[], &[], &["library_id"])?;
            (Method::DELETE, at(&parsed.positional[0]), None)
        }
        "add" => {
            let parsed = parse(rest, &[], &[], &["library_id", "artifact_id"])?;
            let path = format!("/artifacts/{}/library", path_segment(&parsed.positional[1]));
            let body = json!({ "library_id": parsed.positional[0] });
            (Method::POST, path, Some(body))
        }
        other => {
            return Err(format!(
                "no such library command: '{other}'\nusage: agent_artifacts.py {USAGE}"
            ));
        }
    })
}

pub(super) async fn run(
    app: &App,
    call: &ToolCall,
    args: &[String],
    owner: bool,
) -> Result<Value, String> {
    let (method, path, mut body) = asked(args)?;
    // An explicit revision protects a choice made against a prior list. With a bare
    // set command take one fresh snapshot and never retry a conflicting write.
    if let Some(edit) = &mut body
        && edit["action"] == "set"
        && edit.get("if_revision").is_none()
    {
        let source = format!("{}?memberships=1", path.trim_end_matches("/libraries"));
        let (status, answer) = own_ask(app, call, owner, Method::GET, &source, None).await;
        if status != 200 || !answer["artifact"]["library_revision"].is_string() {
            return Err(format!(
                "Cannot read the artifact's libraries (HTTP {status})."
            ));
        }
        edit["if_revision"] = answer["artifact"]["library_revision"].clone();
    }
    let (status, answer) = own_ask(app, call, owner, method, &path, body).await;
    if (200..300).contains(&status) {
        if path.ends_with("?memberships=1") {
            let row = &answer["artifact"];
            if !row["library_ids"].is_array() || !row["library_revision"].is_string() {
                return Err(
                    "The Host does not support multiple libraries for this artifact.".into(),
                );
            }
            return Ok(json!({
                "artifact_id":row["artifact_id"], "library_id":row["library_id"],
                "library_name":row["library_name"], "library_ids":row["library_ids"],
                "library_revision":row["library_revision"]
            }));
        }
        return Ok(answer);
    }
    let why = ["message", "error"]
        .iter()
        .find_map(|key| answer[*key].as_str().map(str::to_owned))
        .unwrap_or_else(|| answer.to_string());
    Err(format!("HTTP Error {status}: {why}"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "cli_memberships.rs"]
mod cli_memberships;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn read(line: &[&str]) -> Result<Ask, String> {
        asked(&line.iter().map(ToString::to_string).collect::<Vec<_>>())
    }

    #[test]
    fn a_library_is_made_in_another_and_moved_out_again() {
        let made = read(&["create", "Trips", "--parent", "lib-1"]).unwrap();
        let body = json!({ "name": "Trips", "parent_library_id": "lib-1" });
        assert_eq!(
            made,
            (Method::POST, "/artifact-libraries".into(), Some(body))
        );
        let (method, path, body) = read(&["move", "lib-2", "--top"]).unwrap();
        assert_eq!(
            (method, path.as_str()),
            (Method::PATCH, "/artifact-libraries/lib-2")
        );
        assert_eq!(body.unwrap(), json!({ "parent_library_id": null }));
        assert!(read(&["move", "lib-2"]).is_err());
        assert!(read(&["move", "lib-2", "--top", "--parent", "lib-1"]).is_err());
    }

    #[test]
    fn an_artifact_is_put_in_a_library_by_both_their_ids() {
        let (method, path, body) = read(&["add", "lib-1", "art/1"]).unwrap();
        assert_eq!(
            (method, path.as_str()),
            (Method::POST, "/artifacts/art%2F1/library")
        );
        assert_eq!(body.unwrap(), json!({ "library_id": "lib-1" }));
    }
}
