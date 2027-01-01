//! Stands in for the program with the media library. Its argument says how it
//! behaves.

use std::io::{BufRead, stdin, stdout};
use std::time::Duration;

use clarp_calls::{Ask, Heard, Out, Picture, Them, Whose, write_heard, write_picture};

fn main() {
    let how = std::env::args().nth(1).unwrap_or_default();
    let mut out = stdout().lock();
    eprintln!("candidate 192.0.2.7 and a token");
    for line in stdin().lock().lines().map_while(Result::ok) {
        match Ask::read(&line) {
            Some(Ask::Join { .. }) if how == "breaks" => std::process::abort(),
            Some(Ask::Join { muted, camera, .. }) => {
                write_heard(&mut out, Heard::In).unwrap();
                write_heard(&mut out, Heard::Them(Some(Them { muted, camera, lost: false }))).unwrap();
                if how == "dies" {
                    std::process::abort();
                }
                if how == "shows" {
                    for n in 1..=50 {
                        write_picture(&mut out, Whose::Theirs, &Picture { width: 320, height: 180, points: vec![n; 320 * 180 * 3] }).unwrap();
                    }
                    write_heard(&mut out, Heard::Levels { mine: 0., theirs: 1. }).unwrap();
                }
            }
            Some(Ask::Camera(on)) => write_heard(&mut out, Heard::Camera(on)).unwrap(),
            Some(Ask::Leave) if how == "hangs" => break,
            Some(Ask::Leave) => {
                write_heard(&mut out, Heard::Out(Out::Left)).unwrap();
                return;
            }
            _ => {}
        }
    }
    if how == "hangs" {
        loop {
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}
