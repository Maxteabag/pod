//! Build one mask from an already complete clip. A seek, a large podcast or
//! a gap in the player's cache must never start a second download.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rodio::Source;
use slint::{ComponentHandle, Rgba8Pixel, SharedPixelBuffer};

use super::{Kind, NOW, PlaybackBridge, Playing, client, current, platform};

const MAX_BYTES: usize = 2 << 20;
const MAX_SECONDS: f64 = 300.0;
const BARS: usize = 160;

#[derive(Default)]
pub(super) struct Request {
    started: bool,
    download: Option<u64>,
    cancelled: Option<Arc<AtomicBool>>,
    retry: Option<slint::Timer>,
}

impl Drop for Request {
    fn drop(&mut self) {
        if let Some(cancelled) = &self.cancelled {
            cancelled.store(true, Ordering::Release);
        }
    }
}

pub(super) fn on_state(playing: &mut Playing) {
    if playing.kind != Kind::Audio
        || playing.waveform.started
        || !playing.state.loaded
        || playing.state.failed.is_some()
        || playing.state.duration <= 0.0
    {
        return;
    }
    if playing.state.duration > MAX_SECONDS {
        playing.waveform.started = true;
        return;
    }
    match client::resident_clip(&playing.path, MAX_BYTES) {
        Ok(Some(clip)) => start(playing, clip),
        Err(_) if playing.waveform.retry.is_none() => {
            // A paused item may send no more state. One deferred lookup is
            // owned by this request, so a close or fallback drops its timer.
            let generation = playing.generation;
            let timer = slint::Timer::default();
            timer.start(slint::TimerMode::SingleShot, std::time::Duration::from_millis(2), move || {
                NOW.with_borrow_mut(|slot| {
                    let Some(p) = slot.as_mut() else { return };
                    if p.generation == generation && p.video.is_some() && p.ticker.is_none()
                        && !p.waveform.started && crate::app().is_some_and(|app| super::card::reusable(&app, p))
                    {
                        on_state(p);
                    }
                });
            });
            playing.waveform.retry = Some(timer);
        }
        _ => {}
    }
}

/// A second play may start another download on the very same mounted card.
/// A simple pause and resume retain both the request and its mask.
pub(super) fn follow_download(id: Option<u64>, bridge: &PlaybackBridge<'_>) {
    let changed = NOW.with(|slot| {
        let mut now = slot.borrow_mut();
        let Some(p) = now.as_mut() else { return false };
        if p.ticker.is_none() || p.waveform.download == id {
            return false;
        }
        p.waveform = Request {
            download: id,
            started: false,
            cancelled: None,
            retry: None,
        };
        true
    });
    if changed {
        bridge.set_has_waveform(false);
        bridge.set_waveform(slint::Image::default());
        super::floating::waveform(bridge);
    }
}

/// The audio-only fallback already owns a single download. Hand the worker
/// a bounded snapshot only if it still belongs to the mounted player.
pub(crate) fn from_download(artifact: &str, id: u64, bytes: &[u8]) {
    if bytes.is_empty() || bytes.len() > MAX_BYTES {
        return;
    }
    NOW.with(|slot| {
        let mut current = slot.borrow_mut();
        if let Some(playing) = current.as_mut()
            && playing.ticker.is_some()
            && playing.artifact == artifact
            && playing.waveform.download == Some(id)
            && !playing.waveform.started
            && playing.length <= MAX_SECONDS
        {
            start(playing, client::Clip { chunks: vec![Arc::new(bytes.to_vec())], source: None });
        }
    });
}

fn publish(bridge: &PlaybackBridge<'_>, image: slint::Image) {
    bridge.set_waveform(image);
    bridge.set_has_waveform(true);
    super::floating::waveform(bridge);
}

fn start(playing: &mut Playing, client::Clip { chunks, source }: client::Clip) {
    playing.waveform.started = true;
    if chunks.is_empty() {
        return;
    }
    let generation = playing.generation;
    let cancelled = Arc::new(AtomicBool::new(false));
    playing.waveform.cancelled = Some(cancelled.clone());
    let duration = if playing.state.duration > 0.0 {
        playing.state.duration
    } else {
        playing.length
    };
    #[cfg(feature = "e2e")]
    let began = std::time::Instant::now();
    // take_state holds NOW for this generation. Deliver a hit synchronously
    // while the fresh snapshot is still in hand, without queuing a callback.
    let ticket = if let Some(source) = source
        && playing.waveform.download.is_none()
        && let Some(window) = crate::window()
    {
        match client::probe(playing, source, &chunks) {
            client::Probe::Hit(image) => {
                publish(&window.global::<PlaybackBridge>(), image);
                #[cfg(feature = "e2e")]
                crate::e2e::audio_timing::published(
                    generation, began, chunks.iter().map(|b| b.len()).sum(), true, client::mask_bytes(),
                );
                return;
            }
            client::Probe::Decode(ticket) => ticket,
        }
    } else {
        std::sync::Weak::new()
    };
    platform::runtime::handle().spawn_blocking(move || {
        if cancelled.load(Ordering::Acquire) {
            return;
        }
        let size = chunks.iter().map(|b| b.len()).sum::<usize>();
        let mut bytes = Vec::with_capacity(size);
        for part in chunks {
            bytes.extend_from_slice(&part);
        }
        let Some(peaks) = decode(bytes, duration, &cancelled) else {
            return;
        };
        let mask = render(peaks);
        let _ = slint::invoke_from_event_loop(move || {
            if cancelled.load(Ordering::Acquire) || !current(generation) {
                return;
            }
            let Some(window) = crate::window() else {
                return;
            };
            let bridge = window.global::<PlaybackBridge>();
            let image = slint::Image::from_rgba8(mask);
            client::remember(ticket, &image, MAX_BYTES);
            publish(&bridge, image);
            #[cfg(feature = "e2e")]
            crate::e2e::audio_timing::published(generation, began, size, false, client::mask_bytes());
            #[cfg(feature = "e2e")]
            eprintln!(
                "playback waveform bytes={size} decode_to_bridge_ms={:.3}",
                began.elapsed().as_secs_f64() * 1000.0
            );
        });
    });
}

