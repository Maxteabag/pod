use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use clarp_net::{MediaClient, MediaRange, MediaReadError};

use super::cache::{Scope, slab_cache};
use super::{CHUNK, ERROR_GENERIC, ERROR_LOADING_FAILED, ERROR_UNSUPPORTED, PROTOCOL, StreamInfo};

/// The player can stop while mpv is still opening its first Range, before
/// mpv has a cookie to cancel. Once open, each cookie can also stop alone.
#[derive(Default)]
pub(super) struct Interrupt {
    stopped: AtomicBool,
    wake: tokio::sync::Notify,
}

impl Interrupt {
    pub(super) fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        self.wake.notify_waiters();
    }

    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    async fn wait(&self) {
        // Register before checking the flag so a concurrent notify_waiters
        // cannot land in between the check and the subscription.
        let notified = self.wake.notified();
        if !self.stopped() {
            notified.await;
        }
    }
}

/// The media a `clarp-media://<n>` stream reads.
pub(super) struct Source {
    api: MediaClient,
    scope: Scope,
    // Shared across every callback cookie on this mount. Cache eviction or
    // a no-store response cannot turn a replacement into another old slab.
    validator: OnceLock<Option<String>>,
    path: String,
    runtime: tokio::runtime::Handle,
    closing: Arc<Interrupt>,
    failed: AtomicBool,
    playing: AtomicBool,
}

impl Source {
    pub(super) fn new(
        api: MediaClient, runtime: tokio::runtime::Handle, base: &str, path: &str, closing: Arc<Interrupt>, autoplay: bool,
    ) -> Self {
        let scope = Scope::new(&api, base, path);
        Self {
            api, scope, validator: OnceLock::new(), path: path.to_owned(), runtime, closing,
            failed: AtomicBool::new(false), playing: AtomicBool::new(autoplay),
        }
    }

    pub(super) fn set_playing(&self, playing: bool) {
        self.playing.store(playing, Ordering::Relaxed);
    }

    pub(super) fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }

    pub(super) fn fail(&self) {
        if !self.failed.swap(true, Ordering::AcqRel) {
            self.closing.stop();
            super::backing::remove(&self.runtime, &self.scope);
            slab_cache().lock().expect("slabs").remove(&self.scope);
        }
    }

    pub(super) fn verify(&self, actual: Option<&str>) -> Result<(), String> {
        let pinned = self.validator.get_or_init(|| actual.map(str::to_owned));
        if pinned.as_deref() != actual {
            return Err("The computer changed the media representation".into());
        }
        Ok(())
    }

    async fn interruptible(
        &self, cancel: &Interrupt, read: impl Future<Output = Result<MediaRange, MediaReadError>>,
    ) -> Result<MediaRange, MediaReadError> {
        tokio::select! {
            biased;
            _ = self.closing.wait() => Err("cancelled".into()),
            _ = cancel.wait() => Err("cancelled".into()),
            part = read => part,
        }
    }

    async fn fetch(&self, cancel: &Interrupt, start: u64, length: u64) -> Result<MediaRange, MediaReadError> {
        let read = async {
            if let Some(hit) = super::backing::read(&self.scope, start, length).await {
                return Ok(hit);
            }
            let expected = self.validator.get().and_then(|tag| tag.as_deref());
            self.api.playback_range(self.scope.generation, &self.path, start, length, expected).await
        };
        self.interruptible(cancel, read).await
    }
}

pub(super) fn sources() -> &'static Mutex<HashMap<u64, Arc<Source>>> {
    static SOURCES: OnceLock<Mutex<HashMap<u64, Arc<Source>>>> = OnceLock::new();
    SOURCES.get_or_init(Mutex::default)
}

/// mpv can cancel a blocked read from another thread. Both callbacks only
/// borrow the cookie immutably. Cancellation never takes the reader lock.
struct Cookie {
    reader: Mutex<Stream>,
    cancel: Arc<Interrupt>,
}

struct Prefetch {
    start: u64,
    length: u64,
    task: tokio::task::JoinHandle<Result<MediaRange, MediaReadError>>,
}

impl Prefetch {
    fn covers(&self, position: u64) -> bool {
        (self.start..self.start + self.length).contains(&position)
    }
}

impl Drop for Prefetch {
    fn drop(&mut self) {
        // Also covers a cancelled join. Dropping a JoinHandle alone would
        // leave the request running after a seek or a close.
        self.task.abort();
    }
}

