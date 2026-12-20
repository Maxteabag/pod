//! Keep the pane's Host separate from the upload's original agent.
use clarp_core::attachments::{content_type, uploaded_files};

pub struct UploadCard {
    pub name: String,
    pub badge: &'static str,
    pub route: String,
}

pub fn badge(name: &str) -> &'static str {
    match content_type(name, &[]).split_once('/') {
        Some(("audio", _)) => "Audio",
        Some(("video", _)) => "Video",
        Some(("image", _)) => "Image",
        Some(("application", "pdf")) => "PDF",
        _ => "File",
    }
}

pub fn user_uploads(text: &str, session: &str) -> (String, Vec<UploadCard>) {
    let local = clarp_core::all_hosts::split(session).map_or(session, |(_, local)| local);
    let (caption, files) = uploaded_files(text);
    let cards = files
        .into_iter()
        .map(|file| {
            let preview = file.session == local
                && matches!(
                    content_type(file.filename, &[]).as_str(),
                    "image/png" | "image/jpeg" | "image/gif" | "image/webp"
                );
            let endpoint = if preview {
                "upload-image"
            } else {
                "upload-file"
            };
            UploadCard {
                name: file.filename.into(),
                badge: badge(file.filename),
                route: format!("/{endpoint}/{}/{}", file.session, file.stored),
            }
        })
        .collect();
    (caption, cards)
}
