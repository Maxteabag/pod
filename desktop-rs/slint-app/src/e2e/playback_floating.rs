//! Exercise the independent secondary window with the same decoder and
//! verify that a second publication or a different pairing retires it.

use super::{
    Stage, check,
    playback_checks::{bridge, colourful, video},
    requests, run_stages,
};
use crate::{headless, playback};
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

pub(super) fn run(out: String) {
    let mut stages: Vec<Stage> = Vec::new();
    for audio in [false, true] {
        let ready = Rc::new(Cell::new((0, 0.0, 0)));
        let saved = ready.clone();
        let path = if audio {
            "/media/playback-audio"
        } else {
            "/media/playback-video"
        };
        stages.push((
            "start playing",
            Box::new(move |app, _, _| {
                if app.engine.borrow().connection_state() != "live" {
                    return false;
                }
                let mut source = video();
                if audio {
                    source.kind = playback::Kind::Audio;
                    source.key = "media:playback-audio".into();
                    source.path = path.into();
                    source.duration_ms = 6000;
                }
                source.autoplay = true;
                playback::open(app, source);
                true
            }),
        ));
        stages.push((
            "move to second window",
            Box::new(move |_, window, _| {
                let b = bridge(window);
                if !b.get_playing()
                    || b.get_position() < 0.4
                    || (!audio && !colourful(window))
                    || (audio && !b.get_has_waveform())
                {
                    return false;
                }
                saved.set((
                    b.get_item_generation(),
                    b.get_position(),
                    requests("GET", path).len(),
                ));
                let began = Instant::now();
                check(
                    b.invoke_key("p".into(), false),
                    "P detaches the same decoder",
                );
                println!(
                    "perf floating open audio={audio} elapsed_ms={:.3}",
                    began.elapsed().as_secs_f64() * 1000.0
                );
                true
            }),
        ));
        let dir = out.clone();
        let saved = ready.clone();
        stages.push((
            "continues in its own window",
            Box::new(move |_, window, elapsed| {
                let Some((generation, position, playing)) = playback::floating_state() else {
                    return elapsed > Duration::from_secs(2) && {
                        check(false, "floating player is visible");
                        true
                    };
                };
                let (prior, at, count) = saved.get();
                if position < at + 0.3 {
                    return false;
                }
                check(
                    generation == prior && playing,
                    "playback progresses without replacing the owner",
                );
                check(
                    (bridge(window).get_position() - position).abs() < 0.01,
                    "the two surfaces share the playhead",
                );
                check(
                    requests("GET", path).len() == count,
                    "moving the cached clip did not fetch it again",
                );
                // The headless compositor has no desktop of its own. Check
                // the linked property and live owner separately from the
                // native X11 and Wayland alpha measurements.
                let level = window.get_window_opacity();
                check(playback::floating_opacity() == Some(crate::opacity::auxiliary(level)),
                    "detached playback inherits the window reading limit");
                playback::set_window_opacity(0.99);
                check(playback::floating_opacity() == Some(0.99)
                    && playback::floating_state() == Some((generation, position, playing)),
                    "changing floating opacity keeps the same owner and playhead");
                playback::set_window_opacity(level);
                check(playback::floating_opacity() == Some(crate::opacity::auxiliary(level)),
                    "the player follows opacity reset without replacing the window");
                let suffix = if audio { "audio" } else { "video" };
                let shot = headless::save_secondary(&format!("{dir}/floating-{suffix}.png"));
                check(
                    shot.is_ok(),
                    &format!("second window renders {suffix} {shot:?}"),
                );
                if audio && shot.is_ok() {
                    let image = image::open(format!("{dir}/floating-audio.png")).unwrap().into_rgb8();
                    let lower = image.height().saturating_sub(3);
                    let base = *image.get_pixel(0, lower);
                    let leaked = image.rows().skip(lower as usize)
                        .flatten().filter(|p| **p != base).count();
                    check(leaked == 0, &format!("the waveform leaves the outer transport edge clear ({leaked} stray pixels)"));
                    // In the middle of the seek track the flat test tone draws tall,
                    // distinct bars. A blank or cropped-out waveform also fails.
                    let mut bars = 0;
                    let mut in_bar = false;
                    for x in image.width() / 4..image.width() / 2 {
                        let filled = (image.height() - 30..image.height() - 10)
                            .all(|y| *image.get_pixel(x, y) != base);
                        if filled && !in_bar {
                            bars += 1;
                        }
                        in_bar = filled;
                    }
                    check(bars >= 6, &format!("the audio track paints separate waveform bars ({bars})"));
                }
                check(
                    playback::floating_key("s"),
                    "the detached rate key controls the player",
                );
                check(
                    playback::floating_key(" "),
                    "the detached pause key controls the player",
                );
                true
            }),
        ));
        stages.push((
            "restore with speed and position",
            Box::new(move |_, window, _| {
                let Some((generation, position, playing)) = playback::floating_state() else {
                    return false;
                };
                if playing || playback::observed_rate() != Some(1.25) {
                    return false;
                }
                check(playback::floating_key("p"), "P restores the player");
                let b = bridge(window);
                check(
                    playback::floating_state().is_none(),
                    "the secondary surface is released",
                );
                check(
                    b.get_item_generation() == generation
                        && b.get_rate() == 1.25
                        && (b.get_position() - position).abs() < 0.05,
                    "the same item returned paused at the same position and rate",
                );
                check(b.invoke_key("p".into(), false), "a second detach succeeds");
                if audio {
                    playback::endpoint_changed();
                } else {
                    playback::close();
                }
                check(
                    !playback::active() && playback::floating_state().is_none(),
                    "close and re-pair cannot leave a floating player behind",
                );
                true
            }),
        ));
    }
    run_stages(stages);
}
