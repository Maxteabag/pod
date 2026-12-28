//! Gathering a goal's world (conversations, ledger events, and activity window).

use super::*;
use crate::bound_privacy::{self, Withheld};
use crate::redaction::without_secrets;

// ---- a goal's world --------------------------------------------------------------------------

/// What stands for the words of an agent bound to a model provider of its own, which no model of
/// the Host's reads: neither what it wrote nor what was answered to it.
pub(super) const NOT_SHOWN: &str =
    "(not shown: to or from an agent bound to a model provider of its own)";

/// `text` with what is plainly a secret taken out, then in at most `most` signs, and saying so
/// where it is cut.
pub(super) fn fitted(text: &str, most: usize) -> String {
    let text = without_secrets(python::strip(text));
    let signs = text.chars().count();
    if signs <= most {
        return text;
    }
    let told = format!(" [cut: {signs} characters in all]");
    let room = most.saturating_sub(told.chars().count());
    python::first(&text, room).to_string() + &told
}

/// The words of a row as the model may read them, in at most `most` signs, and its uses of
/// tools, each by its name and what it was for. `withheld`: the agents whose words no model of
/// the Host's reads.
pub(super) fn words_of(
    shown: &Value,
    withheld: Option<&Withheld>,
    most: usize,
) -> (Option<String>, Vec<Value>) {
    let mut shown = shown.clone();
    if withheld.is_some_and(|withheld| withheld.walk(&mut shown)) && shown["words_withheld"] == true
    {
        return (Some(NOT_SHOWN.to_string()), Vec::new());
    }
    let text = shown["text"].as_str().filter(|said| !said.is_empty());
    let text = text.map(|said| fitted(said, most));
    let used = |name: &Value, what: &Value| {
        let name = fitted(name.as_str().unwrap_or("?"), rules::TITLE_SIGNS);
        let what = fitted(what.as_str().unwrap_or_default(), rules::TOOL_SIGNS);
        json!({ "name": name, "summary": what })
    };
    let cards = shown["tools"].as_array().into_iter().flatten();
    let mut tools: Vec<Value> = cards
        .map(|card| {
            let what = ["summary", "description", "file_path"];
            let what = what.iter().find(|key| python::truthy(&card[**key]));
            used(&card["name"], what.map_or(&Value::Null, |key| &card[*key]))
        })
        .collect();
    // What a tool's own reader shows of a call stands for its card.
    let cells = shown["display_cells"].as_array().into_iter().flatten();
    tools.extend(cells.map(|cell| {
        let what = match &cell["summary"] {
            Value::String(summary) if !summary.is_empty() => &cell["summary"],
            _ => &cell["lines"][0]["text"],
        };
        used(&cell["title"], what)
    }));
    (text, tools)
}

/// How many of the owner's newest rows are shown where nobody said a thing since.
const SAID_BEFORE: usize = 30;

/// Whose words are held back from the model that reads a goal's world.
struct Words {
    withheld: Option<Withheld>,
}

/// A row of a conversation as the keeper's rules read it. `since_ms`: the time the reading
/// began after, so that the row was written after it, whenever it was begun. `words`: with what
/// it says, for an update; a look needs only that it was said.
fn row_of(
    agent_id: &str,
    version: &Versioned,
    (since_ms, now): (i64, i64),
    words: Option<&Words>,
) -> rules::Row {
    let shown = wire::row(version);
    let (text, tools) = words.map_or((None, Vec::new()), |words| {
        words_of(&shown, words.withheld.as_ref(), rules::MESSAGE_SIGNS)
    });
    let said = |key: &str| {
        let said = shown[key].as_str().filter(|said| !said.is_empty());
        said.map(str::to_string)
    };
    let closed = version.turn.as_ref();
    // A turn ends with the row that closed it. What an agent said last so far in a turn
    // that still runs is no end: tool work may follow it.
    let brought = matches!(version.entry, Entry::Imported(_));
    let phase = said("phase").filter(|phase| phase != "final" || closed.is_some() || brought);
    let written = closed.map_or(version.ts_ms, |end| end.ended_at_ms.max(version.ts_ms));
    rules::Row {
        message_id: version.entry.id().to_string(),
        agent_id: agent_id.to_string(),
        seq: i64::try_from(version.revision >> 20).unwrap_or(i64::MAX),
        role: said("role"),
        timestamp: said("timestamp"),
        text,
        tools,
        updated_at: if version.live {
            now
        } else {
            written.max(since_ms + 1)
        },
        origin: said("origin"),
        sender_agent_id: said("sender_agent_id"),
        phase,
    }
}