struct Stream {
    source: Arc<Source>,
    cancel: Arc<Interrupt>,
    position: u64,
    total: Option<u64>,
    buffer: Arc<Vec<u8>>,
    buffer_start: u64,
    prefetch: Option<Prefetch>,
    checked_next: bool,
    contiguous: u64,
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.cancel.stop();
    }
}

impl Stream {
    fn check_active(&self) -> Result<(), String> {
        if self.cancel.stopped() || self.source.closing.stopped() {
            return Err("cancelled".into());
        }
        if self.source.scope.generation != self.source.api.media_generation() {
            return Err("Media endpoint changed".into());
        }
        Ok(())
    }

    fn demand(&mut self, start: u64) -> Result<(MediaRange, u64), String> {
        let source = &self.source;
        if let Some(mut job) = self.prefetch.take_if(|job| job.covers(start)) {
            let join = async { (&mut job.task).await.map_err(|_| "Media prefetch stopped")? };
            match source.runtime.block_on(source.interruptible(&self.cancel, join)) {
                Ok(part) if part.fresh_until.is_none_or(|until| until > std::time::Instant::now()) => {
                    return Ok((part, job.length));
                }
                // Retry only a missed speculation. A direct read has no
                // retry loop. Bad ranges and validator failures stay fatal.
                Err(MediaReadError::Interrupted(_)) | Ok(_) => self.check_active()?,
                Err(MediaReadError::Rejected(message)) => return Err(message),
            }
        }
        source.runtime.block_on(source.fetch(&self.cancel, start, CHUNK))
            .map(|part| (part, CHUNK))
            .map_err(MediaReadError::message)
    }

    fn load_slab(&mut self, slab: u64) -> Result<(), String> {
        self.check_active()?;
        let start = slab * CHUNK;
        let cached = {
            let mut cache = slab_cache().lock().expect("slabs");
            let hit = cache.get(&self.source.scope, slab);
            if hit.is_some() {
                self.source.verify(cache.validator(&self.source.scope))?;
            }
            hit
        };
        if let Some((bytes, total)) = cached {
            drop(self.prefetch.take_if(|job| job.covers(start)));
            self.check_length(start, CHUNK, total, bytes.len())?;
            self.buffer = bytes;
        } else {
            // Publish a prefetched part only when it is actually consumed.
            // A stale seek, cancellation or failed read cannot populate RAM.
            let (mut part, length) = self.demand(start)?;
            self.check_active()?;
            self.check_length(part.start, length, part.total, part.bytes.len())?;
            if !part.bytes.is_empty() { self.source.verify(part.validator.as_deref())?; }
            let tag = part.validator.zip(part.fresh_until)
                .filter(|(_, deadline)| *deadline > std::time::Instant::now());
            if tag.is_none() {
                // The current decoder can consume both halves of a single
                // response. No block may be offered to a later stream.
                super::backing::remove(&self.source.runtime, &self.source.scope);
                slab_cache().lock().expect("slabs").remove(&self.source.scope);
                self.buffer_start = part.start;
                self.buffer = Arc::new(part.bytes);
                self.checked_next = false;
                return Ok(());
            }
            let first = part.start / CHUNK;
            // Split only after validating the entire response. Both slabs
            // retain independent allocations and independent LRU lifetimes.
            let tail = if part.bytes.len() > CHUNK as usize {
                let tail = part.bytes.split_off(CHUNK as usize);
                part.bytes.shrink_to_fit();
                Some(Arc::new(tail))
            } else {
                None
            };
            let head = Arc::new(part.bytes);
            let mut cache = slab_cache().lock().expect("slabs");
            self.check_active()?;
            if !cache.validate(&self.source.scope, tag.as_ref()) {
                return Err("The computer's media changed during playback".into());
            }
            cache.insert(&self.source.scope, first, head.clone(), self.total);
            if let Some(tail) = &tail {
                cache.insert(&self.source.scope, first + 1, tail.clone(), self.total);
            }
            cache.record_expiry(&self.source.scope, tag.clone());
            drop(cache);
            if let (Some(total), Some(tag)) = (self.total, &tag) && part.disk {
                super::backing::store(&self.source.runtime, &self.source.scope, total, tag, first, head.clone(), tail.clone());
            } else {
                super::backing::remove(&self.source.runtime, &self.source.scope);
            }
            self.buffer = if first == slab { head } else { tail.ok_or("Missing media slab")? };
        }
        self.buffer_start = start;
        self.checked_next = false;
        Ok(())
    }

