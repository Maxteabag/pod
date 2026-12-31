//! The versions of an artifact, from the agents' command line: what it was (`report-history`,
//! `history`), an earlier one brought back (`restore`), and the next one under the id it has
//! (`publish-version`, and `create … --artifact-id` of something that is there).
//!
//! How a version is made is the library's ([`crate::library::versions`]): one revision, or none.
//! Here the agent's files are read where the tool was called, and the whole version is checked
//! with them before any of them is uploaded, so that one that is refused leaves nothing behind.

use std::path::Path;
use std::sync::Arc;

use clarp_artifacts::model::{AUDIO_SECTIONS, chapters_have_tracks};
use clarp_artifacts::native_ui;
use clarp_kernel::artifacts::Artifact;
use clarp_kernel::artifacts::history::{Wanted, keeps_history};
use clarp_kernel::artifacts::render_spec::{self as spec, J, Obj};
use clarp_kernel::media::{Asset, MAX_BYTES, MediaBook, is_image};

use super::usage::denied;
use super::*;
use crate::bound_privacy::Reader;
use crate::fleet::Member;
use crate::library::{Edit, Writer, versions};
use crate::media::{self, Ready};
use crate::render_spec::Access;

/// The options that say what a new version is.
const SAYS: [&str; 7] = [
    "--file",
    "--title",
    "--summary",
    "--cover",
    "--chapters",
    "--payload",
    LABEL,
];
pub(super) const LABEL: &str = "--version-label";
const EXPECTED: &str = "--expected-revision";

fn told(error: ApiError) -> String {
    refusal(&error)
}

/// Who calls: as one that reads, and as one that writes.
struct Caller<'a> {
    reader: Reader,
    writer: Writer<'a>,
}

impl<'a> Caller<'a> {
    async fn of(app: &App, call: &'a ToolCall, owner: bool) -> Result<Self, String> {
        let reader = crate::bound_privacy::reader_of_call(app, call, owner);
        Ok(Self {
            reader: reader.await.map_err(told)?,
            writer: Writer::tool(call, owner),
        })
    }
}

/// The number of a revision an option names, where it is given.
fn revision(parsed: &Parsed, option: &str) -> Result<Option<u64>, String> {
    let given = parsed.option(option);
    let counted = given.map(|given| versions::counted(option, given));
    counted
        .transpose()
        .map_err(|error| error.message().to_owned())
}

/// `history ARTIFACT_ID [--version V] [--revision N] [--limit N] [--offset N]`, also called
/// `report-history`: what an artifact was, the newest first, or one of its revisions whole.
pub(super) async fn history(
    app: &App,
    call: &ToolCall,
    args: &[String],
    owner: bool,
) -> Result<Value, String> {
    let options = ["--version", "--revision", "--limit", "--offset"];
    let parsed = parse(args, &options, &[], &["artifact_id"])?;
    let limit = parsed.whole("--limit")?.unwrap_or(50).clamp(1, 100);
    let offset = parsed.whole("--offset")?.unwrap_or(0).max(0);
    let wanted = match (revision(&parsed, "--revision")?, parsed.option("--version")) {
        (Some(number), _) => Wanted::Number(number),
        (None, Some(version)) => Wanted::Version(version),
        (None, None) => Wanted::Page { limit, offset },
    };
    let caller = Caller::of(app, call, owner).await?;
    versions::told(app, &caller.reader, &parsed.positional[0], wanted, None)
        .await
        .map_err(told)
}

/// `restore ARTIFACT_ID --revision N [--expected-revision N]`: an earlier revision brought back,
/// as the artifact's next one.
pub(super) async fn restore(
    app: &App,
    call: &ToolCall,
    args: &[String],
    owner: bool,
) -> Result<Value, String> {
    let parsed = parse(args, &["--revision", EXPECTED], &[], &["artifact_id"])?;
    let Some(number) = revision(&parsed, "--revision")? else {
        return Err("the following arguments are required: --revision".to_owned());
    };
    let which = (number, revision(&parsed, EXPECTED)?);
    let Caller { reader, writer } = Caller::of(app, call, owner).await?;
    let id = &parsed.positional[0];
    versions::restored(app, &reader, writer, id, which, Access::default())
        .await
        .map_err(told)
}

