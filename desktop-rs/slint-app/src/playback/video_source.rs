//! Bounded reads of one revision of a video, shared by the embedded and
//! system players. Only Rust holds the credentials of whoever keeps it.

use clarp_net::{MediaClient, MediaRange};

pub(super) const CHUNK: u64 = 512 * 1024;

pub(crate) struct VideoSource {
    input: Input,
    filename: String,
    mime_hint: Option<String>,
    metadata: tokio::sync::OnceCell<Metadata>,
}

enum Input {
    Kept { api: MediaClient, generation: u64, path: String },
    #[cfg(feature = "embedded-webview")]
    Local {
        root: std::path::PathBuf,
        path: std::path::PathBuf,
        file: tokio::sync::OnceCell<tokio::sync::Mutex<tokio::fs::File>>,
    },
}

pub(super) struct Metadata {
    pub total: u64,
    pub format: Option<Format>,
    first: MediaRange,
}

#[derive(Clone, Copy)]
pub(super) struct Format {
    pub mime: &'static str,
    extension: &'static str,
}

const FORMATS: &[Format] = &[
    Format { mime: "image/png", extension: "png" },
    Format { mime: "image/jpeg", extension: "jpg" },
    Format { mime: "image/webp", extension: "webp" },
    Format { mime: "audio/mpeg", extension: "mp3" },
    Format { mime: "audio/mp4", extension: "m4a" },
    Format { mime: "audio/wav", extension: "wav" },
    Format { mime: "audio/ogg", extension: "ogg" },
    Format { mime: "audio/opus", extension: "opus" },
    Format { mime: "audio/flac", extension: "flac" },
    Format { mime: "audio/aac", extension: "aac" },
    Format { mime: "image/gif", extension: "gif" },
    Format { mime: "image/bmp", extension: "bmp" },
    Format { mime: "image/svg+xml", extension: "svg" },
    Format {
        mime: "video/mp4",
        extension: "mp4",
    },
    Format {
        mime: "video/quicktime",
        extension: "mov",
    },
    Format {
        mime: "video/webm",
        extension: "webm",
    },
    Format {
        mime: "video/x-matroska",
        extension: "mkv",
    },
    Format {
        mime: "video/ogg",
        extension: "ogv",
    },
    Format {
        mime: "video/x-msvideo",
        extension: "avi",
    },
    Format {
        mime: "video/mpeg",
        extension: "mpeg",
    },
    Format {
        mime: "video/x-m4v",
        extension: "m4v",
    },
    Format {
        mime: "video/x-ms-wmv",
        extension: "wmv",
    },
    Format {
        mime: "video/mp2t",
        extension: "ts",
    },
    Format {
        mime: "video/3gpp",
        extension: "3gp",
    },
];

fn format(content_type: Option<&str>, filename: &str, bytes: &[u8]) -> Option<Format> {
    let mime = content_type.unwrap_or_default().split(';').next()?.trim();
    let mime = if mime.eq_ignore_ascii_case("audio/x-m4b") || mime.eq_ignore_ascii_case("audio/x-m4a") {
        "audio/mp4"
    } else if mime.eq_ignore_ascii_case("audio/x-wav") {
        "audio/wav"
    } else {
        mime
    };
    let ext = std::path::Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(|ext| if ext.eq_ignore_ascii_case("m4b") { "m4a" } else { ext });
    let sniffed = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("jpg")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some("webp")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("gif")
    } else if bytes.get(4..8) == Some(b"ftyp") {
        Some(if bytes.get(8..12) == Some(b"qt  ") {
            "mov"
        } else {
            "mp4"
        })
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"AVI ") {
        Some("avi")
    } else if bytes.starts_with(b"OggS") {
        Some("ogv")
    } else {
        None
    };
    FORMATS
        .iter()
        .copied()
        .find(|f| f.mime.eq_ignore_ascii_case(mime))
        .or_else(|| {
            FORMATS
                .iter()
                .copied()
                .find(|f| ext.is_some_and(|e| e.eq_ignore_ascii_case(f.extension)))
        })
        .or_else(|| {
            FORMATS
                .iter()
                .copied()
                .find(|f| Some(f.extension) == sniffed)
        })
}

impl VideoSource {
    pub fn new(api: impl Into<MediaClient>, path: String, filename: String) -> Self {
        let api = api.into();
        Self {
            input: Input::Kept { generation: api.media_generation(), api, path },
            filename,
            mime_hint: None,
            metadata: tokio::sync::OnceCell::new(),
        }
    }

    #[cfg(feature = "embedded-webview")]
    pub(crate) fn with_mime_hint(mut self, mime: String) -> Self {
        self.mime_hint = Some(mime);
        self
    }

    #[cfg(feature = "embedded-webview")]
    pub(crate) fn local(root: std::path::PathBuf, path: std::path::PathBuf, filename: String) -> Self {
        Self {
            input: Input::Local { root, path, file: tokio::sync::OnceCell::new() },
            filename,
            mime_hint: None,
            metadata: tokio::sync::OnceCell::new(),
        }
    }

