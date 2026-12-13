//! The real call task with a local managed peer and a seeded operator checkpoint.
#![allow(clippy::unwrap_used)]

use super::{Access, App, permits_result};
use crate::edge::Principal;
use crate::fleet::{AgentRecord, Amend};
use crate::line::{self, Heard, Line, Told};
use crate::oracle::memory::with_memory;
use crate::oracle::upstream::{Dial, Upstream};
use crate::pairing::Scope;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use clarp_kernel::oracle::conversation::{
    Begin, Conversation, Hook, Ids, Now, ReadoutWrite, Strategy, Thread, Waiting, Wire,
};
use clarp_kernel::oracle::delegations::{Agent, Asked as Work, Book, Delegation};
use clarp_kernel::oracle::threads::{self, Excerpt, Opened, Opening};
use clarp_protocol::requests::CreateAgentRequest;
use futures_util::{FutureExt, SinkExt, StreamExt};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt;

type Peer = WebSocketStream<TcpStream>;

const OWNER: &str = "phone";
const THREAD: &str = "operator-thread";

async fn agent(app: &App, name: &str) -> AgentRecord {
    app.fleet
        .create(CreateAgentRequest {
            name: name.into(),
            backend: Some("scripted".into()),
            ..CreateAgentRequest::default()
        })
        .await
        .unwrap()
        .unwrap()
}

async fn cloud(app: &App, agent: &AgentRecord, enabled: bool) {
    let change = Amend::Provider {
        codex_home: String::new(),
        codex_provider: String::new(),
        agy_home: String::new(),
        agy_provider: String::new(),
        cloud_speech: Some(enabled),
    };
    let record = app
        .fleet
        .amend(agent.session.clone(), change)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(record.speaks_to_cloud(), enabled);
}

// Seed the personal operator's accepted work without starting an agent.
async fn operator_work(app: &App, a: &AgentRecord, b: &AgentRecord) {
    let now = app.clock.now_ms();
    let mut book = Book::default();
    for (id, member, at) in [
        ("failure", b, now - 4),
        ("old", b, now - 3),
        ("other", a, now - 2),
        ("pending", b, now - 1),
    ] {
        let work = Work {
            delegation_id: id,
            session: &member.session,
            request: "Check",
            owner: OWNER,
        };
        let author = Agent {
            agent_id: &member.agent_id,
            janitor: false,
        };
        book.take(&work, Some(author), false, at).unwrap();
        book.dispatched(id, "backend", false, at).unwrap();
    }
    book.fail("failure", "B-ERROR", now).unwrap();
    assert!(book.completed("oracle-old", "old-answer", "B-PRIOR", now));
    let checkpoint = json!({
        "provider_session":"personal", "call_active_ms":now,
        "call_work":["pending","other"],
        "fragments":[{"role":"user","text":"USER-HISTORY"},
                     {"role":"assistant","text":"B-ECHO"}]
    });
    with_memory(app, |memory| {
        let opening = Opening {
            owner: OWNER,
            contact: &a.session,
            thread_id: None,
            connection: "personal",
            fresh: true,
            new_id: THREAD,
        };
        let thread = memory.open(&opening, now).unwrap();
        let opened = Opened {
            thread_id: &thread,
            owner: OWNER,
            connection: "personal",
        };
        let owner = |id: &str| book.get(id).map(|row| row.owner_principal.clone());
        for row in book.rows() {
            memory.link(opened, &row.delegation_id, &owner, now).unwrap();
        }
        memory.save(opened, &checkpoint, now).unwrap();
    })
    .await
    .unwrap();
    *app.oracle.delegations.lock().await = Some(book);
}

async fn frame(peer: &mut Peer) -> Value {
    let message = peer.next().await.unwrap().unwrap();
    serde_json::from_str(message.to_text().unwrap()).unwrap()
}

async fn phone_event(phone: &mut line::Carrier) -> Value {
    let Told::Text(text) = phone.told.recv().await.unwrap() else {
        panic!("expected a phone frame");
    };
    serde_json::from_str(&text).unwrap()
}

async fn gateway(app: &mut App) -> TcpListener {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = std::sync::Arc::make_mut(&mut app.config);
    config.config_dir = None;
    let gateway = &mut config.gateway;
    gateway.base_url = format!("http://{}", listener.local_addr().unwrap());
    gateway.managed_mode = true;
    gateway.enabled = true;
    gateway.set_api_key("test-host");
    let settings = format!(
        "[gateway]\nbase_url='{}'\napi_key='test-host'\nmanaged_mode=true\nenabled=true\n",
        gateway.base_url
    );
    let file = config.data_dir.join("managed-test.toml");
    std::fs::write(&file, settings).unwrap();
    config.speech_keys = Some(file);
    listener
}

