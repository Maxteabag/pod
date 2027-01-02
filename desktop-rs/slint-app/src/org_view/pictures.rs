//! The pictures a shared document names in its text. They are read with the
//! member's access to the organization the document is from, and drawn where
//! the text is read: on the page and in the side panel.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};

use clarp_core::org_client::{OrgKey, OrgTextPart, split_pictures};
use clarp_engine::blocks::Block;
use slint::{ComponentHandle, Image, Model, ModelRc, VecModel};

use super::{STATE, account, client_of, media};
use crate::artifact_panel::document_org;
use crate::artifacts_view::INLINE_PICTURE_SIDE;
use crate::view::message_block;
use crate::view::pictures::Pixels;
use crate::{AppWindow, ArtifactPanelBridge, MessageBlock, MessageImage, OrgBridge, ReportBridge};

thread_local! {
    /// The pictures of the texts on screen.
    static KNOWN: RefCell<HashMap<Kept, Picture>> = RefCell::default();
    static READS: Cell<u64> = const { Cell::new(0) };
}

/// A picture, and where it is kept: IDs repeat between organizations.
type Kept = (OrgKey, String);

enum Picture {
    /// It is being read. Only the read with this number brings it: one from
    /// before the member's access ended brings nothing, also when the member
    /// has access again.
    Read(u64),
    Here(Image),
}

