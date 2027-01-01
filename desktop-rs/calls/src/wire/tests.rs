use super::*;
use crate::Heard;

fn way_in() -> Object {
    json!({"provider": "livekit", "url": "wss://calls.example.test", "token": "join_token_example", "expires_at": 1_767_225_660_000_i64})
        .as_object()
        .unwrap()
        .clone()
}

#[test]
fn what_the_app_asks_arrives_as_it_was_asked() {
    let way_in = parse_way_in(&way_in()).unwrap();
    for asked in [
        Ask::Join { way_in, muted: true, camera: false },
        Ask::Mute(true),
        Ask::Mute(false),
        Ask::Speaker(false),
        Ask::Camera(true),
        Ask::Leave,
    ] {
        let line = asked.line();
        assert_eq!(line.matches('\n').count(), 1, "one line: {line}");
        assert_eq!(Ask::read(line.trim_end()), Some(asked));
    }
    for other in ["", "{}", "[]", "{\"do\":\"dance\"}", "{\"do\":\"join\"}"] {
        assert_eq!(Ask::read(other), None, "{other}");
    }
}

#[test]
fn what_it_hears_arrives_as_it_was_said() {
    let all = [
        Heard::In,
        Heard::Reconnecting,
        Heard::Them(None),
        Heard::Them(Some(Them { muted: true, ..Them::default() })),
        Heard::Them(Some(Them { camera: true, ..Them::default() })),
        Heard::Them(Some(Them { lost: true, ..Them::default() })),
        Heard::Levels { mine: 0.25, theirs: 1. },
        Heard::Camera(true),
        Heard::Trouble(Trouble::NoMicrophone),
        Heard::Trouble(Trouble::NoSpeaker),
        Heard::Trouble(Trouble::NoCamera),
        Heard::Microphone,
        Heard::Out(Out::Left),
        Heard::Out(Out::Closed),
        Heard::Out(Out::Replaced),
        Heard::Out(Out::Lost),
        Heard::Out(Out::Failed),
    ];
    let picture = Picture { width: 2, height: 1, points: vec![1, 2, 3, 4, 5, 6] };
    let mut sent = Vec::new();
    for heard in all {
        write_heard(&mut sent, heard).unwrap();
    }
    write_picture(&mut sent, Whose::Theirs, &picture).unwrap();
    write_picture(&mut sent, Whose::Mine, &picture).unwrap();
    let mut sent = sent.as_slice();
    for heard in all {
        let Ok(Frame::Heard(arrived)) = read_frame(&mut sent) else { panic!("{heard:?}") };
        assert_eq!(arrived, heard);
    }
    for whose in [Whose::Theirs, Whose::Mine] {
        let Ok(Frame::Picture(arrived, shown)) = read_frame(&mut sent) else { panic!("{whose:?}") };
        assert_eq!((arrived, &shown), (whose, &picture));
    }
    assert!(read_frame(&mut sent).is_err(), "and nothing more");
}

/// What another version says does not stop the call, and a broken stream does
/// not take the memory of the computer.
#[test]
fn nothing_else_is_taken_for_something() {
    let other = |kind: u8, body: &[u8]| {
        let mut sent = Vec::new();
        write_frame(&mut sent, kind, &[body]).unwrap();
        read_frame(&mut sent.as_slice())
    };
    assert!(matches!(other(HEARD, b"{\"is\":\"raining\"}"), Ok(Frame::Other)));
    assert!(matches!(other(HEARD, b"no"), Ok(Frame::Other)));
    assert!(matches!(other(b'z', b"{}"), Ok(Frame::Other)));
    // A picture that is smaller or larger than it says, or that is none.
    for (width, height, points) in [(2_u32, 2_u32, 11), (2, 2, 13), (0, 5, 0), (u32::MAX, u32::MAX, 3)] {
        let body: Vec<u8> = width.to_be_bytes().into_iter().chain(height.to_be_bytes()).chain(std::iter::repeat_n(7, points)).collect();
        assert!(matches!(other(THEIRS, &body), Ok(Frame::Other)), "{width} x {height}");
    }
    assert!(matches!(other(MINE, b"abc"), Ok(Frame::Other)));
    let endless = [&[THEIRS][..], &u32::MAX.to_be_bytes(), &[0; 64]].concat();
    assert!(read_frame(&mut endless.as_slice()).is_err());
}
