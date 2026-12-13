//! Inline PDF progressive rendering, image file decoding, and inline artifact summaries.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use clarp_engine::{Engine, MediaPairing, TranscriptImageReply, TranscriptImageRequest};

use serde_json::Value;
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::{App, AppWindow, ArtifactPanelBridge, MessageImage, PdfPageItem};

use super::*;

mod raster;
mod text;
pub(super) use text::PreviewText;
use raster::{decode_image_buffer, render_pdf_pages_progressive};
#[cfg(test)]
pub(super) use raster::{decode_pdf_pngs, natural_page_number};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Pdf,
    Image,
}

impl Kind {
    fn mode(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Image => "image",
        }
    }
}

// The pairing is opaque and intentionally never serialized, logged or sent
// to the rasterizer. Numeric and string revision markers must stay distinct.
#[derive(Clone, PartialEq, Eq)]
struct Selection {
    id: String,
    kind: Kind,
    session: String,
    url: String,
    name: String,
    revision: [Value; 12],
    scope: Option<String>,
    pairing: MediaPairing,
}

fn revision(row: &Value) -> [&Value; 12] {
    [
        "type",
        "agent_id",
        "asset_id",
        "mime_type",
        "created_at",
        "updated_at",
        "version",
        "revision",
        "size_bytes",
        "sha256",
        "content_sha256",
        "etag",
    ]
    .map(|k| &row[k])
}

fn filename(row: &Value, kind: Kind) -> &str {
    row.get("file_name")
        .or_else(|| row.get("title"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(match kind {
            Kind::Pdf => "document.pdf",
            Kind::Image => "image",
        })
}

fn field<'a>(row: &'a Value, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or_default()
}

impl Selection {
    fn new(engine: &Engine, row: &Value, kind: Kind) -> Option<Self> {
        let id = clarp_core::links::validate_artifact_id(field(row, "artifact_id")).ok()?;
        let (pairing, scope) = engine.artifact_preview_source(id)?;
        let session = field(row, "session");
        let url = crate::artifacts_view::host_path(field(row, "url"))?;
        Some(Self {
            id: id.into(),
            session: session.into(),
            kind,
            url: url.into(),
            name: filename(row, kind).into(),
            revision: revision(row).map(Clone::clone),
            pairing,
            scope: scope.map(str::to_owned),
        })
    }

    fn current(&self, app: &App, bridge: &ArtifactPanelBridge<'_>) -> bool {
        if !bridge.get_open()
            || bridge.get_mode() != self.kind.mode()
            || !CURRENT_ID.with(|id| id.borrow().as_str() == self.id)
        {
            return false;
        }
        self.source_current(&app.engine.borrow())
    }

    fn source_current(&self, engine: &Engine) -> bool {
        engine.artifact_preview_source(&self.id).is_some_and(|(pairing, scope)| {
            pairing == self.pairing && scope == self.scope.as_deref()
        }) && engine.artifact_row(&self.id).is_some_and(|row| {
            field(&row, "session") == self.session
                && field(&row, "url") == self.url
                && filename(&row, self.kind) == self.name
                && revision(&row) == self.revision.each_ref()
        })
    }
}

fn openable_name(name: &str, bytes: &[u8]) -> Option<String> {
    let mut name = clarp_core::links::safe_cache_filename(name, "artifact");
    // A title can contain dots without supplying a usable extension.
    let format = image::guess_format(bytes).ok();
    let extensions: &[&str] = if bytes.starts_with(b"%PDF") {
        &["pdf"]
    } else if let Some(f) = &format {
        f.extensions_str()
    } else {
        &[]
    };
    let suffix = Path::new(&name).extension().and_then(|ext| ext.to_str()).unwrap_or_default();
    if let Some(ext) = extensions.first()
        && !extensions.iter().any(|e| suffix.eq_ignore_ascii_case(e))
    {
        name.push('.');
        name.push_str(ext);
    }
    clarp_core::links::is_safe_openable_artifact(&name, bytes).then_some(name)
}

struct LocalFile {
    dir: Option<tempfile::TempDir>,
    runtime: Option<tokio::runtime::Handle>,
    path: PathBuf,
    published: Option<std::fs::Metadata>,
}

// Eviction can release the last owner on the event loop. Return directory
// cleanup to the runtime that created the file.
impl Drop for LocalFile {
    fn drop(&mut self) {
        if let Some(runtime) = &self.runtime && let Some(dir) = self.dir.take() {
            runtime.spawn_blocking(move || drop(dir));
        }
    }
}

impl LocalFile {
    // Each fetch owns its directory. A late writer cannot replace a file
    // already handed to a different preview or to a local PDF process.
    fn save(name: &str, bytes: &[u8]) -> Option<Arc<Self>> {
        let name = openable_name(name, bytes)?;
        let dir = raster::private_dir("clarp-inline-").ok()?;
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).ok()?;
        let published = if bytes.starts_with(b"%PDF") {
            std::fs::metadata(&path).ok()
        } else {
            None
        };
        Some(Arc::new(Self {
            dir: Some(dir),
            runtime: tokio::runtime::Handle::try_current().ok(),
            path,
            published,
        }))
    }
}

