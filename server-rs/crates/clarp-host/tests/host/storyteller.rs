//! Process-level exercise of registry dispatch, classifier transport and library writes.
use super::*;

const MOMENT: &str = "I found the ghost frame! Our renderer was drawing yesterday's shadow before the new light reached it.";

fn storyteller_claude(place: &Place, url: &str, png: Option<&[u8]>) -> PathBuf {
    let claude = place.root.join("claude-storyteller");
    let png_code = match png {
        Some(bytes) => format!(
            r#"
if session != "clarp-storyteller-janitor":
    open("shadow.png", "wb").write(bytes({bytes:?}))
    send("system", subtype="init")
    send("assistant", message=dict(id="msg_1", role="assistant", content=[dict(type="text", text="Look at shadow.png")]))
    send("result", subtype="success", is_error=False, result="Look at shadow.png")
    raise SystemExit(0)
"#
        ),
        None => String::new(),
    };
    program(
        &claude,
        &format!(
            r#"#!/usr/bin/env python3
import json, os, sys, urllib.request
if "--version" in sys.argv:
    print("2.1.320 (Claude Code)")
    raise SystemExit(0)
incoming = json.loads(sys.stdin.readline())
text = "\n".join(b["text"] for b in incoming["message"]["content"] if b.get("type") == "text")
session = os.environ.get("CLARP_SESSION", "default")
def send(kind, **fields):
    print(json.dumps({{"type": kind, "session_id": "st-" + session, **fields}}), flush=True)
{png_code}
req = urllib.request.Request(
    {url:?},
    data=json.dumps({{"session": session, "prompt": text}}).encode(),
    headers={{"Content-Type": "application/json", "X-Pod-Module-Id": "stories", "X-Pod-Janitor-Id": "storyteller"}},
    method="POST",
)
with urllib.request.urlopen(req, timeout=30) as resp:
    verdict = resp.read().decode()
send("system", subtype="init")
send("assistant", message={{"id": "msg_1", "role": "assistant", "content": [{{"type": "text", "text": verdict}}]}})
send("result", subtype="success", is_error=False, result=verdict, usage={{"input_tokens": 20, "output_tokens": 17}})
"#
        ),
    );
    claude
}

fn classifier(listener: &TcpListener) -> (TcpStream, String) {
    let mut connection = None;
    wait_for("Storyteller inference", || {
        connection = listener.accept().ok();
        connection.is_some()
    });
    let (mut socket, _) = connection.unwrap();
    socket.set_nonblocking(false).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let raw = whole_request(&mut socket);
    let (headers, body) = raw.split_once("\r\n\r\n").unwrap();
    assert!(headers.to_lowercase().contains("x-pod-module-id: stories"));
    assert!(
        headers
            .to_lowercase()
            .contains("x-pod-janitor-id: storyteller")
    );
    let body: Value = serde_json::from_str(body).unwrap();
    (socket, body["prompt"].as_str().unwrap_or("").to_string())
}

fn respond(mut socket: TcpStream, verdict: Value) {
    let body = verdict.to_string();
    write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
}

fn post(path: Option<&str>) -> Value {
    json!({"action":"post","title":"Yesterday cast a shadow",
        "caption":"I caught the light sneaking in one frame late.","media_path":path})
}

fn stories(host: &Host, session: &str) -> Vec<Value> {
    host.get(&format!("/artifacts?session={session}&type=story"))["artifacts"]
        .as_array()
        .unwrap()
        .clone()
}

fn patch(host: &Host, enabled: bool) {
    let (status, body) = host.ask(
        "PATCH",
        "/modules/stories/janitors/storyteller",
        Some(&json!({"debounce_seconds":0,"model":"story-model","enabled":enabled})),
    );
    assert_eq!(status, 200, "{body}");
}

fn logged(host: &Host, outcome: &str, reason: Option<&str>, tokens: u64) {
    wait_for(outcome, || {
        let row = &host.get("/modules/stories")["janitors"][0]["run_log"][0];
        row["outcome"] == outcome && row["reason"] == json!(reason) && row["tokens_used"] == tokens
    });
}

