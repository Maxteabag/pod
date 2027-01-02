//! Live and offline agent migration (`clarp-host import`).

use serde_json::{Value, json};

use super::{PAGE, exchange, get, import_devices, import_jobs, import_settings, post};
use crate::ids;

mod back;
mod files;
mod histories;
mod places;
#[cfg(test)]
pub(super) use files::Wanted;
use files::bring_hearing;
pub(super) use files::{Followed, Way, files, wanted};
use places::Places;

/// The snapshot names Janitors explicitly. Older snapshots may omit the flag.
pub(crate) fn movable(agent: &Value) -> Result<(), &'static str> {
    if agent["is_janitor"] == true {
        return Err(
            "A Janitor cannot be moved. Use this Host's own built-in Janitors, or create a custom Janitor here from its definition.",
        );
    }
    Ok(())
}

/// The source's ordinary read is insufficient to recreate this kind. Keep that
/// decision here so a source with a migration export can supply it instead.
fn left_on_source(artifact: &Value) -> Option<String> {
    if artifact["type"] != "render_spec" {
        return None;
    }
    let id = artifact["artifact_id"].as_str().unwrap_or("");
    let title = artifact["title"].as_str().unwrap_or("");
    Some(format!("  {id:?} — {title:?}"))
}

fn skipped_report(left: &[String]) -> String {
    if left.is_empty() {
        return String::new();
    }
    let count = left.len();
    let kind = if count == 1 {
        "render spec"
    } else {
        "render specs"
    };
    format!(
        "Left on the source Host: {count} {kind}.\n{}\n",
        left.join("\n")
    )
}

fn snapshot_agent<'a>(snapshot: &'a Value, session: &str, host: &str) -> Result<&'a Value, String> {
    snapshot["agents"]
        .as_array()
        .and_then(|agents| agents.iter().find(|agent| agent["session"] == session))
        .ok_or_else(|| format!("the Host at {host} has no agent called {session}"))
}

fn has_feature(info: &Value, name: &str) -> bool {
    info["capabilities"]["features"]
        .as_array()
        .is_some_and(|features| features.iter().any(|feature| feature == name))
}

fn has_move_mark(info: &Value) -> bool {
    has_feature(info, "agent_moved")
}

/// One of the two Hosts of a move, and how it is spoken of.
#[derive(Clone, Copy)]
struct Side<'a> {
    address: &'a str,
    token: &'a str,
    called: &'static str,
}

impl<'a> Way<'a> {
    /// The Host that the agent was brought here from.
    fn source(&self) -> Side<'a> {
        Side {
            address: self.from,
            token: self.source_token,
            called: "the source",
        }
    }

    /// The Host that it was brought to.
    fn here(&self) -> Side<'a> {
        Side {
            address: self.host,
            token: self.token,
            called: "this Host",
        }
    }
}

impl Side<'_> {
    /// What a move mark calls this Host.
    fn as_target(&self) -> Result<Value, String> {
        let identity = get(self.address, "/pairing/identity", "")?;
        let need = |key: &str| {
            identity[key]
                .as_str()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .ok_or_else(|| format!("{}'s pairing identity is missing {key}", self.called))
        };
        Ok(json!({"host": need("name")?, "id": need("server_id")?}))
    }

    /// Marks the agent as moved there, or takes that back (`target` null). `more` is said of what it
    /// has in its organizations, where that goes along.
    fn marks(&self, session: &str, target: &Value, more: Value) -> Result<Value, String> {
        let mut body = json!({"session": session, "moved_to": target});
        for (what, more) in more.as_object().into_iter().flatten() {
            body[what] = more.clone();
        }
        let (status, answer) = post(self.address, "/agent-moved", self.token, &body)?;
        if status != 200 || answer["ok"] != true {
            let error = answer["error"].as_str().unwrap_or("no error received");
            return Err(format!(
                "{} answered {status} to POST /agent-moved: {error}",
                self.called
            ));
        }
        let confirmed = if target.is_null() {
            answer.get("moved") == Some(&Value::Null)
        } else {
            answer["moved"]["to"] == *target
        };
        if answer["session"] != session || !confirmed {
            return Err(format!(
                "{} answered 200 without confirming the requested move state",
                self.called
            ));
        }
        Ok(answer)
    }
}