#[derive(Clone)]
enum Preview {
    Pdf {
        pages: Vec<PdfPageItem>,
        total: i32,
        truncated: bool,
    },
    Image(slint::Image),
}

#[derive(Clone)]
struct Cached {
    selection: Rc<Selection>,
    file: Option<Arc<LocalFile>>,
    bytes: Arc<Vec<u8>>,
    preview: Preview,
}

impl Cached {
    // Keep the active original available for the opener even when a single
    // file exceeds the budget. Older files compete by retained buffer size.
    fn remember(&self, budget: usize) {
        cache(self.selection.kind).with_borrow_mut(|entries| {
            let key = &self.selection.id;
            entries.insert(key.clone(), self.clone());
            entries.evict_to_budget(budget, key, |item| item.bytes.capacity(), |_| true);
        });
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Downloading,
    Rendering,
    Ready,
    Failed,
}

struct Active {
    selection: Rc<Selection>,
    // Workers cannot prolong the display, even across an A -> B -> A switch.
    ticket: Arc<()>,
    stage: Stage,
    bytes: Option<Arc<Vec<u8>>>,
    file: Option<Arc<LocalFile>>,
}

// The explicit click can outlive the panel, without prolonging rendering
// or Find. Even after close, the weak allocation identifies this one visit.
struct ExternalOpen {
    selection: Rc<Selection>,
    ticket: Ticket,
    // A queued rename remains cancellable until the worker hands off.
    grant: Arc<()>,
}

type Ticket = Weak<()>;
type Cache = RefCell<crate::model_sync::LruCache<String, Cached>>;
thread_local! {
    static OPEN: RefCell<Option<ExternalOpen>> = const { RefCell::new(None) };
    static ACTIVE: RefCell<Option<Active>> = const { RefCell::new(None) };
    static DOWNLOADS: RefCell<Vec<(Ticket, TranscriptImageRequest)>> = const { RefCell::new(Vec::new()) };
    static PDF_CACHE: Cache = RefCell::new(crate::model_sync::LruCache::new(8));
    static IMAGE_CACHE: Cache = RefCell::new(crate::model_sync::LruCache::new(24));
}

fn cache(kind: Kind) -> &'static std::thread::LocalKey<Cache> {
    match kind {
        Kind::Pdf => &PDF_CACHE,
        Kind::Image => &IMAGE_CACHE,
    }
}

pub(super) fn retire() {
    ACTIVE.with(|a| a.borrow_mut().take());
}

pub(super) fn trim_caches(open: bool) {
    ACTIVE.with(|a| {
        let active = a.borrow();
        for cache in [&PDF_CACHE, &IMAGE_CACHE] {
            cache.with(|c| {
                c.borrow_mut().retain(|_, item| {
                    open && active
                        .as_ref()
                        .is_some_and(|a| a.selection == item.selection)
                })
            });
        }
    });
}

