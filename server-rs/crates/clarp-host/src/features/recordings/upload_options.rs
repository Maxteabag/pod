//! Recording a single file needs neither program. Query before a new take and
//! on recovery, since installing or removing a tool does not restart the Host.
use super::*;
use std::{process::Stdio, time::Duration};

#[derive(Serialize)]
pub(crate) struct UploadOptions {
    pub(crate) ffmpeg: bool,
    pub(crate) ffprobe: bool,
    preferred: &'static str,
}

impl UploadOptions {
    pub(crate) fn line(&self) -> String {
        match (self.ffmpeg, self.ffprobe) {
            (true, true) => {
                "OK    Recordings: rolling and single-file uploads available".to_owned()
            }
            (ffmpeg, ffprobe) => {
                let missing = match (ffmpeg, ffprobe) {
                    (false, true) => "ffmpeg",
                    (true, false) => "ffprobe",
                    _ => "ffmpeg and ffprobe",
                };
                format!(
                    "WARN  Recordings: {missing} unavailable. Use a single file. Keep pending segments for retry."
                )
            }
        }
    }
}

async fn available(name: &str) -> bool {
    let mut child = crate::child::asynchronous(name);
    child
        .arg("-version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    // A hung tool must not keep the microphone waiting indefinitely.
    matches!(tokio::time::timeout(Duration::from_secs(3),child.status()).await,Ok(Ok(status)) if status.success())
}

pub(crate) async fn check() -> UploadOptions {
    let (ffmpeg, ffprobe) = tokio::join!(available("ffmpeg"), available("ffprobe"));
    UploadOptions {
        ffmpeg,
        ffprobe,
        preferred: if ffmpeg && ffprobe {
            "rolling"
        } else {
            "single_file"
        },
    }
}

pub(super) async fn get_options() -> Json<UploadOptions> {
    Json(check().await)
}

pub(super) fn unavailable(tool: &str) -> Error {
    Error(
        StatusCode::SERVICE_UNAVAILABLE,
        json!({
            "error":format!("{tool} is unavailable. Your recording segments are saved. Retry when {tool} is available."),
            "tool":tool,"retryable":true
        }),
    )
}

pub(super) async fn require_probe() -> Answer<()> {
    if available("ffprobe").await {
        Ok(())
    } else {
        Err(unavailable("ffprobe"))
    }
}
