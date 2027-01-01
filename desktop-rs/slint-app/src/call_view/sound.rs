//! What a call sounds like besides the two people: the ring tone, and the
//! notice that it is written down. Both go to the computer's usual output.

use std::cell::RefCell;
use std::sync::mpsc::{Sender, channel};

use rodio::Source;
use rodio::buffer::SamplesBuffer;

const RATE: u32 = 24_000;
/// How long the ring tone is, with its pause.
const SECONDS: f32 = 3.;
/// When each note begins, and how high it is.
const NOTES: [(f32, f32); 4] = [(0., 659.3), (0.17, 880.), (0.72, 659.3), (0.89, 880.)];

thread_local! {
    /// It rings for as long as this is here.
    static RINGS: RefCell<Option<Sender<()>>> = const { RefCell::new(None) };
}

/// A soft pair of notes, twice, and a pause.
fn tone() -> Vec<f32> {
    let mut samples = vec![0_f32; (SECONDS * RATE as f32) as usize];
    for (from, pitch) in NOTES {
        let start = (from * RATE as f32) as usize;
        for (n, sample) in samples[start..].iter_mut().enumerate() {
            let at = n as f32 / RATE as f32;
            let swells = (at / 0.012).min(1.) * (-at * 6.).exp();
            let wave = (at * pitch * std::f32::consts::TAU).sin() + 0.25 * (at * pitch * 2. * std::f32::consts::TAU).sin();
            *sample += 0.16 * swells * wave;
        }
    }
    // The end meets the beginning of the next one.
    for (n, sample) in samples.iter_mut().rev().take(240).enumerate() {
        *sample *= n as f32 / 240.;
    }
    samples
}

pub(super) fn ring(on: bool) {
    RINGS.with_borrow_mut(|rings| match (rings.is_some(), on) {
        (false, true) => *rings = Some(begin_to_ring()),
        (true, false) => {
            *rings = None;
            heard(serde_json::json!({"ring": false}));
        }
        _ => {}
    });
}

fn begin_to_ring() -> Sender<()> {
    let (rings, over) = channel::<()>();
    if heard(serde_json::json!({"ring": true})) {
        return rings;
    }
    std::thread::spawn(move || {
        let Ok(mut sink) = rodio::DeviceSinkBuilder::open_default_sink() else {
            eprintln!("clarp-slint: no ring tone: there is no sound output");
            return;
        };
        sink.log_on_drop(false);
        let player = rodio::Player::connect_new(sink.mixer());
        player.append(SamplesBuffer::new(std::num::NonZeroU16::MIN, std::num::NonZeroU32::new(RATE).unwrap(), tone()).repeat_infinite());
        // Until the other end is gone.
        let _ = over.recv();
    });
    rings
}

/// "This call is being transcribed." in the app's language.
fn notice(language: &str) -> &'static [u8] {
    match language {
        "nb" => include_bytes!("../../sounds/transcribed-nb.flac"),
        "es" => include_bytes!("../../sounds/transcribed-es.flac"),
        "fr" => include_bytes!("../../sounds/transcribed-fr.flac"),
        "zh-Hans" => include_bytes!("../../sounds/transcribed-zh-Hans.flac"),
        "hi" => include_bytes!("../../sounds/transcribed-hi.flac"),
        _ => include_bytes!("../../sounds/transcribed-en.flac"),
    }
}

/// Says aloud that the call is written down. `done` hears on the UI thread
/// whether the person can hear it.
pub(super) fn say_notice(done: impl FnOnce(bool) + Send + 'static) {
    let language = clarp_core::i18n::current();
    if heard(serde_json::json!({"notice": language})) {
        let _ = slint::invoke_from_event_loop(move || done(true));
        return;
    }
    std::thread::spawn(move || {
        let playing = play(notice(language));
        let says = playing.is_some();
        let _ = slint::invoke_from_event_loop(move || done(says));
        if let Some((_sink, player)) = playing {
            player.sleep_until_end();
        }
    });
}

fn play(sound: &'static [u8]) -> Option<(rodio::MixerDeviceSink, rodio::Player)> {
    let words = rodio::Decoder::new(std::io::Cursor::new(sound)).ok()?;
    let mut sink = rodio::DeviceSinkBuilder::open_default_sink().ok()?;
    sink.log_on_drop(false);
    let player = rodio::Player::connect_new(sink.mixer());
    player.append(words);
    Some((sink, player))
}

/// A check has no sound output. It reads in the file it names what would have
/// been heard.
fn heard(what: serde_json::Value) -> bool {
    #[cfg(any(debug_assertions, feature = "e2e"))]
    if let Some(path) = std::env::var_os("CLARP_TEST_CALL_SOUNDS") {
        use std::io::Write;
        let written = std::fs::OpenOptions::new().create(true).append(true).open(path).and_then(|mut file| writeln!(file, "{what}"));
        return written.is_ok();
    }
    let _ = what;
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ring_tone_is_soft_and_repeats_without_a_click() {
        let samples = tone();
        assert_eq!(samples.len(), 72_000);
        assert!(samples.iter().all(|sample| sample.abs() < 0.5), "nobody is startled");
        assert!(samples[0].abs() < 0.01 && samples.last().unwrap().abs() < 0.001);
        assert!(samples[48_000..].iter().all(|sample| sample.abs() < 0.01), "and it pauses");
        assert!(samples[..24_000].iter().any(|sample| sample.abs() > 0.1), "it can be heard");
    }

    #[test]
    fn the_notice_can_be_said_in_every_language_of_the_app() {
        for language in clarp_core::i18n::LANGUAGES {
            let words = rodio::Decoder::new(std::io::Cursor::new(notice(language.tag))).expect("it is a sound");
            let length = words.total_duration().expect("of a known length").as_secs_f32();
            assert!((1. ..5.).contains(&length), "{}: {length} s", language.tag);
        }
        let all: Vec<_> = clarp_core::i18n::LANGUAGES.iter().map(|language| notice(language.tag)).collect();
        assert!(all.iter().enumerate().all(|(n, one)| !all[..n].contains(one)), "each has its own");
    }
}
