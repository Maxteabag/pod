//! The organization's people, and one's own chats with them, over HTTP. All
//! of it goes to the organization and none of it to a Host.

use std::path::Path;
use std::time::Duration;

use clarp_core::chat_key::UserId;
use clarp_core::json::Object;
use clarp_core::org_client::{
    self, ActingHost, AgentSeat, ArtifactEdit, ArtifactList, DirectChat, DirectFrom, DirectMessage, DirectPage, DirectPost, DirectSearch, DirectSetting,
    DirectSettings, EditOutcome, OrgAbilities, OrgApiRequest, OrgArtifactDetail, OrgArtifactSummary, OrgDevice, OrgFailure, OrgMember, OrgMemberPage, OrgProfile,
    OrgPublishArtifact, OwnSetting, OwnSettings, ProfileChange, RoomId, SeatHistory, Sharing, SharingChange,
};
use clarp_core::versions::{Version, VersionPage};
use futures_util::stream::try_unfold;
use reqwest::{Body, Method};
use serde_json::Value;
use tokio::io::AsyncReadExt;

use crate::org::OrgHttpClient;
use crate::org_media::OrgMediaError;

pub(crate) type Answer<T> = Result<T, OrgFailure>;

/// A picture is 512 pixels square, so this is more than any has.
const MOST_PICTURE: usize = 4 * 1024 * 1024;
/// What is read of a file at a time, and how often its progress is told.
const PIECE: usize = 64 * 1024;
/// A refusal and an answer about a file are short.
const MOST_ANSWER: usize = 1024 * 1024;
const SILENCE: Duration = Duration::from_secs(30);
/// Bytes of a file that get through in a second on a connection worth keeping.
const SLOWEST: u64 = 16 * 1024;

/// An answer that cannot be read is none: the request is made again.
fn unread(why: &dyn std::fmt::Display) -> OrgFailure {
    eprintln!("Organization: an answer about people could not be read: {why}");
    OrgFailure::Unreachable
}

pub(crate) fn read<T>(found: Option<T>) -> Answer<T> {
    found.ok_or_else(|| unread(&"a field is missing"))
}

/// A name as a header can have it: `Åse` is `%C3%85se`.
fn in_a_header(name: &str) -> String {
    name.bytes().map(|byte| if byte.is_ascii_graphic() && byte != b'%' { char::from(byte).to_string() } else { format!("%{byte:02X}") }).collect()
}

impl OrgHttpClient {
    /// For what one of the person's agents does in their place: the
    /// organization writes down which one, and whether the person asked it
    /// for that.
    pub fn signed(&self, agent: &str, asked: bool) -> Self {
        let mut signed = self.clone();
        signed.by_agent = Some((in_a_header(agent), asked));
        signed
    }

    pub(crate) async fn asked(&self, mut request: OrgApiRequest) -> Answer<Object> {
        if let Some((agent, asked)) = &self.by_agent {
            request.headers.push(("Pod-By-Agent".to_owned(), agent.clone()));
            request.headers.push(("Pod-Turn".to_owned(), if *asked { "owner" } else { "other" }.to_owned()));
        }
        let ask = |request| async move {
            // The reason went to the log, without the address: that names people.
            let (status, _, body) = self.send_raw(request).await.map_err(|_| OrgFailure::Unreachable)?;
            answer(status, &body)
        };
        match ask(request.clone()).await {
            Err(failure) if failure.is("app_update_required") && self.say_what_this_is().await => ask(request).await,
            answer => answer,
        }
    }

    // ---- profiles

    /// What the server says it can do. A server that does not know the
    /// question can do none of it.
    pub async fn abilities(&self) -> Answer<OrgAbilities> {
        match self.asked(self.api.peer_card("self")).await {
            Ok(card) => Ok(org_client::parse_peer_card(&card).abilities()),
            Err(failure) if failure.passes() || failure == OrgFailure::SignedOut => Err(failure),
            Err(_) => Ok(OrgAbilities::default()),
        }
    }

    /// Answers all of them as they are then.
    pub async fn change_own_settings(&self, change: OwnSetting) -> Answer<OwnSettings> {
        read(org_client::parse_own_settings(&self.asked(self.api.change_own_settings(change)).await?))
    }

    /// The computers that are signed in for this person.
    pub async fn acting_hosts(&self) -> Answer<Vec<ActingHost>> {
        Ok(org_client::parse_acting_hosts(&self.asked(self.api.acting_hosts()).await?))
    }

    pub async fn let_host_act(&self, host: &str, for_owner: bool) -> Answer<()> {
        self.asked(self.api.let_host_act(host, for_owner)).await.map(drop)
    }

    pub async fn my_profile(&self) -> Answer<OrgProfile> {
        read(org_client::parse_profile(&self.asked(self.api.me()).await?))
    }

