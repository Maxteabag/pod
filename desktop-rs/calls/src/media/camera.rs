//! The person's camera. It is open only while somebody can see through it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use livekit::webrtc::prelude::*;
use livekit::webrtc::video_source::native::NativeVideoSource;
use nokhwa::pixel_format::RgbFormat;
use nokhwa::utils::{CameraFormat, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType, Resolution};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use super::points;
use crate::Picture;

/// What is asked for. The camera gives what comes closest.
const WIDTH: u32 = 1_280;
const HEIGHT: u32 = 720;
const FRAMES: u32 = 30;
/// How long it may take until the first picture.
const OPENS: Duration = Duration::from_secs(8);

/// Whoever turns the camera off and on again waits until the device was let
/// go: it is there for one at a time.
static DEVICE: Mutex<()> = Mutex::new(());

/// How wide and how high its pictures are.
pub(super) type Size = (u32, u32);

pub(super) struct Camera {
    /// Whom the pictures go to besides the person themselves.
    to: Arc<Mutex<Option<NativeVideoSource>>>,
    on: Arc<AtomicBool>,
    /// The first picture says how large they are. It ends with the last one.
    sizes: UnboundedReceiver<Size>,
    /// Until when there has to be a picture, while there is none.
    opens: Option<tokio::time::Instant>,
}

impl Camera {
    /// Opens the computer's first camera, and waits for nothing. `own` gets
    /// each of its pictures.
    pub fn open(own: impl Fn(&Picture) + Send + 'static) -> Self {
        Self::of(Device::open, OPENS, own)
    }

    fn of(device: impl FnOnce() -> Option<Device> + Send + 'static, patience: Duration, own: impl Fn(&Picture) + Send + 'static) -> Self {
        let (to, on) = (Arc::new(Mutex::new(None::<NativeVideoSource>)), Arc::new(AtomicBool::new(true)));
        let (tell, sizes) = unbounded_channel();
        let (goes_to, is_on) = (to.clone(), on.clone());
        // A device belongs to the thread that opened it.
        std::thread::spawn(move || {
            let _alone = DEVICE.lock().unwrap_or_else(PoisonError::into_inner);
            let wanted = || is_on.load(Ordering::Relaxed);
            let Some(mut device) = wanted().then(device).flatten() else { return };
            let (begun, mut told) = (Instant::now(), false);
            while let Some(picture) = device.picture().filter(|_| wanted()) {
                if !std::mem::replace(&mut told, true) {
                    let _ = tell.send((picture.width, picture.height));
                }
                own(&picture);
                let source = goes_to.lock().unwrap_or_else(PoisonError::into_inner).clone();
                if let Some(source) = source {
                    send(&source, &picture, begun.elapsed());
                }
            }
        });
        Self { to, on, sizes, opens: Some(tokio::time::Instant::now() + patience) }
    }

    /// The size of its pictures, once there is one. None when none comes, or
    /// no more.
    pub async fn says(&mut self) -> Option<Size> {
        let size = self.sizes.recv();
        let Some(opens) = self.opens else { return size.await };
        let size = tokio::time::timeout_at(opens, size).await.ok().flatten();
        if size.is_some() {
            self.opens = None;
        }
        size
    }

    pub fn is_open(&self) -> bool {
        self.opens.is_none()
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
    Drawn { shown: u32, last: u32 },
}

impl Device {
    fn open() -> Option<Self> {
        #[cfg(feature = "fake")]
        if let Ok(how) = std::env::var("CLARP_CALL_DRAWS") {
            return Some(Self::drawn(&how));
        }
        let wanted = CameraFormat::new(Resolution::new(WIDTH, HEIGHT), FrameFormat::MJPEG, FRAMES);
        let closest = RequestedFormat::new::<RgbFormat>(RequestedFormatType::Closest(wanted));
        let mut camera = nokhwa::Camera::new(CameraIndex::Index(0), closest).ok()?;
        camera.open_stream().ok()?;
        Some(Self::Camera(camera))
    }

    /// After how many milliseconds it is open, and after how many pictures
    /// somebody pulls it out: `1500`, or `1,40`.
    #[cfg(feature = "fake")]
    fn drawn(how: &str) -> Self {
        let (late, last) = how.split_once(',').unwrap_or((how, ""));
        std::thread::sleep(Duration::from_millis(late.parse().unwrap_or(0)));
        Self::Drawn { shown: 0, last: last.parse().unwrap_or(u32::MAX) }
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
            Self::Drawn { shown, last } => {
                if shown == last {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(66));
                *shown += 1;
                let bar = *shown * 16 % 640;
                let point = |column: u32| if (bar..bar + 80).contains(&column) { [230, 160, 40] } else { [30, 70, 120] };
                let points = (0..360).flat_map(|_| (0..640).flat_map(point)).collect();
                Some(Picture { width: 640, height: 360, points })
            }
        }
    }
}

#[cfg(all(test, feature = "fake"))]
mod tests {
    use std::sync::mpsc::channel;

    use super::*;

    const SOON: Duration = Duration::from_secs(5);

    fn run<T>(work: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap().block_on(work)
    }

    #[test]
    fn one_that_is_pulled_out_says_so() {
        run(async {
            let mut camera = Camera::of(|| Some(Device::drawn("0,3")), SOON, |_| {});
            assert!(!camera.is_open());
            assert_eq!(camera.says().await, Some((640, 360)));
            assert!(camera.is_open());
            assert_eq!(camera.says().await, None);
        });
    }

    /// Nobody sees through one that came too late, and the next one can have
    /// the device.
    #[test]
    fn one_that_takes_too_long_is_let_go() {
        run(async {
            let (saw, seen) = channel();
            let mut late = Camera::of(|| Some(Device::drawn("400")), Duration::from_millis(100), move |_| { let _ = saw.send(()); });
            assert_eq!(late.says().await, None);
            drop(late);
            let mut next = Camera::of(|| Some(Device::drawn("0")), SOON, |_| {});
            assert_eq!(next.says().await, Some((640, 360)));
            assert!(seen.recv().is_err(), "its light went out before anything was seen");
        });
    }

    #[test]
    fn a_computer_without_one_says_so_at_once() {
        run(async {
            let begun = Instant::now();
            assert_eq!(Camera::of(|| None, SOON, |_| {}).says().await, None);
            assert!(begun.elapsed() < SOON);
        });
    }
}
