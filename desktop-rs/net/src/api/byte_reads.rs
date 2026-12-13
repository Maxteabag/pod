use super::*;

impl ApiClient {
    pub(super) fn cancel_byte_reads(&self) {
        for (_, read) in self.in_flight_bytes.lock().expect("in-flight lock").drain() {
            read.abandoned.store(true, Ordering::Relaxed);
        }
    }

    /// The address has answered with a different server identity. Retire
    /// provisional bytes without disturbing unrelated JSON requests.
    pub fn discard_host_bytes(&self) {
        let _endpoint = self.endpoint.write().expect("endpoint lock");
        self.cancel_byte_reads();
        self.bytes_etag.lock().expect("etag lock").clear();
    }

    /// Fetch authenticated media (avatars, attachments). Only the Host's own
    /// origin may receive the bearer token.
    pub fn get_bytes(&self, tag: &str, path: &str) {
        let tag = tag.to_owned();
        // Capture the credential, origin and generation together. Otherwise
        // a concurrent re-pair can stamp an old bearer with a new generation.
        let endpoint = self.endpoint.read().expect("endpoint lock");
        let (url, auth, generation, cached_etag) = {
            let url = endpoint.base.as_ref().and_then(|base| {
                resolve(base, path).filter(|url| same_origin(url, base))
            });
            let cached_etag = url.as_ref().and_then(|url| self.bytes_etag.lock().expect("etag lock").etag(url.as_str()));
            (url, endpoint.auth_header.clone(), self.media_generation(), cached_etag)
        };
        let Some(url) = url else {
            drop(endpoint);
            self.deliver(generation, ApiReply::Failed { tag, message: "Refusing cross-origin authenticated media".into(), status: 0 });
            return;
        };
        let cache_key = url.as_str().to_owned();
        let coalescing_key: BytesInFlightKey = (generation, cache_key.clone());
        let (cancel, cancelled) = tokio::sync::oneshot::channel();
        let abandoned = {
            let mut in_flight = self.in_flight_bytes.lock().expect("in-flight lock");
            if let Some(read) = in_flight.get_mut(&coalescing_key) {
                if picture_too_large(&tag, read.checked_length) {
                    drop(in_flight);
                    drop(endpoint);
                    self.deliver(generation, oversized_picture(tag));
                } else {
                    read.waiters.push(tag);
                }
                return;
            }
            let abandoned = Arc::new(AtomicBool::new(false));
            in_flight.insert(coalescing_key.clone(), ByteRead {
                waiters: vec![tag], checked_length: 0, abandoned: abandoned.clone(), _cancel: cancel,
            });
            abandoned
        };
        drop(endpoint);
        let this = self.clone();
        self.runtime.spawn(async move {
            let reply = tokio::select! {
                biased;
                _ = cancelled => return,
                reply = this.execute_get_bytes(url, auth, &cache_key, cached_etag, generation, &abandoned) => reply,
            };
            let read = {
                let mut reads = this.in_flight_bytes.lock().expect("in-flight lock");
                // An abandoned read must never take a replacement's waiters.
                if abandoned.load(Ordering::Relaxed) { return; }
                reads.remove(&coalescing_key)
            };
            if let Some(read) = read {
                this.deliver_all(generation, read.waiters, reply);
            }
        });
    }

    /// Detach a unique consumer. While any other consumer remains it still
    /// owns the original transfer. After the last leaves, a remount starts
    /// a fresh read even if the server is still sending the old response.
    pub fn abandon_bytes(&self, tag: &str) {
        self.in_flight_bytes.lock().expect("in-flight lock").retain(|_, read| {
            read.waiters.retain(|waiting| waiting != tag);
            if read.waiters.is_empty() {
                read.abandoned.store(true, Ordering::Relaxed);
                return false;
            }
            true
        });
    }

    /// Publish the crossing and detach exactly the waiters over their own
    /// limit in one critical section. Never call the sink under this lock.
    pub(super) fn detach_oversized_pictures(&self, generation: u64, path: &str, abandoned: &AtomicBool, length: usize) -> bool {
        let key = (generation, path.to_owned());
        let (photos, keep) = {
            let mut reads = self.in_flight_bytes.lock().expect("in-flight lock");
            let Some(read) = reads.get_mut(&key) else { return false };
            if !std::ptr::eq(read.abandoned.as_ref(), abandoned) { return false; }
            read.checked_length = length;
            let (photos, others) = std::mem::take(&mut read.waiters).into_iter()
                .partition::<Vec<_>, _>(|tag| picture_too_large(tag, length));
            read.waiters = others;
            let keep = !read.waiters.is_empty();
            if !keep {
                abandoned.store(true, Ordering::Relaxed);
                reads.remove(&key);
            }
            (photos, keep)
        };
        for tag in photos {
            self.deliver(generation, oversized_picture(tag));
        }
        // A sink may have released the file while receiving a rejection.
        keep && !abandoned.load(Ordering::Relaxed)
    }