pub fn open_pdf(app: &App, window: &AppWindow, artifact_id: &str) {
    open_inline(app, window, artifact_id, Kind::Pdf);
}

pub(super) fn open_image_file(app: &App, window: &AppWindow, artifact_id: &str) {
    open_inline(app, window, artifact_id, Kind::Image);
}

fn open_inline(app: &App, window: &AppWindow, artifact_id: &str, kind: Kind) {
    crate::artifacts_view::cancel_pending_open(app);
    let Some(row) = find_artifact(app, artifact_id) else {
        return;
    };
    let selection = Selection::new(&app.engine.borrow(), &row, kind);
    let bridge = window.global::<ArtifactPanelBridge>();
    let same = bridge.get_open()
        && bridge.get_mode() == kind.mode()
        && CURRENT_ID.with(|c| c.borrow().as_str() == artifact_id)
        && ACTIVE.with(|a| {
            a.borrow().as_ref().is_some_and(|a| {
                a.stage != Stage::Failed && Some(a.selection.as_ref()) == selection.as_ref()
            })
        });
    if !same {
        cancel_open();
        retire();
        clear_pdf_bridge(&bridge);
        crate::model_sync::clear_model_rc(&bridge.get_images(), |m| bridge.set_images(m));
        bridge.set_image_index(0);
    }
    crate::updates_view::clear_current_report();
    panel_webview::teardown();
    CURRENT_ID.with(|c| *c.borrow_mut() = artifact_id.to_owned());
    CURRENT_IS_HTML.with(|h| h.set(false));
    CURRENT_MESSAGE.with(|m| *m.borrow_mut() = None);
    if *app.overlay.borrow() != "report" {
        crate::commands::open_overlay(app, window, "report");
    }
    let summary = artifact_summary(&row);
    let subtitle = match kind {
        Kind::Pdf => {
            let size = row["size_bytes"]
                .as_i64()
                .or_else(|| row["size_bytes"].as_f64().map(|f| f as i64))
                .unwrap_or(0);
            ["PDF".to_owned(), format_file_size(size), summary]
                .into_iter()
                .filter(|p| !p.is_empty())
                .collect::<Vec<_>>()
                .join(" · ")
        }
        Kind::Image => summary,
    };
    super::reader::reset(&bridge);
    bridge.set_aux_tab("canvas".into());
    bridge.set_mode(kind.mode().into());
    bridge.set_tab("preview".into());
    bridge.set_editing(false);
    bridge.set_editable(false);
    bridge.set_dirty(false);
    bridge.set_edit_text(SharedString::new());
    clear_canvas_versions(&bridge);
    bridge.set_kind(kind.mode().to_ascii_uppercase().into());
    bridge.set_title(filename(&row, kind).into());
    bridge.set_subtitle(subtitle.into());
    bridge.set_has_source(false);
    bridge.set_source_text(SharedString::new());
    bridge.set_copy_text(SharedString::new());
    bridge.set_browser(false);
    bridge.set_can_open_external(selection.is_some());
    bridge.set_read_only(true);
    bridge.set_toolbar_expanded(false);
    bridge.set_revise_open(false);
    bridge.set_network_access_info(SharedString::new());
    bridge.set_links(0);
    bridge.set_can_save_artifact(false);
    bridge.set_saved_artifact(false);
    bridge.set_webview_active(false);
    bridge.set_webview_hint(SharedString::new());
    sync_chat_artifacts(app, window);
    // Opening a split can pump the engine and consume an Updates change.
    // Check the row after that pump and only then start a new request.
    mark_panel_open(app, window);
    if same {
        validate(app, &bridge);
    } else if let Some(selection) = selection.filter(|s| s.current(app, &bridge)) {
        load(app, &bridge, selection);
    } else {
        bridge.set_can_open_external(false);
        unavailable(&bridge, kind);
    }
    sync_webview(app, window);
    match kind {
        Kind::Pdf => window.invoke_focus_report(),
        Kind::Image => window.invoke_focus_artifact_panel(),
    }
}

