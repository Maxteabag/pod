use super::*;

fn tone(hz: f32) -> [f32; FRAME] {
    std::array::from_fn(|i| (std::f32::consts::TAU * hz * i as f32 / 16_000.0).sin() * 0.1)
}

#[test]
fn silent_far_end_preserves_the_preceding_microphone_history() {
    let mut detector = Detector::default();
    let mut reference = PlaybackReference::default();
    let tone = tone(550.0);
    let near = tone.map(|v| v * 2.0);
    for _ in 0..2 {
        detector.process_with_playback(&near, &[0.0; FRAME], &mut reference);
    }
    let step = detector.process_with_playback(&tone, &tone, &mut reference);
    assert_eq!(step.event, Event::Start);
}

#[test]
fn steady_harmonics_cannot_accumulate_an_unbounded_attack() {
    let mut detector = Detector::default();
    let rumble = tone(100.0);
    let harmonic = tone(600.0);
    let motor = std::array::from_fn(|i| rumble[i] + harmonic[i]);
    // More than 255 frames would overflow an unsaturated attack.
    for _ in 0..300 {
        let evidence = detector.process(&motor);
        assert_eq!(evidence.event, Event::None);
        assert!(!evidence.speaking);
    }
    assert_eq!(detector.process(&tone(950.0)).event, Event::Start);
    assert_eq!(detector.suppress(), Event::End);
    for _ in 0..10 {
        assert_eq!(detector.process(&motor).event, Event::None);
    }
}

#[test]
fn correlation_search_matches_the_scalar_formula_including_both_limits() {
    let mut signal = 8191_u32;
    for period in [20, 21, 49, 96, 100] {
        let mut history = [0.0_f32; FRAME];
        // Independent per-period values avoid ties with the shorter lags.
        for i in 0..FRAME {
            signal = signal.wrapping_mul(1664525).wrapping_add(1013904223);
            history[i] = if i < period {
                signal as f32 / u32::MAX as f32 - 0.5
            } else {
                history[i - period]
            };
        }
        let mut best = 0.0_f32;
        for lag in 20..=100 {
            let mut corr = 0.0;
            let mut energy = 0.0;
            for i in 160..320 {
                let (a, b) = (history[i], history[i - lag]);
                corr += a * b;
                energy += a * a + b * b;
            }
            best = best.max(2.0 * corr / energy.max(1e-10));
        }
        assert_eq!(Detector::periodicity(&history), best);
        assert!(best > 0.99);
    }
}

#[test]
fn low_motor_click_and_nonfinite_input_do_not_poison_the_next_utterance() {
    let mut detector = Detector::default();
    let mut click = [0.0; FRAME];
    click[95] = 1.0;
    for frame in [
        tone(100.0),
        click,
        [f32::NAN; FRAME],
        [f32::INFINITY; FRAME],
    ] {
        for _ in 0..25 {
            let e = detector.process(&frame);
            assert_eq!(e.event, Event::None);
            assert_eq!(e.confirmed_ms, 0);
            assert!(e.power.is_finite() && e.contrast.is_finite());
        }
    }
    assert!((0..6).any(|_| detector.process(&tone(650.0)).event == Event::Start));
}

#[test]
fn changing_the_gain_of_a_periodic_motor_does_not_supply_a_new_voice() {
    let mut detector = Detector::default();
    let low = tone(100.);
    let high = tone(600.);
    let engine = std::array::from_fn(|i| low[i] + high[i]);
    for _ in 0..48 {
        assert_eq!(detector.process(&engine).event, Event::None);
    }
    let rising = engine.map(|v| 1.5 * v);
    for _ in 0..5 {
        assert_eq!(detector.process(&rising).event, Event::None);
    }
    // Previous attack votes still count at this distinct edge.
    assert_eq!(detector.process(&tone(950.)).event, Event::Start);
}