/// Reads on in an agent's conversation from where it was read to. The first time, from the
/// revision the conversation had at `since_ms`. Answers its newest rows, and how many older ones
/// were let go.
async fn read_on(
    member: &Member,
    seen: &mut Seen,
    now: i64,
    words: Option<&Words>,
) -> Result<(Vec<rules::Row>, usize), Unavailable> {
    let agent_id = &member.record.agent_id;
    if !seen.agents.contains_key(agent_id) {
        let revision = if member.agent.view().status.head_revision == 0 {
            0
        } else {
            member.agent.revision_at(seen.since_ms).await?
        };
        let begun = Read {
            revision,
            rows: Vec::new(),
            left_out: 0,
        };
        seen.agents.insert(agent_id.clone(), begun);
    }
    let since_ms = seen.since_ms;
    let Some(read) = seen.agents.get_mut(agent_id) else {
        return Ok((Vec::new(), 0));
    };
    while member.agent.view().status.head_revision > read.revision {
        let page = member.agent.after(read.revision, PAGE, Which::All).await?;
        for version in &page.entries {
            let row = row_of(agent_id, version, (since_ms, now), words);
            read.rows.retain(|held| held.message_id != row.message_id);
            read.rows.push(row);
        }
        let moved = page.latest_revision > read.revision;
        read.revision = read.revision.max(page.latest_revision);
        if !page.has_more || !moved {
            break;
        }
    }
    let over = read.rows.len().saturating_sub(PAGE);
    read.rows.drain(..over);
    read.left_out += over;
    Ok((read.rows.clone(), read.left_out))
}

/// What the keeper's rules read of a goal: its checkpoints and how its work goes on, without
/// its history.
pub(super) fn light(goal: &Goal) -> Value {
    let mut read = Map::new();
    for key in ["updater", "checkpoint"] {
        if let Some(held) = goal.fields.get(key) {
            read.insert(key.to_string(), held.clone());
        }
    }
    read.insert("continuation".to_string(), json!(goal.continuation));
    Value::Object(read)
}

/// The keeper's citation is an event of this plan in the owner's ledger,
/// including when a different plan used the intervening IDs.
pub(super) fn keeper_event(event: clarp_kernel::goals::ledger::Event) -> rules::Event {
    rules::Event {
        event_id: event.event_id,
        at: event.at,
        kind: event.kind,
        delegation_id: event.delegation_id,
    }
}

/// When an agent last wrote anything: its newest row, or the end of its last turn.
fn last_written(member: &Member) -> Option<i64> {
    let view = member.agent.view();
    let row = view.newest.as_ref().map(|newest| {
        let closed = newest.turn.as_ref();
        closed.map_or(newest.ts_ms, |end| end.ended_at_ms.max(newest.ts_ms))
    });
    let turn = view.status.last.as_ref().map(|last| last.ended_at_ms);
    row.max(turn)
}

/// Whether a goal in this state is still to be brought to its end.
pub(super) fn open(status: &str) -> bool {
    matches!(status, "active" | "paused" | "blocked")
}

/// How an agent's last turn ended, as the Host tells its state to an app.
pub(super) struct TurnEnded {
    pub(super) at: i64,
    pub(super) kind: String,
    pub(super) reason: String,
}

impl TurnEnded {
    fn of(member: &Member) -> Option<TurnEnded> {
        let view = member.agent.view();
        let last = view.status.last.as_ref()?;
        let ended = view.ended.as_ref();
        let state = wire::state(&member.record, &view.status, view.backend, ended);
        let said = |of: &Value| of.as_str().unwrap_or_default().to_string();
        Some(TurnEnded {
            at: last.ended_at_ms,
            kind: said(&state["kind"]),
            reason: said(&state["detail"]["reason"]),
        })
    }

    /// Whether it stopped before its answer was done.
    fn stopped(&self) -> bool {
        self.kind == "interrupted"
    }
}

/// A goal's world as it was read, for the rules to look at.
pub(super) struct Gathered {
    /// The plan as it is read, where it was read for an update.
    pub(super) plan: Value,
    pub(super) title: String,
    pub(super) status: String,
    pub(super) created_at: i64,
    pub(super) revision: i64,
    pub(super) goal: Value,
    pub(super) owner: String,
    pub(super) owner_name: String,
    pub(super) helpers: Vec<rules::Helper>,
    /// How many more helpers the goal has than are read.
    pub(super) helpers_not_shown: usize,
    pub(super) rows: Vec<rules::Row>,
    /// How many older rows since the last update were let go.
    pub(super) rows_left_out: usize,
    pub(super) jobs: Vec<rules::Job>,
    pub(super) events: Vec<rules::Event>,
    pub(super) ended: Option<TurnEnded>,
    /// What was said last before where the update reads from, where nothing was said since.
    pub(super) said_before: String,
    pub(super) last_written: Option<i64>,
    /// Where the update reads from: the time, and the number of what was done to the goal.
    pub(super) since: (i64, i64),
}

