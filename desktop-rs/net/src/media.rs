//! Where a player or a viewer takes a file from: a Host, or an organization
//! in which somebody shared it. Both are read in parts, by the path that the
//! artifact names, and neither the address nor the sign-in leaves this crate.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use clarp_core::org_client::{OrgAbilities, media_id};
use tokio::sync::{OnceCell, watch};

use crate::api::{MAX_PART, read_part, strong_etag};
use crate::org::OrgHttpClient;
use crate::org_media::{MAX_MEDIA_BYTES, OrgMediaError, checksum};
use crate::{ApiClient, MEDIA_READ_TIMEOUT, MediaRange, MediaReadError};

/// A file in an organization never changes. What was read of it counts for
/// this long, and not after the reader was retired.
const COUNTS: Duration = Duration::from_secs(3600);
/// So many files are held that a server only sends whole.
const HELD: usize = 2;

/// Clones share what they read, and are retired together.
#[derive(Clone)]
pub struct MediaClient(Origin);

#[derive(Clone)]
enum Origin {
    Host(ApiClient),
    Organization(Arc<Reader>),
}

/// Reads the files of one shared artifact.
struct Reader {
    client: OrgHttpClient,
    /// The organization sends parts of a file.
    parts: bool,
    /// The largest file it takes.
    most: u64,
    /// Hears that a file was refused to this person.
    refused: Box<dyn Fn() + Send + Sync>,
    over: watch::Sender<bool>,
    /// Files that came whole, the last one last.
    whole: Mutex<Vec<(String, Arc<Whole>)>>,
}

/// A file that is only sent whole.
#[derive(Default)]
struct Whole {
    file: OnceCell<File>,
    /// While it arrives: how much is here, and how long it is.
    here: AtomicU64,
    long: AtomicU64,
}

struct File {
    content_type: String,
    tag: String,
    bytes: Vec<u8>,
}

impl From<ApiClient> for MediaClient {
    fn from(host: ApiClient) -> Self {
        Self(Origin::Host(host))
    }
}

impl MediaClient {
    /// For the files of one artifact. `refused` hears that the organization
    /// doesn't let this person have one, so that the artifact is read again.
    pub fn of_organization(client: OrgHttpClient, abilities: &OrgAbilities, refused: impl Fn() + Send + Sync + 'static) -> Self {
        Self(Origin::Organization(Arc::new(Reader {
            client,
            parts: abilities.artifact_refs,
            most: abilities.media_bytes.unwrap_or(MAX_MEDIA_BYTES as u64),
            refused: Box::new(refused),
            over: watch::Sender::new(false),
            whole: Mutex::default(),
        })))
    }

    /// Changes when what was read before does not count any more.
    pub fn media_generation(&self) -> u64 {
        match &self.0 {
            Origin::Host(host) => host.media_generation(),
            Origin::Organization(reader) => reader.generation(),
        }
    }

    /// Identity shared by clones. A cache can compare weak pointers without
    /// keeping the client or its credentials alive.
    pub fn media_owner(&self) -> Weak<dyn Send + Sync> {
        match &self.0 {
            Origin::Host(host) => host.media_owner(),
            Origin::Organization(reader) => Arc::<Reader>::downgrade(reader),
        }
    }

    pub async fn media_range_at(&self, generation: u64, path: &str, start: u64, len: u64) -> Result<MediaRange, String> {
        self.playback_range(generation, path, start, len, None).await.map_err(MediaReadError::message)
    }

    /// Bytes `start..start + len` of the file at `path`, fewer at its end.
    /// `expected` names the file the bytes before them came from.
    pub async fn playback_range(
        &self, generation: u64, path: &str, start: u64, len: u64, expected: Option<&str>,
    ) -> Result<MediaRange, MediaReadError> {
        match &self.0 {
            Origin::Host(host) => host.playback_range(generation, path, start, len, expected).await,
            Origin::Organization(reader) => reader.range(generation, path, start, len, expected).await,
        }
    }

    /// How much of a file is here that has to arrive whole before any of it
    /// can be played, from 0 to 1.
    pub fn arriving(&self, path: &str) -> Option<f32> {
        let Origin::Organization(reader) = &self.0 else { return None };
        let id = media_id(path)?;
        let whole = reader.whole().iter().find(|(held, _)| held == id)?.1.clone();
        let long = whole.long.load(Ordering::Relaxed);
        (long > 0).then(|| whole.here.load(Ordering::Relaxed) as f32 / long as f32)
    }