    fn check_length(&mut self, start: u64, requested: u64, total: Option<u64>, received: usize) -> Result<(), String> {
        if total.is_some_and(|t| t > i64::MAX as u64 || self.total.is_some_and(|old| t != old))
            || total.or(self.total).is_some_and(|t| received as u64 != requested.min(t.saturating_sub(start)))
        {
            return Err("The computer's media length changed".into());
        }
        // Without Content-Length, a complete short 200 still confirms EOF.
        self.total = total.or(self.total).or_else(|| {
            (received > 0 && (received as u64) < requested).then_some(start + received as u64)
        });
        Ok(())
    }

    fn maybe_prefetch(&mut self) {
        // The initial demux probe can continue into the next block even
        // when opening paused. Farther into the clip only read ahead
        // while playing.
        let head = self.buffer_start == 0;
        let playing = self.source.playing.load(Ordering::Relaxed);
        if !head && !playing {
            return;
        }
        self.checked_next = true;
        let next = self.buffer_start + self.buffer.len() as u64;
        if !next.is_multiple_of(CHUNK) || self.total.is_some_and(|t| next >= t) || self.prefetch.is_some() {
            return;
        }
        // The first request and random seeks stay small. After sustained
        // reads a single request can cover two adjacent misses.
        let sequential = self.contiguous >= CHUNK;
        let (start, length) = {
            let cache = slab_cache().lock().expect("slabs");
            let cached = |offset| cache.contains(&self.source.scope, offset / CHUNK);
            let mut start = next;
            if playing && sequential && cached(start) {
                start += CHUNK;
            }
            if self.total.is_some_and(|t| start >= t) || cached(start) {
                return;
            }
            let pair = (head || sequential) && self.total.is_some_and(|t| start + CHUNK < t) && !cached(start + CHUNK);
            (start, if pair { 2 * CHUNK } else { CHUNK })
        };
        let source = self.source.clone();
        let cancel = self.cancel.clone();
        let task = self.source.runtime.spawn(async move { source.fetch(&cancel, start, length).await });
        self.prefetch = Some(Prefetch { start, length, task });
    }

    fn seek(&mut self, offset: i64) -> i64 {
        if offset < 0 || self.check_active().is_err() {
            return i64::from(ERROR_GENERIC);
        }
        let position = offset as u64;
        if self.position != position {
            // Rewinding within the current block still leaves its immediate
            // successor useful. Keep that one request private to the reader
            // until demand validates it. A jump elsewhere still cancels it.
            let end = self.buffer_start + self.buffer.len() as u64;
            let within = (self.buffer_start..end).contains(&position);
            drop(self.prefetch.take_if(|job| {
                !job.covers(position) && !(within && job.start == end)
            }));
            self.contiguous = 0;
            self.checked_next = false;
            self.position = position;
        }
        offset
    }

    fn read(&mut self, out: &mut [u8]) -> Result<usize, String> {
        self.check_active()?;
        if out.is_empty() || self.total.is_some_and(|t| self.position >= t) {
            return Ok(0);
        }
        if self.position < self.buffer_start || self.position >= self.buffer_start + self.buffer.len() as u64 {
            self.load_slab(self.position / CHUNK)?;
            self.check_active()?;
        }
        let from = (self.position - self.buffer_start) as usize;
        if from >= self.buffer.len() {
            return Ok(0);
        }
        let n = out.len().min(self.buffer.len() - from);
        out[..n].copy_from_slice(&self.buffer[from..from + n]);
        self.position += n as u64;
        // A short probe near the end of a slab should not trigger another
        // Range. Wait for half a slab of contiguous reads after a seek.
        self.contiguous += n as u64;
        if !self.checked_next && self.contiguous >= CHUNK / 2 && from + n >= CHUNK as usize / 2 {
            self.maybe_prefetch();
        }
        Ok(n)
    }
}

