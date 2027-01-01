//! How the app and the process that has the library talk. What the app asks is
//! one line each. What comes back are frames: a byte that says what it is,
//! four that say how long it is, and that.

use std::io::{self, Read, Write};

use clarp_core::json::{Object, boolean, string};
use clarp_core::org_client::parse_way_in;
use serde_json::{Value, json};

use super::{Ask, Heard, Out, Picture, Them, Trouble, Whose};

/// No picture that is shown is larger, and nothing else comes close to it.
const LONGEST: usize = 64 << 20;

const HEARD: u8 = b'h';
const MINE: u8 = b'm';
const THEIRS: u8 = b't';

/// What a frame was.
#[derive(Debug)]
pub enum Frame {
    Heard(Heard),
    Picture(Whose, Picture),
    /// Something that this version has no word for.
    Other,
}

impl Ask {
    pub(crate) fn line(&self) -> String {
        let asked = match self {
            Self::Join { way_in, muted, camera } => json!({"do": "join", "join": way_in.to_json(), "muted": muted, "camera": camera}),
            Self::Mute(on) => json!({"do": "mute", "on": on}),
            Self::Speaker(on) => json!({"do": "speaker", "on": on}),
            Self::Camera(on) => json!({"do": "camera", "on": on}),
            Self::Leave => json!({"do": "leave"}),
        };
        format!("{asked}\n")
    }

    pub fn read(line: &str) -> Option<Self> {
        let Ok(Value::Object(asked)) = serde_json::from_str(line) else { return None };
        let on = boolean(&asked, "on");
        Some(match string(&asked, "do").as_str() {
            "join" => Self::Join {
                way_in: parse_way_in(asked.get("join")?.as_object()?)?,
                muted: boolean(&asked, "muted"),
                camera: boolean(&asked, "camera"),
            },
            "mute" => Self::Mute(on),
            "speaker" => Self::Speaker(on),
            "camera" => Self::Camera(on),
            "leave" => Self::Leave,
            _ => return None,
        })
    }
}

fn told(heard: Heard) -> Value {
    match heard {
        Heard::In => json!({"is": "in"}),
        Heard::Reconnecting => json!({"is": "reconnecting"}),
        Heard::Them(None) => json!({"is": "alone"}),
        Heard::Them(Some(them)) => json!({"is": "them", "muted": them.muted, "camera": them.camera, "lost": them.lost}),
        Heard::Levels { mine, theirs } => json!({"is": "levels", "mine": mine, "theirs": theirs}),
        Heard::Camera(on) => json!({"is": "camera", "on": on}),
        Heard::Trouble(what) => json!({"is": "trouble", "what": match what {
            Trouble::NoMicrophone => "microphone",
            Trouble::NoSpeaker => "speaker",
            Trouble::NoCamera => "camera",
        }}),
        Heard::Microphone => json!({"is": "microphone"}),
        Heard::Out(why) => json!({"is": "out", "why": match why {
            Out::Left => "left",
            Out::Closed => "closed",
            Out::Replaced => "replaced",
            Out::Lost => "lost",
            Out::Failed => "failed",
        }}),
    }
}

fn heard(told: &Object) -> Option<Heard> {
    let level = |key: &str| told.get(key).and_then(Value::as_f64).unwrap_or_default().clamp(0., 1.) as f32;
    Some(match string(told, "is").as_str() {
        "in" => Heard::In,
        "reconnecting" => Heard::Reconnecting,
        "alone" => Heard::Them(None),
        "them" => Heard::Them(Some(Them { muted: boolean(told, "muted"), camera: boolean(told, "camera"), lost: boolean(told, "lost") })),
        "levels" => Heard::Levels { mine: level("mine"), theirs: level("theirs") },
        "camera" => Heard::Camera(boolean(told, "on")),
        "trouble" => Heard::Trouble(match string(told, "what").as_str() {
            "microphone" => Trouble::NoMicrophone,
            "speaker" => Trouble::NoSpeaker,
            "camera" => Trouble::NoCamera,
            _ => return None,
        }),
        "microphone" => Heard::Microphone,
        "out" => Heard::Out(match string(told, "why").as_str() {
            "left" => Out::Left,
            "closed" => Out::Closed,
            "replaced" => Out::Replaced,
            "failed" => Out::Failed,
            _ => Out::Lost,
        }),
        _ => return None,
    })
}

fn write_frame(to: &mut impl Write, kind: u8, parts: &[&[u8]]) -> io::Result<()> {
    let long = parts.iter().map(|part| part.len()).sum::<usize>();
    to.write_all(&[kind])?;
    to.write_all(&u32::try_from(long).map_err(io::Error::other)?.to_be_bytes())?;
    for part in parts {
        to.write_all(part)?;
    }
    to.flush()
}

pub fn write_heard(to: &mut impl Write, what: Heard) -> io::Result<()> {
    write_frame(to, HEARD, &[told(what).to_string().as_bytes()])
}

pub fn write_picture(to: &mut impl Write, whose: Whose, picture: &Picture) -> io::Result<()> {
    let kind = if whose == Whose::Mine { MINE } else { THEIRS };
    write_frame(to, kind, &[&picture.width.to_be_bytes(), &picture.height.to_be_bytes(), &picture.points])
}

/// Waits for the next one. An error when there is no more, or when what comes
/// is no frame.
pub fn read_frame(from: &mut impl Read) -> io::Result<Frame> {
    let mut head = [0; 5];
    from.read_exact(&mut head)?;
    let [kind, long @ ..] = head;
    let long = u32::from_be_bytes(long) as usize;
    if long > LONGEST {
        return Err(io::Error::other("too long"));
    }
    let mut body = vec![0; long];
    from.read_exact(&mut body)?;
    Ok(match kind {
        HEARD => match serde_json::from_slice::<Value>(&body) {
            Ok(Value::Object(told)) => heard(&told).map_or(Frame::Other, Frame::Heard),
            _ => Frame::Other,
        },
        MINE | THEIRS => match picture(body) {
            Some(picture) => Frame::Picture(if kind == MINE { Whose::Mine } else { Whose::Theirs }, picture),
            None => Frame::Other,
        },
        _ => Frame::Other,
    })
}

fn picture(mut body: Vec<u8>) -> Option<Picture> {
    let size = |at: usize, body: &[u8]| Some(u32::from_be_bytes(body.get(at..at + 4)?.try_into().ok()?));
    let (width, height) = (size(0, &body)?, size(4, &body)?);
    body.drain(..8);
    let wanted = (width as usize).checked_mul(height as usize)?.checked_mul(3)?;
    (wanted > 0 && body.len() == wanted).then_some(Picture { width, height, points: body })
}

#[cfg(test)]
mod tests;