/// What the options say of an artifact besides its payload.
fn said(parsed: &Parsed) -> Map<String, Value> {
    let options = [
        ("--title", "title"),
        ("--summary", "summary"),
        (LABEL, "version_label"),
    ];
    let given = |(option, key): (&str, &str)| {
        let said = parsed.option(option)?;
        Some((key.to_owned(), json!(said)))
    };
    options.into_iter().filter_map(given).collect()
}

/// `publish-version ARTIFACT_ID [--file FILE] [--title T] [--summary S] [--cover FILE]
/// [--chapters FILE] [--payload FILE] [--version-label L] [--expected-revision N]`: the next
/// version of something that is published.
pub(super) async fn publish(
    app: &App,
    call: &ToolCall,
    args: &[String],
    owner: bool,
) -> Result<Value, String> {
    let options: Vec<&str> = SAYS.into_iter().chain([EXPECTED]).collect();
    let parsed = parse(args, &options, &[], &["artifact_id"])?;
    if SAYS.iter().all(|option| parsed.option(option).is_none()) {
        return Err(format!(
            "nothing to publish: give one of {}",
            SAYS.join(", ")
        ));
    }
    let expected = revision(&parsed, EXPECTED)?;
    let id = &parsed.positional[0];
    let Caller { reader, writer } = Caller::of(app, call, owner).await?;
    let member = versions::changeable(app, &reader, writer, id)
        .await
        .map_err(told)?;
    let view = member.agent.view();
    let book = &view.books.artifacts;
    let Some(current) = book.get(id) else {
        return Err("artifact not found".to_owned());
    };
    if !keeps_history(&current.kind) {
        return Err(format!(
            "a {} has a life of its own and no versions",
            current.kind
        ));
    }
    let still = book.still_at(id, expected);
    still.map_err(|why| told(library::conflict(why)))?;
    if current.kind == spec::KIND {
        return form(app, call, &parsed, current, writer).await;
    }
    let edit = Edit {
        by: writer.author(app).await.map_err(told)?,
        expected,
        published: true,
    };
    let source = Source {
        app,
        call,
        current,
        media: &view.books.media,
    };
    let change = if current.kind == native_ui::KIND {
        source.layout(&parsed)?
    } else {
        let version = source.version(&parsed).await?;
        version.checked(app, &member, current, &edit)?;
        version.uploaded(app, &member).await?
    };
    versions::publish(app, &member, id, change, edit, Access::default())
        .await
        .map_err(told)
}

/// The next version of a form that is drawn from a spec. Its validator is the only one that reads
/// it, from the bytes the agent wrote.
async fn form(
    app: &App,
    call: &ToolCall,
    parsed: &Parsed,
    current: &Artifact,
    writer: Writer<'_>,
) -> Result<Value, String> {
    let other = ["--file", "--cover", "--chapters"];
    let file = parsed.option("--payload");
    let Some(file) = file.filter(|_| other.iter().all(|other| parsed.option(other).is_none()))
    else {
        return Err("this form is published as a whole: give it with --payload".to_owned());
    };
    let text = text_of(call, file, "the payload")?;
    let payload = spec::json::read(text.as_bytes()).ok_or("the payload is not JSON")?;
    let said = said(parsed);
    // Sent once more, as after an answer that was lost: it is there already.
    if crate::render_spec::shows(current, &payload) && is_called(current, &said) {
        let row = library::find(app, &current.artifact_id).unwrap_or(Value::Null);
        return Ok(json!({
            "artifact": library::shown(app, row, "", Access::default()).await,
            "changed": false,
            "current_revision": current.revision,
        }));
    }
    let follows = current.payload.get("version").unwrap_or(&Value::Null);
    let mut data = Obj::new();
    data.insert("payload".into(), payload);
    data.insert("expected_version".into(), J::of(follows));
    for (key, value) in &said {
        data.insert(key.as_str().into(), J::of(value));
    }
    let answer = crate::render_spec::update(app, current, &data, Access::default(), writer).await;
    let mut answer = answer.map_err(told)?;
    let shown = answer["artifact"]["history_revision"].as_u64();
    answer["changed"] = json!(shown != Some(current.revision));
    answer["current_revision"] = json!(shown);
    Ok(answer)
}