    pub async fn change_profile(&self, change: &ProfileChange, revision: i64) -> Answer<OrgProfile> {
        read(org_client::parse_profile(&self.asked(self.api.change_profile(change, revision)).await?))
    }

    /// `sent` hears how many of the picture's bytes have gone.
    pub async fn upload_my_picture(&self, content_type: &str, picture: Vec<u8>, sent: Sent) -> Answer<OrgProfile> {
        let request = self.api.upload_picture(content_type);
        read(org_client::parse_profile(&self.upload(request, Source::Bytes(picture.into()), sent).await?))
    }

    pub async fn remove_my_picture(&self) -> Answer<OrgProfile> {
        read(org_client::parse_profile(&self.asked(self.api.remove_picture()).await?))
    }

    pub async fn directory(&self, query: &str, after: Option<&str>, limit: usize) -> Answer<OrgMemberPage> {
        Ok(org_client::parse_members(&self.asked(self.api.members(query, after, limit)).await?))
    }

    pub async fn member_of(&self, user: &UserId) -> Answer<OrgMember> {
        read(org_client::parse_member(&self.asked(self.api.member(user)).await?))
    }

    /// The bytes of a picture. The caller decides whether they are one.
    pub async fn member_picture(&self, user: &UserId, version: &str) -> Answer<Vec<u8>> {
        let opened = tokio::time::timeout(SILENCE, self.open(self.api.member_picture(user, version))).await;
        let response = opened.map_err(|e| unread(&e))?.map_err(|_| OrgFailure::Unreachable)?;
        let status = response.status().as_u16();
        let bytes = whole(response, MOST_PICTURE).await?;
        if (200..300).contains(&status) { Ok(bytes) } else { Err(OrgFailure::read(status, &String::from_utf8_lossy(&bytes))) }
    }

    pub async fn my_devices(&self) -> Answer<Vec<OrgDevice>> {
        Ok(org_client::parse_devices(&self.asked(self.api.my_devices()).await?))
    }

    pub async fn approve_device(&self, device_id: &str) -> Answer<OrgDevice> {
        read(org_client::parse_device(&self.asked(self.api.approve_device(device_id)).await?))
    }

    pub async fn start_fresh(&self) -> Answer<OrgDevice> {
        read(org_client::parse_device(&self.asked(self.api.start_fresh()).await?))
    }

    /// `stolen`: the computers that were allowed on it go too.
    pub async fn sign_out_device(&self, device: &str, stolen: bool) -> Answer<()> {
        self.asked(self.api.sign_out_device(device, stolen)).await.map(drop)
    }

    pub async fn sign_out_host(&self, host: &str) -> Answer<()> {
        self.asked(self.api.sign_out_host(host)).await.map(drop)
    }

    // ---- chats

    pub async fn direct_chats(&self) -> Answer<Vec<DirectChat>> {
        Ok(org_client::parse_direct_chats(&self.asked(self.api.direct_chats()).await?))
    }

    pub async fn open_direct(&self, user: &UserId) -> Answer<DirectChat> {
        read(org_client::parse_direct_chat(&self.asked(self.api.open_direct(user)).await?))
    }

    pub async fn direct_history(&self, room: &RoomId, from: DirectFrom, limit: usize) -> Answer<DirectPage> {
        Ok(org_client::parse_direct_page(&self.asked(self.api.direct_history(room, from, limit)).await?))
    }

    pub async fn post_direct(&self, room: &RoomId, post: &DirectPost<'_>) -> Answer<DirectMessage> {
        read(org_client::parse_direct_message(&self.asked(self.api.post_direct(room, post)).await?))
    }

    /// How far the chat is read now, and what is left.
    pub async fn mark_read(&self, room: &RoomId, seq: i64) -> Answer<(i64, i64)> {
        read(org_client::parse_read_mark(&self.asked(self.api.mark_read(room, seq)).await?))
    }

    pub async fn change_direct(&self, room: &RoomId, changes: &[DirectSetting]) -> Answer<DirectSettings> {
        read(org_client::parse_direct_settings(&self.asked(self.api.direct_settings(room, changes)).await?))
    }

    pub async fn search_direct(&self, query: &str, room: Option<&RoomId>, before: Option<&str>, limit: usize) -> Answer<DirectSearch> {
        Ok(org_client::parse_direct_search(&self.asked(self.api.search_direct(query, room, before, limit)).await?))
    }

    pub async fn invite_agent(&self, room: &RoomId, host_id: &str, agent: &str, history: SeatHistory) -> Answer<AgentSeat> {
        read(org_client::parse_seat(&self.asked(self.api.invite_agent(room, host_id, agent, history)).await?))
    }

    pub async fn answer_seat(&self, room: &RoomId, seat_id: &str, yes: Option<SeatHistory>) -> Answer<AgentSeat> {
        read(org_client::parse_seat(&self.asked(self.api.answer_seat(room, seat_id, yes)).await?))
    }

