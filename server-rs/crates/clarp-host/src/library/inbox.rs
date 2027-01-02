//! One page of the attention inbox: what is shown, in which order, under which revision, and
//! the cursor that continues it.

use std::borrow::Cow;

use super::*;

struct Sha256Writer(Sha256);

impl std::io::Write for Sha256Writer {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct InboxRevisionRow<'a> {
    artifact: &'a Artifact,
    persona: &'a str,
    bucket: &'static str,
}

impl Serialize for InboxRevisionRow<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq as _;
        let mut seq = serializer.serialize_seq(Some(15))?;
        seq.serialize_element(&self.artifact.artifact_id)?;
        seq.serialize_element(&self.artifact.agent_id)?;
        seq.serialize_element(&self.artifact.session)?;
        seq.serialize_element(&self.artifact.kind)?;
        seq.serialize_element(&self.artifact.title)?;
        seq.serialize_element(&self.artifact.summary)?;
        seq.serialize_element(&self.artifact.status)?;
        seq.serialize_element(&self.artifact.reference_id)?;
        seq.serialize_element(&self.artifact.created_at)?;
        seq.serialize_element(&self.artifact.updated_at)?;
        seq.serialize_element(&self.artifact.completed_at)?;
        seq.serialize_element(&self.artifact.archived_at)?;
        seq.serialize_element(&self.artifact.pinned_at)?;
        seq.serialize_element(self.persona)?;
        seq.serialize_element(self.bucket)?;
        seq.end()
    }
}

