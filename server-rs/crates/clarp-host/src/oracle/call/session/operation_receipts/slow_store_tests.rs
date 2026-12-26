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
            .expect("the voice waits for the store");
    assert!(matches!(ending, Ok(Ending::Replaced)));
    session.end(&Ending::Replaced).await;
    let saved = with_memory(&app, |memory| memory.load(session.opened()).unwrap())
        .await
        .unwrap();
    assert_eq!(saved["fragments"][0]["text"], "Hello?");
}
