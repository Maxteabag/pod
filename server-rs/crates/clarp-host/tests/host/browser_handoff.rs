//! A live browser handed to its owner, against a Host that runs: who may look, what is carried,
//! and that the end of it is the end of every look and is told to the agent.

use super::*;

use std::net::TcpListener;
use std::sync::atomic::AtomicBool;

const OWNER: &str = "browser-handoff-test-owner";
const BANNER: &[u8] = b"RFB 003.008\n";

/// A VNC server as far as the Host knows one: it greets who connects, and says back in upper case
/// what it is told, so that both directions are seen to be carried.
pub(super) struct Screen {
    pub(super) port: u16,
    /// How many are connected now.
    watched: Arc<AtomicU64>,
    stopped: Arc<AtomicBool>,
}

impl Screen {
    pub(super) fn new() -> Self {
        Self::at(0)
    }

    fn at(port: u16) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (watched, stopped) = (
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicBool::new(false)),
        );
        let (count, stop) = (watched.clone(), stopped.clone());
        std::thread::spawn(move || {
            for viewer in listener.incoming() {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                let (mut viewer, count) = (viewer.unwrap(), count.clone());
                std::thread::spawn(move || {
                    count.fetch_add(1, Ordering::SeqCst);
                    let _ = viewer.write_all(BANNER);
                    let mut piece = [0u8; 4096];
                    while let Ok(read) = viewer.read(&mut piece) {
                        if read == 0
                            || viewer
                                .write_all(&piece[..read].to_ascii_uppercase())
                                .is_err()
                        {
                            break;
                        }
                    }
                    count.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        Self {
            port,
            watched,
            stopped,
        }
    }

    pub(super) fn watched_by(&self, count: u64) {
        wait_for(&format!("{count} to look at the browser"), || {
            self.watched.load(Ordering::SeqCst) == count
        });
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
    }
}

pub(super) fn wanted(session: &str, port: u16) -> Value {
    json!({ "session": session, "title": "Pass the human check", "reason": "Tick the box", "vnc_port": port })
}

/// Has the agent hand its browser over, with the token agents have.
fn handed(host: &Host, session: &str, port: u16) -> Value {
    let agent = clarp_host::tool_token(OWNER);
    let body = wanted(session, port);
    let (status, made) = host.ask_as(&agent, "POST", "/browser-handoffs", Some(&body));
    assert_eq!(status, 201, "{made}");
    made
}

pub(super) fn id_of(made: &Value) -> &str {
    made["handoff_id"].as_str().unwrap()
}

fn hears(socket: &mut Door, wanted: &[u8]) {
    let mut heard = Vec::new();
    while heard.len() < wanted.len() {
        match socket.read() {
            Ok(tungstenite::Message::Binary(bytes)) => heard.extend_from_slice(&bytes),
            other => panic!("waiting for {wanted:?}: {other:?} after {heard:?}"),
        }
    }
    assert_eq!(heard, wanted);
}

/// A look at the browser: the greeting comes through, and what is typed goes and comes back.
pub(super) fn works(socket: &mut Door) {
    hears(socket, BANNER);
    let typed = tungstenite::Message::Binary(b"a click".to_vec().into());
    socket.send(typed).unwrap();
    hears(socket, b"A CLICK");
}

/// Reads a socket to its end: the code it was closed with.
pub(super) fn closed(mut socket: Door) -> Option<u16> {
    let mut code = None;
    loop {
        match socket.read() {
            Ok(tungstenite::Message::Close(frame)) => code = frame.map(|frame| frame.code.into()),
            Ok(_) => {}
            Err(_) => return code,
        }
    }
}

pub(super) fn card(host: &Host, made: &Value) -> Value {
    let session = made["session"].as_str().unwrap();
    let listed = host.get(&format!("/artifacts?session={session}"));
    let cards = listed["artifacts"].as_array().unwrap();
    let card = cards
        .iter()
        .find(|card| card["artifact_id"] == made["artifact_id"]);
    card.unwrap_or_else(|| panic!("{listed}")).clone()
}

/// How often the agent was told of this handoff.
pub(super) fn told(host: &Host, made: &Value) -> Vec<String> {
    let session = made["session"].as_str().unwrap();
    let said = host.conversation(session).into_iter();
    said.filter(|(role, text)| {
        role == "user" && text.contains(&format!("[Browser handoff {}", id_of(made)))
    })
    .map(|(_, text)| text)
    .collect()
}

fn tool_as_agent(host: &Host, argv: &[&str], started_ms: i64) -> Value {
    let agent = clarp_host::tool_token(OWNER);
    let call = json!({ "tool": "clarp-admin", "argv": argv, "started_ms": started_ms });
    let (status, answer) = host.ask_as(&agent, "POST", "/tools/run", Some(&call));
    assert_eq!(status, 200, "{answer}");
    answer
}

#[test]
fn an_agent_hands_its_browser_over_and_only_on_this_machine() {
    let place = Place::new("handoff-made");
    let host = place.start_with_token(OWNER);
    let info = host.get("/server-info");
    assert_eq!(info["contract"]["features"]["browser_handoff"], 335);
    let session = host.new_agent("Echo");
    let agent = clarp_host::tool_token(OWNER);
    let made = handed(&host, &session, 5999);
    let id = id_of(&made);
    assert!(id.starts_with("bh_") && id[3..].chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(made["ws_path"], json!(format!("/browser-handoffs/{id}/ws")));
    assert_eq!(made["status"], "active");
    let stands = |made: &Value| {
        made["expires_at_ms"].as_i64().unwrap() - made["created_at_ms"].as_i64().unwrap()
    };
    assert_eq!(stands(&made), 3_600_000);

    // The card in the chat carries what an app needs to draw it, and no address of the browser.
    let card = card(&host, &made);
    assert_eq!(
        (&card["type"], &card["status"]),
        (&json!("browser_handoff"), &json!("active"))
    );
    assert_eq!(
        card["payload"],
        json!({
            "handoff_id": id, "title": "Pass the human check", "reason": "Tick the box",
            "status": "active", "expires_at_ms": made["expires_at_ms"], "ws_path": made["ws_path"],
        })
    );
    // An app that lists flat rows gets no payload: what it needs is on the row.
    for how in ["flat-v1", "summary-v1"] {
        let listed = host.get(&format!(
            "/artifacts?session={session}&representation={how}"
        ));
        let row = &listed["artifacts"][0];
        assert_eq!(row["payload"], Value::Null, "{how}");
        for key in ["handoff_id", "reason", "expires_at_ms", "ws_path"] {
            assert_eq!(row[key], card["payload"][key], "{how} {key}");
        }
        assert_eq!(row["status"], "active", "{how}");
    }
    // An agent and the owner read how it stands.
    let path = format!("/browser-handoffs/{id}");
    for token in [agent.as_str(), OWNER] {
        let (status, read) = host.ask_as(token, "GET", &path, None);
        assert_eq!((status, &read), (200, &made));
        assert_eq!(read["resolved_at_ms"], Value::Null);
    }

    let asks = |change: &dyn Fn(&mut Value)| {
        let mut body = wanted(&session, 5999);
        change(&mut body);
        host.ask_as(&agent, "POST", "/browser-handoffs", Some(&body))
    };
    for elsewhere in [
        "0.0.0.0",
        "10.0.0.5",
        "192.168.1.20",
        "localhost",
        "example.com",
        "",
    ] {
        let (status, why) = asks(&|body| body["vnc_host"] = json!(elsewhere));
        assert_eq!(status, 400, "{elsewhere}: {why}");
    }
    assert_eq!(asks(&|body| body["vnc_host"] = json!("::1")).0, 201);
    assert_eq!(asks(&|body| body["vnc_port"] = json!(1023)).0, 400);
    assert_eq!(asks(&|body| body["expires_in_secs"] = json!(29)).0, 400);
    assert_eq!(asks(&|body| body["expires_in_secs"] = json!(3601)).0, 400);
    assert_eq!(
        stands(&asks(&|body| body["expires_in_secs"] = json!(60)).1),
        60_000
    );
    assert_eq!(asks(&|body| body["title"] = json!("")).0, 400);
    assert_eq!(asks(&|body| body["session"] = json!("nobody")).0, 404);

    // A card of this kind is the Host's to make and to change: an agent cannot point its user at
    // a screen the Host did not agree to carry, nor say for them that they are done.
    let forged = json!({ "session": session, "type": "browser_handoff", "title": "Sign in",
        "payload": made });
    assert_eq!(
        host.ask_as(&agent, "POST", "/artifacts", Some(&forged)).0,
        409
    );
    let changed = json!({ "status": "completed" });
    let artifact = format!("/artifacts/{}", made["artifact_id"].as_str().unwrap());
    assert_eq!(
        host.ask_as(&agent, "POST", &artifact, Some(&changed)).0,
        409
    );
}

#[test]
fn only_the_owner_looks_works_and_ends_it() {
    let place = Place::new("handoff-owner");
    let host = place.start_with_token(OWNER);
    let screen = Screen::new();
    let session = host.new_agent("Echo");
    let made = handed(&host, &session, screen.port);
    let at = |what: &str| format!("/browser-handoffs/{}/{what}", id_of(&made));
    let agent = clarp_host::tool_token(OWNER);
    let (limited, _) = pair(&host, "Watch", "limited");
    for (token, refused) in [
        (agent.as_str(), 403),
        (limited.as_str(), 403),
        ("", 401),
        ("guessed", 401),
    ] {
        for what in ["ticket", "done", "cancel"] {
            let (status, why) = host.ask_as(token, "POST", &at(what), Some(&json!({})));
            assert_eq!(status, refused, "{what} as {token:?}: {why}");
        }
        assert_eq!(
            socket_at(&host, token, &at("ws")).err(),
            Some(refused),
            "{token:?}"
        );
    }
    // The owner's own token with an agent's turn beside it is an agent's request.
    let turn = [
        ("content-type", "application/json"),
        ("x-clarp-turn", "of-a-turn"),
    ];
    assert_eq!(
        fetch(&host, OWNER, "POST", &at("done"), &turn, b"{}").status,
        403
    );
    // A ticket is for who cannot say who they are; an agent that shows one is still an agent.
    let (_, ticket) = host.ask("POST", &at("ticket"), Some(&json!({})));
    let ticketed = format!("{}?ticket={}", at("ws"), ticket["ticket"].as_str().unwrap());
    assert_eq!(socket_at(&host, &agent, &ticketed).err(), Some(403));

    screen.watched_by(0);
    assert_eq!(
        host.get(&format!("/browser-handoffs/{}", id_of(&made)))["status"],
        "active"
    );
    assert_eq!(
        host.ask("GET", &at("ws"), None).0,
        426,
        "no socket asked for"
    );
    assert_eq!(
        socket_at(&host, OWNER, "/browser-handoffs/bh_none/ws").err(),
        Some(404)
    );
}

#[test]
fn a_screen_is_carried_both_ways_by_name_and_by_ticket() {
    let place = Place::new("handoff-carried");
    let host = place.start_with_token(OWNER);
    let screen = Screen::new();
    let session = host.new_agent("Echo");
    let made = handed(&host, &session, screen.port);
    let path = made["ws_path"].as_str().unwrap();
    let (phone, _) = pair(&host, "Phone", "full");

    let mut desk = socket_at(&host, OWNER, path).unwrap();
    works(&mut desk);
    let mut by_name = socket_at(&host, &phone, path).unwrap();
    works(&mut by_name);

    // A web view, which cannot say who it is while it opens a socket, shows a ticket: once.
    let ask = format!("/browser-handoffs/{}/ticket", id_of(&made));
    let (status, ticket) = host.ask_as(&phone, "POST", &ask, Some(&json!({})));
    assert_eq!((status, ticket["ws_path"].as_str()), (200, Some(path)));
    let ticketed = format!("{path}?ticket={}", ticket["ticket"].as_str().unwrap());
    let mut by_ticket = socket_at(&host, "", &ticketed).unwrap();
    works(&mut by_ticket);
    screen.watched_by(3);
    assert_eq!(
        socket_at(&host, "", &ticketed).err(),
        Some(401),
        "a ticket is spent"
    );
    assert_eq!(
        socket_at(&host, "", &format!("{path}?ticket=guessed")).err(),
        Some(401)
    );

    // A browser that asks for the protocol by name is named it back, or it would hang up.
    let mut stream = TcpStream::connect(&host.address).unwrap();
    let named = format!(
        "GET {path} HTTP/1.1\r\nHost: test\r\nAuthorization: Bearer {OWNER}\r\nUpgrade: websocket\r\n\
         Connection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: binary\r\n\r\n"
    );
    stream.write_all(named.as_bytes()).unwrap();
    let mut head = String::new();
    let mut lines = BufReader::new(stream);
    while !head.ends_with("\r\n\r\n") {
        assert!(lines.read_line(&mut head).unwrap() > 0, "{head}");
    }
    let head = head.to_lowercase();
    assert!(head.starts_with("http/1.1 101"), "{head}");
    assert!(head.contains("sec-websocket-protocol: binary"), "{head}");

    // One that looks away leaves the others, and the browser, as they are.
    drop(by_name);
    drop(lines);
    screen.watched_by(2);
    let typed = tungstenite::Message::Binary(b"still here".to_vec().into());
    desk.send(typed).unwrap();
    hears(&mut desk, b"STILL HERE");
}

#[test]
fn the_owners_word_ends_every_look_and_is_told_to_the_agent_once() {
    let place = Place::new("handoff-ended");
    let host = place.start_with_token(OWNER);
    let screen = Screen::new();
    let session = host.new_agent("Echo");
    // `listen` says who asks nowhere; here the owner does.
    let events = host.listen_at(&format!(
        "/events HTTP/1.1\r\nAuthorization: Bearer {OWNER}\r\nX-Asked:"
    ));
    for (word, status, state, exit) in [
        ("done", "done", "completed", 0),
        ("cancel", "cancelled", "cancelled", 3),
    ] {
        let made = handed(&host, &session, screen.port);
        let path = made["ws_path"].as_str().unwrap();
        let mut one = socket_at(&host, OWNER, path).unwrap();
        works(&mut one);
        let mut other = socket_at(&host, OWNER, path).unwrap();
        works(&mut other);
        let ask = |what: &str| format!("/browser-handoffs/{}/{what}", id_of(&made));
        let (_, ticket) = host.ask("POST", &ask("ticket"), Some(&json!({})));
        let wait = ["browser-handoff", "wait", id_of(&made)];
        assert_eq!(tool_as_agent(&host, &wait, 0)["again_ms"], 1_000);
        events.lock().unwrap().clear();

        let ended = host.post(&ask(word), json!({}));
        assert_eq!(ended["status"], status);
        assert!(ended["resolved_at_ms"].is_i64(), "{ended}");
        assert_eq!((closed(one), closed(other)), (Some(1000), Some(1000)));
        screen.watched_by(0);

        // It is over, for whoever comes with whatever.
        assert_eq!(socket_at(&host, OWNER, path).err(), Some(410));
        let ticketed = format!("{path}?ticket={}", ticket["ticket"].as_str().unwrap());
        assert_eq!(socket_at(&host, "", &ticketed).err(), Some(410));
        assert_eq!(host.ask("POST", &ask("ticket"), Some(&json!({}))).0, 410);
        // Said again it is as it was; the other word comes too late.
        assert_eq!(host.post(&ask(word), json!({})), ended);
        let other = if word == "done" { "cancel" } else { "done" };
        let (code, why) = host.ask("POST", &ask(other), Some(&json!({})));
        assert_eq!((code, &why["status"]), (410, &json!(status)));

        let card = card(&host, &made);
        assert_eq!(
            (&card["status"], &card["payload"]["status"]),
            (&json!(state), &json!(status))
        );
        wait_for("the apps to be told of the card", || {
            let told = events.lock().unwrap();
            told.iter().any(|event| {
                event["type"] == "artifact-updated" && event["artifact_id"] == made["artifact_id"]
            })
        });
        wait_for("the agent to be told", || !told(&host, &made).is_empty());
        wait_for("the agent's turn", || host.state(&session) == "done");
        assert_eq!(told(&host, &made).len(), 1);

        let waited = tool_as_agent(&host, &wait, 0);
        assert_eq!(waited["exit"], exit, "{waited}");
        let said: Value = serde_json::from_str(waited["stdout"].as_str().unwrap()).unwrap();
        assert_eq!(said, ended);
    }
}

#[test]
fn a_browser_that_is_gone_is_said_to_be_and_works_again_once_it_is_back() {
    let place = Place::new("handoff-gone");
    let host = place.start_with_token(OWNER);
    let session = host.new_agent("Echo");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let made = handed(&host, &session, port);
    let path = made["ws_path"].as_str().unwrap();
    let ticket = format!("/browser-handoffs/{}/ticket", id_of(&made));
    let wait = ["browser-handoff", "wait", id_of(&made)];

    // It closes under the owner's eyes: the look ends with a code that says just that.
    let mut socket = socket_at(&host, OWNER, path).unwrap();
    let (mut viewer, _) = listener.accept().unwrap();
    viewer.write_all(BANNER).unwrap();
    hears(&mut socket, BANNER);
    drop((listener, viewer));
    assert_eq!(closed(socket), Some(4502));
    wait_for("the agent to be told", || !told(&host, &made).is_empty());

    // Whoever comes for it now is told the same, on the socket and with the ticket for one.
    for _ in 0..2 {
        assert_eq!(closed(socket_at(&host, OWNER, path).unwrap()), Some(4502));
        let (status, why) = host.ask("POST", &ticket, Some(&json!({})));
        assert_eq!((status, &why["code"]), (502, &json!("browser_closed")));
    }
    // An agent that sits and waits for its user learns that they cannot get in.
    let waited = tool_as_agent(&host, &wait, 0);
    assert_eq!(waited["exit"], 5, "{waited}");
    assert!(waited["stdout"].as_str().unwrap().contains("closed"));

    // Shown at the same port again, the same card opens it.
    let screen = Screen::at(port);
    assert_eq!(tool_as_agent(&host, &wait, 0)["again_ms"], 1_000);
    assert_eq!(host.ask("POST", &ticket, Some(&json!({}))).0, 200);
    let mut socket = socket_at(&host, OWNER, path).unwrap();
    works(&mut socket);
    screen.watched_by(1);
    assert_eq!(
        host.get(&format!("/browser-handoffs/{}", id_of(&made)))["status"],
        "active"
    );
    let said = told(&host, &made);
    assert_eq!(said.len(), 1, "told once: {said:?}");
    assert!(said[0].contains(&format!("port {port}")), "{said:?}");
}

#[test]
fn a_handoff_ends_at_its_time_also_over_a_restart() {
    let place = Place::new("handoff-expired");
    let host = place.start_with_token(OWNER);
    let screen = Screen::new();
    let session = host.new_agent("Echo");
    let (soon, past) = (
        handed(&host, &session, screen.port),
        handed(&host, &session, screen.port),
    );
    host.kill();
    // The least a handoff can stand is half a minute: this is one near its end, and one that
    // ended while the Host was down.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let mut kept = kept_records(&place, "browser-handoff");
    for (made, until) in [(&soon, now + 8_000), (&past, now - 1)] {
        let record = kept.get_mut(id_of(made)).unwrap();
        record["expires_at_ms"] = json!(until);
        keep_record(&place, "browser-handoff", id_of(made), record);
    }

    let host = place.start_with_token(OWNER);
    let path = soon["ws_path"].as_str().unwrap();
    // The agent's browser outlived the Host, and so did the handoff.
    let mut socket = socket_at(&host, OWNER, path).unwrap();
    works(&mut socket);
    assert_eq!(closed(socket), Some(1000), "its time ends the look");
    screen.watched_by(0);
    for made in [&soon, &past] {
        let path = format!("/browser-handoffs/{}", id_of(made));
        wait_for("the handoff to end", || {
            host.get(&path)["resolved_at_ms"].is_i64()
        });
        assert_eq!(host.get(&path)["status"], "expired");
        assert_eq!(
            socket_at(&host, OWNER, &format!("{path}/ws")).err(),
            Some(410)
        );
        assert_eq!(
            host.ask("POST", &format!("{path}/done"), Some(&json!({})))
                .0,
            410
        );
        wait_for("the card to say so", || {
            card(&host, made)["status"] == "expired"
        });
        wait_for("the agent to be told", || told(&host, made).len() == 1);
        assert_eq!(
            tool_as_agent(&host, &["browser-handoff", "wait", id_of(made)], 0)["exit"],
            3
        );
    }
}

#[test]
fn pod_admin_hands_a_browser_over_and_waits() {
    let place = Place::new("handoff-tool");
    let host = place.start_with_token(OWNER);
    let session = host.new_agent("Echo");
    let made = tool_as_agent(
        &host,
        &[
            "browser-handoff",
            "create",
            "--session",
            &session,
            "--title",
            "Sign in",
            "--reason",
            "A CAPTCHA",
            "--vnc-port",
            "5999",
            "--expires-in",
            "60",
        ],
        0,
    );
    assert_eq!(made["exit"], 0, "{made}");
    let made: Value = serde_json::from_str(made["stdout"].as_str().unwrap()).unwrap();
    assert_eq!(
        (&made["status"], &made["session"]),
        (&json!("active"), &json!(session))
    );
    // Its own time is up long ago: the handoff may still be open.
    let waited = tool_as_agent(
        &host,
        &["browser-handoff", "wait", id_of(&made), "--timeout", "1"],
        1,
    );
    assert_eq!(waited["exit"], 4, "{waited}");
    let refused = [
        "browser-handoff",
        "create",
        "--session",
        &session,
        "--title",
        "Sign in",
        "--reason",
        "x",
        "--vnc-port",
        "5999",
        "--vnc-host",
        "10.0.0.5",
    ];
    let refused = tool_as_agent(&host, &refused, 0);
    assert_eq!(refused["exit"], 1, "{refused}");
    assert!(
        refused["stderr"].as_str().unwrap().contains("vnc_host"),
        "{refused}"
    );
    assert_eq!(
        tool_as_agent(&host, &["browser-handoff", "create"], 0)["exit"],
        2
    );
    assert_eq!(
        tool_as_agent(&host, &["browser-handoff", "wait", "bh_none"], 0)["exit"],
        1
    );
}

fn agent_made(host: &Host, name: &str, more: Value) -> String {
    let mut body = json!({ "name": name, "backend": "scripted" });
    body.as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    let made = host.post("/agents", body);
    made["session"].as_str().unwrap().to_owned()
}

/// What a chat has of a handoff's card: its status, or nothing.
fn card_in(host: &Host, session: &str, made: &Value) -> Option<String> {
    let listed = host.get(&format!("/artifacts?session={session}"));
    let cards = listed["artifacts"].as_array().unwrap();
    let mut cards = cards
        .iter()
        .filter(|card| card["artifact_id"] == made["artifact_id"]);
    let card = cards.next()?;
    assert_eq!(card["session"], session);
    Some(card["status"].as_str().unwrap().to_owned())
}

#[test]
fn a_helpers_card_is_in_the_chat_its_user_reads_and_the_helper_is_told() {
    let place = Place::new("handoff-helper");
    let host = place.start_with_token(OWNER);
    let info = host.get("/server-info");
    assert_eq!(
        info["contract"]["features"]["browser_handoff_parent_chat"],
        345
    );
    let screen = Screen::new();
    let lead = agent_made(&host, "Lead", json!({}));
    let helper = agent_made(&host, "Slice", json!({ "role": "helper", "parent": lead }));
    let below = agent_made(&host, "Part", json!({ "role": "helper", "parent": helper }));
    // An agent that another made and that is no helper has a chat of its own with the user.
    let own = agent_made(&host, "Own", json!({ "parent": lead }));

    for (asks, shown) in [
        (&helper, &lead),
        (&below, &lead),
        (&own, &own),
        (&lead, &lead),
    ] {
        for (word, state) in [("done", "completed"), ("cancel", "cancelled")] {
            let made = handed(&host, asks, screen.port);
            assert_eq!(
                (&made["session"], &made["card_session"]),
                (&json!(asks), &json!(shown))
            );
            for session in [&lead, &helper, &below, &own] {
                let card = card_in(&host, session, &made);
                let wanted = (session == shown).then(|| "active".to_owned());
                assert_eq!(card, wanted, "{asks} in {session}");
            }
            let mut look = socket_at(&host, OWNER, made["ws_path"].as_str().unwrap()).unwrap();
            works(&mut look);
            let ended = host.post(
                &format!("/browser-handoffs/{}/{word}", id_of(&made)),
                json!({}),
            );
            assert_eq!(ended["card_session"], *shown);
            assert_eq!(closed(look), Some(1000));
            assert_eq!(card_in(&host, shown, &made).as_deref(), Some(state));
            // Whose browser it is goes on with it; the agent with the card is not woken.
            wait_for("the helper to be told", || !told(&host, &made).is_empty());
            for session in [&lead, &helper, &below, &own] {
                let seen = json!({ "session": session, "handoff_id": made["handoff_id"] });
                let times = usize::from(session == asks);
                assert_eq!(told(&host, &seen).len(), times, "{asks} in {session}");
            }
        }
    }
}

#[test]
fn a_helper_keeps_its_card_where_its_maker_is_put_away() {
    let place = Place::new("handoff-helper-alone");
    let host = place.start_with_token(OWNER);
    let lead = agent_made(&host, "Lead", json!({}));
    let helper = agent_made(&host, "Slice", json!({ "role": "helper", "parent": lead }));
    host.post(
        "/agent-archive",
        json!({ "session": lead, "archived": true }),
    );
    let made = handed(&host, &helper, 5999);
    assert_eq!(made["card_session"], helper);
    assert_eq!(card_in(&host, &helper, &made).as_deref(), Some("active"));
    assert_eq!(card_in(&host, &lead, &made), None);
}
