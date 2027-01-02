use super::*;
use crate::tone::Tone;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicU32, Ordering};

/// A directory of its own that goes with the test.
pub(crate) struct Here(pub PathBuf);

impl Here {
    pub(crate) fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let dir = format!("pod-org-scribe-{}-{count}", std::process::id());
        let dir = std::env::temp_dir().join(dir);
        forget(&dir).unwrap();
        begin(&dir).unwrap();
        Self(dir)
    }

    /// When each file begins, and how many milliseconds it holds.
    fn times(&self, who: &str) -> Vec<(i64, i64)> {
        let kept = kept(&self.0, who).unwrap().unwrap();
        let time = |one: &Kept| (one.start_ms, one.read().unwrap().len() as i64 / PER_MS);
        kept.iter().map(time).collect()
    }
}

impl Drop for Here {
    fn drop(&mut self) {
        forget(&self.0).unwrap();
    }
}

/// Ten milliseconds at a time, as sound comes.
fn hear(recorder: &mut Recorder, from_ms: i64, ms: i64) {
    let silence = [0_i16; 160];
    for step in 1..=ms / 10 {
        recorder.hear(&silence, from_ms + step * 10).unwrap();
    }
}

#[test]
fn what_was_heard_is_read_again_as_it_was() {
    let here = Here::new();
    let mut recorder = Recorder::new(&here.0, "usr_alice", "run_one");
    let sound = Tone::new(440.0, 0.3)
        .take(160 * 3_100)
        .collect::<Vec<i16>>();
    for (step, ten_ms) in sound.chunks(160).enumerate() {
        recorder.hear(ten_ms, 1_000 + 10 * step as i64).unwrap();
    }
    recorder.finish();
    let kept = kept(&here.0, "usr_alice").unwrap().unwrap();
    assert_eq!(kept.len(), 2, "half a minute, and what is left");
    assert_eq!((kept[0].start_ms, kept[1].start_ms), (990, 30_990));
    let read: Vec<i16> = kept.iter().flat_map(|one| one.read().unwrap()).collect();
    assert!(read == sound, "the sound is another");
    for file in fs::read_dir(&here.0).unwrap() {
        let file = file.unwrap();
        assert!(file.file_name().to_str().unwrap().ends_with(".flac"));
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
    let mode = fs::metadata(&here.0).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
}

#[test]
fn a_pause_in_which_nothing_came_is_no_part_of_the_recording() {
    let here = Here::new();
    let mut recorder = Recorder::new(&here.0, "usr_alice", "run_one");
    hear(&mut recorder, 10_000, 2_000);
    hear(&mut recorder, 20_000, 2_000);
    recorder.finish();
    assert_eq!(here.times("usr_alice"), [(10_000, 2_000), (20_000, 2_000)]);
}

#[test]
fn sound_that_was_held_up_for_a_moment_stays_where_it_belongs() {
    let here = Here::new();
    let mut recorder = Recorder::new(&here.0, "usr_alice", "run_one");
    hear(&mut recorder, 0, 1_000);
    // Six tenths of a second come at once, and then it goes on as before.
    for _ in 0..60 {
        recorder.hear(&[0; 160], 1_600).unwrap();
    }
    hear(&mut recorder, 1_600, 3_000);
    recorder.finish();
    assert_eq!(here.times("usr_alice"), [(0, 4_600)]);
}

#[test]
fn sound_that_was_lost_on_the_way_moves_the_rest_to_its_time() {
    let here = Here::new();
    let mut recorder = Recorder::new(&here.0, "usr_alice", "run_one");
    hear(&mut recorder, 0, 1_000);
    hear(&mut recorder, 1_500, 5_000);
    recorder.finish();
    let times = here.times("usr_alice");
    assert_eq!(times.len(), 2, "{times:?}");
    let (start_ms, length_ms) = times[1];
    assert_eq!(start_ms + length_ms, 6_500, "the end is where it was heard");
}

#[test]
fn a_run_that_died_leaves_what_it_had_and_the_next_one_goes_on_beside_it() {
    let here = Here::new();
    let mut first = Recorder::new(&here.0, "usr_alice", "run_one");
    hear(&mut first, 0, 1_000);
    // It never finishes, and dies in the middle of a sample.
    let path = first.part.as_ref().unwrap().path.clone();
    let mut file = OpenOptions::new().append(true).open(path).unwrap();
    file.write_all(&[7]).unwrap();
    drop(first);
    let mut second = Recorder::new(&here.0, "usr_alice", "run_two");
    hear(&mut second, 9_000, 1_000);
    second.finish();
    let mut other = Recorder::new(&here.0, "usr_bob", "run_two");
    hear(&mut other, 9_000, 500);
    other.finish();
    assert_eq!(here.times("usr_alice"), [(0, 1_000), (9_000, 1_000)]);
    assert_eq!(here.times("usr_bob"), [(9_000, 500)]);
    assert_eq!(here.times("usr_carol"), []);
}

#[test]
fn a_file_that_was_just_packed_counts_once() {
    let here = Here::new();
    let mut recorder = Recorder::new(&here.0, "usr_alice", "run_one");
    hear(&mut recorder, 0, 1_000);
    let path = recorder.part.as_ref().unwrap().path.clone();
    recorder.finish();
    fs::write(&path, [0; 32_000]).unwrap();
    assert_eq!(here.times("usr_alice"), [(0, 1_000)]);
}

#[test]
fn a_file_that_cannot_be_read_says_what_time_is_missing() {
    let here = Here::new();
    fs::write(here.0.join("usr_alice.60000.run_one.flac"), "no sound").unwrap();
    let kept = kept(&here.0, "usr_alice").unwrap().unwrap();
    assert!(kept[0].read().is_err());
    let windows = [(0, Some(62_000)), (70_000, None)];
    let windows = windows.map(|(start_ms, end_ms)| Window { start_ms, end_ms });
    let span = |start_ms, end_ms| Span { start_ms, end_ms };
    let all = [span(60_000, 62_000), span(70_000, 90_000)];
    assert_eq!(missing(60_000, None, &windows), all);
    let next = missing(60_000, Some(75_000), &windows);
    assert_eq!(next, [span(60_000, 62_000), span(70_000, 75_000)]);
}

#[test]
fn a_place_is_tried_out_and_left_as_it_was() {
    let here = Here::new();
    let audio = here.0.join("calls");
    try_out(&audio).unwrap();
    assert_eq!(fs::read_dir(&audio).unwrap().count(), 0);
    let file = here.0.join("file");
    fs::write(&file, "no directory").unwrap();
    assert_eq!(Fault::of(&try_out(&file).unwrap_err()), Fault::Failed);
    // Nothing that is written here ever has room.
    let full = Path::new("/dev/full");
    let err = fs::write(full, "anything").unwrap_err();
    assert_eq!(Fault::of(&err), Fault::NoRoom);
}

#[test]
fn a_call_that_was_never_recorded_here_is_told_from_one_in_which_nobody_spoke() {
    let here = Here::new();
    assert!(kept(&here.0, "usr_alice").unwrap().unwrap().is_empty());
    assert!(kept(&here.0.join("call_other"), "usr_alice")
        .unwrap()
        .is_none());
    assert!(dir_of(&here.0, "../elsewhere").is_err());
    assert!(dir_of(&here.0, "").is_err());
}
