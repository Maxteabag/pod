//! The old socket can have a tool receipt in its queue when the replacement wins.
#![allow(clippy::unwrap_used)]

use super::*;
use clarp_actor::conversation::Which;
use clarp_kernel::conversation::Entry;
use clarp_kernel::oracle::conversation::RESUME_WITHIN_MS;
use clarp_kernel::oracle::delegations::{Agent, Asked as Work, Book, Status, Taken};
use clarp_protocol::requests::CreateAgentRequest;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{WebSocketStream, accept_async};

mod history_tests;
mod slow_store_tests;
mod transcript_tests;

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
    let at = app.clock.now_ms();
    // reached takes the new connection first. carried reconciles only
    // after it has the delegation snapshot under that new connection.
    with_memory(app, |memory| {
        let opening = Opening {
            owner: &call.owner,
            contact: &call.asked.contact,
            thread_id: None,
            connection: &call.token,
            fresh: false,
            new_id: &call.thread_id,
        };
        assert_eq!(memory.open(&opening, at).unwrap(), call.thread_id);
    })
    .await
    .unwrap();
    let book = delegations::all(app).await.unwrap();
    let machine = with_memory(app, |memory| {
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
                contact: &call.asked.contact,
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
        recorded: Recorded::default(),
        came,
        unkept: false,
        saving: None,
        looking: beside::Beside::default(),
        retired: RetiredInput::default(),
        mind: None,
    };
    (session, comes)
}