#[test]
fn a_long_noisy_tail_closes_once_and_rearms_for_the_next_vowel() {
    let mut detector = Detector::default();
    let first = tone(650.0);
    let second = tone(950.0);
    // Two voiced bursts separated by 4.8 s of low-pass air noise.
    // Without a separate release rule it holds one capture throughout.
    let mut rng = 1_u32;
    let (mut a, mut b) = (0.0_f32, 0.0_f32);
    let mut starts = Vec::new();
    let mut stops = Vec::new();
    for i in 0..286 {
        let frame = match i {
            0..6 => first,
            6..246 => std::array::from_fn(|_| {
                rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let x = ((rng >> 16) as f32 - 32_768.0) / 32_768.0;
                a = 0.32 * x + 0.68 * a;
                b = 0.32 * a + 0.68 * b;
                0.25 * b
            }),
            246..256 => second,
            _ => [0.0; FRAME],
        };
        match detector.process(&frame).event {
            Event::Start => starts.push(i + 1),
            Event::End => stops.push(i + 1),
            Event::None => {}
        }
    }
    assert_eq!(starts, [3, 249]);
    assert!(matches!(stops.as_slice(), [30..=110, 280]));
}

#[test]
fn diffuse_gust_defers_only_the_entry_edge() {
    let mut detector = Detector::default();
    let mut rng = 1_u32;
    for _ in 0..3 {
        let frame = std::array::from_fn(|i| {
            rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let air = ((rng >> 16) as f32 - 32_768.0) / 32_768.0;
            let wave = (std::f32::consts::TAU * 350.0 * i as f32 / 16_000.0).sin();
            0.08 * (wave + 1.1 * air)
        });
        let evidence = detector.process(&frame);
        assert!(evidence.periodicity > 0.55);
        assert_eq!(evidence.event, Event::None);
    }
    assert_eq!(detector.process(&tone(950.0)).event, Event::Start);
}

#[test]
fn release_requires_twenty_four_consecutive_quiet_frames() {
    for mut detector in [Detector::default(), Detector::narrowband()] {
        let voice = tone(650.0);
        let quiet = [0.0; FRAME];
        for i in 1..=12 {
            let expected = if i == 3 { Event::Start } else { Event::None };
            assert_eq!(detector.process(&voice).event, expected);
        }
        for _ in 0..23 {
            let step = detector.process(&quiet);
            assert!(step.speaking && step.event == Event::None && step.confirmed_ms == 0);
        }
        for _ in 0..9 {
            assert_eq!(detector.process(&voice).event, Event::None);
        }
        for _ in 0..23 {
            assert_eq!(detector.process(&quiet).event, Event::None);
        }
        assert_eq!(detector.process(&quiet).event, Event::End);
        assert_eq!(detector.process(&quiet).event, Event::None);
    }
}

#[test]
fn a_low_tone_can_open_speech_without_shortening_the_playback_wait() {
    let mut detector = Detector::default();
    let note = tone(500.0);
    for _ in 0..12 {
        detector.process(&note);
    }
    let low = detector.process(&note);
    assert!(low.speaking && low.periodicity > 0.95);
    assert_eq!(low.voiced_ms, 200);
    assert_eq!(low.confirmed_ms, 0);
    for _ in 0..12 {
        detector.process(&tone(950.0));
    }
    assert_eq!(detector.process(&tone(950.0)).confirmed_ms, 200);
    for _ in 0..6 {
        detector.process(&note);
    }
    let returned = detector.process(&note);
    assert!(returned.speaking);
    assert_eq!(returned.confirmed_ms, 0);
}

#[test]
fn only_narrowband_credit_can_use_an_isolated_upper_harmonic() {
    let (low, overtone) = (tone(400.0), tone(800.0));
    let sound = std::array::from_fn(|i| low[i] + 0.5 * overtone[i]);
    for (mut detector, credit) in [(Detector::default(), 0), (Detector::narrowband(), 200)] {
        for _ in 0..12 {
            detector.process(&sound);
        }
        let evidence = detector.process(&sound);
        assert!(evidence.speaking);
        assert_eq!(evidence.confirmed_ms, credit);
        for _ in 0..6 {
            detector.process(&tone(500.0));
        }
        assert_eq!(detector.process(&tone(500.0)).confirmed_ms, 0);
    }
}