impl Gathered {
    pub(super) fn world(&self) -> rules::World<'_> {
        rules::World {
            status: &self.status,
            created_at: self.created_at,
            goal: &self.goal,
            owner: &self.owner,
            owner_name: &self.owner_name,
            helpers: &self.helpers,
            rows: &self.rows,
            jobs: &self.jobs,
            events: &self.events,
            last_written: self.last_written,
        }
    }

    /// What happened since where the update reads from.
    pub(super) fn activity(&self) -> rules::Activity {
        let mut found = rules::activity(&self.world(), self.since.0, self.since.1);
        // A turn that stopped short closes no row, and is an end like any other.
        let ended = self.ended.as_ref().filter(|ended| ended.stopped());
        if let Some(ended) = ended.filter(|ended| ended.at > self.since.0) {
            let what = format!("owner turn stopped ({})", ended.reason);
            found.triggers.push((ended.at, what));
            found.triggers.sort();
            found.newest_ms = found.newest_ms.max(ended.at);
        }
        found
    }
}

/// What each helper wrote to the owner last, by the helper's id, from the owner's newest rows.
async fn last_reports(owner: &Member, words: &Words) -> HashMap<String, String> {
    let mut reports = HashMap::new();
    if let Ok(page) = owner.agent.tail(PAGE, Which::All).await {
        for version in &page.entries {
            let shown = wire::row(version);
            let sender = shown["sender_agent_id"].as_str().unwrap_or_default();
            if shown["role"] == "user"
                && !sender.is_empty()
                && let (Some(said), _) =
                    words_of(&shown, words.withheld.as_ref(), rules::REPORT_SIGNS)
            {
                reports.insert(sender.to_string(), said);
            }
        }
    }
    reports
}

/// What the owner's newest rows say, read before or not.
async fn said_before(owner: &Member, read: &Gathered, words: &Words, now: i64) -> String {
    let Ok(page) = owner.agent.tail(SAID_BEFORE, Which::All).await else {
        return String::new();
    };
    let of = |row| row_of(&read.owner, row, (0, now), Some(words));
    let rows: Vec<rules::Row> = page.entries.iter().map(of).collect();
    let world = rules::World {
        rows: &rows,
        ..read.world()
    };
    rules::delta(&world, 0, i64::MAX).0
}

/// The words an agent's last turn ended with, from its newest rows.
async fn last_words(member: &Member, words: &Words) -> Option<String> {
    let page = member.agent.tail(PAGE / 4, Which::All).await.ok()?;
    let closing = page.entries.iter().rev().filter(|row| row.turn.is_some());
    let mut ends = closing.map(wire::row).filter(|row| row["phase"] == "final");
    words_of(
        &ends.next()?,
        words.withheld.as_ref(),
        rules::LAST_WORDS_SIGNS,
    )
    .0
}

