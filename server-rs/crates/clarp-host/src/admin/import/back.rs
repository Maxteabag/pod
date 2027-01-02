//! The move of an agent is taken back (`clarp-host import --back`). That is the same move the other
//! way: the copy here is held and marked as moved to where the agent came from, and what it has in
//! its organizations goes back there.

use serde_json::{Value, json};

use super::places::Places;
use super::{Way, has_move_mark, snapshot_agent};
use crate::admin::{get, post};
use crate::ids;

/// What is said of a copy here that is marked as moved itself. Nothing more is brought to it.
pub(super) fn went_back(way: &Way<'_>, here: &Value) -> String {
    let there = here["moved"]["to"]["host"]
        .as_str()
        .unwrap_or("another Host");
    format!(
        "{} lives on the Host {there} since its move here was taken back, and the copy here is marked \
         as moved there. To have it here again, run the same on that Host: clarp-host import --back \
         with --from naming this one.",
        way.session
    )
}

/// Pauses the goals the agent works at on this Host. Should it live here once more, they are behind
/// what it did on the other one.
fn pause_goals_here(way: &Way<'_>) -> Result<(), String> {
    let path = format!("/task-plans?session={}", ids::in_a_link(way.session));
    let listed = get(way.host, &path, way.token)?;
    let plans = listed["plans"].as_array().ok_or("no list of its goals")?;
    for plan in plans
        .iter()
        .filter(|plan| plan["status"] == "active" && plan["goal"].is_object())
    {
        let pause = json!({
            "plan_id": plan["plan_id"], "revision": plan["revision"], "action": "pause",
            "data": {"reason": "The move here was taken back"},
        });
        let (status, answer) = post(way.host, "/task-plan/action", way.token, &pause)?;
        if status != 200 {
            let why = answer["error"].as_str().unwrap_or("no error received");
            return Err(format!("goal {}: {status}: {why}", plan["plan_id"]));
        }
    }
    Ok(())
}

/// What began here just before the mark goes to its end first: only one of the two works.
fn is_done_here(way: &Way<'_>) -> Result<(), String> {
    let local = get(way.host, "/agents/snapshot", way.token)?;
    match snapshot_agent(&local, way.session, way.host)?["busy"] == false {
        true => Ok(()),
        false => Err(format!(
            "{} still works on something here. It is marked as moved back: run the same again once \
             that has ended",
            way.session
        )),
    }
}

pub(super) fn take_move_back(way: &Way<'_>) -> Result<String, String> {
    let source = get(way.from, "/agents/snapshot", way.source_token)?;
    let there = snapshot_agent(&source, way.session, way.from)?;
    let info = get(way.from, "/server-info", way.source_token)?;
    if !has_move_mark(&info) {
        return Err("the source Host does not advertise agent_moved".into());
    }
    let local = get(way.host, "/agents/snapshot", way.token)?;
    let here = snapshot_agent(&local, way.session, way.host)?;
    if !there["agent_id"].is_string() || here["agent_id"] != there["agent_id"] {
        return Err("this Host has a different agent under that session".into());
    }
    if there["moved"].is_null() && !here["moved"].is_null() {
        return Ok(went_back(way, here));
    }
    if there["moved"]["to"]["id"] != way.here().as_target()?["id"] {
        return Err("the source has no move mark for this Host".into());
    }
    let stays = |why: String| format!("{why}; the source stays marked moved");
    if here["busy"] != false {
        let why = "this Host has not confirmed the imported agent is idle";
        return Err(stays(why.into()));
    }
    let (own, other) = ((way.here(), None), (way.source(), Some(&info)));
    let places = Places::between(own, other, way.session).map_err(stays)?;
    let target = way.source().as_target().map_err(stays)?;
    // With the mark the copy here is held: nothing of it begins here any more.
    let marked = way.here().marks(way.session, &target, places.goes());
    let marked = marked.map_err(stays)?;
    is_done_here(way).map_err(stays)?;
    let gave = &marked["places"];
    let comes = places.comes(gave);
    let returned = way.source().marks(way.session, &Value::Null, comes);
    returned.map_err(|why| {
        format!(
            "the copy here is marked as moved back, and that the source goes on could not be \
             confirmed: {why}. Run the same again: nothing is done twice by it"
        )
    })?;
    // The source takes the same goals up again. None of them wakes it here while it is marked.
    let goals = match pause_goals_here(way) {
        Ok(()) => String::new(),
        Err(why) => format!(" Its goals here could not be paused: {why}."),
    };
    Ok(format!(
        "{} is held here, and marked as moved back. What it did here since the move stays here. \
         {}The source Host at {} goes on from where it was.{goals}",
        way.session,
        places.told(gave),
        way.from
    ))
}