    #[cfg(feature = "embedded-webview")]
    pub(crate) fn is_local(&self) -> bool {
        matches!(self.input, Input::Local { .. })
    }

    pub(super) fn current(&self) -> bool {
        match &self.input {
            Input::Kept { api, generation, .. } => api.media_generation() == *generation,
            #[cfg(feature = "embedded-webview")]
            Input::Local { .. } => true,
        }
    }

    async fn read(&self, start: u64, length: u64, validator: Option<&str>) -> Result<MediaRange, String> {
        match &self.input {
            Input::Kept { api, generation, path } => api
                .playback_range(*generation, path, start, length, validator)
                .await.map_err(|error| error.message()),
            #[cfg(feature = "embedded-webview")]
            Input::Local { root, path, file } => {
                use tokio::io::{AsyncReadExt, AsyncSeekExt};
                let file = file.get_or_try_init(|| async {
                    let root = tokio::fs::canonicalize(root).await?;
                    let path = tokio::fs::canonicalize(path).await?;
                    if !path.starts_with(root) || !tokio::fs::metadata(&path).await?.is_file() {
                        return Err(std::io::Error::other("File is outside the publishing workspace"));
                    }
                    tokio::fs::File::open(path).await.map(tokio::sync::Mutex::new)
                }).await.map_err(|error| error.to_string())?;
                let mut file = file.lock().await;
                let metadata = file.metadata().await.map_err(|error| error.to_string())?;
                let version = metadata.modified().ok().map(|time| format!("{time:?}-{}", metadata.len()));
                if validator.is_some() && validator != version.as_deref() {
                    return Err("The local file changed during playback".into());
                }
                let mut bytes = vec![0; metadata.len().saturating_sub(start).min(length) as usize];
                file.seek(std::io::SeekFrom::Start(start)).await.map_err(|error| error.to_string())?;
                file.read_exact(&mut bytes).await.map_err(|error| error.to_string())?;
                Ok(MediaRange {
                    start, bytes, total: Some(metadata.len()), content_type: None,
                    validator: version, fresh_until: None, disk: false,
                })
            }
        }
    }

    pub(super) async fn metadata(&self) -> Result<&Metadata, String> {
        if !self.current() {
            return Err("Media endpoint changed".into());
        }
        self.metadata
            .get_or_try_init(|| async {
                let first = self.read(0, CHUNK, None).await?;
                let total = first
                    .total
                    .or_else(|| {
                        (first.bytes.len() < CHUNK as usize).then_some(first.bytes.len() as u64)
                    })
                    .ok_or("The computer did not report the video size")?;
                let format = format(first.content_type.as_deref(), &self.filename, &[])
                    .or_else(|| format(self.mime_hint.as_deref(), "", &[]))
                    .or_else(|| format(None, "", &first.bytes));
                Ok(Metadata {
                    total,
                    format,
                    first,
                })
            })
            .await
    }

    pub(super) async fn part(
        &self,
        meta: &Metadata,
        start: u64,
        length: u64,
    ) -> Result<Vec<u8>, String> {
        if !self.current() {
            return Err("Media endpoint changed".into());
        }
        if start < meta.first.bytes.len() as u64 {
            let start = start as usize;
            let end = meta.first.bytes.len().min(start + length as usize);
            return Ok(meta.first.bytes[start..end].to_vec());
        }
        let part = self.read(start, length, meta.first.validator.as_deref()).await?;
        if part.total.is_some_and(|total| total != meta.total)
            || part.bytes.len() as u64 != length
            || part.validator != meta.first.validator
        {
            return Err("The computer changed the video during playback".into());
        }
        Ok(part.bytes)
    }

    pub async fn save(&self) -> Result<tempfile::TempPath, String> {
        use std::io::Write;

        let meta = self.metadata().await?;
        let format = meta.format.ok_or("No known media file format")?;
        if meta.total == 0
            || !clarp_core::links::is_safe_openable_artifact(
                &format!("video.{}", format.extension),
                &meta.first.bytes,
            )
        {
            return Err("The computer did not send an openable video file".into());
        }
        let folder = clarp_core::media::cache_dir()
            .ok_or("No cache folder")?
            .join("video");
        let (mut file, path) = tokio::task::spawn_blocking(move || {
            std::fs::create_dir_all(&folder)?;
            tempfile::Builder::new()
                .prefix("video-")
                .suffix(&format!(".{}", format.extension))
                .tempfile_in(folder)
                .map(tempfile::NamedTempFile::into_parts)
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
        let mut start = 0;
        while start < meta.total {
            let bytes = self
                .part(meta, start, CHUNK.min(meta.total - start))
                .await?;
            start += bytes.len() as u64;
            file = tokio::task::spawn_blocking(move || {
                file.write_all(&bytes)?;
                Ok::<_, std::io::Error>(file)
            })
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        }
        drop(file);
        Ok(path)
    }
}