/// Reads a goal's world. `full`: from the goal's own start, where it was never updated.
/// `whole`: with the plan and the words that the model reads. Returns no world for a goal that is
/// closed.
pub(super) async fn gather(
    app: &App,
    directory: &Directory,
    owner: &Arc<Member>,
    plan_id: &str,
    now: i64,
    (full, whole): (bool, bool),
) -> Option<Gathered> {
    let view = owner.agent.view();
    let book = &view.books.goals;
    let plan = book.plan(plan_id).filter(|plan| open(&plan.status))?;
    let kept = plan.goal.as_ref()?;
    let goal = light(kept);
    let full = full && !python::truthy(&goal["updater"]);
    let (since_ms, requested) = rules::cursor(&goal, plan.created_at, now, full);
    let mut seen = app.keeper.take(plan_id, since_ms);
    let ledger_key = LedgerKey {
        plan_revision: plan.revision,
        event_count: plan.event_count,
        last_event_at: plan.last_event_at,
        requested,
        head_revision: view.status.head_revision,
    };
    let (start, events) = match seen
        .ledger
        .as_ref()
        .filter(|c| !whole && c.key == ledger_key)
    {
        Some(cached) => (cached.start, cached.events.clone()),
        None => {
            let Ok((start, mut page, mut more)) =
                owner.agent.keeper_events(plan_id.into(), requested).await
            else {
                app.keeper.put(plan_id, seen);
                return None;
            };
            let mut events = Vec::new();
            while more {
                let Some(last) = page.last() else {
                    app.keeper.put(plan_id, seen);
                    return None;
                };
                let after = last.event_id;
                events.extend(page.into_iter().map(keeper_event));
                let Ok((next_page, next_more)) =
                    owner.agent.goal_events(plan_id.into(), after, 500).await
                else {
                    app.keeper.put(plan_id, seen);
                    return None;
                };
                page = next_page;
                more = next_more;
            }
            events.extend(page.into_iter().map(keeper_event));
            seen.ledger = Some(CachedLedger {
                key: ledger_key,
                start,
                events: events.clone(),
            });
            (start, events)
        }
    };
    let since = (since_ms, start);

    let owner_id = owner.record.agent_id.as_str();
    let mut helping: Vec<&Arc<Member>> = directory
        .members
        .iter()
        .filter(|member| {
            let record = &member.record;
            // A helper bound to a model provider of its own is read by no model of the Host's,
            // whoever it helps.
            record.parent_agent_id.as_deref() == Some(owner_id)
                && !record.bound()
                && rules::is_helper(record.created_at_ms, false, plan.created_at)
        })
        .collect();
    // Those that did something last come first: a goal may have had many more over its days.
    helping.sort_by_cached_key(|member| {
        let made = member.record.created_at_ms;
        std::cmp::Reverse((last_written(member).unwrap_or(made), made))
    });
    let helpers_not_shown = helping.len().saturating_sub(rules::HELPERS_MOST);
    helping.truncate(rules::HELPERS_MOST);

    // What each of them said since, read on from where it was read to. A look holds no words; an
    // update reads them anew, by who may be read now.
    let words = whole.then(|| Words {
        withheld: bound_privacy::withheld_of(app, &bound_privacy::Reader::Unknown),
    });
    let mut anew = Seen {
        since_ms,
        agents: HashMap::new(),
        ledger: None,
    };
    let reading = if whole { &mut anew } else { &mut seen };
    let mut rows = Vec::new();
    let mut rows_left_out = 0;
    let mut everyone = vec![owner];
    everyone.extend(helping.iter().copied());
    for member in &everyone {
        if let Ok((said, left_out)) = read_on(member, reading, now, words.as_ref()).await {
            rows.extend(said);
            rows_left_out += left_out;
        }
    }
    seen.agents.retain(|agent_id, _| {
        let mut ids = everyone.iter().map(|member| &member.record.agent_id);
        ids.any(|id| id == agent_id)
    });
    app.keeper.put(plan_id, seen);

    let mut reports = match &words {
        Some(words) if !helping.is_empty() => last_reports(owner, words).await,
        _ => HashMap::new(),
    };
    let mut helpers = Vec::new();
    for member in &helping {
        let record = &member.record;
        let last_final = match &words {
            Some(words) => last_words(member, words).await,
            None => None,
        };
        helpers.push(rules::Helper {
            agent_id: record.agent_id.clone(),
            session: record.session.clone(),
            backend: record.backend.clone(),
            helper_state: member.shown_helper_state().map(str::to_owned),
            archived: record.archived_at_ms.is_some(),
            last_report: reports.remove(&record.agent_id),
            last_final,
        });
    }

    let mut jobs = Vec::new();
    for member in &everyone {
        for job in &member.agent.view().jobs {
            let why = &job.terminal_reason;
            jobs.push(rules::Job {
                job_id: job.id.clone(),
                agent_id: member.record.agent_id.clone(),
                kind: fitted(&job.kind, rules::TITLE_SIGNS),
                title: Some(fitted(&job.title, rules::TITLE_SIGNS)),
                status: job.status.as_str().to_string(),
                started_at: job.started_at_ms,
                terminal_at: job.terminal_at_ms,
                terminal_reason: (!why.is_empty()).then(|| fitted(why, rules::TOOL_SIGNS)),
            });
        }
    }
    let name = match owner.record.persona.as_str() {
        "" => &owner.record.session,
        persona => persona,
    };
    let mut read = Gathered {
        // The plan as it is read is what a model is shown: a look has no use for it.
        plan: if whole {
            book.get(plan_id, now)?
        } else {
            Value::Null
        },
        title: plan.title.clone(),
        status: plan.status.clone(),
        created_at: plan.created_at,
        revision: plan.revision,
        goal,
        owner: owner_id.to_string(),
        owner_name: name.to_string(),
        helpers,
        helpers_not_shown,
        rows,
        rows_left_out,
        jobs,
        events,
        ended: TurnEnded::of(owner),
        said_before: String::new(),
        last_written: everyone
            .iter()
            .filter_map(|member| last_written(member))
            .max(),
        since,
    };
    if let Some(words) = words.filter(|_| read.rows.is_empty()) {
        read.said_before = said_before(owner, &read, &words, now).await;
    }
    Some(read)
}
