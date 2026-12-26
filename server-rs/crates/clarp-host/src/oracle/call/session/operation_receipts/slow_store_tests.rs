use super::*;
use futures_util::SinkExt as _;

/// The store of a busy computer can stand still for half a minute. The voice of a call is
/// heard all the while, and what was said is kept when the store goes on.
#[tokio::test]
async fn the_voice_is_heard_while_the_store_stands_still() {
    let place = crate::unkept::at_the_port::place("oracle-slow-store");
    let mut app = place.app().await;
    let (mut voice, mut peer) = voice(&mut app).await;
    let call = call_for("delegate_to_agent", "worker");
    let (mut session, comes) = open(&app, &call).await;
    let (mut line, mut carrier) = Line::new();
    let (stop, stopped) = mpsc::unbounded_channel();
    let (_tells, handoffs) = mpsc::unbounded_channel();

    let stuck = app.oracle.threads.lock().await;
    let loud = python::b64encode(&[0xE8, 0x03].repeat(960));
    for event in [
        json!({"type":"session.input_transcript.delta","event_id":"words","delta":"Hello?"}),
        json!({"type":"session.output_audio.delta","event_id":"sound","delta":loud}),
    ] {
        let event = Message::text(event.to_string());
        peer.send(event).await.unwrap();
    }
    let heard = async {
        while let Some(told) = carrier.told.recv().await {
            if matches!(&told, Told::Text(text) if text.contains("session.output_audio.delta")) {
                break;
            }
        }
        // Only now does the store go on, and only then does the call end.
        drop(stuck);
        stop.send(()).unwrap();
    };
    let run = drive(
        &mut session,
        &mut line,
        &mut voice,
        stopped,
        comes,
        handoffs,
    );
    let (ending, ()) =
        tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(run, heard) })
            .await
            .unwrap();
    assert!(matches!(ending, Ok(Ending::Replaced)));
    session.end(&Ending::Replaced).await;
    let saved = with_memory(&app, |memory| memory.load(session.opened()).unwrap())
        .await
        .unwrap();
    assert_eq!(saved["fragments"][0]["text"], "Hello?");
}

/// Every tick of a call looks at what was handed off in it, and waited there for the book and
/// for each agent in it: one that a slow disk held stopped the sound of every such call.
#[tokio::test]
async fn the_voice_is_heard_while_the_book_of_the_handoffs_stands_still() {
    let place = crate::unkept::at_the_port::place("oracle-slow-book");
    let mut app = place.app().await;
    let (mut voice, mut peer) = voice(&mut app).await;
    let call = call_for("delegate_to_agent", "worker");
    let (mut session, comes) = open(&app, &call).await;
    let now = session.now();
    session.machine.owns_and_checkpoint("handed-off", now);
    let (mut line, mut carrier) = Line::new();
    let (stop, stopped) = mpsc::unbounded_channel();
    let (_tells, handoffs) = mpsc::unbounded_channel();

    let stuck = app.oracle.delegations.lock().await;
    let heard = async {
        // Several ticks have come to the book by now.
        tokio::time::sleep(Duration::from_secs(1)).await;
        let loud = python::b64encode(&[0xE8, 0x03].repeat(960));
        let sound = json!({"type":"session.output_audio.delta","event_id":"sound","delta":loud});
        peer.send(Message::text(sound.to_string())).await.unwrap();
        while let Some(told) = carrier.told.recv().await {
            if matches!(&told, Told::Text(text) if text.contains("session.output_audio.delta")) {
                break;
            }
        }
        // Only now does the book open, and only then does the call end.
        drop(stuck);
        stop.send(()).unwrap();
    };
    let run = drive(
        &mut session,
        &mut line,
        &mut voice,
        stopped,
        comes,
        handoffs,
    );
    let (ending, ()) =
        tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(run, heard) })
            .await
            .unwrap();
    assert!(matches!(ending, Ok(Ending::Replaced)));
    session.end(&Ending::Replaced).await;
}

/// What was handed off is held against its agent whenever the book is looked at. One agent
/// that could not say refused every hand-off and every result of all the others.
#[tokio::test]
async fn an_agent_that_cannot_answer_leaves_the_others_work_as_it_is() {
    let place = crate::unkept::at_the_port::place("oracle-shut-agent");
    let app = place.app().await;
    let asked = CreateAgentRequest {
        name: "Worker".into(),
        backend: Some("scripted".into()),
        ..CreateAgentRequest::default()
    };
    let shut = app.fleet.create(asked).await.unwrap().unwrap();
    assert!(delegations::all(&app).await.unwrap().is_empty());
    let now = app.clock.now_ms();
    {
        let mut held = app.oracle.delegations.lock().await;
        let work = Work {
            delegation_id: "with-the-shut-one",
            session: &shut.session,
            request: "A report.",
            owner: "phone",
        };
        let agent = Agent {
            agent_id: &shut.agent_id,
            janitor: false,
        };
        let taken = held
            .as_mut()
            .unwrap()
            .take(&work, Some(agent), false, now)
            .unwrap();
        assert!(matches!(taken, Taken::ToAdmit(_)));
    }
    let member = app.member(&shut.session).unwrap();
    assert!(member.agent.close(Duration::from_secs(5)));
    assert!(member.agent.fate("any".into()).await.is_err());

    let rows = delegations::all(&app).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].status.active());
}
