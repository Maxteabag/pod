use super::*;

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
            super::super::reader::run_query(&bridge);
        }
    });
}
