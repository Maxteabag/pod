//! The files a text names, on the computer it was written on and at an organization.

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

/// What a file at an organization is named with.
pub(super) const THERE: &str = "/v1/media/";
/// How the name of every file of a Host begins.
const HERE: &str = "asset_";

/// A file as a text names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Named<'a> {
    /// A file of the Host the text was written on.
    Here(&'a str),
    /// A file of the organization.
    There(&'a str),
    /// A file of an organization's artifact, by the address a Host fetches it at.
    Through {
        org_id: &'a str,
        artifact_id: &'a str,
        media_id: &'a str,
    },
}

/// A file by its name, wherever that was read.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum File {
    Here(String),
    There(String),
    Through {
        org_id: String,
        artifact_id: String,
        media_id: String,
    },
}

impl Named<'_> {
    pub fn to_owned(self) -> File {
        match self {
            Self::Here(id) => File::Here(id.to_owned()),
            Self::There(id) => File::There(id.to_owned()),
            Self::Through {
                org_id,
                artifact_id,
                media_id,
            } => File::Through {
                org_id: org_id.to_owned(),
                artifact_id: artifact_id.to_owned(),
                media_id: media_id.to_owned(),
            },
        }
    }
}

/// An address by itself, as `/media/…`, and the same with a server before it. A server's own
/// files have a name of a form nobody else uses, so whichever server is named, the file is meant.
/// A file of an organization is named without its server: with another one before it, it is that
/// one's.
const ADDRESS: &str = r"clarp-media://asset/(?P<own>asset_[A-Za-z0-9_-]+)|(?P<elsewhere>https?://[^\s\x22'`<>()\[\]{}|\\,;]*?)?(?:/v1/media/(?P<there>[A-Za-z0-9_-]+)|/orgs/(?P<org>[A-Za-z0-9_.:-]+)/artifacts/(?P<artifact>[A-Za-z0-9_-]+)/media/(?P<through>[A-Za-z0-9_-]+)|/media/(?P<here>asset_[A-Za-z0-9_-]+))";

static ADDRESSES: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(ADDRESS).ok());

/// The files a text names, in the order they stand in it, each with where it stands. A path that
/// merely has `media` in it names none.
pub fn files_in(text: &str) -> Vec<(Range<usize>, Named<'_>)> {
    let Some(addresses) = ADDRESSES.as_ref() else {
        return Vec::new();
    };
    let found = addresses.captures_iter(text).filter_map(|found| {
        let whole = found.get(0)?.range();
        if let Some(id) = found.name("own").or_else(|| found.name("here")) {
            return Some((whole, Named::Here(id.as_str())));
        }
        if let Some(media) = found.name("through") {
            let through = Named::Through {
                org_id: found.name("org")?.as_str(),
                artifact_id: found.name("artifact")?.as_str(),
                media_id: media.as_str(),
            };
            return Some((whole, through));
        }
        let id = found.name("there")?;
        // The end of a longer path is an address of its own.
        let before = text[..whole.start].chars().next_back();
        let goes_on = |ch: char| ch.is_alphanumeric() || matches!(ch, '_' | '.' | ':' | '-' | '/');
        let elsewhere = found.name("elsewhere").is_some() || before.is_some_and(goes_on);
        (!elsewhere).then_some((whole, Named::There(id.as_str())))
    });
    found.collect()
}

/// The text with its files by the names `name` gives them. `None`: that one keeps its own.
pub fn renamed(text: &str, name: &mut dyn FnMut(Named<'_>) -> Option<String>) -> String {
    let mut there = String::with_capacity(text.len());
    let mut done = 0;
    for (at, named) in files_in(text) {
        if let Some(name) = name(named) {
            there.push_str(&text[done..at.start]);
            there.push_str(&name);
            done = at.end;
        }
    }
    there.push_str(&text[done..]);
    there
}

/// Whether this is the name of a file of a Host and nothing else.
pub(super) fn is_bare(text: &str) -> bool {
    let plain = |ch: char| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-');
    text.len() > HERE.len() && text.starts_with(HERE) && text.chars().all(plain)
}
