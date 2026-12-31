//! The picture that the others in an organization see of the owner.
//!
//! A photo holds more than it shows: where and when it was taken, and with what. What leaves this
//! computer is made anew of its pixels alone, as the apps do it: the upright square in its middle.
//!
//! Where an agent asks for one, that square is kept as a file of the agent's. The owner sees it
//! before they say yes, and what they said yes to is what the organization is brought.

use std::io::Cursor;
use std::sync::{Mutex, PoisonError};

use clarp_kernel::media::Asset;
use clarp_kernel::python::b64decode;
use clarp_org::sha256_hex;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageError, ImageFormat, ImageReader, Limits};
use serde_json::{Map, Value};

use crate::bound_privacy::Avatar;
use crate::edge::App;
use crate::fleet::Member;
use crate::gallery::Failure;
use crate::org::server::{OrgRefusal, Server};
use crate::thumbnails::on_white;

/// Where an organization's server has the picture of whoever signed in.
const AT: &str = "/v1/me/avatar";
const JPEG: &str = "image/jpeg";

/// What a request says of it: a photo, or that there is to be none.
const PHOTO: &str = "avatar_base64";
const NONE: &str = "remove_avatar";
pub(super) const FIELDS: [&str; 2] = [PHOTO, NONE];

/// The largest file that is read. A photo of [`MOST_PIXELS`] is smaller.
pub(crate) const MOST_BYTES: u64 = 48 * 1024 * 1024;
/// A small file can hold a picture that fills the memory. How large it is is looked at first.
const MOST_PIXELS: u64 = 40_000_000;
const MOST_MEMORY: u64 = 256 * 1024 * 1024;
/// No app shows it larger. A smaller one is not made larger.
const SIDE: u32 = 1024;
const QUALITY: u8 = 90;

/// Photos are taken apart one after the other. Each may need hundreds of megabytes for the moment
/// that it takes.
static AT_WORK: Mutex<()> = Mutex::new(());

pub(crate) fn too_large() -> OrgRefusal {
    let why = "A picture has at most 48 MiB and 40 megapixels. 1024 by 1024 pixels are enough.";
    OrgRefusal::new(413, "image_too_large", why)
}

fn unsupported() -> OrgRefusal {
    let why = "A picture is a JPEG, PNG or WebP file.";
    OrgRefusal::new(415, "unsupported_image", why)
}

fn unread(why: ImageError) -> OrgRefusal {
    match why {
        ImageError::Limits(_) => too_large(),
        _ => unsupported(),
    }
}

/// What is made of a photo: the upright square in its middle, on white where one can see through
/// it, as a JPEG. The same photo makes the same picture. Blocks.
pub(crate) fn made(photo: &[u8]) -> Result<Vec<u8>, OrgRefusal> {
    let _one = AT_WORK.lock().unwrap_or_else(PoisonError::into_inner);
    // By what it is, and not by what it is said to be.
    let reader = ImageReader::new(Cursor::new(photo)).with_guessed_format();
    let mut reader = reader.map_err(|_| unsupported())?;
    let Some(ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP) = reader.format() else {
        return Err(unsupported());
    };
    let mut limits = Limits::no_limits();
    limits.max_alloc = Some(MOST_MEMORY);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(unread)?;
    let (width, height) = decoder.dimensions();
    let pixels = u64::from(width) * u64::from(height);
    if pixels > MOST_PIXELS || decoder.total_bytes() > MOST_MEMORY {
        return Err(too_large());
    }
    let side = width.min(height);
    if side == 0 {
        return Err(unsupported());
    }
    let held = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut picture = DynamicImage::from_decoder(decoder).map_err(unread)?;
    // The middle stays the middle however it is turned, so what is not needed goes first.
    picture = picture.crop_imm((width - side) / 2, (height - side) / 2, side, side);
    picture = DynamicImage::ImageRgb8(on_white(&picture));
    if side > SIDE {
        picture = picture.resize_exact(SIDE, SIDE, FilterType::Lanczos3);
    }
    picture.apply_orientation(held);
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, QUALITY)
        .encode_image(&picture)
        .map_err(|_| unsupported())?;
    Ok(jpeg)
}