/// Computes the `/attention/inbox` `snapshot_revision` by streaming canonical JSON directly into
/// SHA-256 without allocating a `Vec<Value>` or intermediate JSON `String`.
pub(super) fn inbox_snapshot_revision(shown: &[(&str, &Artifact, &'static str)]) -> String {
    use std::fmt::Write as _;
    use std::io::Write as _;
    let mut writer = Sha256Writer(Sha256::new());
    let _ = writer.write_all(b"[");
    for (idx, &(persona, artifact, bucket)) in shown.iter().enumerate() {
        if idx > 0 {
            let _ = writer.write_all(b",");
        }
        let _ = serde_json::to_writer(
            &mut writer,
            &InboxRevisionRow {
                artifact,
                persona,
                bucket,
            },
        );
    }
    let _ = writer.write_all(b"]");
    let finalized = writer.0.finalize();
    let mut out = String::with_capacity(finalized.len() * 2);
    for byte in finalized {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

const CURSOR_SIGNS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn encode_inbox_cursor(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let at = |place: usize| u32::from(chunk.get(place).copied().unwrap_or(0));
        let held = (at(0) << 16) | (at(1) << 8) | at(2);
        for (place, shift) in [18u32, 12, 6, 0].into_iter().enumerate() {
            if place <= chunk.len() {
                out.push(char::from(CURSOR_SIGNS[((held >> shift) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn decode_inbox_cursor(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut held, mut bits) = (0u32, 0u32);
    for byte in text.trim_end_matches('=').bytes() {
        let six = CURSOR_SIGNS.iter().position(|sign| *sign == byte)?;
        held = (held << 6) | u32::try_from(six).ok()?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(u8::try_from((held >> bits) & 0xff).ok()?);
            held &= (1 << bits) - 1;
        }
    }
    Some(out)
}

pub(super) enum InboxCursorError {
    Invalid,
    Stale,
}

fn parse_inbox_cursor(cursor: &str, name: &str) -> Result<usize, InboxCursorError> {
    let said =
        decode_inbox_cursor(cursor).and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    let Some(Value::Object(said)) = said else {
        return Err(InboxCursorError::Invalid);
    };
    let offset = said
        .get("offset")
        .filter(|_| said.len() == 2 && said.contains_key("revision"))
        .and_then(Value::as_u64);
    let Some(offset) = offset else {
        return Err(InboxCursorError::Invalid);
    };
    if said.get("revision").and_then(Value::as_str) != Some(name) {
        return Err(InboxCursorError::Stale);
    }
    Ok(usize::try_from(offset).unwrap_or(usize::MAX))
}

pub(super) struct SelectedInboxPage {
    pub(super) items: Vec<PreparedArtifact>,
    pub(super) next_cursor: Option<String>,
    pub(super) snapshot_revision: String,
    pub(super) total: usize,
    pub(super) next_change: Option<i64>,
}

/// An artifact that asks for something, as whoever looks is shown it: whose it is, and how much
/// that presses.
pub(super) type Asking<'a> = (
    &'a Arc<Member>,
    &'a Arc<View>,
    Cow<'a, Artifact>,
    &'static str,
);

/// One ordering for both the GET cursor and whole-inbox validation.
pub(super) fn ordered(
    fleet: &Fleet,
    side: Side,
    plugin_notices: bool,
    now_ms: i64,
) -> (Vec<Asking<'_>>, Option<i64>) {
    let mut next_change = None;
    let mut shown: Vec<Asking<'_>> = fleet
        .0
        .iter()
        .flat_map(|(member, view)| {
            let book = &view.books.artifacts;
            let asked = book.forms_asked(now_ms);
            book.artifacts().filter_map(move |artifact| {
                if member.record.is_janitor
                    && !(plugin_notices && super::is_plugin_notice(member, artifact))
                {
                    return None;
                }
                let asked = asked.contains(artifact.artifact_id.as_str());
                let bucket = updates::bucket(artifact, asked, now_ms)?;
                Some((member, view, artifact.for_side(side), bucket))
            })
        })
        .collect();
    // The ordinary artifact feed deliberately excludes decisions. A janitor
    // also contributes its open cards independently of the owner's release notices.
    for (member, view) in &fleet.0 {
        if !member.record.is_janitor {
            continue;
        }
        for artifact in view.books.artifacts.artifacts() {
            let Some(decision) = &artifact.decision else {
                continue;
            };
            if artifact.deleted_at.is_some()
                || artifact.archived_at.is_some()
                || !decision.open(now_ms)
            {
                continue;
            }
            let snooze = decision.active_snooze(now_ms);
            for at in decision.expires_at.into_iter().chain(snooze) {
                next_change = Some(next_change.map_or(at, |old: i64| old.min(at)));
            }
            if snooze.is_none() {
                // A dedicated bucket lets older clients that already render /attention
                // skip this copy instead of showing a second blocking document.
                shown.push((member, view, artifact.for_side(side), "decision"));
            }
        }
    }
    let rank = |bucket: &str| match bucket {
        "blocking" | "decision" => 0_u8,
        "review" => 1_u8,
        _ => 2_u8,
    };
    shown.sort_by(|(_, _, left, left_b), (_, _, right, right_b)| {
        (rank(left_b), left.created_at)
            .cmp(&(rank(right_b), right.created_at))
            .then_with(|| left.artifact_id.cmp(&right.artifact_id))
    });
    (shown, next_change)
}

pub(super) fn select_inbox_page(
    fleet: &Fleet,
    side: Side,
    plugin_notices: bool,
    limit: i64,
    cursor: &str,
    now_ms: i64,
) -> Result<SelectedInboxPage, InboxCursorError> {
    let limit = usize::try_from(limit.clamp(1, 200)).unwrap_or(1);
    if cursor.chars().count() > 2048 {
        return Err(InboxCursorError::Invalid);
    }
    let (shown, next_change) = ordered(fleet, side, plugin_notices, now_ms);
    let snapshot_revision = {
        let rev_rows: Vec<(&str, &Artifact, &'static str)> = shown
            .iter()
            .map(|(member, _, artifact, bucket)| {
                (member.record.persona.as_str(), artifact.as_ref(), *bucket)
            })
            .collect();
        inbox_snapshot_revision(&rev_rows)
    };
    let offset = match cursor {
        "" => 0,
        cursor => parse_inbox_cursor(cursor, &snapshot_revision)?,
    };
    let total = shown.len();
    let items: Vec<PreparedArtifact> = shown
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|(member, view, artifact, bucket)| PreparedArtifact {
            attention_bucket: Some(bucket),
            ..PreparedArtifact::of(member, view, artifact)
        })
        .collect();
    let end = offset.saturating_add(items.len());
    let next_cursor = (end < total).then(|| {
        encode_inbox_cursor(
            format!("{{\"revision\": \"{snapshot_revision}\", \"offset\": {end}}}").as_bytes(),
        )
    });
    Ok(SelectedInboxPage {
        items,
        next_cursor,
        snapshot_revision,
        total,
        next_change,
    })
}
