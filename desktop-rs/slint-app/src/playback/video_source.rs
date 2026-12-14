//! Bounded reads of one revision of a video, shared by the embedded and
//! system players. Only Rust holds the issuing Host's credentials.

use clarp_net::{ApiClient, MediaRange};

pub(super) const CHUNK: u64 = 512 * 1024;

pub(crate) struct VideoSource {
    api: ApiClient,
    generation: u64,
    path: String,
    filename: String,
    metadata: tokio::sync::OnceCell<Metadata>,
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
    let ext = std::path::Path::new(filename)
        .extension()
        .and_then(|e| e.to_str());
    let sniffed = if bytes.get(4..8) == Some(b"ftyp") {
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
    pub fn new(api: ApiClient, path: String, filename: String) -> Self {
        Self {
            generation: api.media_generation(),
            api,
            path,
            filename,
            metadata: tokio::sync::OnceCell::new(),
        }
    }

    pub(super) fn current(&self) -> bool {
        self.api.media_generation() == self.generation
    }

    pub(super) async fn metadata(&self) -> Result<&Metadata, String> {
        if !self.current() {
            return Err("Media endpoint changed".into());
        }
        self.metadata
            .get_or_try_init(|| async {
                let first = self
                    .api
                    .media_range_at(self.generation, &self.path, 0, CHUNK)
                    .await?;
                let total = first
                    .total
                    .or_else(|| {
                        (first.bytes.len() < CHUNK as usize).then_some(first.bytes.len() as u64)
                    })
                    .ok_or("The Host did not report the video size")?;
                let format = format(first.content_type.as_deref(), &self.filename, &first.bytes);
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
        let part = self
            .api
            .playback_range(
                self.generation,
                &self.path,
                start,
                length,
                meta.first.validator.as_deref(),
            )
            .await
            .map_err(|error| error.message())?;
        if part.total.is_some_and(|total| total != meta.total)
            || part.bytes.len() as u64 != length
            || part.validator != meta.first.validator
        {
            return Err("The Host changed the video during playback".into());
        }
        Ok(part.bytes)
    }

    pub async fn save(&self) -> Result<tempfile::TempPath, String> {
        use std::io::Write;

        let meta = self.metadata().await?;
        let format = meta.format.ok_or("No known video file format")?;
        if meta.total == 0
            || !clarp_core::links::is_safe_openable_artifact(
                &format!("video.{}", format.extension),
                &meta.first.bytes,
            )
        {
            return Err("The Host did not send an openable video file".into());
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