fn decode(bytes: Vec<u8>, duration: f64, cancelled: &AtomicBool) -> Option<[f32; BARS]> {
    if bytes.is_empty()
        || bytes.len() > MAX_BYTES
        || !duration.is_finite()
        || !(0.0..=MAX_SECONDS).contains(&duration)
    {
        return None;
    }
    let mut decoder = rodio::decoder::DecoderBuilder::new()
        .with_byte_len(bytes.len() as u64)
        .with_seekable(true)
        .with_data(std::io::Cursor::new(bytes))
        .build()
        .ok()?;
    let channels = usize::from(decoder.channels().get());
    let rate = decoder.sample_rate().get() as usize;
    if channels > 8 || !(8_000..=192_000).contains(&rate) {
        return None;
    }
    // Summarize 4 ms blocks before mapping to the actual decoded duration.
    // Container padding and variable bit rate do not shift the playhead.
    let block = (rate / 250) * channels;
    let limit = rate * channels * MAX_SECONDS as usize;
    let mut bins = Vec::new();
    let mut samples = 0;
    let mut high = 0.0_f32;
    loop {
        if cancelled.load(Ordering::Acquire) {
            return None;
        }
        let mut peak = 0.0_f32;
        let before = samples;
        for value in decoder.by_ref().take(block) {
            if !value.is_finite() {
                return None;
            }
            peak = peak.max(value.abs());
            samples += 1;
        }
        if samples > limit
            || decoder.channels().get() as usize != channels
            || decoder.sample_rate().get() as usize != rate
        {
            return None;
        }
        if samples == before {
            break;
        }
        high = high.max(peak);
        bins.push(peak);
    }
    let seconds = samples as f64 / (rate * channels) as f64;
    if high <= f32::EPSILON
        || (duration > 0.0 && (seconds - duration).abs() > (duration * 0.05).max(0.25))
    {
        return None;
    }
    Some(std::array::from_fn(|n| {
        let start = n * bins.len() / BARS;
        let end = ((n + 1) * bins.len()).div_ceil(BARS);
        bins[start..end].iter().copied().fold(0.0, f32::max) / high
    }))
}

fn render(peaks: [f32; BARS]) -> SharedPixelBuffer<Rgba8Pixel> {
    const WIDTH: usize = BARS * 4;
    const HALFWAY: usize = 28;
    let mut mask = SharedPixelBuffer::new(WIDTH as u32, 2 * HALFWAY as u32);
    let pixels = mask.make_mut_slice();
    for (i, peak) in peaks.into_iter().enumerate() {
        let h = ((HALFWAY as f32 * peak.sqrt()).round() as usize).clamp(1, HALFWAY);
        for y in HALFWAY - h..HALFWAY + h {
            let start = y * WIDTH + 4 * i;
            pixels[start..start + 3].fill(Rgba8Pixel {
                r: 255,
                g: 255,
                b: 255,
                a: 255,
            });
        }
    }
    mask
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peaks_follow_decoded_samples_and_refuse_unusable_sources() {
        let mut data = Vec::new();
        for i in 0..16_000 {
            // A quiet first half, then a clear peak in the second channel.
            data.extend_from_slice(&0_i16.to_le_bytes());
            data.extend_from_slice(&(if i < 8_000 { 0_i16 } else { 16_000 }).to_le_bytes());
        }
        let format = clarp_core::audio::PcmFormat {
            sample_rate: 16_000,
            channels: 2,
            bytes_per_sample: 2,
            float: false,
        };
        let clip = clarp_core::audio::encode_wav(&data, format);
        let live = AtomicBool::new(false);
        let peaks = decode(clip.clone(), 1.0, &live).unwrap();
        assert!(peaks[..BARS / 2 - 1].iter().all(|&p| p == 0.0));
        assert!(peaks[BARS / 2..].iter().all(|&p| p == 1.0));
        assert_eq!(render(peaks).width(), BARS as u32 * 4);
        assert!(decode(clip.clone(), 12.0, &live).is_none());
        assert!(decode(clip, 1.0, &AtomicBool::new(true)).is_none());
        assert!(decode(vec![1; 16], 1.0, &live).is_none());
        assert!(decode(vec![0; MAX_BYTES + 1], 1.0, &live).is_none());
    }
}