fn unavailable(bridge: &ArtifactPanelBridge<'_>, kind: Kind) {
    match kind {
        Kind::Pdf => {
            bridge.set_pdf_status(SharedString::new());
            // i18n: PDF viewer, error when the selected Host cannot supply the document
            bridge
                .set_pdf_error(clarp_core::tr!("PDF file is not available from this Host.").into());
        }
        Kind::Image => {
            // i18n: image preview that cannot be downloaded or decoded
            bridge.set_subtitle(clarp_core::tr!("Image unavailable").into());
        }
    }
}

fn request_path(url: &str) -> String {
    // The media transport coalesces by resolved URL, even with distinct
    // request tags. A fragment isolates the read without changing the HTTP
    // path or query (including signed URLs).
    let path = url.split('#').next().unwrap_or_default();
    format!("{path}#panel-{}", uuid::Uuid::new_v4().simple())
}

fn load(app: &App, bridge: &ArtifactPanelBridge<'_>, selection: Selection) {
    let selection = Rc::new(selection);
    let cached = cache(selection.kind).with(|c| {
        c.borrow_mut()
            .get(&selection.id)
            .filter(|entry| entry.selection == selection)
            .cloned()
    });
    let ticket = Arc::new(());
    let request = Arc::downgrade(&ticket);
    let kind = selection.kind;
    let active = Active {
        selection: selection.clone(),
        ticket,
        stage: Stage::Downloading,
        bytes: cached.as_ref().map(|c| c.bytes.clone()),
        file: None,
    };
    ACTIVE.with(|a| *a.borrow_mut() = Some(active));
    if let Some(entry) = cached {
        display(bridge, &entry, Stage::Ready);
        return;
    }
    if download(app, &selection, request) {
        if kind == Kind::Pdf {
            // i18n: PDF viewer, status while fetching the requested PDF
            bridge.set_pdf_status(clarp_core::tr!("Loading PDF…").into());
        }
    } else {
        set_stage(Stage::Failed, None);
        unavailable(bridge, kind);
    }
}

fn download(app: &App, selection: &Selection, ticket: Ticket) -> bool {
    let Some(request) = app.engine.borrow_mut().fetch_artifact_preview(
        &selection.id,
        &selection.pairing,
        &request_path(&selection.url),
    ) else {
        return false;
    };
    DOWNLOADS.with_borrow_mut(|d| d.push((ticket, request)));
    true
}

pub(super) fn cancel_open() {
    OPEN.with_borrow_mut(Option::take);
}

fn pending_open(ticket: &Ticket) -> Option<Rc<Selection>> {
    OPEN.with_borrow(|slot| {
        let open = slot.as_ref()?;
        open.ticket.ptr_eq(ticket).then(|| open.selection.clone())
    })
}

enum OpenAction {
    Wait,
    Copy(Ticket, Rc<Selection>, Arc<Vec<u8>>),
    Retry(Ticket, Rc<Selection>),
}

fn begin_open(active: &Active) -> OpenAction {
    let ticket = Arc::downgrade(&active.ticket);
    if pending_open(&ticket).is_some() {
        return OpenAction::Wait;
    }
    let selection = active.selection.clone();
    OPEN.with_borrow_mut(|slot| {
        *slot = Some(ExternalOpen {
            selection: selection.clone(),
            ticket: ticket.clone(),
            grant: Arc::new(()),
        });
    });
    match &active.bytes {
        Some(bytes) => OpenAction::Copy(ticket, selection, bytes.clone()),
        None if active.stage == Stage::Downloading => OpenAction::Wait,
        None => OpenAction::Retry(ticket, selection),
    }
}

