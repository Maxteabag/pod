//! Dictation vocabulary, using the same books and previews as the app.
use super::{Ask, Operation, json, parse, queried};
use serde_json::Value;
pub(in crate::admin_tool::capabilities) const VOCAB: [&str; 21] = [
    "vocab packs",
    "vocab terms",
    "vocab profiles",
    "vocab profile",
    "vocab assignments",
    "vocab preview",
    "vocab runs",
    "vocab run",
    "vocab new-pack",
    "vocab edit-pack",
    "vocab drop-pack",
    "vocab add",
    "vocab edit",
    "vocab remove",
    "vocab new-profile",
    "vocab drop-profile",
    "vocab workspace",
    "vocab attach",
    "vocab detach",
    "vocab assign",
    "vocab unassign",
];

pub(super) fn operation(command: &str, rest: &[String]) -> Result<Operation, String> {
    let fields: &[&str] = match command {
        "vocab packs" | "vocab profiles" | "vocab assignments" => &[],
        "vocab terms" | "vocab edit-pack" | "vocab drop-pack" => &["pack"],
        "vocab edit" | "vocab remove" => &["term"],
        "vocab profile" | "vocab drop-profile" => &["profile"],
        "vocab preview" => &["session", "model"],
        "vocab runs" => &["[session]"],
        "vocab run" => &["trace"],
        "vocab new-pack" | "vocab new-profile" => &["name"],
        "vocab add" => &["pack", "text"],
        "vocab workspace" => &["profile", "{on,off}"],
        "vocab attach" | "vocab detach" => &["profile", "pack"],
        "vocab assign" => &["session", "profile"],
        "vocab unassign" => &["session"],
        _ => return Err("Unknown vocabulary command".into()),
    };
    let valued: &[&str] = match command {
        "vocab runs" => &["--limit"],
        "vocab attach" => &["--position"],
        "vocab new-pack" | "vocab edit-pack" | "vocab new-profile" | "vocab add" | "vocab edit" => {
            &["--json"]
        }
        _ => &[],
    };
    let p = parse(rest, valued, &[], fields)?;
    let args = &p.positional;
    let session = match command {
        "vocab runs" | "vocab preview" | "vocab assign" | "vocab unassign" => args.first().cloned(),
        _ => None,
    };
    let mut data = match p.option("--json") {
        Some(raw) => serde_json::from_str::<Value>(raw)
            .ok()
            .filter(Value::is_object)
            .ok_or("--json needs an object")?,
        None if matches!(command, "vocab edit" | "vocab edit-pack") => {
            return Err("--json is required".into());
        }
        None => json!({}),
    };
    let ask = match command {
        "vocab packs" => Ask::get("/vocab/packs"),
        "vocab terms" => Ask::get(queried("/vocab/terms", &[("pack_id", Some(&args[0]))])),
        "vocab profiles" => Ask::get("/vocab/profiles"),
        "vocab profile" => Ask::get(queried("/vocab/profile", &[("profile_id", Some(&args[0]))])),
        "vocab assignments" => Ask::get("/vocab/assignments"),
        "vocab preview" => Ask::get(queried(
            "/vocab/preview",
            &[("session", session.as_deref()), ("model", Some(&args[1]))],
        )),
        "vocab runs" => Ask::get(queried(
            "/vocab/runs",
            &[
                ("session", session.as_deref()),
                ("limit", p.option("--limit")),
            ],
        )),
        "vocab run" => Ask::get(queried("/vocab/run", &[("trace_id", Some(&args[0]))])),
        "vocab new-pack" => {
            data["name"] = json!(args[0]);
            Ask::post("/vocab/packs", data)
        }
        "vocab edit-pack" => {
            data["pack_id"] = json!(args[0]);
            Ask::post("/vocab/packs/update", data)
        }
        "vocab drop-pack" => Ask::post("/vocab/packs/delete", json!({"pack_id":args[0]})),
        "vocab add" => {
            data["pack_id"] = json!(args[0]);
            data["text"] = json!(args[1]);
            Ask::post("/vocab/terms", data)
        }
        "vocab edit" => {
            data["term_id"] = json!(args[0]);
            Ask::post("/vocab/terms/update", data)
        }
        "vocab remove" => Ask::post("/vocab/terms/delete", json!({"term_id":args[0]})),
        "vocab new-profile" => {
            data["name"] = json!(args[0]);
            Ask::post("/vocab/profiles", data)
        }
        "vocab drop-profile" => Ask::post("/vocab/profiles/delete", json!({"profile_id":args[0]})),
        "vocab workspace" => Ask::post(
            "/vocab/profiles/workspace",
            json!({"profile_id":args[0],"enabled":super::super::on_or_off("{on,off}",&args[1])?}),
        ),
        "vocab attach" => Ask::post(
            "/vocab/profiles/packs",
            json!({"profile_id":args[0],"pack_id":args[1],"position":p.whole("--position")?.unwrap_or_default()}),
        ),
        "vocab detach" => Ask::post(
            "/vocab/profiles/packs/remove",
            json!({"profile_id":args[0],"pack_id":args[1]}),
        ),
        "vocab assign" => Ask::post("/vocab/assign", json!({"profile_id":args[1]})),
        "vocab unassign" => Ask::post("/vocab/unassign", json!({})),
        _ => return Err("Unknown vocabulary command".into()),
    };
    Ok(Operation { ask, session })
}