pub(super) unsafe extern "C" fn stream_open(user: *mut c_void, uri: *mut c_char, info: *mut StreamInfo) -> c_int {
    // SAFETY: mpv passes a NUL-terminated URI and a writable info struct.
    let uri = unsafe { CStr::from_ptr(uri) }.to_string_lossy();
    let Some(id) = uri.strip_prefix(&format!("{PROTOCOL}://")).and_then(|n| n.parse::<u64>().ok()) else {
        return ERROR_LOADING_FAILED;
    };
    // Only this player's own registration can select its Host.
    if id != user.addr() as u64 {
        return ERROR_LOADING_FAILED;
    }
    let Some(source) = sources().lock().expect("sources").get(&id).cloned() else {
        return ERROR_LOADING_FAILED;
    };
    let cancel = Arc::new(Interrupt::default());
    let mut stream = Stream {
        source,
        cancel: cancel.clone(),
        position: 0,
        total: None,
        buffer: Arc::new(Vec::new()),
        buffer_start: 0,
        prefetch: None,
        checked_next: false,
        contiguous: 0,
    };
    if let Err(error) = stream.load_slab(0) {
        if error != "cancelled" {
            stream.source.fail();
            eprintln!("clarp-slint video: couldn't open the media: {error}");
        }
        return ERROR_LOADING_FAILED;
    }
    if stream.buffer.is_empty() || stream.check_active().is_err() {
        return ERROR_LOADING_FAILED;
    }
    let cookie = Box::new(Cookie { reader: Mutex::new(stream), cancel });
    // SAFETY: as above.
    let info = unsafe { &mut *info };
    info.cookie = Box::into_raw(cookie).cast();
    info.read_fn = Some(stream_read);
    info.seek_fn = Some(stream_seek);
    info.size_fn = Some(stream_size);
    info.close_fn = Some(stream_close);
    info.cancel_fn = Some(stream_cancel);
    0
}

unsafe extern "C" fn stream_read(cookie: *mut c_void, buf: *mut c_char, n: u64) -> i64 {
    // SAFETY: mpv keeps the cookie live until close. buf holds n writable bytes.
    let cookie = unsafe { &*cookie.cast::<Cookie>() };
    let out = unsafe { std::slice::from_raw_parts_mut(buf.cast::<u8>(), n as usize) };
    let mut stream = cookie.reader.lock().expect("reader");
    match stream.read(out) {
        Ok(n) => n as i64,
        Err(error) => {
            if error != "cancelled" {
                stream.source.fail();
                eprintln!("clarp-slint video: a read failed: {error}");
            }
            -1
        }
    }
}

unsafe extern "C" fn stream_seek(cookie: *mut c_void, offset: i64) -> i64 {
    // SAFETY: as in stream_read.
    let cookie = unsafe { &*cookie.cast::<Cookie>() };
    cookie.reader.lock().expect("reader").seek(offset)
}

unsafe extern "C" fn stream_size(cookie: *mut c_void) -> i64 {
    // SAFETY: as in stream_read.
    let cookie = unsafe { &*cookie.cast::<Cookie>() };
    cookie.reader.lock().expect("reader").total.map(|t| t as i64).unwrap_or(i64::from(ERROR_UNSUPPORTED))
}

unsafe extern "C" fn stream_close(cookie: *mut c_void) {
    // SAFETY: mpv closes the cookie exactly once, after the last callback.
    drop(unsafe { Box::from_raw(cookie.cast::<Cookie>()) });
}

unsafe extern "C" fn stream_cancel(cookie: *mut c_void) {
    // SAFETY: as in stream_read. The stop handle is shared with the reader.
    unsafe { &*cookie.cast::<Cookie>() }.cancel.stop();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn paused_rewinds_into_the_head_do_not_restart_speculative_reads() {
        let runtime = tokio::runtime::Handle::current();
        let api = clarp_net::ApiClient::new(runtime.clone(), |_| {});
        let base = "https://example.invalid/";
        api.set_endpoint(url::Url::parse(base).unwrap(), "fixture");
        let source = Arc::new(Source::new(
            api.into(), runtime, base, "/media/test", Arc::new(Interrupt::default()), false,
        ));
        let mut stream = Stream {
            source,
            cancel: Arc::new(Interrupt::default()),
            position: 0,
            total: Some(CHUNK + 4096),
            buffer: Arc::new(vec![7; CHUNK as usize]),
            buffer_start: 0,
            prefetch: None,
            checked_next: false,
            contiguous: 0,
        };
        let mut out = vec![0; (CHUNK / 2) as usize];
        // The runtime does not poll the future until this task yields.
        assert_eq!(stream.read(&mut out).unwrap(), out.len());
        let ticket = stream.prefetch.as_ref().unwrap().task.id();
        for at in [7, 0, 128, 0] {
            assert_eq!(stream.seek(at), at);
            assert_eq!(stream.read(&mut out).unwrap(), out.len());
            assert_eq!(stream.prefetch.as_ref().unwrap().task.id(), ticket);
            assert!(out.iter().all(|&b| b == 7));
        }
        let far = (3 * CHUNK) as i64;
        assert_eq!(stream.seek(far), far);
        assert!(stream.prefetch.is_none());
    }
}
