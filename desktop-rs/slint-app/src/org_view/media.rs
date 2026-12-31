//! The file an artifact comes with. A picture is shown, any other file is
//! named, and both can be saved.

use std::cell::RefCell;
use std::path::Path;

use crate::control::bindings::*;
use clarp_core::tr;
use clarp_net::org::OrgHttpClient;
use slint::ComponentHandle;

use super::{STATE, current_client, set_busy, set_error, set_status, workspace};
use crate::artifact_panel::extension_for_mime;
use crate::view::pictures::{self, Pixels};
use crate::{AppWindow, OrgBridge};

/// The longest side a picture is shown with.
const SIDE: u32 = 1600;

/// A file, and the workspace it is from: IDs repeat between organizations.
type Shown = (u64, String);

thread_local! {
    static SHOWN: RefCell<Shown> = RefCell::default();
}

/// Shows the file of the artifact on the page, or that it has none. The same
/// file is not fetched again: another one gets another ID.
pub(super) fn show(window: &AppWindow, media_id: Option<&str>) {
    let shown = (workspace::mark(), media_id.unwrap_or_default().to_owned());
    if SHOWN.with_borrow(|before| *before == shown) {
        return;
    }
    SHOWN.replace(shown.clone());
    let bridge = window.global::<OrgBridge>();
    bridge.set_selected_artifact_image(Default::default());
    bridge.set_selected_artifact_file(if shown.1.is_empty() { String::new() } else { kind_name("") }.into());
    if shown.1.is_empty() {
        return;
    }
    let Some((runtime, client, _)) = current_client() else { return };
    runtime.spawn(async move {
        let looked = look(&client, shown).await;
        let _ = slint::invoke_from_event_loop(move || landed(looked));
    });
}

struct Looked {
    file: Shown,
    /// What the file is, or why it is not there.
    named: Result<String, String>,
    picture: Option<Pixels>,
}

async fn look(client: &OrgHttpClient, file: Shown) -> Looked {
    let found = match client.media(&file.1).await {
        Ok(found) => found,
        Err(error) => return Looked { file, named: Err(error), picture: None },
    };
    let named = Ok(describe(&found.content_type, found.size));
    // A drawing made of shapes can name files of its own, so it is only saved.
    if !found.content_type.starts_with("image/") || found.content_type == "image/svg+xml" {
        return Looked { file, named, picture: None };
    }
    let bytes = match found.bytes().await {
        Ok(bytes) => bytes,
        Err(error) => return Looked { file, named: Err(error), picture: None },
    };
    let decoded = tokio::task::spawn_blocking(move || pictures::decode_bytes(&bytes, SIDE)).await;
    let picture = match decoded {
        Ok(Ok(pixels)) => Some(pixels),
        Ok(Err(error)) => {
            eprintln!("Organization: a picture cannot be shown: {error}");
            None
        }
        Err(_) => None,
    };
    Looked { file, named, picture }
}

fn landed(looked: Looked) {
    let Some(window) = crate::window() else { return };
    if looked.file.0 != workspace::mark() || SHOWN.with_borrow(|shown| *shown != looked.file) {
        return;
    }
    if looked.named.is_err() {
        // Choosing the artifact again asks for its file again.
        SHOWN.take();
    }
    let bridge = window.global::<OrgBridge>();
    bridge.set_selected_artifact_file(looked.named.unwrap_or_else(|error| error).into());
    bridge.set_selected_artifact_image(looked.picture.map(slint::Image::from_rgba8).unwrap_or_default());
}

fn kind_name(content_type: &str) -> String {
    match extension_for_mime(content_type) {
        Some(extension) => extension.to_ascii_uppercase(),
        // i18n: Shared artifacts, what the artifact comes with when its type has no short name such as PDF (noun)
        None => tr!("File"),
    }
}

/// "PNG, 1.2 MB".
fn describe(content_type: &str, size: Option<u64>) -> String {
    let mut parts = vec![kind_name(content_type)];
    parts.extend(size.map(crate::uploads::size));
    parts.join(clarp_core::text::list_comma())
}

/// The artifact's title as the name of its file.
fn file_name(title: &str, content_type: &str) -> String {
    let title = title.trim().replace(['/', '\\'], "-");
    let title = if title.is_empty() { "artifact".to_owned() } else { title };
    let Some(extension) = extension_for_mime(content_type) else { return title };
    let given = Path::new(&title).extension().and_then(|given| given.to_str()).unwrap_or_default().to_ascii_lowercase();
    let given = match given.as_str() {
        "jpeg" => "jpg",
        "htm" => "html",
        "yml" => "yaml",
        given => given,
    };
    if given == extension { title } else { format!("{title}.{extension}") }
}

async fn save(client: &OrgHttpClient, media_id: &str, title: &str) -> Result<String, String> {
    let file = client.media(media_id).await?;
    let name = file_name(title, &file.content_type);
    let bytes = file.bytes().await?;
    let saved = tokio::task::spawn_blocking(move || crate::artifacts_view::save_new_file(&name, &bytes)).await;
    saved.unwrap_or_else(|error| Err(error.to_string()))
}

pub(super) fn wire(bridge: &OrgBridge<'_>) {
    bridge.bind_download_artifact(|| {
        let Some(window) = crate::window() else { return };
        let open = STATE.with_borrow(|st| {
            let open = &st.selected_artifact.as_ref()?.summary;
            Some((open.media_id.clone()?, open.title.clone()))
        });
        let (Some((media_id, title)), Some((runtime, client, _))) = (open, current_client()) else { return };
        set_busy(&window, true);
        let workspace = workspace::mark();
        runtime.spawn(async move {
            let saved = save(&client, &media_id, &title).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                if workspace != workspace::mark() { return; }
                match saved {
                    // i18n: Shared artifacts, after saving the artifact's file in Downloads; {} is the file's name
                    Ok(name) => set_status(&window, tr!("Saved {}", name)),
                    // i18n: Shared artifacts, the artifact's file could not be saved; {} is the reason
                    Err(error) => set_error(&window, tr!("Couldn't download it: {}", error)),
                }
            });
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_saved_under_its_title_with_the_extension_of_its_type() {
        for (title, kind, name) in [
            ("Floor plan", "image/png", "Floor plan.png"),
            ("Floor plan.PNG", "image/png", "Floor plan.PNG"),
            ("Harbour.jpeg", "image/jpeg", "Harbour.jpeg"),
            ("Version 1.2", "application/pdf", "Version 1.2.pdf"),
            ("notes.txt", "application/pdf", "notes.txt.pdf"),
            ("Sales 1/2", "text/csv", "Sales 1-2.csv"),
            ("model.bin", "application/octet-stream", "model.bin"),
            ("  ", "image/png", "artifact.png"),
        ] {
            assert_eq!(file_name(title, kind), name, "{title}");
        }
    }

    #[test]
    fn a_file_is_named_by_its_type_and_size() {
        clarp_core::i18n::set_current("en");
        assert_eq!(describe("image/png", Some(96)), "PNG, 96 B");
        assert_eq!(describe("application/zip", Some(1_200_000)), "File, 1.2 MB");
        assert_eq!(describe("application/pdf", None), "PDF");
    }
}
