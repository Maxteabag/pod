//! The process that carries a call, from start to end.
#![cfg(feature = "fake")]

use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use clarp_calls::{Ask, CallEngine, Heard, Out, PATIENCE, Process, Them, Whose};
use clarp_core::org_client::{WayIn, parse_way_in};
use serde_json::json;

fn way_in() -> WayIn {
    let join = json!({"provider": "livekit", "url": "wss://calls.example.test", "token": "join_token_example", "expires_at": 1});
    parse_way_in(join.as_object().unwrap()).unwrap()
}

fn start(how: &str) -> (Process, Arc<AtomicUsize>) {
    let woken = Arc::new(AtomicUsize::new(0));
    let wakes = woken.clone();
    let mut program = Command::new(env!("CARGO_BIN_EXE_stand-in-for-call-media"));
    program.arg(how);
    (Process::start(program, Arc::new(move || _ = wakes.fetch_add(1, Ordering::SeqCst))).unwrap(), woken)
}

#[track_caller]
fn hears(process: &mut Process, wanted: Heard) {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        match process.next() {
            Some(heard) => return assert_eq!(heard, wanted),
            None if Instant::now() > until => panic!("nothing was heard, but {wanted:?} was to come"),
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

fn is_running(pid: u32) -> bool {
    Command::new("kill").args(["-0", &pid.to_string()]).stderr(std::process::Stdio::null()).status().is_ok_and(|code| code.success())
}

#[test]
fn a_call_goes_on_until_it_is_left() {
    let (mut process, woken) = start("");
    process.ask(Ask::Join { way_in: way_in(), muted: true, camera: false });
    hears(&mut process, Heard::In);
    hears(&mut process, Heard::Them(Some(Them { muted: true, ..Them::default() })));
    process.ask(Ask::Camera(true));
    hears(&mut process, Heard::Camera(true));
    assert!(woken.load(Ordering::SeqCst) >= 3);
    process.ask(Ask::Leave);
    hears(&mut process, Heard::Out(Out::Left));
    // Whatever is asked afterwards is asked of nobody.
    process.ask(Ask::Mute(true));
    process.ask(Ask::Leave);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(process.next(), None);
}

/// Many pictures can come before the window draws again. It gets the newest,
/// and everything that is said after them.
#[test]
fn only_the_newest_picture_waits_to_be_seen() {
    let (mut process, woken) = start("shows");
    process.ask(Ask::Join { way_in: way_in(), muted: false, camera: true });
    hears(&mut process, Heard::In);
    hears(&mut process, Heard::Them(Some(Them { camera: true, ..Them::default() })));
    hears(&mut process, Heard::Levels { mine: 0., theirs: 1. });
    let shown = process.picture(Whose::Theirs).unwrap();
    assert_eq!((shown.width, shown.height, shown.points[0]), (320, 180, 50));
    assert!(process.picture(Whose::Theirs).is_none() && process.picture(Whose::Mine).is_none());
    assert!(woken.load(Ordering::SeqCst) <= 4, "nobody is woken for what nobody saw");
}

#[test]
fn a_process_that_dies_ends_the_call() {
    let (mut process, _) = start("dies");
    process.ask(Ask::Join { way_in: way_in(), muted: false, camera: false });
    hears(&mut process, Heard::In);
    hears(&mut process, Heard::Them(Some(Them::default())));
    hears(&mut process, Heard::Out(Out::Lost));
    process.ask(Ask::Mute(true));
    assert_eq!(process.next(), None);
}

/// Nobody was cut off who was never in, so nobody looks for a way back again
/// and again.
#[test]
fn a_process_that_dies_on_the_way_in_did_not_get_in() {
    let (mut process, _) = start("breaks");
    process.ask(Ask::Join { way_in: way_in(), muted: false, camera: false });
    hears(&mut process, Heard::Out(Out::Failed));
    assert_eq!(process.next(), None);
}

/// The library can hang while it leaves. Nobody waits for it, and it does not
/// stay.
#[test]
fn a_process_that_hangs_is_ended() {
    let (mut process, _) = start("hangs");
    process.ask(Ask::Join { way_in: way_in(), muted: false, camera: false });
    hears(&mut process, Heard::In);
    let pid = process.id().unwrap();
    assert!(is_running(pid));
    let begun = Instant::now();
    process.ask(Ask::Leave);
    drop(process);
    assert!(begun.elapsed() < Duration::from_millis(500), "the app goes on at once");
    while is_running(pid) {
        assert!(begun.elapsed() < PATIENCE + Duration::from_secs(5), "it stays");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Also when the app forgets to say so.
#[test]
fn whoever_lets_go_of_a_call_leaves_it() {
    let (mut process, _) = start("");
    process.ask(Ask::Join { way_in: way_in(), muted: false, camera: false });
    hears(&mut process, Heard::In);
    let pid = process.id().unwrap();
    drop(process);
    let until = Instant::now() + Duration::from_secs(10);
    while is_running(pid) {
        assert!(Instant::now() < until, "it stays");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_program_that_is_not_there_carries_no_call() {
    assert!(Process::start(Command::new("/nowhere/call-media"), Arc::new(|| {})).is_none());
}