    pub async fn remove_seat(&self, room: &RoomId, seat_id: &str) -> Answer<AgentSeat> {
        read(org_client::parse_seat(&self.asked(self.api.remove_seat(room, seat_id)).await?))
    }

    /// Stops the agents in a chat, or lets them go on.
    pub async fn stop_direct(&self, room: &RoomId, stop: bool) -> Answer<()> {
        let request = if stop { self.api.stop_direct(room) } else { self.api.resume_direct(room) };
        self.asked(request).await.map(drop)
    }

    /// Uploads a file for the people of a chat. The ID of its bytes there.
    pub async fn upload_direct_file(&self, room: &RoomId, content_type: &str, file: &Path, sent: Sent) -> Answer<String> {
        let request = self.api.upload_direct_file(room, content_type);
        let source = Source::File(file.into());
        let found = self.upload(request, source, sent).await?;
        read(found.get("media_id").and_then(Value::as_str).filter(|id| !id.is_empty()).map(str::to_owned))
    }

    /// Makes an artifact of an uploaded file. The ID a message names it by.
    pub async fn publish_direct_file(&self, room: &RoomId, title: &str, media_id: &str) -> Answer<String> {
        let made = org_client::parse_artifact_summary(&self.asked(self.api.publish_direct_file(room, title, media_id)).await?);
        read((!made.artifact_id.is_empty()).then_some(made.artifact_id))
    }

    /// Keeps what this computer has as an artifact. Its ID there.
    pub async fn make_artifact(&self, artifact: &OrgPublishArtifact) -> Answer<String> {
        let made = org_client::parse_artifact_summary(&self.asked(self.api.publish_artifact(artifact)).await?);
        read((!made.artifact_id.is_empty()).then_some(made.artifact_id))
    }

    pub async fn artifact_of(&self, id: &str) -> Answer<OrgArtifactDetail> {
        Ok(org_client::parse_artifact_detail(&self.asked(self.api.get_artifact(id)).await?))
    }

    /// The artifact with all of its text. Where that lies in a file, it may
    /// be out of reach though the rest is here.
    pub async fn artifact_to_read(&self, id: &str) -> Answer<(OrgArtifactDetail, Result<(), OrgMediaError>)> {
        Ok(self.with_its_text(self.artifact_of(id).await?).await)
    }

    async fn with_its_text(&self, mut detail: OrgArtifactDetail) -> (OrgArtifactDetail, Result<(), OrgMediaError>) {
        let Some(file) = org_client::text_in(&detail.summary, &detail.content) else { return (detail, Ok(())) };
        let text = async { self.media(file).await?.bytes().await };
        let read = match text.await {
            Ok(bytes) => {
                detail.content = String::from_utf8_lossy(&bytes).into_owned();
                // What is in it is here now. It is not another file beside it.
                detail.summary.text_file = detail.summary.media_id.take();
                Ok(())
            }
            Err(why) => Err(why),
        };
        (detail, read)
    }

    // ---- what an artifact was before

    /// The versions older than `before`, or the newest, as the organization
    /// tells of them.
    pub(crate) async fn artifact_versions(&self, id: &str, before: Option<u64>, limit: u32) -> Answer<Object> {
        self.asked(self.api.artifact_versions(id, before, limit)).await
    }

    pub(crate) async fn artifact_version_to_read(&self, id: &str, version: u64) -> Answer<(OrgArtifactDetail, Result<(), OrgMediaError>)> {
        let version = org_client::parse_artifact_detail(&self.asked(self.api.artifact_version(id, version)).await?);
        Ok(self.with_its_text(version).await)
    }

    pub(crate) async fn restore_artifact(&self, id: &str, version: u64, expected: u64) -> Answer<OrgArtifactDetail> {
        Ok(org_client::parse_artifact_detail(&self.asked(self.api.restore_artifact(id, version, expected)).await?))
    }

    pub(crate) async fn change_artifact(&self, id: &str, edit: &ArtifactEdit) -> Answer<EditOutcome> {
        Ok(org_client::parse_edit_outcome(&self.asked(self.api.change_artifact(id, edit)).await?))
    }

    // ---- who can read an artifact

    /// Who made version `number` of an artifact, and when, without what it says.
    pub async fn who_made(&self, id: &str, number: u64, me: &UserId) -> Answer<Option<Version>> {
        let page = self.artifact_versions(id, Some(number + 1), 1).await?;
        Ok(VersionPage::of_organization(&page, me).versions.into_iter().find(|version| version.number == number))
    }

    pub async fn artifact_sharing(&self, id: &str) -> Answer<Sharing> {
        read(org_client::parse_sharing(&self.asked(self.api.sharing(id)).await?))
    }