    /// Nothing is read with it any more, and what is under way is dropped.
    pub fn retire_media(&self) {
        match &self.0 {
            Origin::Host(host) => host.retire_media(),
            Origin::Organization(reader) => {
                reader.over.send_replace(true);
                reader.whole().clear();
            }
        }
    }
}

impl Reader {
    fn generation(&self) -> u64 {
        u64::from(*self.over.borrow())
    }

    fn whole(&self) -> MutexGuard<'_, Vec<(String, Arc<Whole>)>> {
        self.whole.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn range(&self, generation: u64, path: &str, start: u64, len: u64, expected: Option<&str>) -> Result<MediaRange, MediaReadError> {
        let mut over = self.over.subscribe();
        if generation != 0 || *over.borrow_and_update() {
            return Err("The artifact is not shared any more".into());
        }
        let id = media_id(path).ok_or("Only files of the organization are read here")?;
        let len = len.clamp(1, MAX_PART);
        let read = async {
            if self.parts { self.part(id, start, len, expected).await } else { self.from_whole(id, start, len, expected).await }
        };
        tokio::select! {
            biased;
            _ = over.changed() => Err("The artifact was shared no more while it was read".into()),
            part = read => part,
        }
    }

    async fn part(&self, id: &str, start: u64, len: u64, expected: Option<&str>) -> Result<MediaRange, MediaReadError> {
        let last = start.saturating_add(len - 1);
        let mut request = self.client.api.media(id);
        request.headers.push(("Range".into(), format!("bytes={start}-{last}")));
        if let Some(tag) = expected.filter(|tag| strong_etag(tag)) {
            request.headers.push(("If-Range".into(), tag.to_owned()));
        }
        let started = Instant::now();
        let read = async {
            let response = self.client.open(request).await.map_err(MediaReadError::Interrupted)?;
            if matches!(response.status().as_u16(), 403 | 404) {
                (self.refused)();
            }
            read_part(response, start, last, started, expected).await
        };
        let late = |_| MediaReadError::Interrupted("The file stopped arriving".into());
        let mut part = tokio::time::timeout(MEDIA_READ_TIMEOUT, read).await.map_err(late)??;
        if !part.bytes.is_empty() && part.validator.as_deref().and_then(checksum).is_none() {
            return Err(OrgMediaError::Unproven.into());
        }
        // It is somebody else's: nothing of it is put on this computer's disk.
        part.disk = false;
        part.fresh_until = Some(started + COUNTS);
        Ok(part)
    }

    async fn from_whole(&self, id: &str, start: u64, len: u64, expected: Option<&str>) -> Result<MediaRange, MediaReadError> {
        let whole = self.held(id);
        let file = whole.file.get_or_try_init(|| self.fetch(id, &whole)).await?;
        if expected.is_some_and(|expected| expected != file.tag) {
            return Err("Another file is there now".into());
        }
        let long = file.bytes.len() as u64;
        let part = start.min(long) as usize..start.saturating_add(len).min(long) as usize;
        Ok(MediaRange {
            start,
            bytes: file.bytes[part].to_vec(),
            total: Some(long),
            content_type: Some(file.content_type.clone()),
            validator: Some(file.tag.clone()),
            // It is held here already.
            fresh_until: None,
            disk: false,
        })
    }

    fn held(&self, id: &str) -> Arc<Whole> {
        let mut held = self.whole();
        let whole = match held.iter().position(|(known, _)| known == id) {
            Some(at) => held.remove(at).1,
            None => Arc::default(),
        };
        held.push((id.to_owned(), whole.clone()));
        let old = held.len().saturating_sub(HELD);
        held.drain(..old);
        whole
    }

    async fn fetch(&self, id: &str, whole: &Whole) -> Result<File, MediaReadError> {
        /// However it ends, it is not arriving any more.
        struct Arriving<'a>(&'a Whole);
        impl Drop for Arriving<'_> {
            fn drop(&mut self) {
                self.0.long.store(0, Ordering::Relaxed);
            }
        }
        let found = self.client.media(id).await.inspect_err(|why| {
            if matches!(why, OrgMediaError::Refused(403 | 404)) {
                (self.refused)();
            }
        })?;
        let _arriving = Arriving(whole);
        whole.here.store(0, Ordering::Relaxed);
        whole.long.store(found.size.unwrap_or(0), Ordering::Relaxed);
        let (content_type, tag) = (found.content_type.clone(), format!("\"{}\"", found.sum()));
        let bytes = found.read(self.most, |here| whole.here.store(here, Ordering::Relaxed)).await?;
        Ok(File { content_type, tag, bytes })
    }
}
