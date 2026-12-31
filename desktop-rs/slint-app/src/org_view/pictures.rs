//! The pictures a shared document names in its text. They are read with the
//! member's access to the organization the document is from, and drawn where
//! the text is read: on the page and in the side panel.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use clarp_core::org_client::{OrgTextPart, split_pictures};
use clarp_engine::blocks::Block;
use slint::{ComponentHandle, Image, Model, ModelRc, VecModel};

use super::{artifacts, current_client, media, workspace};
use crate::artifacts_view::INLINE_PICTURE_SIDE;
use crate::view::message_block;
use crate::view::pictures::Pixels;
use crate::{AppWindow, ArtifactPanelBridge, MessageBlock, MessageImage, OrgBridge, ReportBridge};

thread_local! {
    /// The pictures of the texts on screen, None while one is being read.
    static KNOWN: RefCell<HashMap<String, Option<Image>>> = RefCell::default();
}

/// A shared document's blocks as they are drawn. Its pictures come later, or
/// at once when they are on screen already: a changed text keeps them.
pub(crate) fn document_blocks(blocks: &[Block]) -> Vec<MessageBlock> {
    keep_shown();
    let mut drawn = Vec::with_capacity(blocks.len());
    for block in blocks {
        let words = match block {
            Block::Prose(words) => words.as_str(),
            // A gallery is written as a code block of pictures.
            Block::Code { language, text } if matches!(language.as_str(), "clarp-gallery" | "gallery") => text.as_str(),
            _ => "",
        };
        match split_pictures(words) {
            Some(parts) => drawn.extend(parts.into_iter().map(|part| match part {
                OrgTextPart::Text(words) => message_block(&Block::Prose(words), false),
                OrgTextPart::Picture { alt, media_id } => picture_block(&alt, &media_id),
            })),
            None => drawn.push(message_block(block, false)),
        }
    }
    drawn
}

/// Another organization or account is on screen, and none of these are its.
pub(super) fn forget() {
    KNOWN.take();
}

fn picture_block(alt: &str, media_id: &str) -> MessageBlock {
    let known = KNOWN.with_borrow(|known| known.get(media_id).cloned());
    if known.is_none() {
        KNOWN.with_borrow_mut(|known| known.insert(media_id.to_owned(), None));
        read(media_id.to_owned());
    }
    let image = known.flatten();
    let picture = MessageImage {
        url: media_id.into(),
        alt: alt.into(),
        loaded: image.is_some(),
        image: image.unwrap_or_default(),
        ..Default::default()
    };
    MessageBlock { kind: "images".into(), images: ModelRc::new(VecModel::from(vec![picture])), ..Default::default() }
}

fn read(media_id: String) {
    let Some((runtime, client, _)) = current_client() else { return };
    let workspace = workspace::mark();
    runtime.spawn(async move {
        let picture = match media::read(&client, &media_id, INLINE_PICTURE_SIDE).await {
            Ok((_, picture)) => picture,
            Err(error) => {
                eprintln!("Organization: a picture in a text was not read: {error}");
                None
            }
        };
        let _ = slint::invoke_from_event_loop(move || {
            if workspace == workspace::mark() {
                landed(&media_id, picture);
            }
        });
    });
}

fn landed(media_id: &str, picture: Option<Pixels>) {
    let Some(window) = crate::window() else { return };
    let image = picture.map(Image::from_rgba8);
    KNOWN.with_borrow_mut(|known| match &image {
        Some(image) => known.insert(media_id.to_owned(), Some(image.clone())),
        // It is asked for again when the text is drawn again.
        None => known.remove(media_id),
    });
    for pictures in shown(&window) {
        for (at, mut picture) in pictures.iter().enumerate().filter(|(_, picture)| picture.url == media_id) {
            picture.loaded = image.is_some();
            picture.failed = image.is_none();
            picture.image = image.clone().unwrap_or_default();
            pictures.set_row_data(at, picture);
        }
    }
}

/// The picture rows of the texts on screen. An earlier version somebody went
/// back to in the side panel hides the newest one, and that is one of them.
fn shown(window: &AppWindow) -> Vec<ModelRc<MessageImage>> {
    let mut texts = vec![window.global::<OrgBridge>().get_selected_artifact_blocks()];
    if artifacts::on_panel(window).is_some() {
        texts.push(window.global::<ArtifactPanelBridge>().get_blocks());
        texts.push(window.global::<ReportBridge>().get_blocks());
    }
    let blocks = texts.iter().flat_map(|text| text.iter());
    blocks.filter(|block| block.kind == "images").map(|block| block.images).collect()
}

/// Lets go of the pictures of texts that are not on screen any more.
fn keep_shown() {
    let Some(window) = crate::window() else { return };
    let rows = shown(&window);
    let shown: HashSet<_> = rows.iter().flat_map(|pictures| pictures.iter()).map(|picture| picture.url.to_string()).collect();
    KNOWN.with_borrow_mut(|known| known.retain(|id, image| image.is_none() || shown.contains(id)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_keeps_its_words_around_the_pictures_it_names() {
        let text = "# Plans\n\nBefore\n![Floor](/v1/media/a)\n\nAfter\n\n\
            ```clarp-gallery\n![One](/v1/media/b)\n![Two](/v1/media/a)\n```\n\n```\n![Code](/v1/media/c)\n```";
        let drawn = document_blocks(&clarp_engine::blocks::blocks(text));
        let words = |block: &MessageBlock| match block.images.row_data(0) {
            Some(picture) => format!("{} {}", picture.alt, picture.url),
            None => block.text.to_string(),
        };
        let drawn: Vec<_> = drawn.iter().map(|block| (block.kind.to_string(), words(block))).collect();
        let expected = [
            ("heading", "Plans"), ("prose", "Before"), ("images", "Floor a"), ("prose", "After"),
            ("images", "One b"), ("images", "Two a"), ("code", "![Code](/v1/media/c)"),
        ];
        assert_eq!(drawn, expected.map(|(kind, words)| (kind.to_owned(), words.to_owned())));
        assert!(KNOWN.with_borrow(|known| known.len() == 2 && known.values().all(Option::is_none)), "each is asked for once");
        forget();
        assert!(KNOWN.with_borrow(HashMap::is_empty));
    }
}
