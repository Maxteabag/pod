//! The same queue as the apps. The Host resolves the opaque ID and checks
//! ownership at admission, including duplicate IDs across readable chats.
use super::{Ask, Method, json, parse, path_segment, queried};

pub(super) const COMMANDS: [&str; 7] = [
    "queue list",
    "queue edit",
    "queue withdraw",
    "queue send",
    "queue steer",
    "queue take-over",
    "queue resume",
];

pub(super) fn asked(command: &str, rest: &[String]) -> Result<Ask, String> {
    let session = matches!(command, "queue list" | "queue resume");
    let options: &[&str] = if command == "queue edit" {
        &["--text"]
    } else {
        &[]
    };
    let parsed = parse(
        rest,
        options,
        &[],
        if session { &["session"] } else { &["id"] },
    )?;
    let name = &parsed.positional[0];
    if name.trim().is_empty() || matches!(name.as_str(), "." | "..") {
        return Err("Expected a session or message ID".into());
    }
    let path = format!("/turn-queue/{}", path_segment(name));
    Ok(match command {
        "queue list" => Ask::get(queried("/turn-queue", &[("session", Some(name))])),
        "queue resume" => Ask::post("/turn-queue/resume", json!({"session":name})),
        "queue edit" => Ask::with(
            Method::PUT,
            path,
            json!({"text":parsed.option("--text").ok_or("--text is required")?}),
        ),
        "queue withdraw" => Ask::delete(path),
        "queue send" => Ask::post(format!("{path}/send"), json!({})),
        "queue steer" => Ask::post(format!("{path}/steer"), json!({})),
        "queue take-over" => Ask::post(format!("{path}/take-over"), json!({})),
        _ => return Err("Unknown queue action".into()),
    })
}