pub(super) fn open_external(app: &App, window: &AppWindow) {
    let bridge = window.global::<ArtifactPanelBridge>();
    let action = ACTIVE.with_borrow(|slot| {
        slot.as_ref().filter(|a| a.selection.current(app, &bridge)).map(begin_open)
    });
    match action {
        Some(OpenAction::Copy(ticket, selection, bytes)) => stage_open(ticket, &selection, bytes),
        Some(OpenAction::Retry(ticket, selection)) => {
            if !download(app, &selection, ticket) {
                cancel_open();
                external::unavailable(window);
            }
        }
        Some(OpenAction::Wait) => {}
        None => external::unavailable(window),
    }
}

fn stage_open(ticket: Ticket, selection: &Selection, bytes: Arc<Vec<u8>>) {
    let selection = selection.clone();
    crate::platform::runtime::handle().spawn_blocking(move || {
        let root = clarp_core::media::cache_dir().unwrap_or_else(std::env::temp_dir);
        let result = stage_copy(&root, &selection, &bytes);
        let _ = slint::invoke_from_event_loop(move || handoff(ticket, result));
    });
}

// Recheck after staging. Both publication and disposal of a stale write
// involve disk IO, so neither runs on the event loop.
fn handoff(ticket: Ticket, result: Result<PreviewCopy, String>) {
    let grant = approve_open(&ticket, |s| {
        crate::app().is_some_and(|app| s.source_current(&app.engine.borrow()))
    });
    crate::platform::runtime::handle().spawn_blocking(move || {
        let failed = finish_open(&grant, result, crate::platform::opener::open_path).is_err();
        let _ = slint::invoke_from_event_loop(move || {
            if grant.strong_count() != 0 {
                cancel_open();
                if failed && let Some(window) = crate::window() {
                    external::unavailable(&window);
                }
            }
        });
    });
}

fn approve_open(ticket: &Ticket, current: impl FnOnce(&Selection) -> bool) -> Weak<()> {
    OPEN.with_borrow_mut(|slot| {
        let Some(open) = slot.as_ref().filter(|o| o.ticket.ptr_eq(ticket)) else {
            return Weak::new();
        };
        if current(&open.selection) {
            Arc::downgrade(&open.grant)
        } else {
            *slot = None;
            Weak::new()
        }
    })
}

// A separate private directory per click keeps edits in an external app
// from replacing another open, including on case-insensitive filesystems.
// Only the original response buffer is used, never a renderer's mutable path.
struct PreviewCopy {
    staged: external::StagedCopy,
    dir: tempfile::TempDir,
    original: Arc<Vec<u8>>,
}