async fn accept(listener: &TcpListener) -> Peer {
    let (tcp, _) = listener.accept().await.unwrap();
    tokio_tungstenite::accept_async(tcp).await.unwrap()
}

async fn open(app: &App, a: &AgentRecord, line: Line) {
    let request = Request::builder()
        .uri(format!("/oracle/v2?oracle_session={}", a.session))
        .extension(Principal::Device {
            device_id: OWNER.into(),
            scope: Scope::Full,
        })
        .extension(line::Carried::new(line))
        .body(Body::empty())
        .unwrap();
    let response = crate::oracle::routes()
        .with_state(app.clone())
        .oneshot(request)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
}

async fn acknowledge(peer: &mut Peer) {
    peer.send(Message::text(r#"{"setupComplete":{},"podOracleReady":1}"#))
        .await
        .unwrap();
}

async fn check_setup(peer: &mut Peer, phone: &mut line::Carrier, contact: &str, phase: &str) {
    let setup = frame(peer).await;
    let profile = &setup["setup"]["podOracle"];
    let words = profile["instructions"].as_str().unwrap();
    assert_eq!(profile["version"], 1);
    assert!(words.contains("USER-HISTORY"));
    for marker in ["B-PRIOR", "B-ECHO", "B-ERROR"] {
        assert_eq!(words.contains(marker), phase != "revoked");
    }
    assert_eq!(words.contains("B-RESULT"), phase == "restored");
    assert_eq!(words.contains("A-RESULT"), phase != "blocked-cue");
    let routing = phone_event(phone).await;
    assert_eq!(routing["primary_contact"], contact);
    assert_eq!(routing["strategy"], "direct_contact");
    acknowledge(peer).await;
    assert_eq!(phone_event(phone).await["type"], "session.started");
    assert_eq!(phone_event(phone).await["thread_id"], THREAD);
}

async fn spoken(peer: &mut Peer, marker: &str) {
    let sent = frame(peer).await;
    let context = &sent["clientContent"];
    assert_eq!(context["turnComplete"], true);
    let text = context["turns"][0]["parts"][0]["text"].as_str().unwrap();
    assert!(text.contains(marker));
    if marker == "A-RESULT" {
        assert!(!sent.to_string().contains("B-RESULT"));
    }
}

#[tokio::test]
async fn managed_resume_rechecks_result_author_at_cue_and_setup() {
    tokio::time::timeout(Duration::from_secs(15), resumed_calls())
        .await
        .unwrap();
}

async fn resumed_calls() {
    let place = crate::unkept::at_the_port::place("oracle-result-author");
    let mut app = place.app().await;
    let listener = gateway(&mut app).await;
    let a = agent(&app, "Contact").await;
    let b = agent(&app, "Author").await;
    operator_work(&app, &a, &b).await;
    for phase in ["blocked-cue", "revoked", "restored"] {
        if phase == "restored" {
            cloud(&app, &b, true).await;
        }
        let (line, mut phone) = Line::new();
        let sender = line.teller();
        let ((), mut peer) = tokio::join!(open(&app, &a, line), accept(&listener));
        check_setup(&mut peer, &mut phone, &a.session, phase).await;
        if phase == "blocked-cue" {
            // Leave a single slot. Receiving the cue frees room for
            // the audio, but its quiet frame must still wait.
            let pressure = sender.reserve_many(sender.max_capacity() - 1).await.unwrap();
            complete(&app, "oracle-pending", "B-RESULT").await;
            assert_eq!(phone_event(&mut phone).await["name"], "result");
            cloud(&app, &b, false).await;
            assert!(permits_result(&app.fleet.directory(), &a.agent_id));
            complete(&app, "oracle-other", "A-RESULT").await;
            drop(pressure);
            spoken(&mut peer, "A-RESULT").await;
        } else if phase == "restored" {
            spoken(&mut peer, "B-RESULT").await;
        }
        phone
            .heard
            .said(Heard::Text(r#"{"type":"session.close"}"#.into()))
            .unwrap();
        assert!(matches!(peer.next().await, Some(Ok(Message::Close(_)))));
        drop(sender);
        loop {
            let output = phone.told.recv().await.unwrap();
            if let Told::Close(code, _) = output {
                assert_eq!(code, line::ENDED_WELL);
                break;
            }
        }
        let saved = with_memory(&app, |memory| {
            let row = memory
                .threads()
                .iter()
                .find(|r| r.thread_id == THREAD)
                .unwrap();
            row.state.clone()
        })
        .await
        .unwrap();
        if phase == "restored" {
            assert_eq!(saved["relay_cursors"], json!({"other":1,"pending":1}));
            assert_eq!(saved["results_sent"], json!(["other","pending"]));
        } else {
            assert_eq!(saved["relay_cursors"], json!({"other":1}));
            assert_eq!(saved["results_sent"], json!(["other"]));
            assert_eq!(saved["forwarded_findings"].as_object().unwrap().len(), 1);
            assert!(saved.get("silenced_results").is_none());
        }
    }
}

async fn complete(app: &App, trace: &str, answer: &str) {
    let mut held = app.oracle.delegations.lock().await;
    let book = held.as_mut().unwrap();
    assert!(book.completed(trace, trace, answer, app.clock.now_ms()));
}

#[derive(Default)]
struct Queue {
    last: Option<Value>,
    combine: bool,
}

impl Wire for Queue {
    fn voice(&mut self, event: Value) {
        self.last = Some(event);
    }
    fn phone(&mut self, _: Value) {}
    fn hook(&mut self, _: Hook) {}
    fn readout(&mut self, event: Value) -> Option<ReadoutWrite> {
        let id = event["event_id"].as_str().unwrap().to_owned();
        self.voice(event);
        Some(if self.combine {
            ReadoutWrite::Function("combined".into())
        } else {
            ReadoutWrite::Append(id)
        })
    }
}

fn conversation(contact: &str) -> Conversation {
    let begin = Begin {
        provider_session: "new",
        principal: OWNER,
        strategy: Strategy::DirectContact,
        contact,
        direct_prefix: "direct",
        thread: Thread {
            thread_id: THREAD,
            saved: &Value::Null,
            work: &[],
            contexts: &[],
            told: &[],
        },
        ids: Ids::new("quote"),
    };
    let mut machine = Conversation::begin(begin, 0);
    machine.use_gemini();
    machine
}

#[tokio::test]
async fn managed_background_quotes_recheck_the_author_and_release_withheld_claims() {
    tokio::time::timeout(Duration::from_secs(10), background_quotes())
        .await
        .unwrap();
}

async fn background_quotes() {
    let place = crate::unkept::at_the_port::place("oracle-quote-author");
    let mut app = place.app().await;
    let listener = gateway(&mut app).await;
    let a = agent(&app, "Contact").await;
    let b = agent(&app, "Author").await;
    let Access::Live(lease) = Access::resolve(&app, &app.fleet.directory()) else {
        panic!("expected a managed voice");
    };
    let (voice, mut peer) = tokio::join!(
        Upstream::open(&app, Dial::Managed(lease), true, None),
        accept(&listener)
    );
    let mut voice = voice.unwrap();
    let ms = app.clock.now_ms();
    let opened = Opened {
        thread_id: THREAD,
        owner: OWNER,
        connection: "new",
    };
    let opening = Opening {
        owner: OWNER,
        contact: &a.session,
        thread_id: None,
        connection: opened.connection,
        fresh: true,
        new_id: THREAD,
    };
    let mut old = result("old", &b.agent_id, 1);
    old.result_text = "B-SETUP".into();
    old.session = a.session.clone();
    // A stale author id that happens to name A's session cannot borrow A's grant.
    let mut missing = result("gone", &a.session, 1);
    missing.result_text = "UNATTRIBUTED".into();
    let work = [&old, &missing];
    with_memory(&app, |memory| {
        memory.open(&opening, ms).unwrap();
        for row in work {
            memory
                .link(opened, &row.delegation_id, &|_| Some(OWNER.into()), ms)
                .unwrap();
        }
    })
    .await
    .unwrap();
    let excerpt = Excerpt {
        thread_id: opened.thread_id,
        state: &Value::Null,
        work: &work,
        contexts: &[],
        roster: &Value::Null,
    };
    let input = threads::history(&excerpt, ms, &threads::zone_named("UTC"));
    assert!(input.to_string().contains("B-SETUP") && input.to_string().contains("UNATTRIBUTED"));
    let start = json!({"type":"session.start","session":{"input":input}});
    {
        let mut held = app.oracle.delegations.lock().await;
        *held = Some(Book::kept(vec![old, missing]));
        let mut sending = std::pin::pin!(voice.send(&app, start));
        assert!(sending.as_mut().now_or_never().is_none());
        cloud(&app, &b, false).await;
        drop(held);
        let accept = async {
            let setup = frame(&mut peer).await;
            assert_eq!(setup["setup"]["podOracle"]["version"], 1);
            assert!(!setup.to_string().contains("B-SETUP"));
            assert!(!setup.to_string().contains("UNATTRIBUTED"));
            acknowledge(&mut peer).await;
        };
        let (ready, ()) = tokio::join!(sending, accept);
        ready.unwrap();
    }
    cloud(&app, &b, true).await;
    let mut machine = conversation(&a.session);
    for (author, id, marker) in [(&b, "b", "B-QUOTE"), (&a, "a", "A-QUOTE")] {
        let rows = [json!({
            "agent_id":author.agent_id,"session":author.session,"source_message_id":id,
            "origin":"oracle","source_text":marker,"reference_ts":ms
        })];
        let waiting = Waiting {
            decisions: &[],
            completions: &rows,
        };
        let mut said = Queue::default();
        let now = Now { ms: 1, wall_ms: ms };
        let claim = machine.ticked(&[], Some(waiting), &mut said, now).unwrap();
        let event = said.last.unwrap();
        assert!(event["content"].as_str().unwrap().contains(marker));
        with_memory(&app, |memory| {
            let source = (claim.kind, claim.id.as_str());
            assert!(memory.claim(opened, source, (ms, false), ms).unwrap());
        })
        .await
        .unwrap();
        if id == "b" {
            cloud(&app, &b, false).await;
        }
        voice.send(&app, event).await.unwrap();
    }
    let sent = frame(&mut peer).await;
    assert_eq!(sent["clientContent"]["turnComplete"], false);
    let sent = sent.to_string();
    assert!(sent.contains("A-QUOTE") && !sent.contains("B-QUOTE"));
    assert!(!sent.contains("oracle_completion"));
    let told = with_memory(&app, |memory| memory.told_of(opened.thread_id))
        .await
        .unwrap();
    assert_eq!(told, ["completion:a"]);
}

fn result(id: &str, agent_id: &str, bytes: usize) -> Delegation {
    serde_json::from_value(json!({
        "delegation_id":id,"owner_principal":OWNER,"trace_id":id,"client_msg_id":id,
        "agent_id":agent_id,"session":"display","backend_session_id":"backend",
        "request_text":"Check","status":"completed","result_message_id":id,
        "result_text":"x".repeat(bytes),"error":"","created_at":1,"updated_at":2
    }))
    .unwrap()
}

fn at(ms: i64) -> Now {
    Now { ms, wall_ms: ms }
}

#[test]
fn a_revoked_continuation_keeps_only_the_last_successfully_written_part() {
    let mut machine = conversation("a");
    let rows = [result("operation", "b", 1_500)];
    machine.owns("operation");
    let mut queue = Queue::default();
    assert!(machine.ticked(&rows, None, &mut queue, at(10)).is_none());
    let first = machine.next_readout().unwrap().clone();
    assert!(machine.permit_readout(&first, |author| author == "b"));
    machine.readout_written(&first, at(20));
    let before = machine.to_keep().unwrap();
    assert_eq!(before["relay_cursors"], json!({"operation":1}));
    let audio = json!({"type":"session.output_audio.delta","delta":"6AM="});
    machine.voice(&audio, &mut queue, at(100));
    machine.tick(&mut queue, at(2_000));
    assert!(machine.ticked(&rows, None, &mut queue, at(2_000)).is_none());
    let second = machine.next_readout().unwrap().clone();
    assert_ne!(first, second);
    assert!(machine.permit_readout(&second, |author| author == "b"));
    assert!(!machine.permit_readout(&second, |author| author == "a"));
    machine.readout_written(&second, at(2_010));
    assert!(machine.ticked(&rows, None, &mut queue, at(10_000)).is_none());
    assert!(machine.next_readout().is_none());
    machine.ends(at(10_001));
    let saved = machine.to_keep().unwrap();
    assert_eq!(saved["relay_cursors"], before["relay_cursors"]);
    assert_eq!(saved["forwarded_findings"], before["forwarded_findings"]);
    assert_eq!(saved["results_sent"], json!([]));
}

#[test]
fn a_combined_read_needs_every_result_author_and_an_unchanged_owner() {
    for (author, owner, permitted) in [
        ("b", OWNER, false),
        ("", OWNER, false),
        ("a", "other-owner", false),
        ("a", OWNER, true),
    ] {
        let mut machine = conversation("a");
        let mut rows = [result("first", "a", 10), result("second", author, 10)];
        rows[1].owner_principal = owner.into();
        let mut queue = Queue {
            combine: true,
            ..Queue::default()
        };
        for row in &rows {
            machine.owns(&row.delegation_id);
            let id = json!(row.delegation_id);
            let read = (&id, &Value::Null, &Value::Null);
            assert!(machine.read_result(read, &rows, &mut queue, at(10)));
        }
        let write = machine.next_readout().unwrap().clone();
        assert_eq!(machine.permit_readout(&write, |id| id == "a"), permitted);
        machine.readout_written(&write, at(20));
        machine.ends(at(30));
        let saved = machine.to_keep().unwrap();
        if permitted {
            assert_eq!(saved["relay_cursors"], json!({"first":1,"second":1}));
            assert_eq!(saved["results_sent"], json!(["first","second"]));
        } else {
            assert_eq!(saved["relay_cursors"], json!({}));
            assert_eq!(saved["results_sent"], json!([]));
            assert_eq!(saved["forwarded_findings"], json!({}));
        }
    }
}
