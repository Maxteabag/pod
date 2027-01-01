use super::audio::Track;
use super::*;
use clarp_heard::vad::FRAME;

#[test]
fn one_owner_per_word_at_pause_and_mid_sentence() {
    let left = Window {
        from: 0,
        to: 20_000,
        offset: 0,
        ..Default::default()
    };
    let right = Window {
        from: 20_000,
        to: 40_000,
        offset: 19_450,
        ..Default::default()
    };
    assert!(left.owns(19.7, 19.9));
    assert!(!right.owns(0.25, 0.45));
    assert!(!left.owns(19.9, 20.1));
    assert!(right.owns(0.45, 0.65));
    let left = Piece {
        window: left,
        times: vec![(19.7, 19.9, "Scout,".into()), (19.9, 20.1, "find".into())],
        ..Piece::default()
    }
    .trimmed();
    let right = Piece {
        window: right,
        times: vec![
            (0.25, 0.45, "Scout,".into()),
            (0.45, 0.65, "find".into()),
            (0.65, 1.0, "maps.".into()),
        ],
        ..Piece::default()
    }
    .trimmed();
    assert_eq!(format!("{} {}", left.raw, right.raw), "Scout, find maps.");
    assert_eq!(right.times.len(), 2);
}

#[test]
fn a_gap_gets_one_more_hearing_before_becoming_visible() {
    let mut pieces = vec![Piece::default(), Piece::default()];
    assert!(check(&mut pieces, &[1]).is_ok());
    assert!(!pieces[0].retry && pieces[1].retry);
    pieces[1].repeated = true;
    pieces[1].retry = false;
    assert!(check(&mut pieces, &[1]).is_ok());
    assert!(pieces[1].unheard && !pieces[1].retry);
    assert!(check(&mut pieces, &[99]).is_err());
    assert!(check(&mut pieces, &[0, 0]).is_err());
    assert!(!pieces[0].retry);
}

#[test]
fn pause_windows_are_contiguous_and_the_last_frame_survives() {
    let mut track = Track::default();
    let mut windows = Vec::new();
    let mut capture = |audio: Audio| {
        windows.push(audio.window);
        true
    };
    for n in 0..(43 * 50 + 1) {
        let frame = if (950..1050).contains(&n) {
            [0; FRAME]
        } else {
            [800; FRAME]
        };
        assert!(track.push(&frame, &mut capture));
    }
    assert!(track.finish(&mut capture));
    assert_eq!(windows.len(), 2);
    assert!((19_000..21_000).contains(&windows[0].to));
    assert_eq!(windows[1].from, windows[0].to);
    assert!(windows[1].offset < windows[1].from);
    assert_eq!(windows[1].to, 43_020);
}

#[test]
fn one_repair_cannot_reassign_the_whole_recordings_speakers() {
    let complete = JanitorTranscript {
        raw: "One. Gap. Three.".into(),
        engine: "elevenlabs:scribe_v3".into(),
        backup_for: None,
        speakers: vec![(1, "One.".into()), (2, "Gap.".into()), (1, "Three.".into())],
        times: vec![
            (1., 2., "One.".into()),
            (11., 12., "Gap.".into()),
            (21., 22., "Three.".into()),
        ],
    };
    let mut pieces: Vec<_> = (0..3)
        .map(|i| {
            Piece::project(
                Window {
                    from: i * 10000,
                    to: (i + 1) * 10000,
                    offset: (i * 10000).saturating_sub(500),
                    ..Default::default()
                },
                &complete,
            )
        })
        .collect();
    assert_eq!(join(&pieces).speakers, complete.speakers);
    let repair = JanitorTranscript {
        raw: "Two.".into(),
        engine: complete.engine.clone(),
        backup_for: None,
        speakers: vec![(1, "Two.".into())],
        times: vec![(1.5, 2.5, "Two.".into())],
    };
    pieces[1] = Piece::replacement(pieces[1].window.clone(), repair, true);
    let checked = join(&pieces);
    assert_eq!(checked.raw, "One.\nTwo.\nThree.");
    assert_eq!(checked.times[1], (11., 12., "Two.".into()));
    assert_eq!(
        checked.speakers,
        vec![
            (1, "One.".to_string()),
            (0, "Two.".to_string()),
            (1, "Three.".to_string())
        ]
    );
}

#[test]
fn only_unacknowledged_uploads_resume_after_a_stop() {
    assert!(Source::Started.needs_upload(false));
    assert!(Source::Started.needs_upload(true));
    assert!(!Source::Split.needs_upload(false));
    for retry in [false, true] {
        let interrupted = Piece {
            uploading: true,
            retry,
            ..Default::default()
        };
        let encoded = serde_json::to_string(&interrupted).unwrap_or_default();
        let restored = serde_json::from_str::<Piece>(&encoded).unwrap_or_default();
        assert!(restored.needs_upload(false));
        assert_eq!(restored.retry, retry);
        let complete = Piece {
            repeated: retry,
            ..Default::default()
        };
        assert!(!complete.needs_upload(false));
    }
}
