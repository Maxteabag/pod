//! Whom in a room a message is meant for. That is looked up once, when it is sent: by the names
//! that hold then, and by whose message it answers.
use crate::messages::RoomMessage;
use org_core::ApiError;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};

/// Somebody in the room, and their name in small letters.
struct Person {
    user_id: String,
    name: String,
}

impl Person {
    fn first(&self) -> &str {
        self.name.split_whitespace().next().unwrap_or_default()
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
    let mut named = in_text(&message.body.to_lowercase(), &people);
    named.extend(in_list(&message.mentions, &people));
    let mut note = conn.prepare_cached(
        "INSERT INTO room_mentions (room_id, user_id, seq, is_answer) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for person in &people {
        let id = &person.user_id;
        let is_named = named.contains(id.as_str());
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

/// Whom an app names: by their ID, or by their name with `@` or without it.
fn in_list<'a>(mentions: &[String], people: &'a [Person]) -> HashSet<&'a str> {
    let said = mentions
        .iter()
        .map(|named| named.trim().trim_start_matches('@').trim());
    let ids: HashSet<&str> = said.clone().collect();
    let names: HashSet<String> = said.map(str::to_lowercase).collect();
    let is_named = |one: &&Person| ids.contains(&*one.user_id) || names.contains(&one.name);
    let named = people.iter().filter(is_named);
    named.map(|one| one.user_id.as_str()).collect()
}

/// Whether a word is over where the text goes on like this. What is called `bob-helper` is not bob.
fn ends(rest: &str) -> bool {
    let mut next = rest.chars();
    match next.next() {
        Some('-' | '_' | '.') => !next.next().is_some_and(char::is_alphanumeric),
        Some(ch) => !ch.is_alphanumeric(),
        None => true,
    }
}

/// The word, or the sign, that a name begins with, or a text.
fn word(text: &str) -> &str {
    let mut places = text.char_indices().skip(1).map(|(at, _)| at);
    let end = places.find(|at| ends(&text[*at..]));
    &text[..end.unwrap_or(text.len())]
}

/// Whom a text in small letters names with an `@`. The first word of a name is enough where nobody
/// else in the room has the same. Of several names that fit at one place the longest counts.
///
/// There may be an `@` at each letter of a long text, and many people in a room. So at each of them
/// only those are looked at whose name begins with the word that is there.
fn in_text<'a>(text: &str, people: &'a [Person]) -> HashSet<&'a str> {
    let mut by_word: HashMap<&str, Vec<&Person>> = HashMap::new();
    let mut firsts: HashMap<&str, usize> = HashMap::new();
    for one in people {
        by_word.entry(word(&one.name)).or_default().push(one);
        *firsts.entry(one.first()).or_default() += 1;
    }
    let mut named = HashSet::new();
    for (at, _) in text.match_indices('@') {
        // An address is no mention.
        if text[..at].ends_with(char::is_alphanumeric) {
            continue;
        }
        let rest = &text[at + 1..];
        let fits = |name: &str| rest.strip_prefix(name).is_some_and(ends);
        let here = by_word.get(word(rest)).into_iter().flatten();
        let here = here.filter_map(|one| {
            let first = one.first();
            let by = match fits(&one.name) {
                true => Some(one.name.len()),
                false => (firsts[first] == 1 && fits(first)).then_some(first.len()),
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