fn manual_handoff(way: &Way<'_>) -> String {
    format!(
        "It is still on the Host at {} too. Archive it there, so that only one of the two takes its turns.\n\
         Here it is held until then: all messages and automatic work wait. Resume it here when it is archived there: the app's Resume, \
         or POST /turn-queue/resume.",
        way.from
    )
}

fn source_idle(way: &Way<'_>, agent_id: &Value, target: Option<&Value>) -> Result<(), String> {
    let snapshot = get(way.from, "/agents/snapshot", way.source_token)?;
    let agent = snapshot_agent(&snapshot, way.session, way.from)?;
    if !agent_id.is_string() || agent["agent_id"] != *agent_id {
        return Err("the source agent's identity changed during the move".into());
    }
    if target.is_some_and(|target| &agent["moved"]["to"] != target) {
        return Err("the source no longer confirms this move mark".into());
    }
    if agent["busy"] != false {
        return Err("the source has not confirmed the agent is idle".into());
    }
    Ok(())
}

/// What the agent has in its organizations, as it goes from its source to here. `info` is what the
/// source says of itself.
fn places_to_here(way: &Way<'_>, info: &Value) -> Result<Places, String> {
    Places::between((way.source(), Some(info)), (way.here(), None), way.session)
}

/// Marks the agent as moved at its source, and brings here what that one let go of with it. Answers
/// what became of that, and why not all of it is here yet, where it is not.
fn marked_moved(
    way: &Way<'_>,
    target: &Value,
    places: &Places,
) -> Result<(String, Option<String>), String> {
    let marked = way.source().marks(way.session, target, places.goes())?;
    let gave = &marked["places"];
    let late = match places.comes(gave) {
        Value::Null => None,
        comes => way.here().marks(way.session, &Value::Null, comes).err(),
    };
    Ok((places.told(gave), late))
}

/// The source is marked already. What the agent has in its organizations may not have come along
/// then, or not all of it.
fn brought_since(way: &Way<'_>, target: &Value) -> Result<String, String> {
    let info = get(way.from, "/server-info", way.source_token)?;
    let places = places_to_here(way, &info)?;
    if places.goes().is_null() {
        return Ok(places.told(&Value::Null));
    }
    let (told, late) = marked_moved(way, target, &places)?;
    let late = late.map(|why| format!("Not all of it is here yet: {why}.\n"));
    Ok(told + &late.unwrap_or_default())
}

const HOLD_UNCONFIRMED: &str =
    "The move is incomplete: this Host did not confirm the hold. The source was not marked moved.";