async fn launch(
    session: &mut Session<'_>,
    comes: &mut mpsc::UnboundedReceiver<Came>,
    tool: &str,
    bare_stop: bool,
) {
    let mut now = session.now();
    let text = if bare_stop {
        "Stop Worker."
    } else {
        "Check the report."
    };
    let words = json!({"type":"session.input_transcript.delta","delta":text});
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
    let step = session.gather(&mut route, quiet, &[], now);
    if session.call.asked.strategy == Strategy::Operator {
        assert!(matches!(step, Step::Ask(_)));
        let mut args = json!({"agent":"worker"});
        if !bare_stop {
            args["request"] = json!(text);
        }
        // Only the first of these actions may ever reach the agent.
        let plan = json!({"output":[
            {"type":"function_call","name":tool,"call_id":"one",
             "arguments":args.to_string()},
            {"type":"function_call","name":"delegate_to_agent","call_id":"two",
             "arguments":r#"{"agent":"worker","request":"Do more work."}"#}
        ]});
        session.route = Some(route);
        session.apply(Fed::Answer(&plan), &[]).await;
    } else {
        assert!(matches!(step, Step::Write(_)));
        assert!(session.admits(true).await);
        session.launch(route, step);
    }
    // A bare stop goes directly to Launch, without a provenance file.
    if !bare_stop {
        let written = comes.recv().await.unwrap();
        assert!(matches!(written, Came::Written(Some(_))));
        session.came(written).await;
    }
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
        binary_audio: false,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AtTakeover {
    Queued,
    Recorded,
    BareStop,
    Writing,
}

async fn replace(
    first: &mut Session<'_>,
    voice: &mut Upstream,
    comes: mpsc::UnboundedReceiver<Came>,
    id: &str,
    window: AtTakeover,
    original: Claimed,
) -> Claimed {
    let app = first.app;
    let call = first.call;
    let owner = &call.owner;
    let (stop, mut stopped) = mpsc::unbounded_channel();
    app.oracle.calls.runs(owner, stop.clone());
    let successor = app.oracle.calls.claim(app, owner);
    let release = async {
        // Put the actual takeover request back so drive sees both queues
        // ready on its first select, independent of task scheduling.
        stopped.recv().await.unwrap();
        stop.send(()).unwrap();
        let (mut line, _carrier) = Line::new();
        let (_desk, notices) = mpsc::unbounded_channel();
        let recorded = window == AtTakeover::Recorded;
        assert_eq!(comes.is_empty(), recorded || window == AtTakeover::Writing);
        let ending = drive(first, &mut line, voice, stopped, comes, notices)
            .await
            .unwrap();
        assert!(matches!(ending, Ending::Replaced));
        assert!(first.came.is_closed());
        assert_eq!(first.machine.owned().contains(id), recorded);
        first.end(&ending).await;
        assert!(first.doing.is_none() && first.said.0.is_empty());
        assert_eq!(first.pending.is_some(), recorded);
        drop(original);
    };
    let (claimed, ()) = tokio::join!(successor, release);
    claimed.unwrap()
}

async fn messages_sent(app: &App, session: &str) -> Vec<String> {
    let member = app.member(session).unwrap();
    let log = member.agent.tail(20, Which::All).await.unwrap();
    assert!(member.agent.queue().await.unwrap().0.is_empty());
    log.entries
        .iter()
        .filter_map(|row| match &row.entry {
            Entry::Message(m) => Some(m.client_id().to_owned()),
            _ => None,
        })
        .collect()
}

// The fixture supplies both answers at the same time and persists them
// before the successor reloads the two books from the fleet.
async fn answers(
    app: &App,
    worker: &crate::fleet::AgentRecord,
    older: &str,
    before: i64,
    operation: Option<&str>,
) {
    previous_result(app, worker, older, before).await;
    if let Some(id) = operation {
        let stored = app
            .fleet
            .kept_book("oracle-delegation", id.into())
            .await
            .unwrap()
            .unwrap();
        let confirmed: Delegation = serde_json::from_slice(&stored).unwrap();
        assert!(confirmed.status.active());
        assert_eq!(confirmed.owner_principal, "phone");
        assert_eq!(confirmed.agent_id, worker.agent_id);
        let mut held = app.oracle.delegations.lock().await;
        let book = held.as_mut().unwrap();
        let now = app.clock.now_ms();
        assert!(book.completed(&format!("oracle-{id}"), "new", "Current answer.", now));
    }
    delegations::all(app).await.unwrap();
}

async fn takeover(tool: &str, window: AtTakeover) {
    let place = crate::unkept::at_the_port::place(&format!("oracle-takeover-{tool}-{window:?}"));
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
    let claimed = app.oracle.calls.claim(&app, &call.owner).await.unwrap();
    let (mut first, mut comes) = open(&app, &call).await;
    if tool == "cancel_agent" {
        unspoken_result(&mut first, &worker).await;
    }
    let pause = (window == AtTakeover::Writing).then(|| {
        let (accepted, ready) = oneshot::channel();
        let (release, resume) = oneshot::channel();
        delegations::BEFORE_OPERATION_WRITE.set(Some((accepted, resume)));
        (ready, release)
    });
    let bare_stop = window == AtTakeover::BareStop;
    launch(&mut first, &mut comes, tool, bare_stop).await;
    let id = threads::operation_id(
        "phone",
        &threads::call_id("thread", 2, 0),
        tool == "cancel_agent",
    );
    let operation = (!bare_stop).then_some(id.as_str());
    place.clock.advance_ms(RESUME_WITHIN_MS + 1);
    let at = app.clock.now_ms();
    let mut original = None;
    let mut resume_write = None;
    if let Some((ready, release)) = pause {
        ready.await.unwrap();
        assert_eq!(
            messages_sent(&app, &worker.session).await,
            [format!("oracle-{id}")]
        );
        assert!(app.oracle.delegations.try_lock().is_err());
        assert!(
            app.fleet
                .kept_book("oracle-delegation", id.clone())
                .await
                .unwrap()
                .is_none()
        );
        // A correction after launch cannot change which action is
        // outstanding. Its revision is no longer the newest one.
        let more = json!({"type":"session.input_transcript.delta","delta":"One more thing."});
        let now = first.now();
        first.machine.voice(&more, &mut Said::default(), now);
        assert_eq!(first.machine.revision(), 3);
        resume_write = Some(release);
    } else {
        let done = comes.recv().await.unwrap();
        let Came::Done(answer) = &done else {
            panic!("missing tool receipt")
        };
        let receipt = answer.receipt.as_ref().unwrap();
        if bare_stop {
            assert_eq!(answer.left.as_deref(), Some(worker.session.as_str()));
            assert_eq!(receipt["cancelled"], true);
            assert!(receipt.get("operation_id").is_none());
        } else {
            assert_eq!(receipt["operation_id"], id);
            assert!(matches!(
                receipt["status"].as_str(),
                Some("accepted" | "queued")
            ));
        }
        original = Some(python::canonical(receipt));
        answers(&app, &worker, &older, before, operation).await;
        if window == AtTakeover::Recorded {
            first.came(done).await;
            let recorded = comes.recv().await.unwrap();
            first.came(recorded).await;
        } else {
            assert!(first.came.send(done).is_ok());
        }
    }
    // A different worker can already have the book after this stop
    // returned. Release must still beat the same-phone claim deadline.
    let busy = if tool == "cancel_agent" && resume_write.is_none() {
        Some(app.oracle.delegations.lock().await)
    } else {
        None
    };
    let successor = replace(&mut first, &mut first_voice, comes, &id, window, claimed).await;
    drop(busy);
    let saved = with_memory(&app, |memory| {
        let rows = memory.begun();
        assert_eq!(rows.len(), 2);
        assert!(!rows[0].completed);
        assert_eq!(rows[1].result_json, original);
        assert_eq!(rows[1].completed, original.is_some());
        memory.load(first.opened()).unwrap()
    })
    .await
    .unwrap();
    let mut expected = Vec::new();
    if tool == "cancel_agent" {
        expected.push("already-finished");
        if original.is_some() {
            assert_eq!(saved["silenced_results"], json!(["already-finished"]));
        }
    }
    if !bare_stop && original.is_some() {
        expected.push(&id);
    }
    assert_eq!(saved["call_work"], json!(expected));
    assert_eq!(
        saved.get("pending_operation").is_some(),
        resume_write.is_some()
    );
    assert_eq!(saved["call_active_ms"], at);
    assert_eq!(saved["results_sent"], json!([]));
    drop(first);

    // The old claim and both receipt receivers are gone before the
    // suspended worker can publish its accepted operation.
    if let Some(release) = resume_write {
        release.send(()).unwrap();
        answers(&app, &worker, &older, before, operation).await;
        place.clock.advance_ms(RESUME_WITHIN_MS);
    }
    call.token = "successor".into();
    check_successor(&mut app, &call, &older, operation, tool == "cancel_agent").await;
    drop(successor);
    // A second immediate reopen must respect the actual write cursor
    // and the stop, even though all the same book rows are still present.
    call.token = "again".into();
    let _claimed = app.oracle.calls.claim(&app, &call.owner).await.unwrap();
    let (mut again, _) = open(&app, &call).await;
    again.began -= Duration::from_secs(10);
    again.ticked().await;
    assert!(again.machine.next_readout().is_none());
    assert!(again.machine.pending().next().is_none());
    let sent = messages_sent(&app, &worker.session).await;
    assert_eq!(sent, operation.map(|id| format!("oracle-{id}")).as_slice());
}

async fn check_successor(
    app: &mut App,
    call: &Call,
    older: &str,
    operation: Option<&str>,
    stopped_agent: bool,
) {
    let (mut second_voice, mut peer) = voice(app).await;
    let (mut next, _) = open(app, call).await;
    assert!(next.machine.opening_answered());
    assert!(next.machine.background().contains(older));
    if let Some(id) = operation {
        assert!(next.machine.owned().contains(id));
        assert!(!next.machine.background().contains(id));
    }
    if stopped_agent {
        assert!(next.machine.owned().contains("already-finished"));
        assert!(!next.machine.background().contains("already-finished"));
        assert!(next.machine.results_seen().contains("already-finished"));
    }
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
    assert_eq!(announced.len(), operation.as_slice().len());
    if let Some(announcement) = announced.first() {
        assert_eq!(announcement["type"], "session.commentary.append");
        let text = announcement["content"].as_str().unwrap();
        assert!(text.contains("Current answer.") && !text.contains("Older answer."));
    }
    with_memory(app, |memory| {
        let saved = memory.load(next.opened()).unwrap();
        assert!(saved.get("pending_operation").is_none());
        if stopped_agent {
            assert_eq!(saved["silenced_results"], json!(["already-finished"]));
        }
        assert_eq!(saved["results_sent"], json!(operation.as_slice()));
        assert_eq!(memory.begun().len(), 2);
        assert!(memory.begun().iter().all(|row| row.completed));
    })
    .await
    .unwrap();
    next.end(&Ending::Replaced).await;
}

#[tokio::test]
async fn oracle_takeover_recovers_an_admitted_unconsumed_receipt() {
    for (tool, window) in [
        ("investigate_with_oracle", AtTakeover::Queued),
        ("delegate_to_agent", AtTakeover::Queued),
        ("cancel_agent", AtTakeover::Queued),
        ("delegate_to_agent", AtTakeover::Recorded),
    ] {
        tokio::time::timeout(Duration::from_secs(15), takeover(tool, window))
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn oracle_takeover_preserves_a_bare_stop_with_an_unread_result() {
    tokio::time::timeout(
        Duration::from_secs(15),
        takeover("cancel_agent", AtTakeover::BareStop),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn oracle_takeover_recovers_only_the_operation_still_being_written() {
    for tool in [
        "investigate_with_oracle",
        "delegate_to_agent",
        "cancel_agent",
    ] {
        tokio::time::timeout(Duration::from_secs(15), takeover(tool, AtTakeover::Writing))
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn takeover_does_not_wait_for_an_unconfirmed_tool() {
    let place = crate::unkept::at_the_port::place("oracle-takeover-in-flight");
    let app = place.app().await;
    let mut call = call_for("delegate_to_agent", "worker");
    let (mut session, _comes) = open(&app, &call).await;
    let now = session.now();
    let words = json!({"type":"session.input_transcript.delta","delta":"Unconfirmed."});
    session.machine.voice(&words, &mut session.said, now);
    let args = json!({"agent":"worker","request":"Unconfirmed."});
    let name = "delegate_to_agent";
    let call_id = with_memory(&app, |memory| {
        memory
            .admission(session.opened(), (1, 0), (name, &args), app.clock.now_ms())
            .unwrap()
            .call_id
            .clone()
    })
    .await
    .unwrap();
    let (worker, operation) = oneshot::channel();
    session.doing = Some(Launched {
        place: (1, 0),
        operation,
        pending: threads::PendingOperation::launched(name, &call_id, &args),
    });
    // An outstanding tool can still be holding the book as it awaits
    // admission. Teardown needs neither the book nor a reply in this case.
    let transaction = app.oracle.delegations.lock().await;
    tokio::time::timeout(Duration::from_secs(3), session.end(&Ending::Replaced))
        .await
        .unwrap();
    drop(worker);
    let saved = with_memory(&app, |m| m.load(session.opened()).unwrap())
        .await
        .unwrap();
    assert_eq!(saved["call_work"], json!([]));
    assert!(saved.get("pending_operation").is_some());
    drop(transaction);
    drop(session);
    call.token = "successor".into();
    let (next, _) = open(&app, &call).await;
    assert!(next.machine.owned().is_empty());
    with_memory(&app, |memory| {
        assert!(!memory.begun()[0].completed);
        assert!(memory.linked().is_empty());
        let saved = memory.load(next.opened()).unwrap();
        assert!(saved.get("pending_operation").is_none());
        assert_eq!(saved["call_work"], json!([]));
    })
    .await
    .unwrap();
}

mod ownership_tests;

async fn a_worker(app: &App) -> crate::fleet::AgentRecord {
    let asked = CreateAgentRequest {
        name: "Worker".into(),
        backend: Some("scripted".into()),
        ..CreateAgentRequest::default()
    };
    app.fleet.create(asked).await.unwrap().unwrap()
}

/// A call that is resumed between two turns, when it may announce a waiting question.
async fn resumed<'a>(
    app: &'a App,
    call: &'a mut Call,
) -> (Session<'a>, mpsc::UnboundedReceiver<Came>) {
    call.key = Some("fixture".into());
    let (prior, _) = open(app, call).await;
    let at = app.clock.now_ms();
    with_memory(app, |memory| {
        memory.save(prior.opened(), &json!({"call_active_ms":at}), at)
    })
    .await
    .unwrap()
    .unwrap();
    drop(prior);
    call.token = "resumed".into();
    let (mut session, events) = open(app, call).await;
    assert!(session.machine.opening_answered());
    session.began -= Duration::from_secs(10);
    (session, events)
}

/// Everything the voice was told.
fn voiced(session: &Session<'_>) -> String {
    let told = session.said.0.iter().filter_map(|event| match event {
        Output::Voice(value) => Some(value.to_string()),
        _ => None,
    });
    told.collect()
}

/// A card in the Host's own words tells how somebody is reached. The voice runs at somebody's
/// service, and hears of it whom it is about by name.
#[tokio::test]
async fn a_call_tells_of_a_card_by_name() {
    use crate::janitors::reading::tests::{goes_by_name, of_somebody};
    let place = crate::unkept::at_the_port::place("oracle-card-by-name");
    let app = place.app().await;
    let worker = app.member(&a_worker(&app).await.session).unwrap();
    let asks = library::Want::Request(Box::new(of_somebody()), None);
    library::publish_request(&app, &worker, asks).await.unwrap();
    let mut call = call_for("delegate_to_agent", &worker.record.session);
    let (mut session, _events) = resumed(&app, &mut call).await;
    session.ticked().await;
    goes_by_name(&voiced(&session));
}

#[tokio::test]
async fn personal_call_leaves_janitor_questions_in_updates_but_announces_ordinary_ones() {
    let place = crate::unkept::at_the_port::place("oracle-quiet-janitor");
    let app = place.app().await;
    crate::janitors::install(&app, &[clarp_kernel::goals::keeper::ROLE.into()])
        .await
        .unwrap();
    let worker = a_worker(&app).await;
    let directory = app.fleet.directory();
    let janitor = directory.janitor("clarp-goal-keeper").unwrap();
    let request = json!({"question":"QUIET-QUESTION"});
    library::asked_of(&app, janitor, request.as_object().unwrap())
        .await
        .unwrap();
    assert_eq!(
        library::inbox(&app, Side::Owner, true, false)["items"][0]["question"],
        "QUIET-QUESTION"
    );

    let mut call = call_for("delegate_to_agent", &worker.session);
    let (mut session, _events) = resumed(&app, &mut call).await;
    session.ticked().await;
    assert!(
        !session
            .said
            .0
            .iter()
            .any(|event| matches!(event, Output::Voice(_)))
    );

    let ordinary = json!({"session":worker.session, "question":"ORDINARY-QUESTION"});
    library::request(&app, ordinary.as_object().unwrap())
        .await
        .unwrap();
    session.began -= Duration::from_secs(10);
    session.ticked().await;
    let voice = voiced(&session);
    assert!(
        voice.contains("ORDINARY-QUESTION") && !voice.contains("QUIET-QUESTION"),
        "{voice}"
    );
}