fn stage_copy(root: &Path, selection: &Selection, bytes: &Arc<Vec<u8>>) -> Result<PreviewCopy, String> {
    let name = openable_name(&selection.name, bytes).ok_or("unsafe artifact")?;
    std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let mut builder = tempfile::Builder::new();
    builder.prefix("clarp-open-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let dir = builder.tempdir_in(root).map_err(|e| e.to_string())?;
    let owner = selection.scope.as_deref().unwrap_or("unscoped");
    let staged = external::StagedCopy::write(dir.path(), owner, &selection.id, &name, bytes)?;
    Ok(PreviewCopy { staged, dir, original: bytes.clone() })
}

// Detect even same-length edits while the staging file waited for approval.
// Compare in chunks without allocating a second document-sized buffer.
fn verify_copy(path: &Path, original: &[u8]) -> std::io::Result<()> {
    use std::io::{Error, Read};

    let info = std::fs::symlink_metadata(path)?;
    if !info.is_file() || info.len() != original.len() as u64 {
        return Err(Error::other("changed artifact file"));
    }
    let mut options = std::fs::File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let mut file = options.open(path)?;
    let mut buf = [0; 64 * 1024];
    for chunk in original.chunks(buf.len()) {
        file.read_exact(&mut buf[..chunk.len()])?;
        if &buf[..chunk.len()] != chunk {
            return Err(Error::other("changed artifact bytes"));
        }
    }
    if file.read(&mut buf[..1])? != 0 {
        return Err(Error::other("changed artifact length"));
    }
    Ok(())
}

fn finish_open(
    grant: &Weak<()>,
    result: Result<PreviewCopy, String>,
    open: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
    if grant.strong_count() == 0 {
        return Ok(());
    }
    let copy = result?;
    let path = copy.staged.publish()?;
    verify_copy(&path, &copy.original).map_err(|e| e.to_string())?;
    if grant.strong_count() != 0 {
        open(&path)?;
        // A launcher can return long before the viewer reads the file.
        let _ = copy.dir.keep();
    }
    Ok(())
}

fn set_stage(stage: Stage, file: Option<Arc<LocalFile>>) {
    ACTIVE.with(|a| {
        if let Some(active) = a.borrow_mut().as_mut() {
            active.stage = stage;
            active.file = file;
        }
    });
}

fn display(bridge: &ArtifactPanelBridge<'_>, cached: &Cached, stage: Stage) {
    set_stage(stage, cached.file.clone());
    match &cached.preview {
        Preview::Pdf {
            pages,
            total,
            truncated,
        } => {
            crate::model_sync::sync_model_rc(&bridge.get_pdf_pages(), pages.clone(), |m| {
                bridge.set_pdf_pages(m)
            });
            bridge.set_pdf_page_count(*total);
            bridge.set_pdf_truncated(stage == Stage::Ready && *truncated);
            bridge.set_pdf_error(SharedString::new());
            if stage == Stage::Ready {
                bridge.set_pdf_status(SharedString::new());
            }
        }
        Preview::Image(image) => {
            let entry = MessageImage {
                url: cached.selection.url.as_str().into(),
                alt: cached.selection.name.as_str().into(),
                image: image.clone(),
                loaded: true,
                ..MessageImage::default()
            };
            crate::model_sync::sync_model_rc(&bridge.get_images(), vec![entry], |m| {
                bridge.set_images(m)
            });
            bridge.set_image_index(0);
        }
    }
}

pub(super) fn validate(app: &App, bridge: &ArtifactPanelBridge<'_>) {
    OPEN.with_borrow_mut(|slot| {
        if slot.as_ref().is_some_and(|open| !open.selection.source_current(&app.engine.borrow())) {
            *slot = None;
        }
    });
    let obsolete = ACTIVE.with(|a| {
        a.borrow()
            .as_ref()
            .filter(|a| !a.selection.current(app, bridge))
            .map(|a| (a.selection.kind, a.selection.id.clone()))
    });
    if let Some((kind, id)) = obsolete {
        retire();
        if bridge.get_open()
            && bridge.get_mode() == kind.mode()
            && CURRENT_ID.with(|c| *c.borrow() == id)
        {
            if kind == Kind::Pdf {
                super::reader::reset(bridge);
            }
            clear_pdf_bridge(bridge);
            crate::model_sync::clear_model_rc(&bridge.get_images(), |m| bridge.set_images(m));
            bridge.set_can_open_external(false);
            unavailable(bridge, kind);
        }
    }
}

fn accepts(active: &Arc<()>, ticket: &Ticket, current: Stage, expected: Stage) -> bool {
    current == expected && ticket.ptr_eq(&Arc::downgrade(active))
}

fn selected(ticket: &Ticket, stage: Stage) -> Option<Rc<Selection>> {
    ACTIVE.with(|a| {
        a.borrow()
            .as_ref()
            .filter(|a| accepts(&a.ticket, ticket, a.stage, stage))
            .map(|a| a.selection.clone())
    })
}

// Close drops the renderer. Only an explicit open retains its own claim
// on the same response, and a subsequent visit cancels both consumers.
pub fn settle_inline_fetches(app: &App, window: &AppWindow) {
    let bridge = window.global::<ArtifactPanelBridge>();
    validate(app, &bridge);
    let mut ready = None;
    DOWNLOADS.with(|d| {
        d.borrow_mut().retain(|(ticket, request)| {
            let selection = selected(ticket, Stage::Downloading).or_else(|| pending_open(ticket));
            let Some(selection) = selection else {
                app.engine.borrow_mut().abandon_transcript_image(request);
                return false;
            };
            let result = match app.engine.borrow_mut().take_artifact_preview(&selection.id, request) {
                TranscriptImageReply::Pending => return true,
                TranscriptImageReply::Abandoned => None,
                TranscriptImageReply::Received(result) => Some(result),
            };
            ready = Some((selection, ticket.clone(), result));
            false
        })
    });
    let Some((selection, ticket, result)) = ready else {
        return;
    };
    let bytes = match result {
        Some(Ok(bytes)) => Arc::new(bytes),
        other => {
            if pending_open(&ticket).is_some() {
                cancel_open();
                external::unavailable(window);
            }
            if selected(&ticket, Stage::Downloading).is_none() {
                return;
            }
            set_stage(Stage::Failed, None);
            if let Some(Err(err)) = other
                && selection.kind == Kind::Pdf
            {
                bridge.set_pdf_status(SharedString::new());
                // i18n: PDF viewer, download error, the value describes the reason
                bridge.set_pdf_error(clarp_core::tr!("Couldn't download PDF: {}", err).into());
            } else {
                unavailable(&bridge, selection.kind);
            }
            return;
        }
    };
    if pending_open(&ticket).is_some() {
        stage_open(ticket.clone(), &selection, bytes.clone());
    }
    let render = ACTIVE.with_borrow_mut(|slot| {
        let Some(active) = slot.as_mut().filter(|a| ticket.ptr_eq(&Arc::downgrade(&a.ticket))) else {
            return false;
        };
        active.bytes = Some(bytes.clone());
        if active.stage != Stage::Downloading {
            return false;
        }
        active.stage = Stage::Rendering;
        true
    });
    if !render {
        return;
    }
    if selection.kind == Kind::Pdf {
        // i18n: PDF viewer, status while preparing a page image for display
        bridge.set_pdf_status(clarp_core::tr!("Rendering PDF…").into());
    }
    let kind = selection.kind;
    let name = selection.name.clone();
    crate::platform::runtime::handle().spawn_blocking(move || {
        if ticket.strong_count() == 0 {
            return;
        }
        match kind {
            Kind::Pdf => {
                let file = LocalFile::save(&name, &bytes);
                let result = render_pdf_pages_progressive(
                    &bytes,
                    file.as_ref().map(|f| f.path.as_path()),
                    || ticket.strong_count() != 0,
                    |page| {
                        post(
                            &ticket,
                            Ok(Decoded::Pdf(page)),
                            file.clone(),
                            Stage::Rendering,
                        )
                    },
                );
                post(&ticket, result.map(Decoded::Pdf), file, Stage::Ready);
            }
            Kind::Image => {
                let result = decode_image_buffer(&bytes, PDF_PAGE_MAX_SIDE);
                if ticket.strong_count() != 0 {
                    post(&ticket, result.map(Decoded::Image), None, Stage::Ready);
                }
            }
        }
    });
}

enum Decoded {
    Pdf(RenderedPdf),
    Image(slint::SharedPixelBuffer<slint::Rgba8Pixel>),
}

impl Decoded {
    fn into_preview(self) -> Preview {
        match self {
            Self::Pdf(pdf) => Preview::Pdf {
                pages: pdf
                    .pages
                    .into_iter()
                    .map(|p| PdfPageItem {
                        number: p.number,
                        image: slint::Image::from_rgba8(p.pixels),
                        width: p.width,
                        height: p.height,
                    })
                    .collect(),
                total: pdf.total_pages,
                truncated: pdf.truncated,
            },
            Self::Image(pixels) => Preview::Image(slint::Image::from_rgba8(pixels)),
        }
    }
}

fn post(
    ticket: &Ticket,
    decoded: Result<Decoded, String>,
    file: Option<Arc<LocalFile>>,
    stage: Stage,
) {
    if ticket.strong_count() == 0 {
        return;
    }
    let ticket = ticket.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if ticket.strong_count() == 0 {
            return;
        }
        let (Some(app), Some(window)) = (crate::app(), crate::window()) else {
            return;
        };
        let bridge = window.global::<ArtifactPanelBridge>();
        validate(&app, &bridge);
        let Some(selection) = selected(&ticket, Stage::Rendering) else {
            return;
        };
        match decoded {
            Ok(decoded) => {
                let Some(bytes) = ACTIVE.with_borrow(|slot| slot.as_ref()?.bytes.clone()) else {
                    return;
                };
                let entry = Cached {
                    selection,
                    bytes,
                    file,
                    preview: decoded.into_preview(),
                };
                if stage == Stage::Ready {
                    entry.remember(crate::artifacts_view::PICTURES_MAX_BYTES);
                }
                display(&bridge, &entry, stage);
            }
            Err(error) => {
                set_stage(Stage::Failed, file);
                if selection.kind == Kind::Pdf {
                    bridge.set_pdf_status(SharedString::new());
                    bridge.set_pdf_error(error.into());
                    // Preserve any already visible page and offer the full file.
                    bridge.set_pdf_truncated(bridge.get_pdf_pages().row_count() > 0);
                } else {
                    unavailable(&bridge, selection.kind);
                }
            }
        }
        if stage == Stage::Ready && bridge.get_reader_active() && bridge.get_mode() == "pdf" {
            super::reader::run_query(&bridge);
        }
    });
}

