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
use clarp_kernel::artifacts::shared::Side;
use clarp_kernel::oracle::attention;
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
            memory
                .link(opened, &row.delegation_id, &owner, now)
                .unwrap();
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
            let pressure = sender
                .reserve_many(sender.max_capacity() - 1)
                .await
                .unwrap();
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
            assert_eq!(saved["results_sent"], json!(["other", "pending"]));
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
    resumed(contact, &[])
}

fn resumed(contact: &str, told: &[String]) -> Conversation {
    call_with_history(contact, told, Strategy::DirectContact, "new", &Value::Null)
}

fn call_with_history(
    contact: &str,
    told: &[String],
    strategy: Strategy,
    connection: &str,
    saved: &Value,
) -> Conversation {
    let begin = Begin {
        provider_session: connection,
        principal: OWNER,
        strategy,
        contact,
        direct_prefix: "direct",
        thread: Thread {
            thread_id: THREAD,
            saved,
            work: &[],
            contexts: &[],
            told,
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

async fn decision(app: &App, author: &AgentRecord, question: &str) -> String {
    let ask = json!({
        "session":author.session, "title":"Check", "question":question, "context":"More details"
    });
    let card = crate::library::request(app, ask.as_object().unwrap())
        .await
        .unwrap();
    card["decision"]["decision_id"].as_str().unwrap().to_owned()
}

async fn attention_thread(app: &App, contact: &AgentRecord) -> Opened<'static> {
    let opening = Opening {
        owner: OWNER,
        contact: &contact.session,
        thread_id: None,
        connection: "new",
        fresh: true,
        new_id: THREAD,
    };
    with_memory(app, |memory| {
        memory.open(&opening, app.clock.now_ms()).unwrap();
    })
    .await
    .unwrap();
    Opened {
        thread_id: THREAD,
        owner: OWNER,
        connection: "new",
    }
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
    let opened = attention_thread(&app, &a).await;
    let mut old = result("old", &b.agent_id, 1);
    old.result_text = "B-SETUP".into();
    old.session = a.session.clone();
    // A stale author id that happens to name A's session cannot borrow A's grant.
    let mut missing = result("gone", &a.session, 1);
    missing.result_text = "UNATTRIBUTED".into();
    let work = [&old, &missing];
    with_memory(&app, |memory| {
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
    let question = decision(&app, &b, "B-QUESTION").await;
    let inbox = crate::library::inbox(&app, Side::Owner, true, false);
    let decisions = attention::pending_with_authors(
        inbox["items"].as_array().unwrap(),
        attention::PENDING_MOST,
    );
    assert_eq!(decisions[0]["agent_id"], b.agent_id);
    let mut machine = conversation(&a.session);
    for (author, id, marker) in [
        (&b, question.as_str(), "B-QUESTION"),
        (&b, "b", "B-QUOTE"),
        (&a, "a", "A-QUOTE"),
    ] {
        cloud(&app, author, true).await;
        let rows = [json!({
            "agent_id":author.agent_id,"session":author.session,"source_message_id":id,
            "origin":"oracle","source_text":marker,"reference_ts":ms
        })];
        let waiting = Waiting {
            decisions: &decisions,
            completions: if id == question { &[] } else { &rows },
        };
        let mut said = Queue::default();
        let now = Now { ms: 1, wall_ms: ms };
        let claim = machine.ticked(&[], Some(waiting), &mut said, now).unwrap();
        let event = said.last.unwrap();
        assert_eq!(claim.id, id);
        assert_eq!(claim.agent_id, author.agent_id);
        assert!(event["content"].as_str().unwrap().contains(marker));
        with_memory(&app, |memory| {
            assert!(memory.claim_attention(opened, &claim, ms).unwrap());
        })
        .await
        .unwrap();
        if author.agent_id == b.agent_id {
            cloud(&app, &b, false).await;
        }
        voice.send(&app, event).await.unwrap();
    }
    let sent = frame(&mut peer).await;
    assert_eq!(sent["clientContent"]["turnComplete"], false);
    let sent = sent.to_string();
    assert!(sent.contains("A-QUOTE") && !sent.contains("B-QUOTE"));
    assert!(!sent.contains("B-QUESTION") && !sent.contains("oracle_completion"));

    // Reopen from durable receipts. Neither withheld item consumed its turn.
    *app.oracle.threads.lock().await = None;
    let told = with_memory(&app, |memory| memory.told_of(opened.thread_id))
        .await
        .unwrap();
    assert_eq!(told, ["completion:a"]);
    cloud(&app, &b, true).await;
    let mut machine = resumed(&a.session, &told);
    let waiting = Waiting {
        decisions: &decisions,
        completions: &[],
    };
    let mut said = Queue::default();
    let claim = machine
        .ticked(&[], Some(waiting), &mut said, at(ms))
        .unwrap();
    assert_eq!(claim.kind, "decision");
    assert_eq!(claim.id, question);
    with_memory(&app, |memory| {
        assert!(memory.claim_attention(opened, &claim, ms).unwrap());
    })
    .await
    .unwrap();
    voice.send(&app, said.last.unwrap()).await.unwrap();
    let sent = frame(&mut peer).await.to_string();
    assert!(sent.contains("B-QUESTION"));
    assert!(!sent.contains("oracle_decision") && !sent.contains(&b.agent_id));
}

#[tokio::test]
async fn managed_tick_skips_a_blocked_decision_until_allowed_on_the_same_call() {
    tokio::time::timeout(Duration::from_secs(15), waiting_decisions())
        .await
        .unwrap();
}

async fn waiting_decisions() {
    let place = crate::unkept::at_the_port::place("oracle-waiting-decisions");
    let mut app = place.app().await;
    let listener = gateway(&mut app).await;
    let a = agent(&app, "Contact").await;
    let b = agent(&app, "Author").await;
    let question = decision(&app, &b, "B-WAITS").await;
    place.clock.advance_ms(1);
    let first = decision(&app, &a, "A-FIRST").await;
    let ms = app.clock.now_ms();
    let opened = attention_thread(&app, &a).await;
    with_memory(&app, |memory| {
        memory
            .save(opened, &json!({"call_active_ms":ms}), ms)
            .unwrap();
    })
    .await
    .unwrap();
    let (line, mut phone) = Line::new();
    let ((), mut peer) = tokio::join!(open(&app, &a, line), accept(&listener));
    assert!(frame(&mut peer).await["setup"]["podOracle"].is_object());
    cloud(&app, &b, false).await;
    acknowledge(&mut peer).await;
    let sent = frame(&mut peer).await.to_string();
    assert!(sent.contains("A-FIRST") && !sent.contains("B-WAITS"));
    with_memory(&app, |memory| {
        assert_eq!(memory.told_of(THREAD), [format!("decision:{first}")]);
    })
    .await
    .unwrap();
    cloud(&app, &b, true).await;
    let next = frame(&mut peer).await.to_string();
    assert!(next.contains("B-WAITS") && !next.contains("A-FIRST"));
    phone
        .heard
        .said(Heard::Text(r#"{"type":"session.close"}"#.into()))
        .unwrap();
    assert!(matches!(peer.next().await, Some(Ok(Message::Close(_)))));
    while !matches!(phone.told.recv().await.unwrap(), Told::Close(..)) {}
    *app.oracle.threads.lock().await = None;
    with_memory(&app, |memory| {
        assert_eq!(memory.told().len(), 2);
        assert!(memory.told().iter().any(|row| {
            row.source_id == question && row.source_kind == "decision" && row.agent_id == b.agent_id
        }));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn managed_setup_rechecks_an_unlinked_quote_and_an_older_receipt() {
    use clarp_kernel::oracle::gemini::Gemini;

    let place = crate::unkept::at_the_port::place("oracle-ordinary-quote");
    let mut app = place.app().await;
    let _listener = gateway(&mut app).await;
    let a = agent(&app, "Contact").await;
    let b = agent(&app, "Author").await;
    let Access::Live(lease) = Access::resolve(&app, &app.fleet.directory()) else {
        panic!("expected a managed voice");
    };
    let ms = app.clock.now_ms();
    let opened = attention_thread(&app, &a).await;
    let mut machine = conversation(&a.session);
    let mut said = Queue::default();
    let now = at(ms);
    let row = json!({
        "source_message_id":"ordinary", "agent_id":b.agent_id, "origin":"user",
        "session":b.session, "done_ts":ms, "notify":true, "unread":true,
        "backend_session_id":"chat", "cause_message_id":"asked", "notification_id":"note",
        "asked":{"role":"user","agent_id":b.agent_id,"backend_session_id":"chat"},
        "answer":{"role":"assistant","agent_id":b.agent_id,"backend_session_id":"chat",
                  "text":"B-CHAT"}
    });
    let chat = attention::finished([&row], ms, attention::PENDING_MOST);
    let waiting = Waiting {
        decisions: &[],
        completions: &chat,
    };
    let claim = machine.ticked(&[], Some(waiting), &mut said, now).unwrap();
    let event = said.last.take().unwrap();
    with_memory(&app, |memory| {
        assert!(memory.claim_attention(opened, &claim, ms).unwrap());
    })
    .await
    .unwrap();
    assert!(
        super::Input::default()
            .permit_completion(&app, &event)
            .await
            .unwrap()
    );
    let mut voice = Gemini::new(super::MODEL.into(), "voice".into(), 0.);
    let effects = voice.send(&event, 0.);
    let [clarp_kernel::oracle::VoiceEffect::Send(frame)] = effects.as_slice() else {
        panic!("expected one background quote");
    };
    assert!(frame["clientContent"].to_string().contains("B-CHAT"));
    for (kind, text) in [("input", "USER-HISTORY"), ("output", "B-CHAT")] {
        let delta = json!({"type":format!("session.{kind}_transcript.delta"),"delta":text});
        machine.voice(&delta, &mut said, now);
    }
    let state = machine.to_keep().unwrap();
    with_memory(&app, |memory| memory.save(opened, &state, ms).unwrap())
        .await
        .unwrap();

    for phase in ["revoked", "restored", "legacy"] {
        cloud(&app, &b, phase != "revoked").await;
        if phase == "legacy" {
            // claim() writes the old shape, with no agent_id.
            with_memory(&app, |memory| {
                assert!(
                    memory
                        .claim(opened, ("decision", "old"), (ms, false), ms)
                        .unwrap()
                );
            })
            .await
            .unwrap();
        }
        *app.oracle.threads.lock().await = None;
        let state = with_memory(&app, |memory| {
            assert!(memory.linked().is_empty());
            assert_eq!(memory.told().len(), if phase == "legacy" { 2 } else { 1 });
            assert!(!json!(memory.told()).to_string().contains("B-CHAT"));
            memory.load(opened).unwrap()
        })
        .await
        .unwrap();
        let words = quote_setup(&app, &lease, &state, &[]).await;
        assert!(words.contains("USER-HISTORY"));
        assert_eq!(words.contains("B-CHAT"), phase == "restored", "{phase}");
    }
}

async fn quote_setup(
    app: &App,
    lease: &super::Lease,
    state: &Value,
    work: &[&Delegation],
) -> String {
    use clarp_kernel::oracle::gemini::Gemini;

    let excerpt = Excerpt {
        thread_id: THREAD,
        state,
        work,
        contexts: &[],
        roster: &Value::Null,
    };
    let input = threads::history(&excerpt, app.clock.now_ms(), &threads::zone_named("UTC"));
    assert!(input.to_string().contains("B-CHAT"));
    let start = json!({"type":"session.start","session":{"input":input}});
    let mut voice = Gemini::new(super::MODEL.into(), "voice".into(), 0.);
    let setup = super::Input::default()
        .prepare_setup(app, lease, &mut voice, start, 0.)
        .await
        .unwrap();
    let words = setup["setup"]["podOracle"]["instructions"]
        .as_str()
        .unwrap();
    assert!(!words.contains("transcript_agent_id") && !words.contains("filtered_from"));
    words.to_owned()
}

async fn operator_chat(app: &App, a: &AgentRecord, b: &AgentRecord) -> (Opened<'static>, Value) {
    let opened = attention_thread(app, a).await;
    let ms = app.clock.now_ms();
    let name = "read_agent_transcript";
    let read = json!({
        "agent":b.persona,"session":b.session,
        "messages":[{"role":"assistant","text":"B-CHAT","id":"already-read"}]
    });
    let mut machine = call_with_history(
        &a.session,
        &[],
        Strategy::Operator,
        opened.connection,
        &Value::Null,
    );
    let mut said = Queue::default();
    let delta = |kind: &str, text: &str| json!({"type":format!("session.{kind}_transcript.delta"),"delta":text});
    machine.voice(&delta("input", "First"), &mut said, at(ms));
    machine.voice(&delta("output", "BEFORE-READ"), &mut said, at(ms));
    machine.voice(&delta("input", "USER-HISTORY"), &mut said, at(ms));
    assert_eq!(machine.revision(), 2);
    with_memory(app, |memory| {
        let prior = json!({"messages":[{"role":"user","text":"Earlier note"}]});
        for (revision, source, result) in [(1, a, &prior), (2, b, &read)] {
            let place = (revision, 0);
            let args = json!({"agent":source.session,"limit":1});
            memory.admission(opened, place, (name, &args), ms).unwrap();
            memory
                .finish_with_source(opened, place, result, Some(&source.agent_id), &|_| None, ms)
                .unwrap();
        }
    })
    .await
    .unwrap();
    machine
        .deliver_tool_output(name, &read, &mut said, at(ms))
        .unwrap();
    let sent = said.last.take().unwrap();
    assert!(sent["content"].as_str().unwrap().contains("B-CHAT"));
    let write = machine.next_readout().unwrap().clone();
    machine.readout_written(&write, at(ms));
    machine.voice(&delta("output", "B-CHAT"), &mut said, at(ms));
    machine.voice(&delta("input", "USER-LATER"), &mut said, at(ms));
    machine.voice(&delta("output", "B-REPEATED"), &mut said, at(ms));
    let saved = machine.to_keep().unwrap();
    with_memory(app, |memory| memory.save(opened, &saved, ms).unwrap())
        .await
        .unwrap();
    (opened, read)
}

#[tokio::test]
async fn managed_setup_rechecks_operator_transcripts_and_withholds_legacy_quotes() {
    let place = crate::unkept::at_the_port::place("oracle-transcript-quote");
    let mut app = place.app().await;
    let _listener = gateway(&mut app).await;
    let a = agent(&app, "Contact").await;
    let b = agent(&app, "Author").await;
    let Access::Live(lease) = Access::resolve(&app, &app.fleet.directory()) else {
        panic!("expected a managed voice");
    };
    let (_, read) = operator_chat(&app, &a, &b).await;
    let ms = app.clock.now_ms();
    for phase in ["permitted", "revoked", "reconnect", "restored", "legacy"] {
        let visible = matches!(phase, "permitted" | "restored");
        cloud(&app, &b, visible || phase == "legacy").await;
        let opening = Opening {
            owner: OWNER,
            contact: &a.session,
            connection: phase,
            thread_id: Some(THREAD),
            fresh: false,
            new_id: "unused",
        };
        let opened = Opened {
            thread_id: THREAD,
            owner: OWNER,
            connection: phase,
        };
        with_memory(&app, |memory| {
            memory.open(&opening, ms).unwrap();
            if phase == "legacy" {
                // An older Host recorded no ID. Neither name nor session proves identity.
                let name = "read_agent_transcript";
                let old = json!({"agent":b.persona});
                memory.admission(opened, (2, 1), (name, &old), ms).unwrap();
                memory.finish(opened, (2, 1), &read, &|_| None, ms).unwrap();
            }
        })
        .await
        .unwrap();
        *app.oracle.threads.lock().await = None;
        let state = with_memory(&app, |memory| {
            assert!(memory.told().is_empty() && memory.linked().is_empty());
            memory.load(opened).unwrap()
        })
        .await
        .unwrap();
        let words = quote_setup(&app, &lease, &state, &[]).await;
        assert!(words.contains("BEFORE-READ"));
        assert!(words.contains("USER-HISTORY") && words.contains("USER-LATER"));
        for marker in ["B-CHAT", "B-REPEATED"] {
            assert_eq!(words.contains(marker), visible, "{phase}");
        }
        if phase == "revoked" {
            // A new managed answer cannot quote the history just withheld.
            let mut next =
                call_with_history(&a.session, &[], Strategy::DirectContact, phase, &state);
            let reply = json!({"type":"session.output_transcript.delta","delta":"SAFE-ANSWER"});
            next.voice(&reply, &mut Queue::default(), at(ms));
            let saved = next.to_keep().unwrap();
            with_memory(&app, |memory| memory.save(opened, &saved, ms).unwrap())
                .await
                .unwrap();
        } else if phase != "permitted" {
            assert!(words.contains("SAFE-ANSWER"), "{phase}");
        }
    }
}

#[tokio::test]
async fn a_reused_agent_session_cannot_authorize_an_old_transcript() {
    let place = crate::unkept::at_the_port::place("oracle-transcript-reuse");
    let mut app = place.app().await;
    let _listener = gateway(&mut app).await;
    let a = agent(&app, "Contact").await;
    let b = agent(&app, "Author").await;
    let Access::Live(lease) = Access::resolve(&app, &app.fleet.directory()) else {
        panic!("expected a managed voice");
    };
    let (opened, _) = operator_chat(&app, &a, &b).await;
    *app.oracle.threads.lock().await = None;
    let mut work = result("independent", &a.agent_id, 1);
    work.result_text = "A-RESULT".into();
    let state = with_memory(&app, |memory| {
        memory
            .link(
                opened,
                &work.delegation_id,
                &|_| Some(OWNER.into()),
                app.clock.now_ms(),
            )
            .unwrap();
        memory.load(opened).unwrap()
    })
    .await
    .unwrap();
    // The original ID is still allowed when setup takes its source snapshot.
    // Replace the agent while the independent result is being verified.
    let mut held = app.oracle.delegations.lock().await;
    *held = Some(Book::kept(vec![work.clone()]));
    let results = [&work];
    let mut pending = std::pin::pin!(quote_setup(&app, &lease, &state, &results));
    assert!(pending.as_mut().now_or_never().is_none());
    assert!(app.fleet.remove(b.session.clone()).await.unwrap());
    let replacement = app
        .fleet
        .create(CreateAgentRequest {
            name: b.persona.clone(),
            session: Some(b.session.clone()),
            backend: Some("scripted".into()),
            ..CreateAgentRequest::default()
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(replacement.session, b.session);
    assert_ne!(replacement.agent_id, b.agent_id);
    assert!(replacement.speaks_to_cloud());
    drop(held);
    let words = pending.await;
    assert!(words.contains("A-RESULT"));
    assert!(words.contains("BEFORE-READ") && words.contains("USER-HISTORY"));
    assert!(!words.contains("B-CHAT") && !words.contains("B-REPEATED"));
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
    assert!(
        machine
            .ticked(&rows, None, &mut queue, at(10_000))
            .is_none()
    );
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
            assert_eq!(saved["results_sent"], json!(["first", "second"]));
        } else {
            assert_eq!(saved["relay_cursors"], json!({}));
            assert_eq!(saved["results_sent"], json!([]));
            assert_eq!(saved["forwarded_findings"], json!({}));
        }
    }
}