/// Whether an artifact goes by what is said of it already. A form that is given no label has none.
fn is_called(current: &Artifact, said: &Map<String, Value>) -> bool {
    let given = |key: &str| said.get(key).and_then(Value::as_str);
    given("title").is_none_or(|title| title == current.title)
        && given("summary").is_none_or(|summary| summary == current.summary)
        && given("version_label").unwrap_or_default() == current.version_label
}

/// Where a version is read from: the agent's files, and the artifact as it is.
struct Source<'a> {
    app: &'a App,
    call: &'a ToolCall,
    current: &'a Artifact,
    media: &'a MediaBook,
}

impl Source<'_> {
    /// The change a native layout's next version is.
    fn layout(&self, parsed: &Parsed) -> Result<Map<String, Value>, String> {
        let other = ["--file", "--cover", "--chapters"];
        if let Some(other) = other.iter().find(|other| parsed.option(other).is_some()) {
            return Err(format!(
                "a native layout has no {}: give it with --payload",
                &other[2..]
            ));
        }
        let mut change = said(parsed);
        if let Some(file) = parsed.option("--payload") {
            let text = text_of(self.call, file, "the payload")?;
            let given = library::native_ui::layout(json_object(&text, "the payload")?);
            const PARTS: [&str; 4] = ["data", "spec", "desktop_layout", "desktop_only"];
            if let Some(other) = given.keys().find(|key| !PARTS.contains(&key.as_str())) {
                return Err(format!(
                    "a native layout has no {other}: give {}",
                    PARTS.join(", ")
                ));
            }
            change.extend(given);
        }
        Ok(change)
    }

    async fn version(&self, parsed: &Parsed) -> Result<Version, String> {
        let mut version = Version {
            said: said(parsed),
            ..Version::default()
        };
        if let Some(file) = parsed.option("--payload") {
            let text = text_of(self.call, file, "the payload")?;
            version.payload = json_object(&text, "the payload")?;
            version.whole = true;
        }
        if let Some(file) = parsed.option("--chapters") {
            if self.current.kind != "audio" {
                return Err(format!("a {} has no chapters", self.current.kind));
            }
            // The headings stand at the chapters they came with.
            version.payload.remove(AUDIO_SECTIONS);
            version.payload.extend(chapters::given(self.call, file)?);
        }
        if let Some(file) = parsed.option("--cover") {
            let cover = self.read(file, "thumbnail_url").await?;
            if !is_image(cover.ready.mime()) {
                let mime = cover.ready.mime();
                return Err(format!("the cover must be a picture: '{file}' is {mime}"));
            }
            version.cover = Some(cover);
        }
        if let Some(file) = parsed.option("--file") {
            self.main_file(&mut version, file).await?;
        }
        Ok(version)
    }

    /// Takes the file the artifact is about: one that is uploaded, or the text it consists of.
    async fn main_file(&self, version: &mut Version, file: &str) -> Result<(), String> {
        let kind = self.current.kind.as_str();
        let family = match kind {
            "audio" => "audio/",
            "video" => "video/",
            "file" | "story" => "",
            "document" | "research" | "html_form" => {
                let text = text_of(self.call, file, "the text")?;
                version.payload.insert("content".to_owned(), json!(text));
                return Ok(());
            }
            _ => {
                return Err(format!(
                    "a {kind} is made of no file: give what it says with --payload"
                ));
            }
        };
        let piece = self.read(file, "url").await?;
        let mime = piece.ready.mime();
        if !mime.starts_with(family) {
            return Err(format!(
                "a new version of this {kind} must be {kind}: '{file}' is {mime}"
            ));
        }
        if piece.known.is_none() {
            let path = Path::new(&self.call.cwd).join(file);
            version.measure(kind, &path, &piece.ready).await;
        }
        version.file = Some(piece);
        Ok(())
    }

    /// A file of the agent's that is to be published, or that the artifact shows already under
    /// this field of its payload.
    async fn read(&self, file: &str, field: &str) -> Result<Piece, String> {
        let path = Path::new(&self.call.cwd).join(file);
        let size = tokio::fs::metadata(&path).await;
        let size = size.map_err(|error| unread(&error, file))?.len();
        if size > MAX_BYTES as u64 {
            let most = MAX_BYTES >> 20;
            return Err(format!(
                "'{file}' is larger than the {most} MiB a published file may have"
            ));
        }
        let bytes = tokio::fs::read(&path)
            .await
            .map_err(|error| unread(&error, file))?;
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(file);
        let ready = Ready::of(self.app, bytes, name).await;
        let ready = ready.map_err(|error| format!("'{file}': {}", error.message()))?;
        let shown = self.current.payload.get(field).and_then(Value::as_str);
        let shown = shown.and_then(|url| url.strip_prefix("/media/"));
        let known = shown.and_then(|id| self.media.own(id));
        let known = known.filter(|asset| ready.is(asset)).cloned();
        Ok(Piece { ready, known })
    }
}

