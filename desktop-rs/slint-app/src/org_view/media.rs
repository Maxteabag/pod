//! The picture of an artifact on the page, larger than its card shows it.

use std::cell::RefCell;

use clarp_net::org::OrgHttpClient;
use clarp_net::org_media::OrgMediaError;
use slint::ComponentHandle;

use super::{artifacts, current_client, workspace};
use crate::people_view::things;
use crate::view::pictures::{self, Pixels};
use crate::{AppWindow, OrgBridge};

/// The longest side a picture is shown with.
const SIDE: u32 = 1600;

/// A file, and the workspace it is from: IDs repeat between organizations.
type Shown = (u64, String);

thread_local! {
    static SHOWN: RefCell<Shown> = RefCell::default();
}

/// Shows the picture in file `media_id`, or none. The same file is not
/// fetched again: another one gets another ID.
pub(super) fn show(window: &AppWindow, media_id: Option<&str>) {
    let shown = (workspace::mark(), media_id.unwrap_or_default().to_owned());
    if SHOWN.with_borrow(|before| *before == shown) {
        return;
    }
    SHOWN.replace(shown.clone());
    window.global::<OrgBridge>().set_selected_artifact_image(Default::default());
    if shown.1.is_empty() {
        return;
    }
    let Some((runtime, client, _)) = current_client() else { return };
    runtime.spawn(async move {
        let found = read(&client, &shown.1, SIDE).await;
        let _ = slint::invoke_from_event_loop(move || landed(&shown, found));
    });
}

/// The page shows no artifact, so the next one asks for its picture.
pub(super) fn forget() {
    SHOWN.take();
}

/// The picture in a file, with at most `side` on the longest side. None when
/// the file is none that this app can draw.
pub(super) async fn read(client: &OrgHttpClient, media_id: &str, side: u32) -> Result<Option<Pixels>, String> {
    let found = client.media(media_id).await.map_err(OrgMediaError::sentence)?;
    // A drawing made of shapes can name files of its own, so it is only saved.
    if !found.content_type.starts_with("image/") || found.content_type == "image/svg+xml" {
        return Ok(None);
    }
    let bytes = found.bytes().await.map_err(OrgMediaError::sentence)?;
    let decoded = tokio::task::spawn_blocking(move || pictures::decode_bytes(&bytes, side)).await;
    Ok(match decoded {
        Ok(Ok(pixels)) => Some(pixels),
        Ok(Err(error)) => {
            eprintln!("Organization: a picture cannot be shown: {error}");
            None
        }
        Err(_) => None,
    })
}

fn landed(file: &Shown, found: Result<Option<Pixels>, String>) {
    let Some(window) = crate::window() else { return };
    if file.0 != workspace::mark() || SHOWN.with_borrow(|shown| shown != file) {
        return;
    }
    let picture = found.unwrap_or_else(|error| {
        // Choosing the artifact again asks for its file again. Its card says
        // why the picture is missing.
        SHOWN.take();
        if let (Some(app), Some((org, id))) = (crate::app(), artifacts::shown_artifact()) {
            app.engine.borrow_mut().set_artifact_status(&things::name(&org, &id), &error);
            crate::pump_now(&app);
        }
        None
    });
    window.global::<OrgBridge>().set_selected_artifact_image(picture.map(slint::Image::from_rgba8).unwrap_or_default());
}
