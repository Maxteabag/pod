//! Whom in a room a message is meant for. That is looked up once, when it is sent: by the names
//! that hold then, and by whose message it answers.
use crate::messages::RoomMessage;
use org_core::ApiError;
use rusqlite::{params, Connection, OptionalExtension};

/// Somebody in the room, and their name in small letters.
struct Person {
    user_id: String,
    name: String,
}

impl Person {
    fn first(&self) -> &str {
        self.name.split_whitespace().next().unwrap_or_default()
    }

    /// Whether an app names them by this: by their ID, or by their name with `@` or without it.
    fn is(&self, named: &str) -> bool {
        let named = named.trim().trim_start_matches('@').trim();
        self.user_id == named || self.name == named.to_lowercase()
    }
}

/// Writes down whom it is meant for. Nobody is by what they wrote themselves, and somebody may be by
/// what their own agent wrote.
pub(crate) fn note(
    conn: &Connection,
    message: &RoomMessage,
    by_agent: bool,
) -> Result<(), ApiError> {
    let answered = answered(conn, message)?;
    if answered.is_none() && message.mentions.is_empty() && !message.body.contains('@') {
        return Ok(());
    }
    let people = people(conn, &message.room_id)?;
    let in_text = in_text(&message.body.to_lowercase(), &people);
    let mut note = conn.prepare_cached(
        "INSERT INTO room_mentions (room_id, user_id, seq, is_answer) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for person in &people {
        let id = &person.user_id;
        let is_named =
            in_text.contains(&id.as_str()) || message.mentions.iter().any(|named| person.is(named));
        let is_writer = *id == message.from_user_id && !by_agent;
        if (is_named || answered.as_ref() == Some(id)) && !is_writer {
            note.execute(params![message.room_id, id, message.seq, !is_named])?;
        }
    }
    Ok(())
}

/// Whose message it answers. What an agent said is answered to the agent, and not to its owner.
fn answered(conn: &Connection, message: &RoomMessage) -> Result<Option<String>, ApiError> {
    let Some(id) = &message.reply_to else {
        return Ok(None);
    };
    let mut stmt = conn.prepare_cached(
        "SELECT from_user_id FROM room_messages
         WHERE id = ?1 AND room_id = ?2 AND from_agent IS NULL",
    )?;
    let answered = stmt.query_row([id, &message.room_id], |row| row.get(0));
    Ok(answered.optional()?)
}

fn people(conn: &Connection, room_id: &str) -> Result<Vec<Person>, ApiError> {
    let mut stmt = conn.prepare_cached(
        "SELECT u.id, u.display_name FROM room_people p JOIN users u ON u.id = p.user_id
         WHERE p.room_id = ?1 AND u.active != 0",
    )?;
    let people = stmt.query_map([room_id], |row| {
        Ok(Person {
            user_id: row.get(0)?,
            name: row.get::<_, String>(1)?.to_lowercase(),
        })
    })?;
    Ok(people.collect::<Result<_, _>>()?)
}

/// Whom a text in small letters names with an `@`. The first word of a name is enough where nobody
/// else in the room has the same. Of several names that fit at one place the longest counts.
fn in_text<'a>(text: &str, people: &'a [Person]) -> Vec<&'a str> {
    let ends = |rest: &str| !rest.starts_with(char::is_alphanumeric);
    let is_alone = |first: &str| people.iter().filter(|one| one.first() == first).count() == 1;
    let mut named = Vec::new();
    for (at, _) in text.match_indices('@') {
        // An address is no mention.
        if text[..at].ends_with(char::is_alphanumeric) {
            continue;
        }
        let rest = &text[at + 1..];
        let fits = |name: &str| rest.strip_prefix(name).is_some_and(ends);
        let here = people.iter().filter_map(|one| {
            let by_first = fits(one.first()) && is_alone(one.first());
            let by = match fits(&one.name) {
                true => Some(one.name.len()),
                false => by_first.then(|| one.first().len()),
            };
            by.map(|by| (by, one.user_id.as_str()))
        });
        let here = here.collect::<Vec<_>>();
        let longest = here.iter().map(|(by, _)| *by).max();
        named.extend(
            here.iter()
                .filter(|(by, _)| Some(*by) == longest)
                .map(|(_, id)| *id),
        );
    }
    named
}