pub(super) fn show_inline_summary(app: &App, window: &AppWindow, artifact: &Value) {
    crate::updates_view::clear_current_report();
    panel_webview::teardown();
    let id = artifact
        .get("artifact_id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let title = artifact
        .get("file_name")
        .or_else(|| artifact.get("title"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(id);
    let badge = kind_badge(artifact);
    let summary = artifact_summary(artifact);
    let size = artifact
        .get("size_bytes")
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
        .unwrap_or(0);
    let mime = artifact
        .get("mime_type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mut lines = Vec::new();
    if !summary.is_empty() {
        lines.push(summary.clone());
    }
    let meta: Vec<String> = [
        (!mime.is_empty()).then(|| format!("**Type:** `{mime}`")),
        (size > 0).then(|| format!("**Size:** {}", format_file_size(size))),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !meta.is_empty() {
        lines.push(meta.join(" · "));
    }
    let can_external = matches!(
        artifact
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default(),
        "file" | "video" | "directory" | "workflow_run"
    );
    if can_external {
        // i18n: PDF viewer, guidance for switching to an external application
        lines.push(clarp_core::tr!(
            "Use the header button to open this artifact in an external application."
        ));
    }
    let markdown = lines.join("\n\n");
    let blocks: Vec<MessageBlock> = clarp_engine::blocks::blocks(&markdown)
        .iter()
        .map(|b| crate::view::message_block(b, false))
        .collect();
    if *app.overlay.borrow() != "report" {
        crate::commands::open_overlay(app, window, "report");
    }
    show_report(
        app,
        window,
        id,
        title,
        &summary,
        &badge,
        false,
        false,
        0,
        ModelRc::new(VecModel::from(blocks)),
        "",
    );
    let bridge = window.global::<ArtifactPanelBridge>();
    bridge.set_read_only(true);
    bridge.set_can_open_external(can_external);
}

pub(super) fn sanitize_path_part(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

#[cfg(test)]
pub(super) struct TempDirGuard(pub(super) PathBuf);
#[cfg(test)]
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
pub(super) fn render_pdf_pages(
    bytes: &[u8],
    cached_path: Option<&Path>,
) -> Result<RenderedPdf, String> {
    render_pdf_pages_progressive(bytes, cached_path, || true, |_| {})
}

#[cfg(test)]
mod tests;
