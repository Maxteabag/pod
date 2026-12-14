//! Paused 6 s MP3 on a mounted gallery Track. Stages collect results only.
//! Both bridge delivery and first visible bars use event timestamps.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use serde_json::json;
use slint::ComponentHandle;

use super::playback_checks::bridge;
use super::{Rect, Stage, check, click_at, labelled, quiet, requests, run_stages, shot};
use crate::perf::ms;
use crate::{AppWindow, PublicationsBridge, headless, playback};

const PATH: &str = "/media/playback-audio";

fn gets() -> usize {
    requests("GET", PATH).len()
}

struct Delivery {
    generation: u64,
    resident: Instant,
    bridge: Instant,
    bytes: usize,
    reused: bool,
    cache_pixel_bytes: usize,
}

struct Trial {
    opened: Instant,
    returned: Option<Instant>,
    prepared: bool,
    delivery: Option<Delivery>,
    painted: Option<Instant>,
}

thread_local! {
    static FIRST: RefCell<Option<Vec<usize>>> = const { RefCell::new(None) };
    static ACTIVE: RefCell<Option<Trial>> = const { RefCell::new(None) };
}

pub(crate) fn used_prepared_decoder() {
    ACTIVE.with_borrow_mut(|slot| {
        if let Some(t) = slot {
            t.prepared = true;
        }
    });
}

pub(crate) fn published(
    generation: u64,
    resident: Instant,
    bytes: usize,
    reused: bool,
    cache_pixel_bytes: usize,
) {
    let bridge = Instant::now();
    ACTIVE.with_borrow_mut(|slot| {
        if let Some(t) = slot {
            if t.delivery.is_some() {
                check(false, "duplicate waveform delivery");
            }
            t.delivery = Some(Delivery { generation, resident, bridge, bytes, reused, cache_pixel_bytes });
        }
    });
}

fn drawn() {
    let at = Instant::now();
    ACTIVE.with_borrow_mut(|slot| {
        let Some(t) = slot else { return };
        if t.delivery.is_none() || t.painted.is_some() {
            return;
        }
        let Some((x, y, w, h)) = labelled("Position") else { return };
        // Cross the onset above the centerline, compensating for the
        // contrast helper's 16/24 horizontal and 8/8 vertical insets.
        let bars = |start: f32| {
            headless::has_text_contrast(
                (x + w * start - 16., y + h * 0.2 - 8., w * 0.20 + 40., h * 0.2 + 16.),
                1.,
            )
        };
        if bars(0.25) && !bars(0.05) && !bars(0.75) {
            t.painted = Some(at);
        }
    });
}

fn clip() -> playback::Request {
    playback::Request {
        key: "media:playback-audio".into(),
        session: "rachel".into(),
        kind: playback::Kind::Audio,
        path: PATH.into(),
        title: "Standup summary".into(),
        filename: String::new(),
        poster: None,
        duration_ms: 6000,
        autoplay: false,
    }
}

fn empty(window: &AppWindow) -> bool {
    let b = bridge(window);
    !b.get_has_waveform() && b.get_waveform().size().width == 0
}

