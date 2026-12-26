use futures_util::stream;
use std::future::{pending, ready};

use super::super::{ToCall, handoffs::CallLine};
use super::*;

fn text(s: &str) -> Heard {
    Heard::Text(s.to_owned())
}

fn pcm() -> Heard {
    text(r#"{"type":"session.input_audio.append","audio":"AAA="}"#)
}

#[tokio::test]
async fn an_interrupt_behind_pcm_and_a_provider_onset_both_precede_dispatch() {
    let (mut line, carrier) = Line::new();
    let interrupt = text(r#"{"type":"oracle_v2.interrupt"}"#);
    let onset = Message::text(r#"{"type":"input_audio_buffer.speech_started","item_id":"b"}"#);
    for _ in 0..130 {
        carrier.heard.said(pcm()).unwrap();
    }
    carrier.heard.said(interrupt.clone()).unwrap();
    let input = (0..130)
        .map(|_| Ok::<_, ()>(Message::text("{}")))
        .chain([Ok(onset.clone())]);
    let mut events = stream::iter(input).chain(stream::pending());
    let mut batch = PendingInput::snapshot(&line, &mut events).unwrap();
    // Later audio cannot starve an already pending action.
    let mut voice = Vec::new();
    let mut phone = Vec::new();
    while !batch.finished() {
        if batch.has_voice() {
            voice.push(batch.take_voice().unwrap());
        }
        if batch.has_phone() {
            phone.push(line.heard().await.unwrap());
            batch.took_phone();
            carrier.heard.said(pcm()).unwrap();
        }
    }
    assert_eq!(phone.last(), Some(&interrupt));
    assert_eq!(voice.last(), Some(&onset));
    assert_eq!(line.waiting(), 131);
}

#[tokio::test]
async fn a_control_arriving_during_the_last_write_extends_only_through_that_control() {
    for command in [
        r#"{"type":"oracle_v2.interrupt"}"#,
        r#"{"type":"oracle_v2.int\u0065rrupt"}"#,
        r#"{"type":"session.close"}"#,
        r#"{"type":"oracle_v2.input_ended"}"#,
    ] {
        let (mut line, carrier) = Line::new();
        carrier.heard.said(pcm()).unwrap();
        let mut initial = stream::pending::<Result<Message, ()>>();
        let mut batch = PendingInput::snapshot(&line, &mut initial).unwrap();
        assert_eq!(line.heard().await, Some(pcm()));
        batch.took_phone();
        let onset = Message::text(r#"{"type":"input_audio_buffer.speech_started"}"#);
        let mut updates = stream::iter([Ok::<_, ()>(onset.clone())]).chain(stream::pending());
        let (_stop, mut stopped) = mpsc::unbounded_channel();
        connected(&line, &mut stopped, async {
            // The carrier continues to publish while an upstream write
            // is outstanding. The same write elicited a provider onset.
            tokio::task::yield_now().await;
            carrier.heard.said(pcm()).unwrap();
            carrier.heard.said(text(command)).unwrap();
            carrier.heard.said(pcm()).unwrap();
            Ok(())
        })
        .await
        .unwrap();
        assert!(batch.finished());
        assert!(batch.refresh(&mut line, &mut updates).unwrap());
        assert_eq!(batch.take_voice(), Some(onset));
        assert_eq!(line.waiting(), 3);
        for expected in [pcm(), text(command)] {
            assert!(batch.has_phone());
            assert_eq!(line.heard().await, Some(expected));
            batch.took_phone();
        }
        assert!(batch.finished());
        carrier.heard.said(pcm()).unwrap();
        assert!(!batch.refresh(&mut line, &mut updates).unwrap());
        assert_eq!(line.waiting(), 2);
        for _ in 0..2 {
            assert_eq!(line.heard().await, Some(pcm()));
        }
        assert_eq!(line.waiting(), 0);
    }
}

#[tokio::test]
async fn rollback_discards_pre_hold_pcm_and_done_but_preserves_controls_and_fresh_audio() {
    let (mut line, carrier) = Line::new();
    let (desk, mut tells) = CallLine::new(Some(line.markers()));
    let mut retired = RetiredInput::default();
    let done = text(r#"{"type":"oracle_v2.input_ended"}"#);
    let pause = text(r#"{"type":"oracle_v2.interrupt"}"#);
    let preferences = text(r#"{"type":"oracle_v2.preferences","earcons":false}"#);
    let close = text(r#"{"type":"session.close"}"#);
    let fresh = text(r#"{"type":"session.input_audio.append","audio":"6AM="}"#);
    let send = |frame| assert_eq!(carrier.heard.said(frame), Ok(()));
    send(pcm());
    send(pause.clone());
    desk.send(ToCall::Hold);
    send(Heard::Bytes(vec![]));
    send(pcm());
    send(done.clone());
    send(preferences.clone());
    send(close.clone());
    desk.send(ToCall::Resume);
    // Both controls are still unread when the phone resumes capturing.
    send(fresh.clone());
    send(done.clone());
    assert_eq!(line.waiting(), 9);
    // The final dispatch check may have staged both handoff markers
    // together with their PCM. Only a read may advance those prefixes.
    assert_eq!(line.through_pending(|frame| frame == &pause), 2);
    assert_eq!(line.through_pending(|frame| frame == &close), 7);
    assert_eq!(line.waiting(), 9);
    for expected in [ToCall::Hold, ToCall::Resume] {
        let Ok((what, boundary)) = tells.try_recv() else {
            panic!("missing handoff control");
        };
        assert_eq!(what, expected);
        assert!(boundary.is_some());
        retired.through(boundary);
    }
    let mut valid = Vec::new();
    while line.waiting() > 0 {
        let Some(Some(event)) = line.heard().now_or_never() else {
            panic!("a queued frame should be readable after resume");
        };
        if !retired.discard(&event) {
            valid.push(event);
        }
    }
    assert_eq!(
        valid,
        vec![pause, Heard::Bytes(vec![]), preferences, close, fresh, done]
    );
}

#[tokio::test]
async fn a_handoff_retires_binary_and_json_microphone_packets_at_the_same_boundary() {
    let (mut line, carrier) = Line::new();
    let mut retired = RetiredInput::default();
    let raw = Heard::Bytes(vec![1, 2, 3, 4]);
    for frame in [raw.clone(), pcm()] {
        carrier.heard.said(frame).unwrap();
    }
    retired.through(Some(line.markers().mark()));
    carrier.heard.said(raw.clone()).unwrap();
    assert!(retired.discard(&line.heard().await.unwrap()));
    assert!(retired.discard(&line.heard().await.unwrap()));
    let fresh = line.heard().await.unwrap();
    assert_eq!(fresh, raw);
    assert!(!retired.discard(&fresh));
    assert!(super::super::pcm::incoming(fresh.clone(), false).is_none());
    assert!(super::super::pcm::incoming(fresh, true).is_some());
}

#[tokio::test]
async fn rollback_racing_a_phone_read_leaves_the_first_fresh_frame_in_place() {
    let (mut line, carrier) = Line::new();
    let (desk, mut tells) = CallLine::new(Some(line.markers()));
    let mut retired = RetiredInput::default();
    assert_eq!(carrier.heard.said(pcm()), Ok(()));
    desk.send(ToCall::Resume);
    assert_eq!(carrier.heard.said(pcm()), Ok(()));
    // A late confirmation after a prepare timeout can repeat Resume.
    desk.send(ToCall::Resume);
    let done = text(r#"{"type":"oracle_v2.input_ended"}"#);
    assert_eq!(carrier.heard.said(done.clone()), Ok(()));

    // A frame taken while held does not count against later input.
    assert_eq!(line.heard().now_or_never(), Some(Some(pcm())));
    for _ in 0..2 {
        // The boundary survives cancellation of the read future.
        assert_eq!(line.heard().now_or_never(), None);
    }
    assert_eq!(line.waiting(), 2);
    let Ok((ToCall::Resume, boundary)) = tells.try_recv() else {
        panic!("missing resume");
    };
    retired.through(boundary);
    let Ok((ToCall::Resume, duplicate)) = tells.try_recv() else {
        panic!("missing late confirmation");
    };
    // The already resumed session ignores this notice. Its marker
    // cannot block Done or extend the earlier prefix over fresh PCM.
    drop(duplicate);
    for expected in [pcm(), done] {
        let Some(Some(event)) = line.heard().now_or_never() else {
            panic!("lost a queued frame");
        };
        assert_eq!(event, expected);
        assert!(!retired.discard(&event));
    }
    drop(carrier);
    assert_eq!(line.heard().now_or_never(), Some(None));
}

#[tokio::test]
async fn disconnection_or_overflow_prevents_a_partial_snapshot_from_authorizing_work() {
    let (line, _carrier) = Line::new();
    let mut closed = stream::iter([Ok::<_, ()>(Message::Close(None))]);
    let mut batch = PendingInput::snapshot(&line, &mut closed).unwrap();
    assert!(!batch.finished());
    assert!(matches!(batch.take_voice(), Some(Message::Close(_))));
    let mut always_ready = stream::repeat(Ok::<_, ()>(Message::text("")));
    assert!(PendingInput::snapshot(&line, &mut always_ready).is_err());
}

#[tokio::test]
async fn late_phone_transfers_and_unread_go_away_cancellations_are_not_lost() {
    let (line, carrier) = Line::new();
    let (_stop, mut stopped) = mpsc::unbounded_channel();
    let expired = tokio::time::Instant::now();
    assert_eq!(
        connected_by::<()>(&line, &mut stopped, Some(expired), async {
            panic!("an expired transfer must not start")
        })
        .await,
        Err(Disconnected::Provider)
    );
    let future = tokio::time::Instant::now() + Duration::from_secs(2);
    assert_eq!(
        connected_by(&line, &mut stopped, Some(future), ready(Ok(5))).await,
        Ok(5)
    );
    carrier.heard.said(pcm()).unwrap();
    let mut initial = stream::pending::<Result<Message, ()>>();
    let mut batch = Some(PendingInput::snapshot(&line, &mut initial).unwrap());
    let cancelled = Message::text(r#"{"toolCallCancellation":{"ids":["late"]}}"#);
    let mut late = stream::iter([Ok::<_, ()>(cancelled.clone())]).chain(stream::pending());
    assert!(!PendingInput::before_departure(&mut batch, &mut late).unwrap());
    assert!(!PendingInput::before_departure(&mut batch, &mut late).unwrap());
    assert_eq!(batch.as_mut().unwrap().take_voice(), Some(cancelled));
    assert!(batch.as_ref().unwrap().has_phone());
    assert!(PendingInput::before_departure(&mut batch, &mut late).unwrap());
}

#[tokio::test]
async fn stopping_or_losing_a_call_cancels_a_stalled_transfer() {
    let (line, carrier) = Line::new();
    let (stop, mut stopped) = mpsc::unbounded_channel();
    assert_eq!(connected(&line, &mut stopped, ready(Ok(7))).await, Ok(7));
    assert_eq!(
        transfer_until::<()>(&line, &mut stopped, pending(), Duration::ZERO).await,
        Err(Disconnected::Provider)
    );
    stop.send(()).unwrap();
    assert_eq!(
        connected::<()>(&line, &mut stopped, pending()).await,
        Err(Disconnected::Replaced)
    );
    assert!(!line.disconnected());
    {
        let mut half_written = std::pin::pin!(connected::<()>(&line, &mut stopped, pending()));
        assert!(half_written.as_mut().now_or_never().is_none());
        drop(carrier);
        assert_eq!(half_written.await, Err(Disconnected::Phone));
    }
    assert!(line.disconnected());
    assert_eq!(
        connected::<()>(&line, &mut stopped, async {
            panic!("nothing is written for a phone that has left")
        })
        .await,
        Err(Disconnected::PhoneBefore)
    );
}

#[tokio::test]
async fn an_automatic_read_waits_for_a_late_cut_but_never_for_plain_capture() {
    let (mut line, carrier) = Line::new();
    let mut empty = stream::pending::<Result<Message, ()>>();
    let mut batch = None;
    carrier.heard.said(pcm()).unwrap();
    assert!(!PendingInput::before_readout(&mut batch, &mut line, &mut empty).unwrap());
    assert!(batch.is_none());
    let cut = text(r#"{"type":"oracle_v2.interrupt"}"#);
    carrier.heard.said(cut.clone()).unwrap();
    carrier.heard.said(pcm()).unwrap();
    let cancellation = Message::text(r#"{"toolCallCancellation":{"ids":["unread"]}}"#);
    let mut ready = stream::iter([Ok::<_, ()>(cancellation.clone())]).chain(stream::pending());
    assert!(PendingInput::before_readout(&mut batch, &mut line, &mut ready).unwrap());
    assert!(PendingInput::before_readout(&mut batch, &mut line, &mut empty).unwrap());
    let mut waiting = batch.unwrap();
    assert_eq!(waiting.take_voice(), Some(cancellation));
    for expected in [pcm(), cut] {
        assert!(waiting.has_phone());
        assert_eq!(line.heard().await, Some(expected));
        waiting.took_phone();
    }
    assert!(waiting.finished());
    assert!(!waiting.refresh(&mut line, &mut empty).unwrap());
    assert_eq!(line.heard().await, Some(pcm()));
}

#[tokio::test]
async fn an_interrupt_retires_the_buffered_provider_suffix_before_new_input() {
    let (mut line, carrier) = Line::new();
    let usage = Message::text(r#"{"usageMetadata":{}}"#);
    let words = Message::text(r#"{"serverContent":{"inputTranscription":{"text":"archive"}}}"#);
    let tool = Message::text(r#"{"toolCall":{"functionCalls":[{"id":"old"}]}}"#);
    let cut = text(r#"{"type":"oracle_v2.interrupt"}"#);
    carrier.heard.said(cut.clone()).unwrap();
    carrier.heard.said(pcm()).unwrap();
    let mut initial =
        stream::iter([Ok::<_, ()>(usage.clone()), Ok(words.clone())]).chain(stream::pending());
    let mut pending = Some(PendingInput::snapshot(&line, &mut initial).unwrap());
    let batch = pending.as_mut().unwrap();
    assert_eq!(batch.take_voice(), Some(usage));
    assert_eq!(line.heard().await, Some(cut));
    batch.took_phone();
    let mut late = stream::iter([Ok::<_, ()>(tool.clone())]).chain(stream::pending());
    PendingInput::retire(&mut pending, &mut late).unwrap();
    let batch = pending.as_mut().unwrap();
    assert!(!batch.has_phone());
    assert_eq!(batch.take_voice(), Some(words));
    assert!(!batch.has_phone());
    assert_eq!(batch.take_voice(), Some(tool));
    assert!(batch.has_phone());
    assert_eq!(line.heard().await, Some(pcm()));
    batch.took_phone();
    assert!(batch.finished());
}

#[tokio::test]
async fn a_setup_marker_does_not_consume_a_later_handshake_or_controls() {
    let (mut line, carrier) = Line::new();
    let preference = text(r#"{"type":"oracle_v2.preferences","earcons":false}"#);
    carrier.heard.said(pcm()).unwrap();
    carrier.heard.said(preference.clone()).unwrap();
    // The provider wins the select before the phone's first packet.
    let mut pre = RetiredInput::default();
    pre.through(Some(line.markers().mark()));
    carrier.heard.said(pcm()).unwrap();
    let mut handoff = RetiredInput::default();
    handoff.through(Some(line.markers().mark()));
    carrier.heard.said(pcm()).unwrap();
    assert!(pre.discard(&line.heard().await.unwrap()));
    let control = line.heard().await.unwrap();
    assert_eq!(control, preference);
    assert!(!pre.discard(&control));
    assert!(!handoff.discard(&control));
    let between = line.heard().await.unwrap();
    assert!(!pre.discard(&between));
    assert!(handoff.discard(&between));
    let fresh = line.heard().await.unwrap();
    assert!(!pre.discard(&fresh));
    assert!(!handoff.discard(&fresh));
}

#[tokio::test]
async fn successive_refreshes_have_one_budget_and_service_the_phone() {
    let (mut line, carrier) = Line::new();
    let mut batch = PendingInput::default();
    let packet = Message::text("x".repeat(line::WAITING_MOST / 32));
    for _ in 0..31 {
        let mut audio = stream::iter([Ok::<_, ()>(packet.clone())]).chain(stream::pending());
        carrier.heard.said(pcm()).unwrap();
        assert!(batch.refresh(&mut line, &mut audio).unwrap());
        assert_eq!(batch.take_voice(), Some(packet.clone()));
        assert!(batch.has_phone());
        assert_eq!(line.heard().await, Some(pcm()));
        batch.took_phone();
    }
    let mut last = stream::iter([Ok::<_, ()>(packet)]).chain(stream::pending());
    assert_eq!(
        batch.refresh(&mut line, &mut last),
        Err(Disconnected::Provider)
    );
    let mut waiting = PendingInput {
        deadline: Some(tokio::time::Instant::now()),
        ..PendingInput::default()
    };
    assert_eq!(
        waiting.refresh(&mut line, &mut last),
        Err(Disconnected::Provider)
    );
}

#[tokio::test]
async fn a_managed_text_turn_and_explicit_end_are_bound_to_their_queue_side() {
    let (mut line, carrier) = Line::new();
    let old = text(r#"{"type":"session.input_text.append","text":"old"}"#);
    let end = text(r#"{"type":"session.input_audio.end"}"#);
    let new = text(r#"{"type":"session.input_text.append","text":"new"}"#);
    carrier.heard.said(old.clone()).unwrap();
    carrier.heard.said(end.clone()).unwrap();
    let mut retired = RetiredInput::default();
    retired.through(Some(line.markers().mark()));
    carrier.heard.said(new.clone()).unwrap();
    carrier.heard.said(pcm()).unwrap();
    assert_eq!(PendingInput::controls(&mut line), 3);
    for expected in [old, end] {
        let message = line.heard().await.unwrap();
        assert_eq!(message, expected);
        assert!(retired.discard(&message));
    }
    let fresh = line.heard().await.unwrap();
    assert_eq!(fresh, new);
    assert!(!retired.discard(&fresh));
    assert_eq!(PendingInput::controls(&mut line), 0);
    assert_eq!(line.heard().await, Some(pcm()));
}
