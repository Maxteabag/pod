use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use clarp_core::endpoint::error_message;
use reqwest::header::{CONTENT_TYPE, ETAG, HeaderValue, IF_NONE_MATCH};
use reqwest::{Method, StatusCode};
use serde_json::Value;
use url::Url;

use super::{
    ApiClient, ApiReply, Body, CachedJson, EtagCache, JSON_ACCEPT, JsonMode, JsonRead, auth_headers_with_value,
    http_status_text, queue_chip_error, request_error, traffic_route,
};

impl<V: Clone> EtagCache<CachedJson<V>> {
    fn begin(&mut self, key: &str) -> JsonRead {
        self.clock += 1;
        JsonRead { issued: self.clock, validator: self.etag(key) }
    }

    // A 304 can only validate the exact entry named in If-None-Match.
    // A miss starts a new, unconditional read under the same cache lock.
    fn replay_or_retry(&mut self, key: &str, read: &mut JsonRead, returned: Option<&HeaderValue>) -> Option<V> {
        self.clock += 1;
        if let Some(sent) = read.validator.as_ref()
            && returned.is_none_or(|etag| etag == sent)
            && let Some(entry) = self.entries.get_mut(key)
            && entry.etag == sent
        {
            entry.last_used = self.clock;
            entry.value.issued = entry.value.issued.max(read.issued);
            return Some(entry.value.body.clone());
        }
        *read = JsonRead { issued: self.clock, validator: None };
        None
    }

    fn store_json(&mut self, key: &str, issued: u64, etag: Option<HeaderValue>, body: V, size: usize) {
        // Independent reads of one URL can finish in reverse order. A
        // slower 200 must neither replace nor evict a newer validated entry.
        if self.entries.get(key).is_some_and(|entry| entry.value.issued > issued) {
            return;
        }
        if let Some(etag) = etag {
            self.insert(key.to_owned(), etag, CachedJson { issued, body }, size);
        } else {
            self.remove(key);
        }
    }
}

impl ApiClient {
    // Called with the endpoint read lock held, before spawning the worker.
    pub(super) fn begin_json_read(&self, key: &str, tag_only: bool) -> JsonRead {
        if tag_only {
            self.conditional_etags.lock().expect("etag lock").begin(key)
        } else {
            self.json_etag.lock().expect("etag lock").begin(key)
        }
    }