fn finish_handoff(way: &Way<'_>, agent_id: &Value, held: bool, files: &Followed) -> String {
    let unfinished = |why: &str| {
        format!(
            "The move is incomplete: {why}. The copy here stays held. It is on both Hosts until \
             marked moved or archived on the Host at {}.",
            way.from
        )
    };
    if !held {
        return HOLD_UNCONFIRMED.into();
    }
    if files.failed != 0 {
        return unfinished(&format!(
            "{} file(s) could not be transferred ({})",
            files.failed, files.why
        ));
    }
    let info = match get(way.from, "/server-info", way.source_token) {
        Ok(info) => info,
        Err(why) => return unfinished(&why),
    };
    if !has_move_mark(&info) {
        return manual_handoff(way);
    }
    let target = match way.here().as_target() {
        Ok(target) => target,
        Err(why) => return unfinished(&why),
    };
    if info["server_id"] == target["id"] {
        return unfinished("the source and destination are the same Host");
    }
    if let Err(why) = source_idle(way, agent_id, None) {
        return unfinished(&why);
    }
    let moved = places_to_here(way, &info).and_then(|places| marked_moved(way, &target, &places));
    let told = match moved {
        Ok((told, None)) => told,
        Ok((told, Some(why))) => {
            return format!(
                "{told}The source accepted the move mark. The copy here stays held: {why}. Run \
                 the import again with --files: that brings what is still to come."
            );
        }
        Err(why) => return unfinished(&why),
    };
    let marked = format!(
        "{told}It is marked moved on the Host at {}. Its turn-start doors there now refuse it.",
        way.from
    );
    // A turn may have started since the first snapshot. The source's mark lets it finish.
    if let Err(why) = source_idle(way, agent_id, Some(&target)) {
        return format!("The source accepted the move mark. The copy here stays held: {why}.");
    }
    let resumed = match post(
        way.host,
        "/turn-queue/resume",
        way.token,
        &json!({"session": way.session}),
    ) {
        Ok((200, answer)) if answer["session"] == way.session && answer["paused"] == false => {
            return format!("{marked} It is resumed here.");
        }
        Ok((status, answer)) => {
            let why = answer["error"]
                .as_str()
                .unwrap_or("no resumed queue was confirmed");
            format!("this Host answered {status} to POST /turn-queue/resume: {why}")
        }
        Err(why) => why,
    };
    // The resume might have landed before the connection was lost. Read back before saying
    // what the destination is doing. The source is already fenced by its mark.
    let path = format!("/turn-queue?session={}", ids::in_a_link(way.session));
    match get(way.host, &path, way.token) {
        Ok(state) if state["paused"] == false => {
            format!("{marked} It is resumed here. The resume receipt was unclear: {resumed}.")
        }
        Ok(state) if state["paused"] == true => {
            format!("{marked} The copy here stays held: {resumed}.")
        }
        _ => format!("{marked} The queue state here could not be confirmed: {resumed}."),
    }
}

/// An explanation when a files-only retry must leave the two Hosts alone. Otherwise
/// the destination has confirmed a held copy of the same agent.
fn files_handoff_status(way: &Way<'_>, there: &Value) -> Result<Option<String>, String> {
    let local = get(way.host, "/agents/snapshot", way.token)?;
    let here = snapshot_agent(&local, way.session, way.host)?;
    if !there["agent_id"].is_string() || here["agent_id"] != there["agent_id"] {
        return Err("this Host has a different agent under that session".into());
    }
    if !there["moved"].is_null() {
        let target = way.here().as_target()?;
        if there["moved"]["to"]["id"] != target["id"] {
            return Err("the source is marked moved to a different Host".into());
        }
        let told = brought_since(way, &target)?;
        // A hold after the source was marked may be a later Stop. Leave it in place.
        let reported = match here["queue_paused"].as_bool() {
            Some(false) => "The move is already finished.",
            Some(true) => {
                "The source is already marked moved to this Host. The copy here stays held."
            }
            None => {
                "The source is already marked moved to this Host. The queue state here could not be confirmed."
            }
        };
        return Ok(Some(told + reported));
    }
    if !here["moved"].is_null() {
        return Ok(Some(back::went_back(way, here)));
    }
    if here["queue_paused"] != true {
        return Ok(Some(HOLD_UNCONFIRMED.into()));
    }
    Ok(None)
}

/// What the agent made and asked, as its library here is to have it: a page of it at a time and
/// each thing whole, and what each was, revision by revision.
#[derive(Default)]
struct Library {
    all: Vec<Value>,
    histories: histories::Histories,
    /// What its Host does not give in a way that it could be made from here.
    left: Vec<String>,
}

