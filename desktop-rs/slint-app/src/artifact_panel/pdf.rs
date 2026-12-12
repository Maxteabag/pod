//! Inline PDF progressive rendering, image file decoding, and inline artifact summaries.

#[cfg(test)]
use std::path::Path;
use std::sync::{Arc, Weak};

use clarp_engine::{MediaPairing, TranscriptImageReply, TranscriptImageRequest};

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
    revision: [Value; 10],
    pairing: MediaPairing,
}

fn revision(row: &Value) -> [&Value; 10] {
    [
        "type",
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
    fn new(app: &App, row: &Value, kind: Kind) -> Option<Self> {
        let session = field(row, "session");
        let url = field(row, "url");
        if !url.starts_with('/') || url.starts_with("//") {
            return None;
        }
        Some(Self {
            id: field(row, "artifact_id").into(),
            session: session.into(),
            kind,
            url: url.into(),
            name: filename(row, kind).into(),
            revision: revision(row).map(Clone::clone),
            pairing: app.engine.borrow().transcript_image_pairing(session)?,
        })
    }

    fn current(&self, app: &App, bridge: &ArtifactPanelBridge<'_>) -> bool {
        if !bridge.get_open()
            || bridge.get_mode() != self.kind.mode()
            || !CURRENT_ID.with(|id| id.borrow().as_str() == self.id)
        {
            return false;
        }
        let engine = app.engine.borrow();
        engine.transcript_image_pairing(&self.session).as_ref() == Some(&self.pairing)
            && engine.artifact_row(&self.id).is_some_and(|row| {
                field(&row, "session") == self.session
                    && field(&row, "url") == self.url
                    && filename(&row, self.kind) == self.name
                    && revision(&row) == self.revision.each_ref()
            })
    }
}

struct LocalFile {
    _dir: tempfile::TempDir,
    path: PathBuf,
    published: Option<std::fs::Metadata>,
}

impl LocalFile {
    // Each fetch owns its directory. A late writer cannot replace a file
    // already handed to a different preview or to a local PDF process.
    fn save(name: &str, bytes: &[u8]) -> Option<Arc<Self>> {
        let mut name = clarp_core::links::safe_cache_filename(name, "artifact");
        if std::path::Path::new(&name).extension().is_none() {
            if bytes.starts_with(b"%PDF") {
                name.push_str(".pdf");
            } else if let Ok(format) = image::guess_format(bytes)
                && let Some(ext) = format.extensions_str().first()
            {
                name.push('.');
                name.push_str(ext);
            }
        }
        if !clarp_core::links::is_safe_openable_artifact(&name, bytes) {
            return None;
        }
        let dir = raster::private_dir("clarp-inline-").ok()?;
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).ok()?;
        let published = if bytes.starts_with(b"%PDF") {
            std::fs::metadata(&path).ok()
        } else {
            None
        };
        Some(Arc::new(Self { _dir: dir, path, published }))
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
    preview: Preview,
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
    // Only the displayed request holds a strong reference. Workers and
    // pending downloads cannot prolong it, even on an A -> B -> A switch.
    ticket: Arc<()>,
    stage: Stage,
    file: Option<Arc<LocalFile>>,
}

type Ticket = Weak<()>;
type Cache = RefCell<crate::model_sync::LruCache<String, Cached>>;
thread_local! {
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
    let selection = Selection::new(app, &row, kind);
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
        retire();
        CURRENT_EXTERNAL_PATH.with(|p| *p.borrow_mut() = None);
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
    if !same {
        if let Some(selection) = selection.filter(|s| s.current(app, &bridge)) {
            load(app, &bridge, selection);
        } else {
            bridge.set_can_open_external(false);
            unavailable(&bridge, kind);
        }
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
        file: None,
    };
    ACTIVE.with(|a| *a.borrow_mut() = Some(active));
    if let Some(entry) = cached {
        display(bridge, &entry, Stage::Ready);
        return;
    }
    // The session-routed byte API supplies an independent, consumable
    // request handle and explicitly reports abandoned requests.
    let mut engine = app.engine.borrow_mut();
    let download = engine
        .transcript_image_host(&selection.session)
        .map(str::to_owned)
        .and_then(|host| {
            engine.fetch_transcript_image(&selection.session, &host, &request_path(&selection.url))
        });
    drop(engine);
    if let Some(download) = download {
        DOWNLOADS.with(|d| d.borrow_mut().push((request, download)));
        if kind == Kind::Pdf {
            // i18n: PDF viewer, status while fetching the requested PDF
            bridge.set_pdf_status(clarp_core::tr!("Loading PDF…").into());
        }
    } else {
        retire();
        unavailable(bridge, kind);
    }
}

fn set_stage(stage: Stage, file: Option<Arc<LocalFile>>) {
    CURRENT_EXTERNAL_PATH.with(|p| *p.borrow_mut() = file.as_ref().map(|f| f.path.clone()));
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
            CURRENT_EXTERNAL_PATH.with(|p| *p.borrow_mut() = None);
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

// Detach retired consumers. Only the selected ticket can start a worker or
// report a failure.
pub fn settle_inline_fetches(app: &App, window: &AppWindow) {
    let bridge = window.global::<ArtifactPanelBridge>();
    validate(app, &bridge);
    let mut ready = None;
    DOWNLOADS.with(|d| {
        d.borrow_mut().retain(|(ticket, request)| {
            if ticket.strong_count() == 0 {
                app.engine.borrow_mut().abandon_transcript_image(request);
                return false;
            }
            let result = match app.engine.borrow_mut().take_transcript_image(request) {
                TranscriptImageReply::Pending => return true,
                TranscriptImageReply::Abandoned => None,
                TranscriptImageReply::Received(result) => Some(result),
            };
            if let Some(selection) = selected(ticket, Stage::Downloading) {
                ready = Some((selection, ticket.clone(), result));
            }
            false
        })
    });
    let Some((selection, ticket, result)) = ready else {
        return;
    };
    let bytes = match result {
        Some(Ok(bytes)) => bytes,
        other => {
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
    set_stage(Stage::Rendering, None);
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
                    let file = LocalFile::save(&name, &bytes);
                    post(&ticket, result.map(Decoded::Image), file, Stage::Ready);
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
                let entry = Cached {
                    selection,
                    file,
                    preview: decoded.into_preview(),
                };
                if stage == Stage::Ready {
                    cache(entry.selection.kind).with(|c| {
                        c.borrow_mut()
                            .insert(entry.selection.id.clone(), entry.clone())
                    });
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
    CURRENT_EXTERNAL_PATH.with(|p| *p.borrow_mut() = None);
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
