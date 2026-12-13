//! The old socket can have a tool receipt in its queue when the replacement wins.
#![allow(clippy::unwrap_used)]

use super::*;
use clarp_actor::conversation::Which;
use clarp_kernel::conversation::Entry;
use clarp_kernel::oracle::conversation::RESUME_WITHIN_MS;
use clarp_kernel::oracle::delegations::{Agent, Asked as Work, Taken};
use clarp_protocol::requests::CreateAgentRequest;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{WebSocketStream, accept_async};

pub(super) async fn voice(app: &mut App) -> (Upstream, WebSocketStream<TcpStream>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("ws://{}", listener.local_addr().unwrap());
    std::sync::Arc::make_mut(&mut app.config).live_endpoint = endpoint;
    let dial = Dial::Personal {
        key: "fixture".into(),
        choice: Value::Null,
    };
    let (voice, peer) = tokio::join!(Upstream::open(app, dial, false, None), async {
        accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap()
    });
    (voice.unwrap(), peer)
}

async fn open<'a>(app: &'a App, call: &'a Call) -> (Session<'a>, mpsc::UnboundedReceiver<Came>) {
    // Reopen from the fleet's written rows, including the last call's checkpoint.
    *app.oracle.threads.lock().await = None;
    *app.oracle.delegations.lock().await = None;
    let book = delegations::all(app).await.unwrap();
    let at = app.clock.now_ms();
    let machine = with_memory(app, |memory| {
        let opening = Opening {
            owner: &call.owner,
            contact: &call.asked.contact,
            thread_id: None,
            connection: &call.token,
            fresh: false,
            new_id: &call.thread_id,
        };
        assert_eq!(memory.open(&opening, at).unwrap(), call.thread_id);
        let opened = Opened {
            thread_id: &call.thread_id,
            owner: &call.owner,
            connection: &call.token,
        };
        memory.reconcile(opened, &book, at).unwrap();
        let saved = memory.load(opened).unwrap();
        let work: Vec<_> = memory
            .work(opened, &book)
            .unwrap()
            .iter()
            .map(|row| row.delegation_id.clone())
            .collect();
        Conversation::begin(
            Begin {
                provider_session: opened.connection,
                principal: opened.owner,
                strategy: call.asked.strategy,
                contact: opening.contact,
                direct_prefix: "direct",
                thread: Thread {
                    thread_id: opened.thread_id,
                    saved: &saved,
                    work: &work,
                    contexts: &[],
                    told: &[],
                },
                ids: Ids::new(opened.connection),
            },
            at,
        )
    })
    .await
    .unwrap();
    let (came, comes) = mpsc::unbounded_channel();
    let session = Session {
        app,
        call,
        machine,
        began: Instant::now(),
        said: Said::default(),
        buffered: None,
        route: None,
        pending: None,
        check_input: false,
        doing: None,
        came,
        unkept: false,
        retired: RetiredInput::default(),
    };
    (session, comes)
}