fn library(way: &Way<'_>, places: Option<&Value>) -> Result<Library, String> {
    let mut library = Library::default();
    let mut offset = 0;
    loop {
        let path = format!(
            "/artifacts?session={}&order=created&full=1&limit=500&offset={offset}",
            ids::in_a_link(way.session)
        );
        let page = get(way.from, &path, way.source_token)?;
        let rows = page["artifacts"].as_array().cloned().unwrap_or_default();
        let count = rows.len();
        offset += count;
        for artifact in rows {
            if let Some(line) = left_on_source(&artifact) {
                library.left.push(line);
                continue;
            }
            let histories = &mut library.histories;
            let mut revisions = histories.of(way.from, way.source_token, &artifact)?;
            places::known_as_there(places, &artifact, &mut revisions);
            let whole = json!({ "artifact": artifact, "revisions": revisions });
            library.all.push(whole);
        }
        if count < 500 {
            return Ok(library);
        }
    }
}

/// The library, and what the agent has in its organizations. Where that changed what one of them
/// shares while it was read, it is read again: what an artifact says and where it stands with what
/// the organization has belong together.
fn library_and_places(way: &Way<'_>) -> Result<(Library, Option<Value>), String> {
    let mut places = places::there(way)?;
    if places.is_none() {
        return Ok((library(way, None)?, None));
    }
    for _ in 0..places::ROUNDS {
        let read = library(way, places.as_ref())?;
        let now = places::there(way)?;
        if places::links(now.as_ref()) == places::links(places.as_ref()) {
            return Ok((read, now));
        }
        places = now;
    }
    Err(format!(
        "what {} shares with its organizations is being changed all the time: try again in a moment",
        way.session
    ))
}