    pub(super) async fn execute_get_bytes(
        &self,
        url: Url,
        auth: Option<HeaderValue>,
        cache_key: &str,
        mut cached_etag: Option<HeaderValue>,
        generation: u64,
        abandoned: &AtomicBool,
    ) -> ApiReply {
        let mut retried_miss = false;
        loop {
            let mut headers = auth_headers_with_value(auth.as_ref(), MEDIA_ACCEPT);
            if let Some(etag) = cached_etag.clone() {
                headers.insert(IF_NONE_MATCH, etag);
            }
            let response = match self.media.get(url.clone()).headers(headers).send().await {
                Err(error) if error.is_connect() && descriptor_exhausted(&error) => {
                    return ApiReply::PortraitSocketUnavailable { tag: String::new(), message: error.to_string() };
                }
                Err(error) => return ApiReply::Failed { tag: String::new(), message: error.to_string(), status: 0 },
                Ok(response) => response,
            };
            let status = response.status();
            let etag = response.headers().get(ETAG).cloned();
            if matches!(status.as_u16(), 401 | 403 | 404 | 410) || (status.is_success() && etag.is_none()) {
                let mut cache = self.bytes_etag.lock().expect("etag lock");
                if self.media_generation() == generation && !abandoned.load(Ordering::Relaxed) {
                    cache.remove(cache_key);
                }
            }
            if status == StatusCode::NOT_MODIFIED {
                let cached = {
                    let mut cache = self.bytes_etag.lock().expect("etag lock");
                    if !abandoned.load(Ordering::Relaxed) && self.media_generation() == generation
                        && cached_etag.is_some() && cache.etag(cache_key) == cached_etag
                    {
                        cache.hit(cache_key, etag)
                    } else {
                        None
                    }
                };
                if let Some(cached) = cached {
                    return ApiReply::Bytes {
                        tag: String::new(),
                        bytes: cached.bytes,
                        content_type: cached.content_type,
                    };
                }
                if !retried_miss && !abandoned.load(Ordering::Relaxed) && self.media_generation() == generation {
                    retried_miss = true;
                    cached_etag = None;
                    continue;
                }
                return ApiReply::Failed {
                    tag: String::new(),
                    message: http_status_text(status),
                    status: status.as_u16(),
                };
            }
            let content_type = response
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_owned();
            if !status.is_success() {
                return ApiReply::Failed {
                    tag: String::new(), message: http_status_text(status), status: status.as_u16(),
                };
            }
            let mut response = response;
            let mut bytes = Vec::new();
            let mut limit = next_picture_limit(0);
            loop {
                match response.chunk().await {
                    Ok(Some(chunk)) => {
                        if abandoned.load(Ordering::Relaxed) {
                            return ApiReply::Failed { tag: String::new(), message: "Cancelled".into(), status: 0 };
                        }
                        let length = bytes.len().saturating_add(chunk.len());
                        if length > limit {
                            if !self.detach_oversized_pictures(generation, cache_key, abandoned, length) {
                                return oversized_picture(String::new());
                            }
                            limit = next_picture_limit(length);
                        }
                        if length > bytes.capacity() {
                            let capacity = length.max(bytes.capacity().saturating_mul(2));
                            bytes.reserve_exact(capacity.min(limit) - bytes.len());
                        }
                        bytes.extend_from_slice(&chunk);
                    }
                    Ok(None) => break,
                    Err(error) => return ApiReply::Failed {
                        tag: String::new(), message: error.to_string(), status: status.as_u16(),
                    },
                }
            }
            if let Some(etag) = etag {
                let mut cache = self.bytes_etag.lock().expect("etag lock");
                if self.media_generation() == generation && !abandoned.load(Ordering::Relaxed) {
                    if bytes.len() <= cache.max_item_bytes && bytes.len() <= cache.max_bytes {
                        cache.insert(
                            cache_key.to_owned(), etag,
                            CachedBytes { bytes: bytes.clone(), content_type: content_type.clone() },
                            bytes.len(),
                        );
                    } else {
                        cache.remove(cache_key);
                    }
                }
            }
            return ApiReply::Bytes { tag: String::new(), bytes, content_type };
        }
    }
}