#[test]
fn storyteller_ignores_posts_once_and_fences_competing_writes() {
    let place = Place::new("storyteller-text");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let claude = storyteller_claude(&place, &url, None);
    let host = place.start_in(
        "modules-owner-token",
        &[],
        &[
            ("CLARP_MODULES_DISABLE", "intentions"),
            ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ],
    );
    let catalogue = host.get("/modules");
    let module = catalogue["modules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == "stories")
        .unwrap();
    assert_eq!(module["instructions"]["files"], json!([]));
    assert_eq!(module["janitors"][0]["id"], "storyteller");
    assert_eq!(module["janitors"][0]["current_config"]["enabled"], true);
    assert_eq!(
        module["janitors"][0]["current_config"]["debounce_seconds"],
        12
    );
    patch(&host, true);
    let events = host.listen_at("/events?token=modules-owner-token");
    let session = host.new_agent("Luna");
    host.send(&session, MOMENT, "ignore");
    let (socket, prompt) = classifier(&listener);
    assert!(prompt.contains("Luna"), "{prompt}");
    assert!(prompt.contains(MOMENT), "{prompt}");
    respond(socket, json!({"action":"ignore"}));
    logged(&host, "ignored", None, 37);
    assert!(stories(&host, &session).is_empty());
    host.send(&session, MOMENT, "invent");
    respond(classifier(&listener).0, post(Some("/etc/passwd")));
    logged(&host, "error", Some("unapproved_media"), 37);
    assert!(stories(&host, &session).is_empty());
    host.send(&session, MOMENT, "post");
    respond(classifier(&listener).0, post(None));
    logged(&host, "created", None, 37);
    let made = stories(&host, &session);
    assert_eq!(made.len(), 1);
    let story = &made[0];
    assert_eq!(story["type"], "story");
    wait_for("Story refresh event", || {
        events.lock().unwrap().iter().any(|e| {
            e["type"] == "artifact-updated"
                && e["artifact_type"] == "story"
                && e["artifact_id"] == story["artifact_id"]
                && e["session"] == session
        })
    });
    assert_eq!(story["session"], session);
    assert_eq!(story["summary"], post(None)["caption"]);
    assert_eq!(story["payload"]["metadata"]["media_kind"], "text");
    let reply = host.turns(&session).pop().unwrap();
    assert_eq!(
        story["reference_id"],
        format!(
            "storyteller:{}:{}",
            story["agent_id"].as_str().unwrap(),
            reply["id"].as_str().unwrap()
        )
    );
    host.send(&session, MOMENT, "post");
    host.send(&session, MOMENT, "second");
    logged(&host, "skipped", Some("cooldown"), 0);
    assert_eq!(stories(&host, &session).len(), 1);

    let rival = host.new_agent("Rival");
    host.send(&rival, MOMENT, "race");
    let held = classifier(&listener).0;
    let (exit, _, err) = story_env(
        &host,
        &place.root,
        &[("CLARP_SESSION", &rival)],
        &["publish", "--title", "A manual Story"],
    );
    assert_eq!(exit, 0, "{err}");
    respond(held, post(None));
    logged(&host, "skipped", Some("cooldown"), 37);
    assert_eq!(stories(&host, &rival).len(), 1);
    let (exit, _, err) = story_env(
        &host,
        &place.root,
        &[("CLARP_SESSION", &rival)],
        &["publish", "--title", "Another manual Story"],
    );
    assert_eq!(exit, 0, "{err}");
    host.send(&rival, MOMENT, "fourth");
    logged(&host, "skipped", Some("daily_cap"), 0);
    assert!(listener.accept().is_err());
}

#[test]
fn storyteller_stores_only_the_offered_image_snapshot() {
    let place = Place::new("storyteller-visual");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let png = minimal_png();
    let claude = storyteller_claude(&place, &url, Some(&png));
    let host = place.start_in(
        "modules-owner-token",
        &[],
        &[
            ("CLARP_MODULES_DISABLE", "intentions"),
            ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ],
    );
    patch(&host, true);
    let created = host.post(
        "/agents",
        json!({"name":"Lens","backend":"claude","cwd":place.root}),
    );
    let session = created["session"].as_str().unwrap();
    host.send(session, "Show me the shadow", "image");
    let (socket, prompt) = classifier(&listener);
    assert!(prompt.contains("shadow.png"), "{prompt}");
    std::fs::write(place.root.join("shadow.png"), b"replaced").unwrap();
    respond(socket, post(Some("shadow.png")));
    logged(&host, "created", None, 37);
    let story = stories(&host, session).pop().unwrap();
    assert_eq!(story["payload"]["metadata"]["media_kind"], "image");
    assert_eq!(
        fetch_bytes(&host, story["payload"]["url"].as_str().unwrap()),
        (200, minimal_png())
    );
}

#[test]
fn storyteller_honors_disable_before_and_during_inference() {
    let place = Place::new("storyteller-off");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let claude = storyteller_claude(&place, &url, None);
    let host = place.start_in(
        "modules-owner-token",
        &[],
        &[
            ("CLARP_MODULES_DISABLE", "intentions"),
            ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ],
    );
    patch(&host, true);
    let session = host.new_agent("Quiet");
    host.send(&session, MOMENT, "pending");
    let held = classifier(&listener).0;
    patch(&host, false);
    respond(held, post(None));
    logged(&host, "skipped", Some("settings_changed"), 37);
    host.send(&session, MOMENT, "off");
    wait_for("disabled turn", || {
        host.turns(&session).len() >= 4 && host.state(&session) == "done"
    });
    assert!(stories(&host, &session).is_empty());
    host.kill();
    let host = place.start_in(
        "modules-owner-token",
        &[],
        &[
            ("CLARP_MODULES_DISABLE", "stories,intentions"),
            ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ],
    );
    patch(&host, true);
    assert_eq!(host.get("/modules/stories")["enabled"], false);
    host.send(&session, MOMENT, "absent");
    wait_for("module off", || {
        host.turns(&session).len() >= 6 && host.state(&session) == "done"
    });
    assert!(listener.accept().is_err());
    assert_eq!(
        host.get("/modules/stories")["janitors"][0]["run_log"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}
