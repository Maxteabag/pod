//! Where a player or a viewer takes a file from: a Host, or an organization
//! in which somebody shared it. Both are read in parts, by the path that the
//! artifact names, and neither the address nor the sign-in leaves this crate.
//! What an artifact of one's own was before is read like something shared,
//! from the Host that keeps it.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use clarp_core::org_client::{OrgAbilities, media_id};
use tokio::io::AsyncWriteExt;
use tokio::sync::{OnceCell, watch};

use crate::api::{MAX_PART, read_part, strong_etag};
use crate::org::OrgHttpClient;
use crate::org_media::{MAX_MEDIA_BYTES, OrgMedia, OrgMediaError, checksum};
use crate::{ApiClient, MEDIA_READ_TIMEOUT, MediaRange, MediaReadError};

/// A file in an organization never changes. What was read of it counts for
/// this long, and not after the reader was retired.
const COUNTS: Duration = Duration::from_secs(3600);
/// So many files a player holds that a server only sends whole.
const HELD: usize = 2;

/// Clones share what they read, and are retired together.
#[derive(Clone)]
pub struct MediaClient(Origin);

#[derive(Clone)]
enum Origin {
    Host(ApiClient),
    /// With the files that came whole. They are large, so they go with the
    /// player that they came for.
    Organization(KeptFiles, Arc<Held>),
}

/// The file that was used last is at the end.
#[derive(Default)]
struct Held(Mutex<Vec<(String, Arc<Whole>)>>);

/// The files of one artifact, for everybody who shows it. Clones are retired
/// together.
#[derive(Clone)]
pub struct KeptFiles(Arc<Reader>);

struct Reader {
    keeper: Keeper,
    over: watch::Sender<bool>,
}

enum Keeper {
    Organization(Organization),
    /// One's own, as long as it is the one that was paired then.
    Host { host: ApiClient, paired: u64 },
}

struct Organization {
    client: OrgHttpClient,
    /// It sends parts of a file.
    parts: bool,
    /// The largest file it takes.
    most: u64,
    /// Hears that a file was refused to this person.
    refused: Box<dyn Fn() + Send + Sync>,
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

impl From<KeptFiles> for MediaClient {
    fn from(files: KeptFiles) -> Self {
        Self(Origin::Organization(files, Arc::default()))
    }
}

impl Held {
    fn all(&self) -> MutexGuard<'_, Vec<(String, Arc<Whole>)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn file(&self, id: &str) -> Arc<Whole> {
        let mut held = self.all();
        let whole = match held.iter().position(|(known, _)| known == id) {
            Some(at) => held.remove(at).1,
            None => Arc::default(),
        };
        held.push((id.to_owned(), whole.clone()));
        let old = held.len().saturating_sub(HELD);
        held.drain(..old);
        whole
    }

    /// How much of a file is here, from 0 to 1, while it arrives.
    fn arriving(&self, path: &str) -> Option<f32> {
        let id = media_id(path)?;
        let whole = self.all().iter().find(|(held, _)| held == id)?.1.clone();
        let long = whole.long.load(Ordering::Relaxed);
        (long > 0).then(|| whole.here.load(Ordering::Relaxed) as f32 / long as f32)
    }
}

impl KeptFiles {
    /// `refused` hears that the organization doesn't let this person have a
    /// file, so that the artifact is read again.
    pub fn new(client: OrgHttpClient, abilities: &OrgAbilities, refused: impl Fn() + Send + Sync + 'static) -> Self {
        Self::of(Keeper::Organization(Organization {
            client,
            parts: abilities.artifact_refs,
            most: abilities.media_bytes.unwrap_or(MAX_MEDIA_BYTES as u64),
            refused: Box::new(refused),
        }))
    }

    /// Those of something that this Host keeps.
    pub fn of_host(host: &ApiClient) -> Self {
        Self::of(Keeper::Host { host: host.clone(), paired: host.media_generation() })
    }

    fn of(keeper: Keeper) -> Self {
        Self(Arc::new(Reader { keeper, over: watch::Sender::new(false) }))
    }

    /// The whole file at `path`. One of an organization is checked: it is the
    /// one that was shared.
    pub async fn whole(&self, path: &str) -> Result<Vec<u8>, MediaReadError> {
        self.0.until_over(async {
            match &self.0.keeper {
                Keeper::Organization(organization) => {
                    let found = organization.find(file_of(path)?).await?;
                    Ok(found.read(organization.most, |_| {}).await?)
                }
                Keeper::Host { host, paired } => whole_of_host(host, *paired, path).await,
            }
        }).await
    }

