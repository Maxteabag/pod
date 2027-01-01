//! Live calls use 24 kHz mono both ways. Keep the device handles on their
//! owning thread and release them as soon as the socket drops.
use std::sync::mpsc;
use tokio::sync::{mpsc as channel, oneshot};

pub struct Audio {
    pub input: channel::Receiver<Vec<u8>>,
    pub output: mpsc::Sender<Vec<u8>>,
}

// i18n: Calls page, error: the microphone or the speaker cannot be used
fn no_audio() -> String {
    clarp_core::tr!("The microphone or speaker is not available.")
}

/// A check's own devices (`CLARP_TEST_CALL_AUDIO`): the microphone brings
/// silence, and what comes out is heard by nobody.
#[cfg(feature = "e2e")]
fn silence() -> Audio {
    let (tx, input) = channel::channel(10);
    let (output, rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        while !tx.is_closed() {
            let _ = tx.try_send(vec![0; 960]);
            rx.try_iter().for_each(drop);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    });
    Audio { input, output }
}

pub async fn open(controls: clarp_net::control_voice::AudioControl) -> Result<Audio, String> {
    #[cfg(feature = "e2e")]
    if std::env::var_os("CLARP_TEST_CALL_AUDIO").is_some() {
        return Ok(silence());
    }
    if std::env::var_os("CLARP_AUDIO_INPUT").is_some() {
        // i18n: Calls page, error: the microphone cannot be used
        return Err(clarp_core::tr!("The microphone is not available."));
    }
    let (started, ready) = oneshot::channel();
    let (tx, input) = channel::channel(10);
    let (output, rx) = mpsc::channel::<Vec<u8>>();
    std::thread::Builder::new()
        .name("pod-call".into())
        .spawn(move || {
            let Ok(builder) = rodio::microphone::MicrophoneBuilder::new()
                .default_device()
                .and_then(|b| b.default_config())
            else {
                return;
            };
            let Ok(microphone) = builder.open_stream() else {
                return;
            };
            let Ok(mut sink) = rodio::DeviceSinkBuilder::open_default_sink() else {
                return;
            };
            sink.log_on_drop(false);
            let player = rodio::Player::connect_new(sink.mixer());
            let mono = std::num::NonZeroU16::MIN;
            let rate = std::num::NonZeroU32::new(24_000).unwrap();
            let stream = rodio::source::UniformSourceIterator::new(microphone, mono, rate);
            if started.send(()).is_err() {
                return;
            }
            let mut chunk = Vec::with_capacity(960);
            for sample in stream {
                chunk.extend_from_slice(&((sample.clamp(-1., 1.) * 32767.) as i16).to_le_bytes());
                if chunk.len() < 960 {
                    continue;
                }
                if tx.is_closed() {
                    break;
                }
                if controls.held() || !controls.speaker() {
                    if !player.empty() {
                        player.clear();
                    }
                    for _ in rx.try_iter() {}
                }
                if controls.muted() || controls.held() {
                    chunk.clear();
                } else {
                    let _ = tx.try_send(std::mem::replace(&mut chunk, Vec::with_capacity(960)));
                }
                for data in rx.try_iter() {
                    if data.is_empty() {
                        player.clear();
                        continue;
                    }
                    let samples = data
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.)
                        .collect::<Vec<_>>();
                    player.append(rodio::buffer::SamplesBuffer::new(mono, rate, samples));
                    player.play();
                }
            }
        })
        .map_err(|_| no_audio())?;
    ready.await.map_err(|_| no_audio())?;
    Ok(Audio { input, output })
}
