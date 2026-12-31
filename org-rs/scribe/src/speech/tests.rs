use super::*;
use crate::recording::read_flac;
use crate::tone::{Noise, Tone};
use crate::RATE;
use serde_json::Value;
use std::path::PathBuf;

/// The speech that a machine made for the simulated callers.
fn lines() -> PathBuf {
    let here = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    here.join("../../contract/org/fixtures/calls-v1/speech")
}

fn line(name: &str) -> Vec<i16> {
    read_flac(&lines().join(format!("{name}.flac"))).unwrap()
}

/// What this person says in the conversation: when each line begins and ends, and its sound.
fn conversation(who: &str) -> Vec<(i64, i64, Vec<i16>)> {
    let said = std::fs::read(lines().join("speech.json")).unwrap();
    let said: Value = serde_json::from_slice(&said).unwrap();
    let turns = said["turns"].as_array().unwrap().iter();
    let turns = turns.map(|turn| (turn["line"].as_str().unwrap(), turn["at_ms"].as_i64()));
    let own = turns.filter(|(name, _)| name.starts_with(who));
    own.map(|(name, at_ms)| {
        let (at_ms, sound) = (at_ms.unwrap(), line(name));
        (at_ms, at_ms + length_ms(&sound), sound)
    })
    .collect()
}

/// A microphone that hears a quiet tone besides, from the time 0 on.
fn microphone(said: &[(i64, i64, Vec<i16>)], ms: i64) -> Vec<i16> {
    let mut heard: Vec<i16> = Tone::new(440.0, 0.01).take(samples_in(ms)).collect();
    for (start_ms, _, sound) in said {
        for (to, from) in heard[samples_in(*start_ms)..].iter_mut().zip(sound) {
            *to = to.saturating_add(*from);
        }
    }
    heard
}

/// Gives it to a cutter as it comes from the files, half a minute at a time.
fn cut(start_ms: i64, heard: &[i16]) -> Vec<Clip> {
    let mut cutter = Cutter::default();
    let part = samples_in(30_000);
    let mut clips = Vec::new();
    for (place, samples) in heard.chunks(part).enumerate() {
        clips.extend(cutter.add(start_ms + 30_000 * place as i64, samples));
    }
    clips.extend(cutter.finish());
    clips
}

#[test]
fn every_line_is_a_clip_of_its_own_and_has_its_time() {
    for who in ["alice", "bob"] {
        let said = conversation(who);
        assert_eq!(said.len(), 6);
        let clips = cut(5_000, &microphone(&said, 60_000));
        assert_eq!(clips.len(), said.len(), "{who}");
        for (clip, (start_ms, end_ms, _)) in clips.iter().zip(&said) {
            let (early, late) = (
                start_ms + 5_000 - clip.start_ms,
                clip.end_ms() - end_ms - 5_000,
            );
            assert!((-100..500).contains(&early), "{who}: {early} ms early");
            assert!((-100..700).contains(&late), "{who}: {late} ms late");
        }
    }
}

fn noise(seed: u32, loud: f32, ms: i64) -> Vec<i16> {
    Noise::new(seed, loud).take(samples_in(ms)).collect()
}

#[test]
fn nobody_speaks_in_silence_nor_in_a_tone_nor_in_noise() {
    let tone: Vec<i16> = Tone::new(660.0, 0.01).take(samples_in(310_000)).collect();
    let silence = vec![0; tone.len()];
    for heard in [silence, tone, noise(1, 0.015, 310_000)] {
        assert_eq!(cut(0, &heard).len(), 0);
    }
}

#[test]
fn a_recording_that_begins_with_noise_does_not_begin_with_a_voice() {
    for loud in [0.001, 0.015, 0.05] {
        let voices = (1..=100).map(|seed| cut(0, &noise(seed * 7_919, loud, 2_000)).len());
        assert_eq!(voices.sum::<usize>(), 0, "{loud}");
    }
}