    /// Writes the file at `path` to the disk as it comes, since it may be
    /// larger than what this computer can hold at once. `open` hears its
    /// checksum and says where it goes. What it gives with that comes back
    /// once all of the file is there, and is the one that was shared. `told`
    /// hears how much is there, and of how much.
    pub async fn save<T: Send + 'static>(
        &self, path: &str, open: impl FnOnce(&str) -> Result<(std::fs::File, T), String> + Send + 'static, mut told: impl FnMut(u64, Option<u64>) + Send,
    ) -> Result<T, MediaReadError> {
        let failed = |error: std::io::Error| MediaReadError::Rejected(error.to_string());
        self.0.until_over(async {
            let Keeper::Organization(organization) = &self.0.keeper else { return Err("Only files of an organization come like this".into()) };
            let found = organization.find(file_of(path)?).await?;
            let (sum, size) = (found.sum().to_owned(), found.size);
            let mut coming = found.coming(organization.most)?;
            let opened = tokio::task::spawn_blocking(move || open(&sum)).await.map_err(|error| error.to_string());
            let (file, place) = opened.flatten().map_err(MediaReadError::Rejected)?;
            let (mut file, mut here) = (tokio::fs::File::from_std(file), 0);
            while let Some(piece) = coming.next().await? {
                let piece = piece.as_ref();
                file.write_all(piece).await.map_err(failed)?;
                here += piece.len() as u64;
                told(here, size);
            }
            file.flush().await.map_err(failed)?;
            // Nobody else can have it while it is open here.
            drop(file.into_std().await);
            Ok(place)
        }).await
    }

    /// Nothing is read any more, and what is under way is dropped.
    pub fn retire(&self) {
        self.0.over.send_replace(true);
    }

    /// Changes when it was retired.
    pub fn generation(&self) -> u64 {
        u64::from(self.0.is_over())
    }

    /// Identity shared by clones, without holding on to the sign-in.
    pub fn owner(&self) -> Weak<dyn Send + Sync> {
        Arc::<Reader>::downgrade(&self.0)
    }

    async fn range(
        &self, held: &Held, generation: u64, path: &str, start: u64, len: u64, expected: Option<&str>,
    ) -> Result<MediaRange, MediaReadError> {
        let len = len.clamp(1, MAX_PART);
        if generation != 0 {
            return Err(OVER.into());
        }
        self.0.until_over(async {
            match &self.0.keeper {
                Keeper::Organization(organization) if organization.parts => organization.part(file_of(path)?, start, len, expected).await,
                Keeper::Organization(organization) => {
                    let id = file_of(path)?;
                    organization.part_of_whole(&held.file(id), id, start, len, expected).await
                }
                Keeper::Host { host, paired } => host.playback_range(*paired, path, start, len, expected).await,
            }
        }).await
    }
}

impl MediaClient {
    /// Changes when what was read before does not count any more.
    pub fn media_generation(&self) -> u64 {
        match &self.0 {
            Origin::Host(host) => host.media_generation(),
            Origin::Organization(files, _) => files.generation(),
        }
    }

    /// Identity shared by clones. A cache can compare weak pointers without
    /// keeping the client or its credentials alive.
    pub fn media_owner(&self) -> Weak<dyn Send + Sync> {
        match &self.0 {
            Origin::Host(host) => host.media_owner(),
            Origin::Organization(files, _) => files.owner(),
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
            Origin::Organization(files, held) => files.range(held, generation, path, start, len, expected).await,
        }
    }

    /// How much of a file is here that has to arrive whole before any of it
    /// can be played, from 0 to 1.
    pub fn arriving(&self, path: &str) -> Option<f32> {
        let Origin::Organization(_, held) = &self.0 else { return None };
        held.arriving(path)
    }

    /// Whoever played with it is done. A shared artifact can still be read by
    /// everybody else who shows it.
    pub fn let_go(&self) {
        match &self.0 {
            Origin::Host(host) => host.retire_media(),
            Origin::Organization(_, held) => held.all().clear(),
        }
    }
}

const OVER: &str = "The artifact is not to be read here any more";

fn file_of(path: &str) -> Result<&str, MediaReadError> {
    media_id(path).ok_or_else(|| "Only files of the organization are read here".into())
}

/// A Host sends as much of a file as is asked for. It is all of the same one.
async fn whole_of_host(host: &ApiClient, paired: u64, path: &str) -> Result<Vec<u8>, MediaReadError> {
    let (mut file, mut tag) = (Vec::new(), None::<String>);
    loop {
        let part = host.playback_range(paired, path, file.len() as u64, MAX_PART, tag.as_deref()).await?;
        let came = part.bytes.len() as u64;
        file.extend(part.bytes);
        let more = part.total.map_or(came == MAX_PART, |total| came > 0 && (file.len() as u64) < total);
        if !more {
            return Ok(file);
        }
        tag = part.validator;
    }
}

impl Reader {
    fn is_over(&self) -> bool {
        let another = matches!(&self.keeper, Keeper::Host { host, paired } if host.media_generation() != *paired);
        another || *self.over.borrow()
    }

    /// What `read` gives, unless the reader is retired before.
    async fn until_over<T>(&self, read: impl Future<Output = Result<T, MediaReadError>>) -> Result<T, MediaReadError> {
        let mut over = self.over.subscribe();
        over.mark_unchanged();
        if self.is_over() {
            return Err(OVER.into());
        }
        tokio::select! {
            biased;
            _ = over.changed() => Err(OVER.into()),
            read = read => read,
        }
    }
}

impl Organization {
    async fn find(&self, id: &str) -> Result<OrgMedia, OrgMediaError> {
        self.client.media(id).await.inspect_err(|why| {
            if matches!(why, OrgMediaError::Refused(403 | 404)) {
                (self.refused)();
            }
        })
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

    async fn fetch(&self, id: &str, whole: &Whole) -> Result<File, MediaReadError> {
        /// However it ends, it is not arriving any more.
        struct Arriving<'a>(&'a Whole);
        impl Drop for Arriving<'_> {
            fn drop(&mut self) {
                self.0.long.store(0, Ordering::Relaxed);
            }
        }
        let found = self.find(id).await?;
        let _arriving = Arriving(whole);
        whole.here.store(0, Ordering::Relaxed);
        whole.long.store(found.size.unwrap_or(0), Ordering::Relaxed);
        let (content_type, tag) = (found.content_type.clone(), format!("\"{}\"", found.sum()));
        let bytes = found.read(self.most, |here| whole.here.store(here, Ordering::Relaxed)).await?;
        Ok(File { content_type, tag, bytes })
    }

    /// A part of a file that is only sent whole: all of it is fetched first.
    async fn part_of_whole(&self, whole: &Whole, id: &str, start: u64, len: u64, expected: Option<&str>) -> Result<MediaRange, MediaReadError> {
        let file = whole.file.get_or_try_init(|| self.fetch(id, whole)).await?;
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
}
