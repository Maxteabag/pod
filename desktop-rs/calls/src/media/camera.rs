//! The person's camera. It is open only while somebody can see through it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use livekit::webrtc::prelude::*;
use livekit::webrtc::video_source::VideoResolution;
use livekit::webrtc::video_source::native::NativeVideoSource;
use nokhwa::pixel_format::RgbFormat;
use nokhwa::utils::{CameraFormat, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType, Resolution};

use super::points;
use crate::Picture;

/// What is asked for. The camera gives what comes closest.
const WIDTH: u32 = 1_280;
const HEIGHT: u32 = 720;
const FRAMES: u32 = 30;
/// How long it may take until the first picture.
const OPENS: Duration = Duration::from_secs(8);

pub(super) struct Camera {
    width: u32,
    height: u32,
    /// Whom the pictures go to besides the person themselves.
    to: Arc<Mutex<Option<NativeVideoSource>>>,
    on: Arc<AtomicBool>,
}

impl Camera {
    /// Opens the computer's first camera. `own` gets each of its pictures.
    /// None without one that works.
    pub fn open(own: impl Fn(&Picture) + Send + 'static) -> Option<Self> {
        let (to, on) = (Arc::new(Mutex::new(None::<NativeVideoSource>)), Arc::new(AtomicBool::new(true)));
        let (tell, opened) = channel();
        let (goes_to, is_on) = (to.clone(), on.clone());
        // A device belongs to the thread that opened it.
        std::thread::spawn(move || {
            let Some(mut device) = Device::open() else { return };
            let begun = Instant::now();
            let mut tell = Some(tell);
            while is_on.load(Ordering::Relaxed) {
                let Some(picture) = device.picture() else { return };
                if let Some(tell) = tell.take() {
                    let _ = tell.send((picture.width, picture.height));
                }
                own(&picture);
                let source = goes_to.lock().unwrap_or_else(PoisonError::into_inner).clone();
                if let Some(source) = source {
                    send(&source, &picture, begun.elapsed());
                }
            }
        });
        let (width, height) = opened.recv_timeout(OPENS).ok()?;
        Some(Self { width, height, to, on })
    }

    pub fn resolution(&self) -> VideoResolution {
        VideoResolution { width: self.width, height: self.height }
    }

    pub fn sends_to(&self, source: NativeVideoSource) {
        *self.to.lock().unwrap_or_else(PoisonError::into_inner) = Some(source);
    }
}

/// The light beside the camera goes out.
impl Drop for Camera {
    fn drop(&mut self) {
        self.on.store(false, Ordering::Relaxed);
    }
}

fn send(source: &NativeVideoSource, picture: &Picture, at: Duration) {
    let mut buffer = I420Buffer::new(picture.width, picture.height);
    let rows = buffer.strides();
    let (y, u, v) = buffer.data_mut();
    points::sent(picture, y, u, v, (rows.0 as usize, rows.1 as usize, rows.2 as usize));
    let timestamp_us = i64::try_from(at.as_micros()).unwrap_or(i64::MAX);
    source.capture_frame(&VideoFrame { rotation: VideoRotation::VideoRotation0, timestamp_us, frame_metadata: None, buffer });
}

enum Device {
    Camera(nokhwa::Camera),
    /// For a check on a computer without a camera: a bar that wanders.
    #[cfg(feature = "fake")]
    Drawn(u32),
}

impl Device {
    fn open() -> Option<Self> {
        #[cfg(feature = "fake")]
        if std::env::var_os("CLARP_CALL_DRAWS").is_some() {
            return Some(Self::Drawn(0));
        }
        let wanted = CameraFormat::new(Resolution::new(WIDTH, HEIGHT), FrameFormat::MJPEG, FRAMES);
        let closest = RequestedFormat::new::<RgbFormat>(RequestedFormatType::Closest(wanted));
        let mut camera = nokhwa::Camera::new(CameraIndex::Index(0), closest).ok()?;
        camera.open_stream().ok()?;
        Some(Self::Camera(camera))
    }

    /// Waits for the next one. None when there are no more.
    fn picture(&mut self) -> Option<Picture> {
        match self {
            Self::Camera(camera) => {
                let image = camera.frame().ok()?.decode_image::<RgbFormat>().ok()?;
                let (width, height) = image.dimensions();
                Some(Picture { width, height, points: image.into_raw() })
            }
            #[cfg(feature = "fake")]
            Self::Drawn(n) => {
                std::thread::sleep(Duration::from_millis(66));
                *n += 1;
                let bar = *n * 16 % 640;
                let point = |column: u32| if (bar..bar + 80).contains(&column) { [230, 160, 40] } else { [30, 70, 120] };
                let points = (0..360).flat_map(|_| (0..640).flat_map(point)).collect();
                Some(Picture { width: 640, height: 360, points })
            }
        }
    }
}