/// A file of a version.
struct Piece {
    ready: Ready,
    /// The artifact has the same one already: it is not published twice.
    known: Option<Asset>,
}

impl Piece {
    /// The record it has, or would have under this id.
    fn shown(&self, asset_id: &str, session: &str) -> Asset {
        let would = || self.ready.asset(asset_id, session);
        self.known.clone().unwrap_or_else(would)
    }

    async fn published(self, app: &App, member: &Member) -> Result<Asset, String> {
        match self.known {
            Some(asset) => Ok(asset),
            None => self
                .ready
                .publish(app, member)
                .await
                .map_err(|why| denied(&why)),
        }
    }
}

/// What a new version says, with its files where they are read.
#[derive(Default)]
struct Version {
    said: Map<String, Value>,
    /// The payload is given whole. Otherwise it is what changes of it.
    whole: bool,
    payload: Map<String, Value>,
    file: Option<Piece>,
    cover: Option<Piece>,
}

impl Version {
    /// What the new file says of itself: how long it is, and the chapters that are written into it
    /// where the version brings none.
    async fn measure(&mut self, kind: &str, path: &Path, file: &Ready) {
        if !["audio/", "video/"]
            .iter()
            .any(|family| file.mime().starts_with(family))
            || kind == "file"
        {
            return;
        }
        let chapters = self.payload.get("chapters");
        let tracks = kind == "audio" && chapters.is_some_and(chapters_have_tracks);
        let embedded = kind == "audio" && chapters.is_none();
        if !tracks && let Some(length) = media::probe_local_duration_ms(path, file.bytes()).await {
            self.payload.insert("duration_ms".to_owned(), json!(length));
        }
        if embedded && let Some(found) = media::chapters_in(path, file.name(), file.mime()).await {
            self.payload
                .insert("chapters".to_owned(), Value::Array(found));
        }
    }

    /// The change this version is, with its files under these records.
    fn change(&self, file: Option<&Asset>, cover: Option<&Asset>) -> Map<String, Value> {
        let mut payload = self.payload.clone();
        let url = |asset: &Asset| json!(format!("/media/{}", asset.asset_id));
        if let Some(asset) = file {
            payload.insert("url".to_owned(), url(asset));
            payload.insert("mime_type".to_owned(), json!(asset.mime_type));
            payload.insert("file_name".to_owned(), json!(asset.source_name));
            payload.insert("size_bytes".to_owned(), json!(asset.bytes));
            if let Some(id) = payload.get_mut("asset_id") {
                *id = json!(asset.asset_id);
            }
        }
        if let Some(asset) = cover {
            payload.insert("thumbnail_url".to_owned(), url(asset));
        }
        let mut change = self.said.clone();
        if self.whole || !payload.is_empty() {
            let key = if self.whole {
                "payload"
            } else {
                "payload_patch"
            };
            change.insert(key.to_owned(), Value::Object(payload));
        }
        change
    }

    /// Refuses a version that could not be published, before any file of it is.
    fn checked(
        &self,
        app: &App,
        member: &Member,
        current: &Artifact,
        edit: &Edit,
    ) -> Result<(), String> {
        let session = &member.record.session;
        let file = self
            .file
            .as_ref()
            .map(|file| file.shown("new-file", session));
        let cover = self
            .cover
            .as_ref()
            .map(|cover| cover.shown("new-cover", session));
        let mut published = MediaBook::clone(&member.agent.view().books.media);
        for asset in [&file, &cover].into_iter().flatten() {
            published.apply(asset);
        }
        let change = self.change(file.as_ref(), cover.as_ref());
        let id = &current.artifact_id;
        versions::checked(app, member, id, change, edit, &published)
            .map(|_| ())
            .map_err(told)
    }