fn trial(stages: &mut Vec<Stage>, case: &'static str, index: usize, out: &str) {
    stages.push((
        "open audio",
        Box::new(move |app, window, _| {
            headless::after_draw(Some(Box::new(drawn)));
            ACTIVE.with_borrow_mut(|slot| {
                *slot = Some(Trial { opened: Instant::now(), returned: None, prepared: false, delivery: None, painted: None })
            });
            let mut request = clip();
            if case == "replacement" {
                // Same key and MP3, distinct resource in the same client.
                request.path.push_str("?revision=2");
            }
            playback::open(app, request);
            let returned = Instant::now();
            ACTIVE.with_borrow_mut(|slot| slot.as_mut().unwrap().returned = Some(returned));
            window.global::<PublicationsBridge>().set_playing(true);
            check(empty(window), "no waveform before the new player loads");
            true
        }),
    ));
    let dir = out.to_owned();
    stages.push((
        "visible MP3 waveform",
        Box::new(move |_, window, _| {
            let b = bridge(window);
            if !playback::seek_settled()
                || !ACTIVE.with_borrow(|s| s.as_ref().is_some_and(|t| t.painted.is_some()))
            {
                return false;
            }
            headless::after_draw(None);
            let t = ACTIVE.with_borrow_mut(Option::take).unwrap();
            let d = t.delivery.unwrap();
            let painted = t.painted.unwrap();
            let Some(mask) = b.get_waveform().to_rgba8() else {
                check(false, "decoded mask missing");
                return true;
            };
            if mask.width() != 640 || mask.height() != 56 {
                check(false, "expected 160 four-pixel bars");
                return true;
            }
            let lit = |lo: usize, hi: usize| {
                mask.as_slice()
                    .chunks_exact(mask.width() as usize)
                    .flat_map(|row| &row[lo..hi])
                    .filter(|p| p.a != 0)
                    .count()
            };
            let counts = [lit(64, 192), lit(256, 384), lit(448, 576)];
            let heights: Vec<_> = (0..160).map(|i| lit(4 * i, 4 * i + 1)).collect();
            FIRST.with_borrow_mut(|first| {
                check(
                    first.get_or_insert_with(|| heights.clone()) == &heights,
                    "all bar heights match the first decode",
                );
            });
            // Keep an exact cross-build reference, outside both timed intervals.
            let reference = format!("{dir}/first.rgba");
            if case == "first" {
                check(std::fs::write(&reference, mask.as_bytes()).is_ok(), "saved decoded RGBA");
            } else {
                check(
                    std::fs::read(reference).is_ok_and(|pixels| pixels.as_slice() == mask.as_bytes()),
                    "all RGBA bytes match the first decode",
                );
            }
            let total = gets();
            println!(
                "perf audio_timing {}",
                json!({
                    "case": case, "index": index, "generation": d.generation, "bytes": d.bytes,
                    "reused": d.reused, "gets": total, "lit_pixels": counts,
                    "mask_bytes": mask.as_bytes().len(), "cache_pixel_bytes": d.cache_pixel_bytes,
                    "prepared": t.prepared, "dispatch_ms": ms(t.returned.unwrap() - t.opened),
                    "open_to_resident_ms": ms(d.resident - t.opened),
                    "resident_to_bridge_ms": ms(d.bridge - d.resident),
                    "open_to_bridge_ms": ms(d.bridge - t.opened),
                    "open_to_paint_ms": ms(painted - t.opened),
                    "bridge_to_paint_ms": ms(painted - d.bridge)
                })
            );
            check(
                counts[0] == 192 && counts[1] > 3800 && counts[2] == 192,
                "two silent regions flank a loud center",
            );
            check(
                d.generation as i32 == b.get_item_generation()
                    && !b.get_playing()
                    && b.get_has_waveform()
                    && b.get_message().is_empty()
                    && (b.get_duration() - 6.).abs() < 0.1,
                "current paused clip",
            );
            let expected = match case {
                "retired" => 2,
                "replacement" | "original" => 3,
                _ => 1,
            };
            check(total == expected, "one MP3 GET per resource and client lifetime");
            check(d.reused == matches!(case, "warm" | "rewarmed" | "gallery_reuse"), "only repeat opens reuse");
            check(d.cache_pixel_bytes == mask.as_bytes().len(), "one mask in the playback pool");
            if index <= 1 {
                shot(&dir, case);
            }
            true
        }),
    ));
}

// Both targets lie in silence. Find the thumb's two edges above the
// centerline in the saved software frame, independently of bridge position.
fn thumb(out: &str, name: &str, (x, y, w, h): Rect, fraction: f32) -> Option<f32> {
    let frame = image::open(format!("{out}/{name}.png")).ok()?.to_rgb8();
    let row = (y + h * 0.40) as u32;
    let center = x + w * fraction;
    let left = (center - w * 0.09) as u32;
    let right = (center + w * 0.09) as u32;
    if right > frame.width() || row >= frame.height() {
        return None;
    }
    let paper = frame.get_pixel(left, row);
    let mut ink = (left..right)
        .filter(|&col| frame.get_pixel(col, row).0.iter().zip(paper.0).any(|(&a, b)| a.abs_diff(b) > 48));
    let first = ink.next()?;
    let last = ink.next_back()?;
    (last - first >= 2).then_some((first + last + 1) as f32 / 2.)
}

fn seek(stages: &mut Vec<Stage>, name: &'static str, fraction: f32, out: &str) {
    stages.push((
        "click paused waveform",
        Box::new(move |_, window, _| {
            let Some((x, y, w, h)) = labelled("Position") else { return false };
            click_at(window, x + w * fraction, y + h / 2.);
            true
        }),
    ));
    let dir = out.to_owned();
    stages.push((
        "settled thumb",
        Box::new(move |_, window, elapsed| {
            if elapsed < Duration::from_millis(250) || !playback::seek_settled() {
                return false;
            }
            let Some(track) = labelled("Position") else { return false };
            let b = bridge(window);
            shot(&dir, name);
            let x = thumb(&dir, name, track, fraction);
            let target = track.0 + track.2 * fraction;
            let actual = track.0 + track.2 * b.get_position() / b.get_duration();
            println!(
                "perf audio_seek {}",
                json!({
                    "case": name, "target_px": target, "thumb_px": x, "bridge_px": actual,
                    "target_s": fraction * b.get_duration(), "position_s": b.get_position(), "gets": gets()
                })
            );
            check(
                !b.get_playing()
                    && b.get_has_waveform()
                    && (actual - target).abs() <= 1.
                    && x.is_some_and(|px| (px - target).abs() <= 1.),
                "paused seek within one screen pixel",
            );
            true
        }),
    ));
}