async fn launch(session: &mut Session<'_>, comes: &mut mpsc::UnboundedReceiver<Came>, tool: &str) {
    let mut now = session.now();
    let words = json!({"type":"session.input_transcript.delta","delta":"Check the report."});
    let request = json!({"type":"session.delegation.created","delegation":{"id":"first"}});
    session.machine.voice(&words, &mut session.said, now);
    session.machine.voice(&request, &mut session.said, now);
    let id = session.machine.next_wanted().unwrap();
    let mut route = session.machine.route(&id);
    assert_eq!(session.gather(&mut route, Fed::Begin, &[], now), Step::Wait);
    now.ms = session.machine.quiet_at();
    let quiet = Fed::Quiet {
        roster: &Value::Null,
        contact_there: true,
    };
    let mut step = session.gather(&mut route, quiet, &[], now);
    if session.call.asked.strategy == Strategy::Operator {
        assert!(matches!(step, Step::Ask(_)));
        // Only the first of these actions may ever reach the agent.
        let plan = json!({"output":[
            {"type":"function_call","name":tool,"call_id":"one",
             "arguments":r#"{"agent":"worker","request":"Check the report."}"#},
            {"type":"function_call","name":"delegate_to_agent","call_id":"two",
             "arguments":r#"{"agent":"worker","request":"Do more work."}"#}
        ]});
        step = session.gather(&mut route, Fed::Answer(&plan), &[], now);
    }
    assert!(matches!(step, Step::Write(_)));
    assert!(session.admits(true).await);
    session.launch(route, step);
    let written = comes.recv().await.unwrap();
    assert!(matches!(written, Came::Written(Some(_))));
    session.came(written).await;
    assert!(matches!(
        session.pending,
        Some(Pending::Launch {
            step: Step::Do { .. },
            ..
        })
    ));
    // No queued input or control on this fixture until the receipt.
    session.dispatch().await;
    assert_eq!(session.doing.as_ref().map(|a| a.place), Some((2, 0)));
    session.said.0.clear();
    assert!(session.keeps().await);
}

fn call_for(tool: &str, worker: &str) -> Call {
    let direct = tool == "investigate_with_oracle";
    Call {
        owner: "phone".into(),
        token: "earlier".into(),
        thread_id: "thread".into(),
        key: None,
        asked: Asked {
            transcription_language: None,
            strategy: if direct {
                Strategy::DirectContact
            } else {
                Strategy::Operator
            },
            contact: if direct { worker } else { "desk" }.into(),
            direct_agent_id: None,
            thread_id: None,
            fresh: false,
            handoff: false,
            handoff_id: String::new(),
            vocabulary: None,
        },
    }
}

// Another missing receipt on this very thread. Its delegation becomes
// visible only at takeover, so a blanket recovery would announce it too.
async fn earlier_action(app: &App, call: &Call) -> String {
    let (earlier, _) = open(app, call).await;
    let before = app.clock.now_ms();
    with_memory(app, |memory| {
        let opened = earlier.opened();
        let args = json!({"agent":"worker","request":"Old report."});
        let row = memory
            .admission(opened, (1, 0), ("delegate_to_agent", &args), before)
            .unwrap();
        let id = threads::operation_id(opened.owner, &row.call_id, false);
        let saved = json!({"provider_session":"earlier","revision":1,"call_active_ms":before});
        memory.save(opened, &saved, before).unwrap();
        id
    })
    .await
    .unwrap()
}

// Seed earlier work in the book. Only the new request goes to the agent.
async fn previous_result(
    app: &App,
    worker: &crate::fleet::AgentRecord,
    operation: &str,
    before: i64,
) {
    let at = app.clock.now_ms();
    let mut held = app.oracle.delegations.lock().await;
    let book = held.as_mut().unwrap();
    let work = Work {
        delegation_id: operation,
        session: &worker.session,
        request: "Old report.",
        owner: "phone",
    };
    let agent = Agent {
        agent_id: &worker.agent_id,
        janitor: false,
    };
    let Taken::ToAdmit(old) = book.take(&work, Some(agent), false, before).unwrap() else {
        panic!("missing older work")
    };
    assert!(book.completed(&old.trace_id, operation, "Older answer.", at));
}

async fn unspoken_result(session: &mut Session<'_>, worker: &crate::fleet::AgentRecord) {
    let now = session.now();
    let app = session.app;
    previous_result(app, worker, "already-finished", now.wall_ms).await;
    with_memory(app, |memory| {
        let opened = session.opened();
        let owner = |_: &str| Some(opened.owner.to_owned());
        memory
            .link(opened, "already-finished", &owner, now.wall_ms)
            .unwrap();
    })
    .await
    .unwrap();
    session.machine.owns_and_checkpoint("already-finished", now);
}

async fn replace(
    first: &mut Session<'_>,
    voice: &mut Upstream,
    comes: mpsc::UnboundedReceiver<Came>,
    id: &str,
    already_handled: bool,
) {
    let (mut line, _carrier) = Line::new();
    let (stop, stopped) = mpsc::unbounded_channel();
    stop.send(()).unwrap();
    let (_desk, notices) = mpsc::unbounded_channel();
    assert_eq!(comes.is_empty(), already_handled);
    let ending = drive(first, &mut line, voice, stopped, comes, notices)
        .await
        .unwrap();
    assert!(matches!(ending, Ending::Replaced));
    assert!(first.came.is_closed());
    assert_eq!(first.machine.owned().contains(id), already_handled);
    first.end(&ending).await;
    assert!(first.doing.is_none() && first.said.0.is_empty());
    assert_eq!(first.pending.is_some(), already_handled);
}

async fn takeover(tool: &str, already_handled: bool) {
    let place =
        crate::unkept::at_the_port::place(&format!("oracle-takeover-{tool}-{already_handled}"));
    let mut app = place.app().await;
    let worker = app
        .fleet
        .create(CreateAgentRequest {
            name: "Worker".into(),
            backend: Some("scripted".into()),
            ..CreateAgentRequest::default()
        })
        .await
        .unwrap()
        .unwrap();
    let mut call = call_for(tool, &worker.session);
    if call.asked.strategy == Strategy::DirectContact {
        call.asked.direct_agent_id = Some(worker.agent_id.clone());
    }
    let before = app.clock.now_ms();
    let older = earlier_action(&app, &call).await;
    place.clock.advance_ms(RESUME_WITHIN_MS + 1);
    call.token = "original".into();
    let (mut first_voice, _first_peer) = voice(&mut app).await;
    let (mut first, mut comes) = open(&app, &call).await;
    if tool == "cancel_agent" {
        unspoken_result(&mut first, &worker).await;
    }
    launch(&mut first, &mut comes, tool).await;
    // Let the real worker return. Control whether the session has consumed
    // its receipt at the instant the replacement asks for the line.
    let done = comes.recv().await.unwrap();
    let id = threads::operation_id(
        "phone",
        &threads::call_id("thread", 2, 0),
        tool == "cancel_agent",
    );
    let Came::Done(answer) = &done else {
        panic!("missing tool receipt")
    };
    let receipt = answer.receipt.as_ref().unwrap();
    assert_eq!(receipt["operation_id"], id);
    assert!(matches!(
        receipt["status"].as_str(),
        Some("accepted" | "queued")
    ));
    let original = python::canonical(receipt);
    place.clock.advance_ms(RESUME_WITHIN_MS + 1);
    let at = app.clock.now_ms();
    // The fixture supplies both answers at the same time.
    previous_result(&app, &worker, &older, before).await;
    assert!(
        app.oracle
            .delegations
            .lock()
            .await
            .as_mut()
            .unwrap()
            .completed(&format!("oracle-{id}"), "new", "Current answer.", at)
    );
    if already_handled {
        first.came(done).await;
    } else {
        assert!(first.came.send(done).is_ok());
    }
    replace(&mut first, &mut first_voice, comes, &id, already_handled).await;
    let saved = with_memory(&app, |memory| {
        let rows = memory.begun();
        assert_eq!(rows.len(), 2);
        assert!(!rows[0].completed);
        assert_eq!(rows[1].result_json.as_ref(), Some(&original));
        memory.load(first.opened()).unwrap()
    })
    .await
    .unwrap();
    if tool == "cancel_agent" {
        assert_eq!(saved["call_work"], json!(["already-finished", id]));
        assert_eq!(saved["silenced_results"], json!(["already-finished"]));
    } else {
        assert_eq!(saved["call_work"], json!([id]));
    }
    assert_eq!(saved["call_active_ms"], at);
    assert_eq!(saved["results_sent"], json!([]));
    drop(first);

    call.token = "successor".into();
    check_successor(&mut app, &call, &older, &id).await;
    let member = app.member(&worker.session).unwrap();
    let log = member.agent.tail(20, Which::All).await.unwrap();
    let sent: Vec<_> = log
        .entries
        .iter()
        .filter_map(|row| match &row.entry {
            Entry::Message(m) => Some(m.client_id().to_owned()),
            _ => None,
        })
        .collect();
    assert_eq!(sent, [format!("oracle-{id}")]);
    assert!(member.agent.queue().await.unwrap().0.is_empty());
}

async fn check_successor(app: &mut App, call: &Call, older: &str, id: &str) {
    let (mut second_voice, mut peer) = voice(app).await;
    let (mut next, _) = open(app, call).await;
    assert!(next.machine.background().contains(older));
    assert!(!next.machine.background().contains(id));
    // Even the same provider request ID on the new socket cannot reroute
    // the words of the task the first socket already handed off.
    let request = json!({"type":"session.delegation.created","delegation":{"id":"first"}});
    let now = next.now();
    next.machine.voice(&request, &mut next.said, now);
    let wanted = next.machine.next_wanted().unwrap();
    next.route = Some(next.machine.route(&wanted));
    next.routed(Fed::Begin).await;
    assert!(next.route.is_none() && next.machine.begun().is_empty());

    let (line, _carrier) = Line::new();
    let (_stop, mut stopped) = mpsc::unbounded_channel();
    let mut announced = Vec::new();
    for _ in 0..2 {
        next.began -= Duration::from_secs(10);
        next.ticked().await;
        for output in std::mem::take(&mut next.said.0) {
            if !matches!(&output, Output::Voice(v) if v["type"] == "session.commentary.append") {
                continue;
            }
            let (write, parts) = take_readout(&next.machine, &mut next.buffered, &output).unwrap();
            assert!(
                next.deliver_readout(&line, &mut stopped, &mut second_voice, write, &parts)
                    .await
                    .unwrap()
            );
            let frame = peer.next().await.unwrap().unwrap();
            announced.push(serde_json::from_str::<Value>(frame.to_text().unwrap()).unwrap());
        }
    }
    assert_eq!(announced.len(), 1);
    assert_eq!(announced[0]["type"], "session.commentary.append");
    let text = announced[0]["content"].as_str().unwrap();
    assert!(text.contains("Current answer.") && !text.contains("Older answer."));
    with_memory(app, |memory| {
        let saved = memory.load(next.opened()).unwrap();
        assert_eq!(saved["results_sent"], json!([id]));
        assert_eq!(memory.begun().len(), 2);
        assert!(memory.begun().iter().all(|row| row.completed));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn oracle_takeover_recovers_an_admitted_unconsumed_receipt() {
    for (tool, already_handled) in [
        ("investigate_with_oracle", false),
        ("delegate_to_agent", false),
        ("cancel_agent", false),
        ("delegate_to_agent", true),
    ] {
        tokio::time::timeout(Duration::from_secs(15), takeover(tool, already_handled))
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn takeover_does_not_wait_for_an_unconfirmed_tool() {
    let place = crate::unkept::at_the_port::place("oracle-takeover-in-flight");
    let app = place.app().await;
    let call = call_for("delegate_to_agent", "worker");
    let (mut session, _comes) = open(&app, &call).await;
    let (worker, operation) = oneshot::channel();
    session.doing = Some(Launched {
        place: (1, 0),
        operation,
    });
    // An outstanding tool can still be holding the book as it awaits
    // admission. Teardown needs neither the book nor a reply in this case.
    let _transaction = app.oracle.delegations.lock().await;
    tokio::time::timeout(TAKES_OVER_WITHIN, session.end(&Ending::Replaced))
        .await
        .unwrap();
    drop(worker);
    let saved = with_memory(&app, |m| m.load(session.opened()).unwrap())
        .await
        .unwrap();
    assert_eq!(saved["call_work"], json!([]));
}
