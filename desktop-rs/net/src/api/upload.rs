use super::*;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;

const CHUNK: u64 = 8 * 1024 * 1024;

pub struct Upload {
    pub file: std::fs::File,
    pub size: u64,
    pub name: String,
    pub content_type: String,
    pub session: String,
    pub id: String,
    pub chunked: bool,
}

impl Upload {
    pub(super) fn stream(self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let file = tokio::fs::File::from_std(self.file).take(self.size);
        let stream = futures_util::stream::try_unfold(file, |mut file| async move {
            let mut buffer = vec![0; 65536];
            let n = file.read(&mut buffer).await?;
            buffer.truncate(n);
            Ok::<_, std::io::Error>((n > 0).then_some((buffer, file)))
        });
        request
            .header(
                "X-File-Name",
                clarp_core::endpoint::percent_encode_segment(&self.name),
            )
            .header("X-Session", self.session)
            .header("X-Upload-ID", self.id)
            .header(CONTENT_TYPE, self.content_type)
            .header(reqwest::header::CONTENT_LENGTH, self.size)
            .body(reqwest::Body::wrap_stream(stream))
    }
}

impl ApiClient {
    pub fn upload_file(&self, tag: &str, upload: Upload) {
        self.send_json(
            tag,
            Method::POST,
            "/upload",
            &[],
            Body::Upload(upload),
            None,
            JsonMode::Normal,
        );
    }

    pub(super) async fn execute_upload(
        &self,
        tag: &str,
        url: Url,
        auth: Option<HeaderValue>,
        upload: Upload,
    ) -> ApiReply {
        if !upload.chunked || upload.size <= 2 * CHUNK {
            return self
                .execute_mutate_json(tag, Method::POST, url, auth, Body::Upload(upload), None)
                .await;
        }

        // Keep every request on the same endpoint and bearer even across re-pairing.
        let send = |method, suffix: &str, body| {
            let mut target = url.clone();
            target.set_path(&format!("{}/chunked/{suffix}", url.path()));
            self.execute_mutate_json(tag, method, target, auth.clone(), body, None)
        };
        let invalid = |message: &str| ApiReply::Failed {
            tag: tag.to_owned(),
            message: message.to_owned(),
            status: 0,
        };
        let start = Body::Json(json!({
            "filename": upload.name, "content_type": upload.content_type, "session": upload.session,
            "upload_id": upload.id, "total_size": upload.size,
        }));
        let reply = send(Method::POST, "start", start).await;
        let ApiReply::Json { object, .. } = &reply else {
            return reply;
        };
        if object.get("already_uploaded") == Some(&Value::Bool(true))
            && let Some(Value::Object(result)) = object.get("result")
        {
            return ApiReply::Json {
                tag: tag.to_owned(),
                object: Arc::new(result.clone()),
            };
        }
        let Some(token) = object
            .get("chunk_upload_id")
            .and_then(Value::as_str)
            .filter(|s| {
                !s.is_empty()
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
            })
        else {
            return invalid("Invalid upload token");
        };

        let result = async {
            let mut file = tokio::fs::File::from_std(upload.file);
            let mut hash = Sha256::new();
            let mut offset = 0;
            while offset < upload.size {
                let length = CHUNK.min(upload.size - offset);
                let mut body = vec![0; length as usize];
                if let Err(error) = file.read_exact(&mut body).await {
                    return invalid(&error.to_string());
                }
                hash.update(&body);
                let chunk = Body::Bytes {
                    body,
                    content_type: "application/octet-stream".into(),
                    headers: vec![("X-Chunk-Offset".into(), offset.to_string())],
                };
                let reply = send(Method::PUT, token, chunk).await;
                let ApiReply::Json { object, .. } = reply else {
                    return reply;
                };
                offset += length;
                if object.get("received_bytes").and_then(Value::as_u64) != Some(offset) {
                    return invalid("Unexpected upload offset");
                }
            }
            let finish = Body::Json(json!({"sha256": format!("{:x}", hash.finalize())}));
            send(Method::POST, &format!("{token}/finish"), finish).await
        }
        .await;
        if matches!(result, ApiReply::Failed { .. }) {
            send(Method::DELETE, token, Body::None).await;
        }
        result
    }
}

impl ApiClient {
    pub fn rename_recording(&self, tag: &str, path: &str, title: &str) {
        self.send_json(
            tag,
            Method::PATCH,
            path,
            &[],
            Body::Json(json!({"title": title})),
            None,
            JsonMode::Normal,
        );
    }

    pub fn save_recording(&self, tag: &str, upload: Upload, duration: u64) {
        self.send_json(
            tag,
            Method::POST,
            "/recordings",
            &[],
            Body::Recording(upload, duration),
            None,
            JsonMode::Normal,
        );
    }

    // Both stages use the original pairing, including after a Host switch.
    pub(super) async fn execute_recording(
        &self,
        tag: &str,
        url: Url,
        auth: Option<HeaderValue>,
        mut upload: Upload,
        duration: u64,
    ) -> ApiReply {
        let body = if upload.size > 2 * CHUNK {
            let mut target = url.clone();
            target.set_path(&format!(
                "{}/upload",
                url.path().trim_end_matches("/recordings")
            ));
            upload.chunked = true;
            let mut data = json!({
                "upload_id": upload.id, "filename": upload.name, "mime_type": upload.content_type,
                "duration_ms": duration, "source_device": "Desktop", "auto_transcribe": true
            });
            let reply = self.execute_upload(tag, target, auth.clone(), upload).await;
            let ApiReply::Json { object, .. } = reply else {
                return reply;
            };
            if let Some(path) = object.get("path") {
                data["path"] = path.clone();
            }
            Body::Json(data)
        } else {
            Body::Recording(upload, duration)
        };
        self.execute_mutate_json(
            tag,
            Method::POST,
            url,
            auth,
            body,
            Some(std::time::Duration::from_secs(180)),
        )
        .await
    }
}