pub(super) fn run(out: String) {
    if !std::env::var("CLARP_BASE_URL").is_ok_and(|url| super::url_host(&url).is_some())
        || std::env::var_os("CLARP_TEST_AUDIO").is_none()
    {
        check(false, "audio-timings needs the private check.sh fixture");
        super::finish();
        return;
    }
    let mut stages: Vec<Stage> = vec![(
        "gallery",
        Box::new(|app, window, _| {
            if app.engine.borrow().connection_state() != "live" {
                return false;
            }
            quiet(true);
            headless::pace(headless::Pacing { partial: true, hz: 60 });
            window.global::<PublicationsBridge>().invoke_open("rachel".into());
            true
        }),
    )];
    trial(&mut stages, "first", 0, &out);
    for index in 1..=5 {
        stages.push((
            "close",
            Box::new(|_, window, _| {
                playback::close();
                window.global::<PublicationsBridge>().set_playing(false);
                check(empty(window), "closed waveform cleared");
                true
            }),
        ));
        trial(&mut stages, "warm", index, &out);
    }
    // Unlike a direct close, returning to the gallery prepares an empty
    // decoder. Alternate keeping and dropping only the image in each pair.
    // A miss still runs the full decoder and repopulates the single slot.
    for round in 0..8 {
        for order in 0..2 {
            let reuse = (round + order) % 2 == 1;
            stages.push((
                "return to gallery",
                Box::new(move |app, window, _| {
                    let gallery = window.global::<PublicationsBridge>();
                    check(gallery.get_playing() && crate::publications_view::is_open(app), "gallery owns the player");
                    gallery.invoke_close_player();
                    check(!gallery.get_playing() && !playback::active() && empty(window), "gallery closed only the player");
                    if !reuse {
                        playback::discard_waveform();
                    }
                    true
                }),
            ));
            trial(&mut stages, if reuse { "gallery_reuse" } else { "gallery_decode" }, round + 1, &out);
        }
    }
    seek(&mut stages, "forward", 5. / 6., &out);
    seek(&mut stages, "rewind", 1. / 6., &out);
    for speed in [1.25, 1.5, 2., 1.] {
        stages.push((
            "cycle speed",
            Box::new(|_, window, _| {
                check(bridge(window).invoke_key("s".into(), false), "S controls speed");
                true
            }),
        ));
        stages.push((
            "decoder speed",
            Box::new(move |_, window, _| {
                let b = bridge(window);
                if playback::observed_rate() != Some(speed) || b.get_rate() != speed as f32 {
                    return false;
                }
                println!("perf audio_speed rate={speed} gets={}", gets());
                check(
                    !b.get_playing() && b.get_has_waveform() && gets() == 1,
                    "speed keeps the paused waveform",
                );
                true
            }),
        ));
    }
    stages.push((
        "trim after close",
        Box::new(|_, window, _| {
            playback::close();
            window.global::<PublicationsBridge>().set_playing(false);
            crate::artifacts_view::trim_caches();
            check(empty(window) && gets() == 1, "trim kept the player closed");
            true
        }),
    ));
    trial(&mut stages, "trimmed", 0, &out);
    trial(&mut stages, "rewarmed", 0, &out);
    stages.push((
        "detach and retire",
        Box::new(|_, window, _| {
            check(
                bridge(window).invoke_key("p".into(), false) && playback::floating_state().is_some(),
                "detached",
            );
            playback::endpoint_changed();
            check(empty(window) && playback::floating_state().is_none(), "retired both surfaces");
            window.global::<PublicationsBridge>().invoke_open("rachel".into());
            true
        }),
    ));
    trial(&mut stages, "retired", 0, &out);
    trial(&mut stages, "replacement", 0, &out);
    trial(&mut stages, "original", 0, &out);
    stages.push((
        "replace with unavailable item",
        Box::new(|app, window, _| {
            let mut other = clip();
            other.path.clear();
            playback::open(app, other);
            check(empty(window), "replacement cleared old mask immediately");
            true
        }),
    ));
    stages.push((
        "no late waveform",
        Box::new(|_, window, elapsed| {
            if elapsed < Duration::from_millis(350) {
                return false;
            }
            check(
                empty(window) && !bridge(window).get_message().is_empty() && gets() == 3,
                "unavailable replacement stayed empty without a fetch",
            );
            playback::endpoint_changed();
            headless::pace(headless::Pacing::default());
            quiet(false);
            true
        }),
    ));
    run_stages(stages);
}
