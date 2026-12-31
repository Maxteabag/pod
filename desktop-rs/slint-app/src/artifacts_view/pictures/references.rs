use super::*;

/// The chat Host's media path, from a native reference or same-origin URL.
/// None in a chat that is on no Host: nobody is asked for what it names.
pub(super) fn media_path(reference: &str, host: Option<&str>) -> Option<String> {
    let host = host?;
    let reference = reference.split('#').next()?;
    if let Some(asset) = clarp_core::media::media_asset_id(reference) {
        return Some(format!("/media/{asset}"));
    }
    let relative = reference.starts_with("/media/") || reference.starts_with("media/");
    let base = clarp_core::endpoint::normalize_base(url::Url::parse(host).ok()?);
    let url = if relative {
        clarp_core::endpoint::resolve(&base, reference)?
    } else {
        url::Url::parse(reference).ok()?
    };
    let root = clarp_core::endpoint::resolve(&base, "/media/")?;
    let asset = url.path().strip_prefix(root.path())?;
    if !clarp_core::endpoint::same_origin(&url, &base) || asset.is_empty() {
        return None;
    }
    let path = format!("/media/{asset}");
    Some(match url.query() {
        Some(query) => format!("{path}?{query}"),
        None => path,
    })
}

/// The `![alt](url)` references a paragraph consists of, or None when it
/// holds anything else.
fn image_lines(paragraph: &str) -> Option<Vec<(String, String)>> {
    let mut found = Vec::new();
    for line in paragraph.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let rest = line.strip_prefix("![")?;
        let (alt, rest) = rest.split_once("](")?;
        let url = rest.strip_suffix(')')?;
        if url.contains(char::is_whitespace) {
            return None;
        }
        found.push((alt.to_owned(), url.to_owned()));
    }
    (!found.is_empty()).then_some(found)
}

// Parsing can precede folding, pane rebinding and even a workspace
// switch. Resolve pixels and request bytes only for the final mounted rows.
fn images_block(found: Vec<(String, String)>, host: Option<&str>, gallery: bool) -> crate::MessageBlock {
    picture_block(found, gallery, |reference| media_path(reference, host))
}

fn picture_block(found: Vec<(String, String)>, gallery: bool, resolve: impl Fn(&str) -> Option<String>) -> crate::MessageBlock {
    let image_ticket = NEXT_TICKET.get().wrapping_add(1).max(1);
    NEXT_TICKET.set(image_ticket);
    let mut images = Vec::with_capacity(found.len());
    let mut paths = Vec::with_capacity(found.len());
    for (alt, reference) in found {
        let path = resolve(&reference);
        let foreign = path.is_none();
        paths.push(slint::SharedString::from(path.unwrap_or_default()));
        images.push(crate::MessageImage {
            url: reference.into(), alt: alt.into(), failed: foreign, foreign, ..Default::default()
        });
    }
    crate::MessageBlock {
        kind: "images".into(), image_ticket, gallery,
        images: slint::ModelRc::new(slint::VecModel::from(images)),
        image_paths: slint::ModelRc::new(slint::VecModel::from(paths)),
        ..crate::MessageBlock::default()
    }
}

/// A message block as the transcript draws it: a paragraph of image
/// references becomes an image (a single one) or a gallery, and a
/// clarp-gallery fence a gallery (iOS's MarkdownParser).
pub fn with_images(block: &clarp_engine::blocks::Block, literal: bool, session: &str, host: Option<&str>, upload_previews: bool) -> Vec<crate::MessageBlock> {
    use clarp_engine::blocks::Block;
    match block {
        // Only the chat of a Host's agent has files that were uploaded to a Host.
        Block::Prose(text) if !session.is_empty() && text.contains("/data/uploads/") => {
            let (caption, cards) = clarp_presenter::transcript::user_uploads(text, session);
            let mut out = Vec::new();
            if !caption.is_empty() {
                if cards.is_empty() {
                    return vec![crate::view::message_block(block, literal)];
                }
                out.extend(with_images(&Block::Prose(caption), literal, session, host, upload_previews));
            }
            let mut images = Vec::new();
            for card in cards {
                let image = card.route.starts_with("/upload-image/");
                if image && upload_previews && literal {
                    images.push((card.name, card.route));
                } else {
                    out.push(crate::MessageBlock {
                        kind: "attachment".into(),
                        text: card.name.into(),
                        upload_badge: card.badge.into(),
                        upload_session: session.into(),
                        upload_route: if image && literal { Default::default() } else {
                            card.route.replace("/upload-image/", "/upload-file/").into()
                        },
                        ..Default::default()
                    });
                }
            }
            if !images.is_empty() {
                // Only the presenter can supply upload URLs. Markdown stays
                // restricted to the existing media allowlist.
                let gallery = images.len() > 1;
                out.push(picture_block(images, gallery, |path| Some(path.to_owned())));
            }
            out
        }
        Block::Code { language, text } if !literal && matches!(language.as_str(), "clarp-gallery" | "gallery") => {
            match image_lines(text) {
                Some(found) => vec![images_block(found, host, true)],
                None => vec![crate::view::message_block(block, literal)],
            }
        }
        Block::Prose(markdown) if !literal && markdown.contains("![") => {
            let mut out = Vec::new();
            let mut prose: Vec<&str> = Vec::new();
            for paragraph in markdown.split("\n\n") {
                match image_lines(paragraph) {
                    Some(found) => {
                        if !prose.is_empty() {
                            out.push(crate::view::message_block(&Block::Prose(prose.join("\n\n")), literal));
                            prose.clear();
                        }
                        let gallery = found.len() > 1;
                        out.push(images_block(found, host, gallery));
                    }
                    None => prose.push(paragraph),
                }
            }
            if !prose.is_empty() {
                out.push(crate::view::message_block(&Block::Prose(prose.join("\n\n")), literal));
            }
            out
        }
        _ => vec![crate::view::message_block(block, literal)],
    }
}
