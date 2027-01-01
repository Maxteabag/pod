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