pub fn import(
    args: impl Iterator<Item = String>,
    source_token: &str,
    token: &str,
    files_token: &str,
) -> Result<String, String> {
    let mut args = args.peekable();
    match args.peek().map(String::as_str) {
        Some("--devices") => {
            args.next();
            return import_devices::run(args);
        }
        Some("--settings") => {
            args.next();
            return import_settings::run(args);
        }
        Some("--jobs") => {
            args.next();
            return import_jobs::run(args);
        }
        _ => {}
    }
    let (mut from, mut session, mut only_files, mut back) = (None, None, false, false);
    let mut files_from: Option<String> = None;
    let mut host = "127.0.0.1:7690".to_string();
    while let Some(arg) = args.next() {
        let mut value = |what: &str| args.next().ok_or(format!("{arg} needs {what}"));
        match arg.as_str() {
            "--from" => from = Some(value("an address")?),
            "--session" => session = Some(value("a session name")?),
            "--host" => host = value("an address")?,
            "--files" => only_files = true,
            "--back" => back = true,
            "--files-from" => files_from = Some(value("an address")?),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    let from = from.ok_or("the move needs --from: the address of the Host the agent is on")?;
    let session = session.ok_or("the move needs --session: the agent's session name")?;

    let way = Way {
        from: &from,
        source_token,
        files_from: files_from.as_deref().map(|other| (other, files_token)),
        host: &host,
        token,
        session: &session,
    };
    if back {
        if only_files || files_from.is_some() {
            return Err("--back cannot be combined with file transfer options".into());
        }
        return back::take_move_back(&way);
    }
    let snapshot = get(&from, "/agents/snapshot", source_token)?;
    let agent = snapshot_agent(&snapshot, &session, &from)?.clone();
    movable(&agent)?;
    if only_files && let Some(status) = files_handoff_status(&way, &agent)? {
        return Ok(status);
    }
    if agent["busy"] == true && !only_files {
        return Err(format!(
            "{session} is in the middle of a turn on the Host at {from}: let it end first"
        ));
    }
    // The conversation: the newest page, then further back until nothing is older.
    let mut turns: Vec<Value> = Vec::new();
    let mut path = format!("/log?session={}&limit={PAGE}", ids::in_a_link(&session));
    loop {
        let page = get(&from, &path, source_token)?;
        let rows = page["turns"].as_array().cloned().unwrap_or_default();
        let Some(oldest) = rows.first().and_then(|row| row["id"].as_str()) else {
            break;
        };
        path = format!(
            "/log?session={}&limit={PAGE}&before={}",
            ids::in_a_link(&session),
            ids::in_a_link(oldest)
        );
        turns.splice(0..0, rows);
        if page["has_more"] != true {
            break;
        }
    }
    let count = turns.len();
    // What it is committed to: its plans as the other Host shows them, each goal with the
    // newest of its documents.
    let listed = get(
        &from,
        &format!("/task-plans?session={}", ids::in_a_link(&session)),
        source_token,
    )?;
    let mut plans: Vec<Value> = Vec::new();
    for plan in listed["plans"].as_array().cloned().unwrap_or_default() {
        let plan_id = plan["plan_id"].as_str().unwrap_or("");
        let named = plan["goal"]["documents"].as_array().cloned();
        let mut documents: Vec<Value> = Vec::new();
        for name in named
            .iter()
            .flatten()
            .filter_map(|row| row["name"].as_str())
        {
            let path = format!(
                "/task-plan/document?plan_id={}&name={}",
                ids::in_a_link(plan_id),
                ids::in_a_link(name)
            );
            documents.push(get(&from, &path, source_token)?["document"].clone());
        }
        let mut moved = json!({"plan":plan,"documents":documents});
        if plan["goal"].is_object() {
            let mut after = 0;
            let mut events = Vec::new();
            loop {
                let path = format!(
                    "/goal-ledger?plan_id={}&after={after}&limit=500",
                    ids::in_a_link(plan_id)
                );
                let page = get(&from, &path, source_token)?;
                let rows = page["events"]
                    .as_array()
                    .ok_or("invalid goal ledger page")?;
                events.extend(rows.iter().cloned());
                if page["has_more"] != true {
                    break;
                }
                let next = page["next_after"]
                    .as_i64()
                    .filter(|n| *n > after)
                    .ok_or("goal ledger cursor did not advance")?;
                after = next;
            }
            if !events.is_empty() || plan["ledger"]["event_count"] == 0 {
                moved["events"] = Value::Array(events);
            }
        }
        plans.push(moved);
    }
    let (made, places) = match only_files {
        true => (library(&way, None)?, None),
        false => library_and_places(&way)?,
    };
    let Library {
        all: library,
        histories,
        left,
    } = made;
    // The files: its pictures as the other Host lists them, and what its library, its plans
    // and its conversation name.
    let gallery = get(
        &from,
        &format!("/media?session={}&limit=500", ids::in_a_link(&session)),
        source_token,
    )?;
    let gallery = gallery["assets"].as_array().cloned().unwrap_or_default();
    let skipped = skipped_report(&left) + &histories.told(&from);
    let wants = wanted(&gallery, &library, &plans, &turns);
    if only_files {
        let followed = files(&way, &wants);
        let (came, more) = followed.told(&way);
        let handoff = if followed.failed == 0 {
            let source = get(&from, "/agents/snapshot", source_token)?;
            let there = snapshot_agent(&source, &session, &from)?;
            if there["agent_id"] != agent["agent_id"] {
                return Err("the source agent's identity changed during the move".into());
            }
            match files_handoff_status(&way, there)? {
                Some(status) => status,
                None => finish_handoff(&way, &agent["agent_id"], true, &followed),
            }
        } else {
            finish_handoff(&way, &agent["agent_id"], true, &followed)
        };
        return Ok(format!(
            "{session} has {came} here.\n{skipped}{more}{handoff}"
        ));
    }
    let made = match library.len() {
        0 => String::new(),
        1 => ", the one thing in its library".to_string(),
        many => format!(", the {many} things in its library"),
    };
    let committed = match plans.len() {
        0 => made,
        1 => format!("{made}, its plan"),
        many => format!("{made}, its {many} plans"),
    };
    // Who it is there comes with it. How it speaks: as the persona of its name speaks there
    // (an agent's row does not say). And the picture it has of its own.
    let mut agent = agent;
    let called = agent["persona"].as_str().unwrap_or("").to_string();
    let personas = snapshot["personas"].as_array().into_iter().flatten();
    let way_of_speaking = personas
        .filter(|persona| {
            let name = persona["name"].as_str();
            name.is_some_and(|name| name.eq_ignore_ascii_case(&called))
        })
        .find_map(|persona| persona["personality"].as_str())
        .unwrap_or("");
    if !way_of_speaking.is_empty() {
        agent["personality"] = json!(way_of_speaking);
    }
    let own_face = agent["avatar_url"].as_str().unwrap_or("");
    let mut avatar_not_carried = None;
    let picture = if own_face.starts_with("/avatars/") {
        match exchange("GET", &from, own_face, source_token, &[], &[]) {
            Ok((200, _, bytes)) if bytes.len() <= clarp_kernel::personas::AVATAR_MOST => {
                Some(clarp_kernel::python::b64encode(&bytes))
            }
            Ok((200, _, _)) => {
                avatar_not_carried = Some("too large".to_owned());
                None
            }
            Ok((status, _, _)) => {
                avatar_not_carried = Some(format!("source returned HTTP {status}"));
                None
            }
            Err(_) => {
                avatar_not_carried = Some("source unavailable".to_owned());
                None
            }
        }
    } else {
        None
    };
    // The portraits it keeps, each with its picture: the one it wears among them, so that
    // it is the same portrait here, chosen from the same file of its gallery.
    let kept = get(
        &from,
        &format!("/agent-portraits?session={}", ids::in_a_link(&session)),
        source_token,
    )?;
    let mut portraits: Vec<Value> = Vec::new();
    for portrait in kept["portraits"].as_array().into_iter().flatten() {
        let address = portrait["url"].as_str().unwrap_or("");
        if address.is_empty() {
            continue;
        }
        match exchange("GET", &from, address, source_token, &[], &[])? {
            (200, _, bytes) if bytes.len() <= clarp_kernel::personas::AVATAR_MOST => portraits.push(json!({
                "portrait_id": portrait["portrait_id"], "media_asset_id": portrait["media_asset_id"],
                "created_by": portrait["created_by"], "created_at": portrait["created_at"],
                "picture": clarp_kernel::python::b64encode(&bytes),
            })),
            (200, _, _) => {}
            (status, _, _) => {
                return Err(format!(
                    "the Host at {from} answered {status} for a portrait {session} keeps"
                ));
            }
        }
    }
    let asked = json!({
        "agent": agent, "from": format!("http://{from}"), "turns": turns, "plans": plans,
        "library": library, "picture": picture, "portraits": portraits,
        "along": places.map(|places| places["along"].clone()),
    });
    let (status, answer) = post(&host, "/agents/import", token, &asked)?;
    if status != 200 {
        let why = answer["error"].as_str().unwrap_or("no reason given");
        return Err(format!("this Host refused ({status}): {why}"));
    }
    let avatar_not_carried = answer["avatar_not_carried"]
        .as_str()
        .or(avatar_not_carried.as_deref())
        .map_or_else(String::new, |why| format!("avatar not carried: {why}\n"));
    let cwd_created = answer["cwd_created"]
        .as_str()
        .map_or_else(String::new, |cwd| {
            format!("created working directory: {cwd}\n")
        });
    // The agent is here. Its files follow: one that does not arrive does not undo the move.
    let followed = files(&way, &wants);
    let (came, more) = followed.told(&way);
    // And how it is heard, when it is heard its own way.
    let heard = bring_hearing(&way, &agent);
    let handoff = finish_handoff(&way, &agent["agent_id"], answer["held"] == true, &followed);
    Ok(format!(
        "{session} is on this Host now, with the {count} rows of its conversation{committed} and {came}.\n\
         {avatar_not_carried}{cwd_created}{skipped}{more}{heard}{handoff}"
    ))
}