#[test]
fn one_word_is_enough_to_be_heard() {
    let word = &line("bob-01")[samples_in(1_000)..samples_in(1_500)];
    let heard = [&noise(3, 0.003, 1_000)[..], word, &noise(4, 0.003, 1_000)].concat();
    let clips = cut(0, &heard);
    assert_eq!(clips.len(), 1);
    assert!(clips[0].start_ms <= 1_000 && clips[0].end_ms() >= 1_500);
}

#[test]
fn a_long_call_is_looked_at_in_pieces_and_every_line_is_found_once() {
    let alone = conversation("alice");
    let said: Vec<_> = (0..12)
        .flat_map(|round| alone.iter().map(move |line| (round, line)))
        .map(|(round, (start_ms, end_ms, sound))| {
            // Another time in each round, so that a piece ends in the middle of a line too.
            let later = round * 47_300 + 400;
            (start_ms + later, end_ms + later, sound.clone())
        })
        .collect();
    let clips = cut(0, &microphone(&said, 600_000));
    assert_eq!(clips.len(), said.len());
    for (clip, (start_ms, end_ms, _)) in clips.iter().zip(&said) {
        assert!(
            (clip.start_ms - start_ms).abs() < 600,
            "{start_ms}: {}",
            clip.start_ms
        );
        assert!(
            (clip.end_ms() - end_ms).abs() < 800,
            "{end_ms}: {}",
            clip.end_ms()
        );
    }
}

#[test]
fn whoever_never_pauses_loses_nothing() {
    let sound = [line("bob-01"), line("bob-02"), line("bob-03")].concat();
    let heard: Vec<i16> = sound
        .iter()
        .copied()
        .cycle()
        .take(samples_in(660_000))
        .collect();
    let clips = cut(0, &heard);
    let mut at = 0;
    for clip in &clips {
        assert!(
            (0..=10).contains(&(clip.start_ms - at)) || at == 0,
            "a hole before {at}"
        );
        at = clip.end_ms();
    }
    assert!(clips[0].start_ms < 500 && at > 658_000, "{at}");
}

#[test]
fn sound_that_was_not_recorded_in_between_ends_a_clip() {
    let mut cutter = Cutter::default();
    let sound = line("alice-01");
    let half = sound.len() / 2;
    assert_eq!(cutter.add(1_000, &sound[..half]).len(), 0);
    let first = cutter.add(60_000, &sound[half..]);
    let second = cutter.finish();
    assert_eq!((first.len(), second.len()), (1, 1));
    assert!(first[0].start_ms < 2_000 && first[0].end_ms() < 4_000);
    assert!(second[0].start_ms >= 60_000);
}

#[test]
fn a_moment_that_is_missing_does_not_break_a_sentence() {
    let sound = line("alice-01");
    let half = sound.len() / 2;
    let mut cutter = Cutter::default();
    assert_eq!(cutter.add(1_000, &sound[..half]).len(), 0);
    let later = 1_000 + length_ms(&sound[..half]) + 300;
    assert_eq!(cutter.add(later, &sound[half..]).len(), 0);
    let clips = cutter.finish();
    assert_eq!(clips.len(), 1);
    // What comes after it has its own time.
    let early = 1_000 + length_ms(&sound) + 300 - clips[0].end_ms();
    assert!((0..300).contains(&early), "{early}");
}

#[test]
fn only_what_was_said_in_time_is_used() {
    let samples: Vec<i16> = (0..RATE as i16).collect();
    let part = |start_ms, end_ms| {
        let (from_ms, cut) = within(10_000, &samples, Window { start_ms, end_ms });
        (from_ms, cut.first().copied(), cut.len())
    };
    assert_eq!(part(9_000, None), (10_000, Some(0), 16_000));
    assert_eq!(part(10_500, None), (10_500, Some(8_000), 8_000));
    assert_eq!(part(10_250, Some(10_500)), (10_250, Some(4_000), 4_000));
    assert_eq!(part(9_000, Some(9_500)).2, 0);
    assert_eq!(part(11_500, None).2, 0);
}
