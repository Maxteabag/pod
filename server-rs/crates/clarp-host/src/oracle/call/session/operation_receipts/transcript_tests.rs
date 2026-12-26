use super::*;

#[tokio::test]
async fn operator_persists_chat_authors_before_returning_transcript_words() {
    let place = crate::unkept::at_the_port::place("oracle-transcript-source");
    let app = place.app().await;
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
    let member = app.member(&worker.session).unwrap();
    // The same read gate must exclude a bound record even with an
    // explicit grant for ordinary speech.
    let mut bound = worker.clone();
    bound.cloud_speech = Some(true);
    bound.codex_provider = "own".into();
    assert!(bound.speaks_to_cloud());
    assert!(!tools::permits_transcript(&crate::fleet::Member {
        record: bound,
        agent: member.agent.clone(),
    }));
    let row = clarp_actor::ImportedRow {
        id: "old".into(),
        ts_ms: app.clock.now_ms() - 1,
        row: json!({"id":"old","role":"assistant","text":"OLD-CHAT","unread":false}),
    };
    member
        .agent
        .import("prior".into(), None, vec![row])
        .await
        .unwrap()
        .unwrap();
    // The separate live-call reader shares the fleet tool but has no
    // Oracle action and must not receive the private receipt metadata.
    let live =
        crate::oracle::live_read(&app, "phone", "read_agent_transcript", &worker.session, 1).await;
    assert_eq!(live["messages"][0]["text"], "OLD-CHAT");
    assert!(!live.to_string().contains(worker.agent_id.as_str()));
    for voice in ["ordinary", "gemini", "realtime", "eleven"] {
        dispatch_reads(&app, &worker, voice).await;
    }
}

fn ask(session: &mut Session<'_>, voice: &str) {
    let mut now = session.now();
    session.check_input = matches!(voice, "gemini" | "realtime");
    session.buffered = (voice != "ordinary").then(Vec::new);
    match voice {
        "ordinary" => {}
        "eleven" => session.machine.use_elevenlabs(),
        "gemini" => session.machine.use_gemini(),
        "realtime" => {
            session.machine.use_openai_realtime();
            let item = json!({"type":"oracle_v2.realtime_input","item_id":"speech"});
            session.machine.voice(&item, &mut session.said, now);
        }
        _ => panic!("unexpected voice"),
    }
    let words = json!({
        "type":"session.input_transcript.delta","source_item":"speech","delta":"Read the chat."
    });
    let request = json!({
        "type":"session.delegation.created","source_item":"speech","delegation":{"id":"read"}
    });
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
    assert!(matches!(
        session.gather(&mut route, quiet, &[], now),
        Step::Ask(_)
    ));
    session.route = Some(route);
}

async fn dispatch_reads(app: &App, worker: &crate::fleet::AgentRecord, voice: &str) {
    let mut call = call_for("read_agent_transcript", &worker.session);
    call.owner = format!("phone-{voice}");
    call.token = format!("socket-{voice}");
    call.thread_id = format!("thread-{voice}");
    let (mut session, mut comes) = open(app, &call).await;
    ask(&mut session, voice);
    let plan = json!({"output":[
        {"type":"function_call","name":"read_agent_transcript","arguments":r#"{"agent":"Worker"}"#},
        {"type":"function_call","name":"read_agent_messages","arguments":r#"{"agent":"Worker"}"#}
    ]});
    session.came(Came::Answer(Some((plan, Vec::new())))).await;
    if session.check_input {
        session.dispatch().await;
    }
    for count in 1..=2 {
        session.dispatch().await;
        assert!(session.doing.is_some());
        let done = tokio::time::timeout(Duration::from_secs(15), comes.recv())
            .await
            .unwrap()
            .unwrap();
        session.came(done).await;
        let recorded = comes.recv().await.unwrap();
        session.came(recorded).await;
        let Some(Pending::Receipt(receipt, _)) = &session.pending else {
            panic!("expected a completed chat read");
        };
        assert_eq!(receipt["messages"][0]["text"], "OLD-CHAT");
        assert!(!receipt.to_string().contains(worker.agent_id.as_str()));
        *app.oracle.threads.lock().await = None;
        with_memory(app, |memory| {
            let reads = memory.admissions(session.opened(), None).unwrap();
            assert_eq!(reads.len(), count);
            assert!(reads.iter().all(|row| row.completed));
            assert!(memory.told().is_empty() && memory.linked().is_empty());
            let sources = memory.transcript_sources(&call.thread_id);
            assert_eq!(sources.len(), 1);
            assert_eq!(sources.get(&worker.agent_id), Some(&1));
        })
        .await
        .unwrap();
        session.dispatch().await;
    }
    // Ordinary calls write individual appends. The adapters release
    // the combined response at the function's own finish hook.
    let now = session.now();
    let mut quotes = 0;
    for output in &session.said.0 {
        if let Some((write, parts)) = take_readout(&session.machine, &mut session.buffered, output)
        {
            assert_eq!(
                matches!(&write, ReadoutWrite::Function(_)),
                voice != "ordinary"
            );
            quotes += parts
                .iter()
                .filter(|part| part.to_string().contains("OLD-CHAT"))
                .count();
            session.machine.readout_written(&write, now);
        }
    }
    assert_eq!(quotes, 2, "{voice}");
}