/// What the others are to see of the owner from now on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::org) enum Picture {
    /// This one, which was [`made`] here.
    New(Vec<u8>),
    /// None.
    Gone,
}

impl Picture {
    /// Whether the others see one of this person now, by what they are told of them.
    pub(super) fn is_there(person: &Value) -> bool {
        person["avatar_url"].is_string()
    }

    /// Reads what somebody asks for. Blocks.
    pub(super) fn read(asked: &Map<String, Value>) -> Result<Option<Self>, OrgRefusal> {
        let wrong = |why: &str| OrgRefusal::new(400, "invalid_request", why);
        let given = |key: &str| asked.get(key).filter(|given| !given.is_null());
        let none = given(NONE).map(|none| none.as_bool().ok_or("remove_avatar is true or false."));
        let none = none.transpose().map_err(wrong)?.unwrap_or_default();
        match (given(PHOTO), none) {
            (None, false) => Ok(None),
            (None, true) => Ok(Some(Self::Gone)),
            (Some(_), true) => Err(wrong("Say avatar_base64 or remove_avatar, and not both.")),
            (Some(photo), false) => {
                let photo = photo.as_str().and_then(b64decode);
                let photo = photo.ok_or_else(|| wrong("avatar_base64 is a file in base64."))?;
                Ok(Some(Self::New(made(&photo)?)))
            }
        }
    }

    /// The one that the owner said yes to, as they were shown it.
    pub(in crate::org) async fn shown(
        app: &App,
        avatar: Option<&Avatar>,
    ) -> Result<Option<Self>, OrgRefusal> {
        let (id, sha256) = match avatar {
            None => return Ok(None),
            Some(Avatar::Removed) => return Ok(Some(Self::Gone)),
            Some(Avatar::File { asset_id, sha256 }) => (asset_id.clone(), sha256),
        };
        let read = app.gallery.ask(move |store| {
            let (_, size) = store.content(&id)?;
            store.read(&id, 0, usize::try_from(size).unwrap_or(usize::MAX))
        });
        match read.await {
            Ok(jpeg) if sha256_hex(&jpeg) == *sha256 => Ok(Some(Self::New(jpeg))),
            Err(Failure::Busy | Failure::Stopped | Failure::TimedOut) => Err(not_now()),
            _ => {
                let why = "The picture is no longer on this computer.";
                Err(OrgRefusal::new(409, "file_gone", why))
            }
        }
    }

    /// Has the organization show it from now on. Answers the owner's profile there. Blocks.
    pub(super) fn brought(&self, server: &Server) -> Result<Value, OrgRefusal> {
        match self {
            Self::New(jpeg) => server.put_picture(AT, JPEG, jpeg),
            Self::Gone => server.delete(AT),
        }
    }
}

fn not_now() -> OrgRefusal {
    let why = "This computer cannot read or keep a picture just now. Try again.";
    OrgRefusal::new(503, "not_kept", why)
}

/// Keeps a picture as a file of the agent's that asks for it, for the owner to look at. The same one
/// is kept once, for as long as it is not deleted.
pub(super) async fn kept(app: &App, agent: &Member, jpeg: Vec<u8>) -> Result<Asset, OrgRefusal> {
    let sha256 = sha256_hex(&jpeg);
    let view = agent.agent.view();
    let same = view.books.media.assets();
    let same = same.filter(|asset| asset.sha256 == sha256 && !asset.named_only);
    let same: Vec<Asset> = same.cloned().collect();
    let there = app.gallery.ask(move |store| {
        let mut same = same.into_iter();
        Ok(same.find(|asset| store.content(&asset.asset_id).is_ok()))
    });
    if let Some(there) = there.await.map_err(|_| not_now())? {
        return Ok(there);
    }
    let (name, caption) = ("profile-picture.jpg", "A picture for your profile");
    let kept = crate::media::store_bytes(app, agent, jpeg.into(), name, JPEG, caption, "agent");
    kept.await.map(|kept| kept.asset).map_err(|_| not_now())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