#[test]
fn suppression_discards_pitch_history_and_never_shares_a_floor_between_streams() {
    let mut one = Detector::default();
    let mut other = Detector::default();
    for _ in 0..12 {
        one.process(&tone(650.0));
    }
    assert_eq!(one.process(&tone(650.0)).confirmed_ms, 200);
    assert_eq!(one.suppress(), Event::End);
    assert_eq!(one.suppress(), Event::None);
    for _ in 0..2 {
        let e = one.process(&tone(650.0));
        assert_eq!(e.event, Event::None);
        assert_eq!(e.power, other.process(&tone(650.0)).power);
    }
}

#[test]
fn a_short_pause_does_not_split_but_gets_no_barge_in_credit() {
    let mut detector = Detector::default();
    let vowel = tone(650.0);
    for _ in 0..10 {
        detector.process(&vowel);
    }
    for _ in 0..8 {
        let e = detector.process(&[0.0; FRAME]);
        assert!(e.speaking);
        assert_eq!(e.confirmed_ms, 0);
    }
    assert_eq!(detector.process(&vowel).event, Event::None);
    let mut ends = 0;
    for _ in 0..40 {
        let e = detector.process(&[0.0; FRAME]);
        ends += usize::from(e.event == Event::End);
    }
    assert_eq!(ends, 1);
}

#[test]
fn a_playback_match_cannot_seed_the_motor_veto() {
    for mut detector in [Detector::default(), Detector::narrowband()] {
        let mut reference = PlaybackReference::default();
        let note = tone(650.);
        // The microphone level and tone do not change. Only the
        // independent reference reveals the sound no longer matches.
        for _ in 0..12 {
            let e = detector.process_with_playback(&note, &note, &mut reference);
            assert!(!e.speaking);
            assert_eq!(e.confirmed_ms, 0);
        }
        let other = tone(950.);
        let mut openings = 0;
        for _ in 12..64 {
            let e = detector.process_with_playback(&note, &other, &mut reference);
            openings += usize::from(e.event == Event::Start);
        }
        assert_eq!(openings, 1);
        let mut ends = 0;
        for _ in 64..128 {
            let e = detector.process_with_playback(&[0.; FRAME], &other, &mut reference);
            ends += usize::from(e.event == Event::End);
        }
        assert_eq!(ends, 1);
    }
}

#[test]
fn referenced_playback_is_rejected_and_the_next_near_voice_can_start() {
    let mut detector = Detector::default();
    let mut reference = PlaybackReference::default();
    let far = tone(650.0);
    let near = tone(950.0);
    let silence = [0.0; FRAME];
    for _ in 0..24 {
        let e = detector.process_with_playback(&far, &far, &mut reference);
        assert!(!e.speaking);
        assert_eq!(e.confirmed_ms, 0);
    }
    for _ in 0..20 {
        detector.process_with_playback(&silence, &silence, &mut reference);
    }
    assert!((0..10).any(|_| {
        detector
            .process_with_playback(&near, &silence, &mut reference)
            .event
            == Event::Start
    }));
}

#[test]
fn narrowband_profile_survives_a_route_barrier_and_discarded_pitch_does_not() {
    let mut detector = Detector::narrowband();
    for _ in 0..2 {
        for _ in 0..10 {
            assert_eq!(detector.process(&tone(100.0)).event, Event::None);
        }
        for _ in 0..10 {
            detector.process(&tone(900.0));
        }
        assert_eq!(detector.suppress(), Event::End);
        assert!(detector.upper.is_some());
        assert_eq!(detector.process(&[0.0; FRAME]).confirmed_ms, 0);
    }
}
