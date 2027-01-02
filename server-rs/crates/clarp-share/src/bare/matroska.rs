//! Films as Matroska and WebM: elements in elements, each with its name and its length.

use super::{Bytes, Found, InPlace, Unread, has, number};

pub(super) const BEGINS: &[u8] = &[0x1a, 0x45, 0xdf, 0xa3];
const SEGMENT: u64 = 0x1853_8067;
const CLUSTER: u64 = 0x1f43_b675;
const TRACKS: u64 = 0x1654_ae6b;
const TRACK: u64 = 0xae;
const TRACK_KIND: u64 = 0x83;
const TAGS: u64 = 0x1254_c367;
const ATTACHED: u64 = 0x1941_a469;
/// What stands directly in the segment: an element without a length goes up to the next of these.
const IN_SEGMENT: [u64; 8] = [
    0x114d_9b74,
    0x1549_a966,
    TRACKS,
    0x1c53_bb6b,
    0x1043_a770,
    TAGS,
    ATTACHED,
    CLUSTER,
];
/// A track that carries notes along with the film.
const NOTES: u64 = 0x21;
/// What nobody reads.
const VOID: u8 = 0xec;

struct Element {
    name: u64,
    at: u64,
    inside: u64,
    /// `None`: nobody knew when it was written.
    end: Option<u64>,
}

fn element(of: &(impl Bytes + ?Sized), at: u64, within: u64) -> Result<Option<Element>, Unread> {
    if at >= within {
        return Ok(None);
    }
    let head = of.read_at(at, 12)?;
    let width = |byte: Option<&u8>| byte.map_or(9, |byte| byte.leading_zeros() as usize + 1);
    let named = width(head.first());
    let long = width(head.get(named));
    let (Some(name), Some(len)) = (head.get(..named), head.get(named..named + long)) else {
        return Err(Unread::Unknown);
    };
    if named > 4 || long > 8 {
        return Err(Unread::Unknown);
    }
    let all = (1u64 << (7 * long)) - 1;
    let len = number(len) & all;
    let inside = at + (named + long) as u64;
    let end = match len == all {
        true => None,
        false => Some(inside.checked_add(len).ok_or(Unread::Unknown)?),
    };
    Ok(Some(Element {
        name: number(name),
        at,
        inside,
        end,
    }))
}

/// Nobody reads these bytes any more, and none of them moves.
fn void(len: u64) -> Option<Vec<u8>> {
    match len {
        0 | 1 => None,
        2..=8 => Some(vec![VOID, 0x80 | (len as u8 - 2)]),
        _ => {
            let mut begins = vec![VOID];
            begins.extend(((len - 9) | (1 << 56)).to_be_bytes());
            Some(begins)
        }
    }
}

pub(super) fn look(of: &(impl Bytes + ?Sized), len: u64) -> Result<Found, Unread> {
    let (mut blanks, mut place) = (InPlace::default(), false);
    let begins = element(of, 0, len)?.and_then(|head| head.end);
    let segment = element(of, begins.ok_or(Unread::Unknown)?, len)?;
    let segment = segment.filter(|it| it.name == SEGMENT);
    let segment = segment.ok_or(Unread::Unknown)?;
    let within = segment.end.unwrap_or(len).min(len);
    let mut at = segment.inside;
    while let Some(one) = element(of, at, within)? {
        let Some(end) = one.end else {
            if one.name != CLUSTER {
                return Err(Unread::Unknown);
            }
            at = after_cluster(of, one.inside, within)?;
            continue;
        };
        match one.name {
            TAGS | ATTACHED => {
                let size = end.min(within) - one.at;
                let said = of.read_at(one.inside, usize::try_from(size).unwrap_or(usize::MAX))?;
                place |= one.name == TAGS && has(&said.to_ascii_uppercase(), b"LOCATION");
                let begins = void(size).ok_or(Unread::Unknown)?;
                blanks.blank(one.at, begins, size);
            }
            TRACKS if has_notes(of, one.inside, end.min(within))? => return Err(Unread::Unknown),
            _ => {}
        }
        at = end;
    }
    // What hangs behind the film is no part of it.
    blanks.blank(within, Vec::new(), len - within);
    Ok(Found {
        parts: blanks.of(len)?,
        place,
    })
}

fn after_cluster(of: &(impl Bytes + ?Sized), mut at: u64, within: u64) -> Result<u64, Unread> {
    while let Some(one) = element(of, at, within)? {
        if IN_SEGMENT.contains(&one.name) {
            return Ok(at);
        }
        at = one.end.ok_or(Unread::Unknown)?;
    }
    Ok(within)
}

fn has_notes(of: &(impl Bytes + ?Sized), mut at: u64, within: u64) -> Result<bool, Unread> {
    while let Some(one) = element(of, at, within)? {
        let end = one.end.ok_or(Unread::Unknown)?;
        if one.name == TRACK && has_notes(of, one.inside, end.min(within))? {
            return Ok(true);
        }
        if one.name == TRACK_KIND && number(&of.read_at(one.inside, 1)?) == NOTES {
            return Ok(true);
        }
        at = end;
    }
    Ok(false)
}