/// A shared document's blocks as they are drawn. Its pictures come later, or
/// at once when they are on screen already: a changed text keeps them.
pub(crate) fn document_blocks(org: &OrgKey, blocks: &[Block]) -> Vec<MessageBlock> {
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
                OrgTextPart::Picture { alt, media_id } => picture_block(&alt, (org.clone(), media_id)),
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

/// The member may not read all of what this organization keeps any more. What
/// is still missing in the texts that stay is asked for again.
pub(crate) fn forget_of(org: &OrgKey) {
    KNOWN.with_borrow_mut(|known| known.retain(|(of, _), _| of != org));
    let Some(window) = crate::window() else { return };
    for (_, pictures) in shown(&window).into_iter().filter(|(of, _)| of == org) {
        for picture in pictures.iter().filter(|picture| !picture.loaded && !picture.failed) {
            read_once((org.clone(), picture.url.to_string()));
        }
    }
}

/// Has a picture read that nobody knows or waits for.
fn read_once(kept: Kept) {
    if let Some(number) = wait_for(&kept) {
        read(kept, number);
    }
}

/// The number of the read that brings this picture from now on. None when it
/// is there, or on its way.
fn wait_for(kept: &Kept) -> Option<u64> {
    KNOWN.with_borrow_mut(|known| {
        (!known.contains_key(kept)).then(|| {
            let number = READS.get() + 1;
            READS.set(number);
            known.insert(kept.clone(), Picture::Read(number));
            number
        })
    })
}

/// Keeps what read `number` brought. False when nobody waits for it any more.
fn take(kept: &Kept, number: u64, image: Option<&Image>) -> bool {
    KNOWN.with_borrow_mut(|known| {
        if !matches!(known.get(kept), Some(Picture::Read(waits)) if *waits == number) {
            return false;
        }
        match image {
            Some(image) => known.insert(kept.clone(), Picture::Here(image.clone())),
            // It is asked for again when the text is drawn again.
            None => known.remove(kept),
        };
        true
    })
}

fn picture_block(alt: &str, kept: Kept) -> MessageBlock {
    let image = KNOWN.with_borrow(|known| match known.get(&kept) {
        Some(Picture::Here(image)) => Some(image.clone()),
        _ => None,
    });
    let url = kept.1.as_str().into();
    read_once(kept);
    let picture = MessageImage {
        url,
        alt: alt.into(),
        loaded: image.is_some(),
        image: image.unwrap_or_default(),
        ..Default::default()
    };
    MessageBlock { kind: "images".into(), images: ModelRc::new(VecModel::from(vec![picture])), ..Default::default() }
}

fn read(kept: Kept, number: u64) {
    let Some((runtime, client)) = client_of(&kept.0) else { return };
    let member = account::member_of(&kept.0);
    runtime.spawn(async move {
        let picture = match media::read(&client, &kept.1, INLINE_PICTURE_SIDE).await {
            Ok(picture) => picture,
            Err(error) => {
                eprintln!("Organization: a picture in a text was not read: {error}");
                None
            }
        };
        let _ = slint::invoke_from_event_loop(move || {
            // Somebody else may not read what this member can.
            if member == account::member_of(&kept.0) {
                landed(&kept, number, picture);
            }
        });
    });
}

fn landed(kept: &Kept, number: u64, picture: Option<Pixels>) {
    let Some(window) = crate::window() else { return };
    let image = picture.map(Image::from_rgba8);
    if !take(kept, number, image.as_ref()) {
        return;
    }
    for (_, pictures) in shown(&window).into_iter().filter(|(org, _)| *org == kept.0) {
        for (at, mut picture) in pictures.iter().enumerate().filter(|(_, picture)| picture.url == kept.1) {
            picture.loaded = image.is_some();
            picture.failed = image.is_none();
            picture.image = image.clone().unwrap_or_default();
            pictures.set_row_data(at, picture);
        }
    }
}

/// The picture rows of the texts on screen, and whose they are. An earlier
/// version somebody went back to in the side panel hides the newest one, and
/// that is one of them.
fn shown(window: &AppWindow) -> Vec<(OrgKey, ModelRc<MessageImage>)> {
    let page = STATE.with_borrow(|st| st.orgs.active.key());
    let mut texts = vec![(page, window.global::<OrgBridge>().get_selected_artifact_blocks())];
    if let Some(org) = document_org(window) {
        texts.push((org.clone(), window.global::<ArtifactPanelBridge>().get_blocks()));
        texts.push((org, window.global::<ReportBridge>().get_blocks()));
    }
    let blocks = texts.iter().flat_map(|(org, text)| text.iter().map(move |block| (org, block)));
    blocks.filter(|(_, block)| block.kind == "images").map(|(org, block)| (org.clone(), block.images)).collect()
}

/// Lets go of the pictures of texts that are not on screen any more.
fn keep_shown() {
    let Some(window) = crate::window() else { return };
    let rows = shown(&window);
    let shown: HashSet<Kept> =
        rows.iter().flat_map(|(org, pictures)| pictures.iter().map(move |picture| (org.clone(), picture.url.to_string()))).collect();
    KNOWN.with_borrow_mut(|known| known.retain(|kept, picture| matches!(picture, Picture::Read(_)) || shown.contains(kept)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_keeps_its_words_around_the_pictures_it_names() {
        let text = "# Plans\n\nBefore\n![Floor](/v1/media/a)\n\nAfter\n\n\
            ```clarp-gallery\n![One](/v1/media/b)\n![Two](/v1/media/a)\n```\n\n```\n![Code](/v1/media/c)\n```";
        let org = OrgKey::new("org-alpha", "https://alpha.example.test");
        let drawn = document_blocks(&org, &clarp_engine::blocks::blocks(text));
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
        let waits = |known: &HashMap<Kept, Picture>| known.values().all(|picture| matches!(picture, Picture::Read(_)));
        assert!(KNOWN.with_borrow(|known| known.len() == 2 && waits(known)), "each is asked for once");
        forget();
        assert!(KNOWN.with_borrow(HashMap::is_empty));
    }

    #[test]
    fn a_picture_read_before_access_ended_stays_away() {
        let org = OrgKey::new("org-alpha", "https://alpha.example.test");
        let other = OrgKey::new("org-beta", "https://beta.example.test");
        let (floor, garden) = ((org.clone(), "floor".to_owned()), (other, "garden".to_owned()));
        let (before, beside) = (wait_for(&floor).unwrap(), wait_for(&garden).unwrap());
        assert_eq!(wait_for(&floor), None, "it is on its way");

        forget_of(&org);
        assert!(!take(&floor, before, Some(&Image::default())), "nobody waits for it");
        assert!(KNOWN.with_borrow(|known| !known.contains_key(&floor)));
        assert!(take(&garden, beside, Some(&Image::default())), "another organization's comes as before");

        let after = wait_for(&floor).expect("the member has access again, and it is read anew");
        assert!(!take(&floor, before, Some(&Image::default())), "the old one is still not taken");
        assert!(take(&floor, after, Some(&Image::default())));
        assert!(!take(&floor, after, None), "an answer is taken once");
        assert!(KNOWN.with_borrow(|known| matches!(known.get(&floor), Some(Picture::Here(_)))));
        forget();
    }
}