    pub(crate) async fn share_artifact(&self, id: &str, change: &SharingChange) -> Answer<Sharing> {
        read(org_client::parse_sharing(&self.asked(self.api.set_sharing(id, change)).await?))
    }

    /// Makes a copy for others of what lies in a chat of two people.
    pub(crate) async fn copy_artifact(&self, id: &str, change: &SharingChange, seen: u64, turn: &str) -> Answer<OrgArtifactSummary> {
        Ok(org_client::parse_artifact_summary(&self.asked(self.api.copy_artifact(id, change, seen, turn)).await?))
    }

    /// What was shared in a chat of two people.
    pub async fn direct_artifacts(&self, room: &RoomId, query: &str) -> Answer<Vec<OrgArtifactSummary>> {
        let mut list = ArtifactList::default();
        loop {
            let part = self.asked(self.api.direct_artifacts(room, query, list.goes_on())).await?;
            if !list.take(&part) {
                return Ok(list.artifacts());
            }
        }
    }

    // ---- files on their way

    /// Sends a file, and once more when the access had run out.
    async fn upload(&self, request: OrgApiRequest, source: Source, sent: Sent) -> Answer<Object> {
        let start = |request: OrgApiRequest| {
            let (source, sent) = (source.clone(), sent.clone());
            async move {
                let method = Method::from_bytes(request.method.as_bytes()).map_err(|e| e.to_string())?;
                let (size, body) = source.open(sent).await.map_err(|e| e.to_string())?;
                // Slower than that, and the connection is as good as gone.
                let longest = SILENCE + Duration::from_secs(size / SLOWEST);
                let mut builder = self.stream_http.request(method, &request.url).timeout(longest).header("Content-Length", size);
                for (name, value) in &request.headers {
                    builder = builder.header(name.as_str(), value.as_str());
                }
                builder.body(body).send().await.map_err(|error| error.without_url().to_string())
            }
        };
        let response = self.with_access(request, start, |response| response.status() == 401).await.map_err(|error| {
            eprintln!("Organization: a file was not sent: {error}");
            OrgFailure::Unreachable
        })?;
        let status = response.status().as_u16();
        let body = whole(response, MOST_ANSWER).await?;
        answer(status, &String::from_utf8_lossy(&body))
    }
}

fn answer(status: u16, body: &str) -> Answer<Object> {
    if !(200..300).contains(&status) {
        return Err(OrgFailure::read(status, body));
    }
    match serde_json::from_str(body) {
        Ok(Value::Object(found)) => Ok(found),
        Ok(_) => Err(unread(&"not an object")),
        // A server may answer with nothing where there is nothing to say.
        Err(_) if body.trim().is_empty() => Ok(Object::new()),
        Err(error) => Err(unread(&error)),
    }
}

async fn whole(mut response: reqwest::Response, most: usize) -> Answer<Vec<u8>> {
    let mut bytes = Vec::new();
    loop {
        let next = tokio::time::timeout(SILENCE, response.chunk()).await.map_err(|e| unread(&e))?;
        let Some(chunk) = next.map_err(|e| unread(&e.without_url()))? else { return Ok(bytes) };
        if bytes.len() + chunk.len() > most {
            return Err(unread(&"it is too long"));
        }
        bytes.extend_from_slice(&chunk);
    }
}

/// Hears how many bytes of a file have gone.
pub type Sent = std::sync::Arc<dyn Fn(u64) + Send + Sync>;

#[derive(Clone)]
enum Source {
    Bytes(std::sync::Arc<[u8]>),
    File(std::path::PathBuf),
}

impl Source {
    async fn open(self, sent: Sent) -> std::io::Result<(u64, Body)> {
        match self {
            Self::Bytes(bytes) => {
                let size = bytes.len() as u64;
                let stream = try_unfold(0, move |at: usize| {
                    let (bytes, sent) = (bytes.clone(), sent.clone());
                    async move {
                        let piece = bytes[at..(at + PIECE).min(bytes.len())].to_vec();
                        let next = at + piece.len();
                        sent(next as u64);
                        Ok::<_, std::io::Error>((!piece.is_empty()).then_some((piece, next)))
                    }
                });
                Ok((size, Body::wrap_stream(stream)))
            }
            Self::File(path) => {
                let file = tokio::fs::File::open(path).await?;
                let size = file.metadata().await?.len();
                // A file that grows meanwhile is sent as long as it was.
                let stream = try_unfold((file.take(size), 0), move |(mut file, gone)| {
                    let sent = sent.clone();
                    async move {
                        let mut piece = vec![0; PIECE];
                        let read = file.read(&mut piece).await?;
                        piece.truncate(read);
                        let gone = gone + read as u64;
                        sent(gone);
                        Ok::<_, std::io::Error>((read > 0).then_some((piece, (file, gone))))
                    }
                });
                Ok((size, Body::wrap_stream(stream)))
            }
        }
    }
}