    /// The change this version is, with its files published.
    async fn uploaded(mut self, app: &App, member: &Member) -> Result<Map<String, Value>, String> {
        let mut assets = [None, None];
        for (asset, piece) in assets.iter_mut().zip([self.file.take(), self.cover.take()]) {
            if let Some(piece) = piece {
                *asset = Some(piece.published(app, member).await?);
            }
        }
        let [file, cover] = assets;
        Ok(self.change(file.as_ref(), cover.as_ref()))
    }
}

/// `create SESSION TYPE TITLE [SUMMARY] [PAYLOAD] [--library ID] [--artifact-id ID]
/// [--version-label L]`: a new artifact. Under an id that this agent has one of the same type
/// under, it is the next version of that.
pub(super) async fn create(
    app: &App,
    call: &ToolCall,
    args: &[String],
    owner: bool,
) -> Result<Value, String> {
    const ID: &str = "--artifact-id";
    let options = [clarp_artifacts::cli::LIBRARY_OPTION, ID, LABEL];
    let names = ["session", "type", "title", "[summary]", "[payload]"];
    let args = parse(args, &options, &[], &names)?;
    let given = &args.positional;
    let payload = given
        .get(4)
        .map(|given| serde_json::from_str::<Value>(given));
    let payload = payload.transpose().map_err(|error| error.to_string())?;
    let id = args.option(ID).map(str::trim).filter(|id| !id.is_empty());
    if let Some(id) = id
        && let Some((member, caller)) = holder(app, call, owner, id, (&given[0], &given[1])).await?
    {
        let mut change = said(&args);
        change.insert("title".to_owned(), json!(given[2]));
        if let Some(summary) = given.get(3) {
            change.insert("summary".to_owned(), json!(summary));
        }
        if let Some(payload) = payload {
            change.insert("payload".to_owned(), payload);
        }
        let edit = Edit {
            by: caller.author(app).await.map_err(told)?,
            expected: None,
            published: true,
        };
        let done = versions::publish(app, &member, id, change, edit, Access::default());
        return Ok(done.await.map_err(told)?["artifact"].take());
    }
    let mut body = json!({
        "session": given[0], "type": given[1], "title": given[2],
        "summary": given.get(3).map_or("", String::as_str),
        "payload": payload.unwrap_or_else(|| json!({})),
    });
    if let Some(id) = id {
        body["artifact_id"] = json!(id);
    }
    if let Some(label) = args.option(LABEL) {
        body["version_label"] = json!(label);
    }
    args.apply_library(&mut body);
    let bytes = body.to_string();
    let writer = Writer::tool(call, owner);
    library::posted(app, bytes.as_bytes(), false, Access::default(), writer)
        .await
        .map(|(_, mut answer)| answer["artifact"].take())
        .map_err(told)
}

/// The agent whose artifact has this id, where a new one of this session and type is the next
/// version of it. `None` where nobody has it, or where such an artifact is not made this way: the
/// rules for a new one answer then.
async fn holder<'a>(
    app: &App,
    call: &'a ToolCall,
    owner: bool,
    id: &str,
    (session, kind): (&str, &str),
) -> Result<Option<(Arc<Member>, Writer<'a>)>, String> {
    let kind = kind.trim().to_lowercase();
    let own_way = ["html_form", native_ui::KIND, spec::KIND];
    if !keeps_history(&kind) || own_way.contains(&kind.as_str()) {
        return Ok(None);
    }
    let Caller { reader, writer } = Caller::of(app, call, owner).await?;
    let member = library::readable(app, &reader, id).await.map_err(told)?;
    let Some(member) = member else {
        return Ok(None);
    };
    let view = member.agent.view();
    let current = view.books.artifacts.get(id);
    if member.record.session != session.trim() || current.is_none_or(|now| now.kind != kind) {
        return Err(format!(
            "the artifact ID does not identify this agent's {kind}: '{id}'"
        ));
    }
    let member = versions::changeable(app, &reader, writer, id)
        .await
        .map_err(told)?;
    Ok(Some((member, writer)))
}
