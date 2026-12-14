//! Outgoing chat images resolve on the session's own Host. Keep the
//! server-qualified session in the pane and send only its local name.
pub fn user_uploads(text: &str, session: &str) -> (String, Vec<(String, String)>) {
    let local = clarp_core::all_hosts::split(session).map_or(session, |(_, local)| local);
    let (caption, files) = clarp_core::attachments::uploaded_images(text, local);
    let images = files.into_iter().map(|name| {
        let alt = name.splitn(3, '-').nth(2).unwrap_or(name);
        (alt.to_owned(), format!("/upload-image/{local}/{name}"))
    }).collect();
    (caption, images)
}