    // Test the generation inside the cache lock. With the reverse order,
    // retirement could clear the cache between the test and a late insert.
    fn current_cache<'a, V>(
        &self, generation: u64, cache: &'a Mutex<EtagCache<V>>,
    ) -> Option<MutexGuard<'a, EtagCache<V>>> {
        let cache = cache.lock().expect("etag lock");
        (self.media_generation() == generation).then_some(cache)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn execute_get_json(
        &self,
        tag: &str,
        url: Url,
        auth: Option<HeaderValue>,
        generation: u64,
        mut read: JsonRead,
        timeout: Option<Duration>,
        mode: JsonMode,
    ) -> ApiReply {
        let tag_only = mode == JsonMode::TagOnly;
        let cache_key = url.as_str();
        let route = traffic_route(&url);
        let mut retried_miss = false;
        loop {
            let mut headers = auth_headers_with_value(auth.as_ref(), JSON_ACCEPT);
            if let Some(etag) = read.validator.clone() {
                headers.insert(IF_NONE_MATCH, etag);
            }
            // A form's capture policy must come from the recorded origin.
            let client = if tag.starts_with("form-events-config:") { &self.media } else { &self.api };
            let mut request = client.get(url.clone()).headers(headers);
            if let Some(timeout) = timeout {
                request = request.timeout(timeout);
            }
            let response = match request.send().await {
                Err(error) => {
                    return ApiReply::Failed {
                        tag: tag.to_owned(),
                        message: request_error(&error, timeout),
                        status: 0,
                    };
                }
                Ok(response) => response,
            };
            let status = response.status();
            let etag = response.headers().get(ETAG).cloned();
            if status == StatusCode::NOT_MODIFIED && mode != JsonMode::Fresh {
                self.record_traffic(route, 0);
                let hit = if tag_only {
                    self.current_cache(generation, &self.conditional_etags)
                        .and_then(|mut cache| cache.replay_or_retry(cache_key, &mut read, etag.as_ref()))
                        .map(|()| ApiReply::NotModified { tag: tag.to_owned() })
                } else {
                    self.current_cache(generation, &self.json_etag)
                        .and_then(|mut cache| cache.replay_or_retry(cache_key, &mut read, etag.as_ref()))
                        .map(|object| ApiReply::Json { tag: tag.to_owned(), object })
                };
                if let Some(reply) = hit {
                    return reply;
                }
                if !retried_miss && self.media_generation() == generation {
                    retried_miss = true;
                    continue;
                }
                return ApiReply::Failed {
                    tag: tag.to_owned(),
                    message: http_status_text(status),
                    status: status.as_u16(),
                };
            }
            let body = response.bytes().await;
            self.record_traffic(route, body.as_ref().map_or(0, |b| b.len() as u64));
            return match body {
                Err(error) => ApiReply::Failed {
                    tag: tag.to_owned(),
                    message: request_error(&error, timeout),
                    status: status.as_u16(),
                },
                Ok(body) if !status.is_success() => ApiReply::Failed {
                    message: if tag.starts_with("queue-chip:") {
                        queue_chip_error(&body, &http_status_text(status))
                    } else {
                        error_message(&body, &http_status_text(status))
                    },
                    tag: tag.to_owned(),
                    status: status.as_u16(),
                },
                Ok(body) => match serde_json::from_slice::<Value>(&body) {
                    Ok(Value::Object(object)) => {
                        let object = Arc::new(object);
                        if tag_only {
                            if let Some(mut cache) = self.current_cache(generation, &self.conditional_etags) {
                                let size = etag.as_ref().map_or(0, |tag| tag.as_bytes().len());
                                cache.store_json(cache_key, read.issued, etag, (), size);
                            }
                        } else if mode != JsonMode::Fresh
                            && let Some(mut cache) = self.current_cache(generation, &self.json_etag)
                        {
                            cache.store_json(cache_key, read.issued, etag, object.clone(), body.len());
                        }
                        ApiReply::Json { tag: tag.to_owned(), object }
                    }
                    Ok(_) => ApiReply::Failed {
                        tag: tag.to_owned(),
                        message: "Invalid JSON response: not an object".into(),
                        status: status.as_u16(),
                    },
                    Err(error) => ApiReply::Failed {
                        tag: tag.to_owned(),
                        message: format!("Invalid JSON response: {error}"),
                        status: status.as_u16(),
                    },
                },
            };
        }
    }

    pub(super) async fn execute_mutate_json(
        &self,
        tag: &str,
        method: Method,
        url: Url,
        auth: Option<HeaderValue>,
        body: Body,
        timeout: Option<Duration>,
    ) -> ApiReply {
        // Submissions and journal batches belong only to their original Host.
        let form = tag.starts_with("form-events:")
            || (url.path().contains("/artifacts/") && url.path().ends_with("/submit"));
        let client = if form { &self.media } else { &self.api };
        let mut headers = auth_headers_with_value(auth.as_ref(), JSON_ACCEPT);
        crate::by_agent::mark(&mut headers);
        let mut request = client.request(method, url).headers(headers);
        request = match body {
            Body::Recording(upload, duration) => {
                let name = upload.name.clone();
                upload.stream(request
                    .header("X-Filename", name)
                    .header("X-Recording-Device", "Desktop")
                    .header("X-Recording-Auto-Transcribe", "false")
                    .header("X-Recording-Duration-Ms", duration))
            },
            Body::Upload(upload) => upload.stream(request),
            Body::None => request,
            Body::Json(value) => request
                .header(CONTENT_TYPE, JSON_ACCEPT)
                .body(serde_json::to_vec(&value).unwrap_or_default()),
            Body::Bytes { body, content_type, headers } => {
                let mut request = request.header(CONTENT_TYPE, content_type).body(body);
                for (name, value) in headers {
                    request = request.header(name, value);
                }
                request
            }
        };
        if let Some(timeout) = timeout {
            request = request.timeout(timeout);
        }
        match request.send().await {
            Err(error) => ApiReply::Failed {
                tag: tag.to_owned(),
                message: request_error(&error, timeout),
                status: 0,
            },
            Ok(response) => {
                let status = response.status();
                match response.bytes().await {
                    Err(error) => ApiReply::Failed {
                        tag: tag.to_owned(),
                        message: request_error(&error, timeout),
                        status: status.as_u16(),
                    },
                    Ok(body) if !status.is_success() => ApiReply::Failed {
                        message: if tag.starts_with("queue-chip:") {
                            queue_chip_error(&body, &http_status_text(status))
                        } else {
                            error_message(&body, &http_status_text(status))
                        },
                        tag: tag.to_owned(),
                        status: status.as_u16(),
                    },
                    Ok(body) => match serde_json::from_slice::<Value>(&body) {
                        Ok(Value::Object(object)) => ApiReply::Json { tag: tag.to_owned(), object: Arc::new(object) },
                        Ok(_) => ApiReply::Failed {
                            tag: tag.to_owned(),
                            message: "Invalid JSON response: not an object".into(),
                            status: status.as_u16(),
                        },
                        Err(error) => ApiReply::Failed {
                            tag: tag.to_owned(),
                            message: format!("Invalid JSON response: {error}"),
                            status: status.as_u16(),
                        },
                    },
                }
            }
        }
    }
}
