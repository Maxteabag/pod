use super::*;

/// A cursor is always scoped to its agent's native session. The offset is at
/// a record boundary unless the rest of an oversized record is being skipped.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    pub device: u64,
    pub inode: u64,
    pub offset: u64,
    pub action_offset: usize,
    pub discarding: bool,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Attempt {
    pub turn: u64,
    pub attempt: u32,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TurnLink {
    pub attempt: Attempt,
    pub exited_at: Option<i64>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinalRead {
    pub attempt: Option<Attempt>,
    pub successor: Option<Attempt>,
    pub device: u64,
    pub inode: u64,
    pub end: u64,
    pub exited_at: i64,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub revision: u64,
    pub cursor: Cursor,
    pub bound_at: i64,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub ended_at: Option<i64>,
    pub owner: Option<Attempt>,
    pub final_read: Option<FinalRead>,
    #[serde(default)]
    pub following: std::collections::VecDeque<FinalRead>,
    pub links: std::collections::BTreeMap<String, TurnLink>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub early: Vec<EarlyNotice>,
    /// The id of the kept process that runs the newest owner's tasks, where one does: they are
    /// that attempt's until this process ends, whatever turns it runs after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept: Option<u32>,
    /// Where the running commands are, by job.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub followed: std::collections::BTreeMap<String, Followed>,
    /// The ends the Host saw by itself, of commands no Claude process held any more.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ends: Vec<End>,
}
/// An end notice that stands in the transcript before the receipt of its task, as that of a
/// command that fails at once can. It waits here for the receipt, across a restart too: the
/// cursor has passed it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EarlyNotice {
    pub seen_at: i64,
    pub notice: Evidence,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JournalEntry {
    pub native: String,
    pub session: Session,
    pub records: Vec<crate::jobs::JobRecord>,
}
/// Where a background command runs. Claude Code starts each in a session of its own, so the
/// session holds all of it but what was detached from it on purpose.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    /// The session's number: the process id of its leader, whether that still runs or not.
    pub session: i32,
    /// When its leader started, where it still ran at the first look.
    pub start: Option<u64>,
    /// The boot of the computer the numbers are of.
    pub boot: String,
    /// The file Claude Code has the command write to.
    pub output: String,
    /// A process that the Host started for the agent started it. One of the same conversation that
    /// is not is the user's, who went on with it in a terminal of their own.
    #[serde(default)]
    pub ours: bool,
}
/// What a look at a command found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Look {
    Runs(Place),
    /// Nothing of it is left. With the last it wrote.
    Ended(String),
    /// Nothing says for certain which processes are its.
    Lost,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Followed {
    pub place: Place,
    /// Its Claude process has ended, and the Host alone looks after it.
    #[serde(default)]
    pub alone: bool,
    /// Claude Code said it was stopped while it still ran: its end is for the Host to see.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stopped: bool,
    /// The turn that was told that it runs on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub told: Option<u64>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct End {
    pub job: String,
    pub output: String,
    /// The last it wrote.
    pub last: String,
    /// It was lost sight of: whether it ended is not known.
    pub lost: bool,
    /// Who ended it, where someone did: the next turn hears of it, and nobody is woken.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<EndedBy>,
    /// The turn that was told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub told: Option<u64>,
}
#[derive(Clone, Debug)]
pub struct Visit {
    pub native: String,
    pub expected: u64,
    pub cursor: Cursor,
    pub bound_at: i64,
    pub owner: Option<Attempt>,
    pub final_read: Option<FinalRead>,
    pub actions: Vec<Evidence>,
    pub eof: bool,
    /// The tasks to look at, with where each was seen last.
    pub tasks: std::collections::BTreeMap<String, Option<Place>>,
    /// Where the others run: each is looked at where the visit reads that it was stopped.
    pub held: std::collections::BTreeMap<String, Place>,
    /// What the look at each found.
    pub looks: std::collections::BTreeMap<String, Look>,
}

impl Session {
    pub fn visit(&self, native: String) -> Visit {
        Visit {
            native,
            expected: self.revision,
            cursor: self.cursor.clone(),
            bound_at: self.bound_at,
            owner: self.owner,
            final_read: self.final_read.clone(),
            actions: vec![],
            eof: false,
            tasks: Default::default(),
            held: Default::default(),
            looks: Default::default(),
        }
    }
    /// What turn `turn` is told of the commands that no Claude process holds: which run on, and
    /// which ended. Each is told to one turn, again to that turn's next attempt.
    pub fn tell(&mut self, turn: u64, title: impl Fn(&str) -> String) -> Option<String> {
        let title = |job: &str| crate::chat_view::quoted_in_reminder(&title(job));
        let mine = |told: Option<u64>| told.is_none_or(|told| told == turn);
        self.ends.retain(|end| mine(end.told));
        let mut lines = Vec::new();
        for (job, followed) in &mut self.followed {
            if followed.alone && mine(followed.told) {
                followed.told = Some(turn);
                lines.push(format!(
                    "- Still running: {}. It writes to {}",
                    title(job),
                    followed.place.output
                ));
            }
        }
        for end in &mut self.ends {
            end.told = Some(turn);
            let how = match end.by {
                _ if end.lost => "Can no longer be followed (it may have ended or still run)",
                Some(EndedBy::User) => "The user ended it",
                Some(EndedBy::Agent) => "An agent ended it with a Stop on its job",
                Some(EndedBy::Leaving) => "It was ended when you were put away or moved",
                None => "Ended, outcome and exit code unknown",
            };
            let wrote = if end.last.is_empty() {
                "nothing it wrote is there".to_owned()
            } else {
                // Marked line by line, so that none passes for a line of the Host.
                let last = crate::chat_view::quoted_in_reminder(&end.last);
                let marked: Vec<_> = last.lines().map(|line| format!("  | {line}")).collect();
                format!(
                    "its last output, each line after a |:\n{}",
                    marked.join("\n")
                )
            };
            lines.push(format!(
                "- {how}: {}. {}; {wrote}",
                title(&end.job),
                end.output
            ));
        }
        (!lines.is_empty()).then(|| {
            format!(
                "Pod: the Claude process that started these background commands has gone, and \
                 the commands were not ended with it. Pod follows them by itself, and tells you \
                 when one ends. A notice that says they were stopped is wrong where Pod says \
                 one runs: do not start it again beside itself.\n{}",
                lines.join("\n")
            )
        })
    }
    /// A look found the command of `job`.
    pub fn follow(&mut self, job: &str, place: &Place, alone: bool) {
        let one = self
            .followed
            .entry(job.to_owned())
            .or_insert_with(|| Followed {
                place: place.clone(),
                alone,
                stopped: false,
                told: None,
            });
        one.place.clone_from(place);
        one.alone |= alone;
    }
    /// Claude Code says it stopped the command of `job`, which was seen to run at `place` after
    /// that.
    pub fn outlived_its_stop(&mut self, job: &str, place: &Place) {
        self.follow(job, place, false);
        if let Some(one) = self.followed.get_mut(job) {
            one.stopped = true;
        }
    }
    /// These commands run on after the process that started them: the Host alone looks after
    /// them from here on.
    pub fn run_alone(&mut self, jobs: &[String]) {
        for (job, one) in &mut self.followed {
            one.alone |= jobs.contains(job);
        }
    }
    /// A look did not find the command of `job` any more, which `by` had ended, if anyone. The
    /// agent is owed a word of it where it was seen to run on alone (then this is true): one that
    /// ended with its process is no news, nor is one the agent stopped itself.
    pub fn end(&mut self, job: &str, look: &Look, by: Option<EndedBy>) -> bool {
        let Some(one) = self.followed.remove(job).filter(|one| one.alone) else {
            return false;
        };
        if one.stopped && by == Some(EndedBy::Agent) {
            return true;
        }
        self.ends.push(End {
            job: job.to_owned(),
            output: one.place.output,
            last: match look {
                Look::Ended(last) => last.clone(),
                _ => String::new(),
            },
            lost: *look == Look::Lost,
            by,
            told: None,
        });
        true
    }
    /// Lets go of the links of attempts that ended long ago, but for a command that runs on.
    pub fn let_links_go(&mut self, now: i64) {
        let followed = &self.followed;
        self.links.retain(|job, link| {
            followed.contains_key(job)
                || !link.exited_at.is_some_and(|at| turn_link_expired(at, now))
        });
    }
    /// Keeps an end notice whose task has no receipt yet. `job` is that of its tool, if any. A
    /// notice older than the binding can have no job here.
    pub fn keep_early(&mut self, notice: &Evidence, job: Option<&crate::jobs::Job>, now: i64) {
        let waits = matches!(notice.event, Event::Notice { .. })
            && valid_id(&notice.tool)
            && notice.at >= self.bound_at
            && job.is_none_or(|job| job.metadata["provider_task_id"] == "")
            && !self.early.iter().any(|kept| kept.notice.names(notice));
        if waits {
            self.early.push(EarlyNotice {
                seen_at: now,
                notice: notice.clone(),
            });
        }
    }
    /// The end notice that waited for this receipt. A task ends no earlier than its receipt.
    pub fn take_early(&mut self, receipt: &Evidence) -> Option<Evidence> {
        if !matches!(receipt.event, Event::Receipt { .. }) {
            return None;
        }
        let found = self
            .early
            .iter()
            .position(|kept| kept.notice.names(receipt))?;
        let mut notice = self.early.remove(found).notice;
        notice.at = notice.at.max(receipt.at);
        Some(notice)
    }
    /// Forgets the notices whose receipt did not come in time. Only a read to the end of the
    /// transcript can say so: after a restart the receipt may still be unread.
    pub fn forget_early(&mut self, now: i64) {
        self.early.retain(|kept| !stale(kept.seen_at, now));
    }
    /// Whether the newest owner has ended, while `current` is the attempt that runs now. An
    /// owner in a kept process is over once that process is gone, which `runs` says of its id;
    /// its commands may still run.
    pub fn owner_ended(&self, current: Option<Attempt>, runs: impl FnOnce(u32) -> bool) -> bool {
        let owner = self.newest_owner();
        owner.is_some() && owner != current && !self.kept.is_some_and(runs)
    }
    pub fn newest_owner(&self) -> Option<Attempt> {
        self.following
            .back()
            .or(self.final_read.as_ref())
            .map_or(self.owner, |boundary| boundary.successor)
    }
}

/// The runner visits at most two bindings in the same order as the provider
/// observer. It wraps on the next visit, even if only one row remained.
pub fn rotate_idle(
    mut bindings: Vec<(String, String)>,
    after: &(String, String),
) -> Vec<(String, String)> {
    bindings.sort_unstable();
    bindings.dedup();
    let start = bindings.partition_point(|id| id <= after);
    let start = if start == bindings.len() { 0 } else { start };
    bindings.into_iter().skip(start).take(2).collect()
}
pub fn visit_binding(ended: Option<i64>, unfinished: bool, now: i64) -> bool {
    unfinished || ended.is_none_or(|end| end > now.saturating_sub(DAY))
}

/// Replays one `kind::PROVIDER_JOBS` JSON entry in newest-first order.
/// When `sessions` already holds a newer snapshot for `native`, skips deserializing the
/// superseded `session` payload via `IgnoredAny` (zero heap allocations) while still returning
/// any `JobRecord`s embedded in the entry.
pub fn replay_entry_newest_first(
    json: &[u8],
    sessions: &mut std::collections::BTreeMap<String, Session>,
) -> Result<Vec<crate::jobs::JobRecord>, serde_json::Error> {
    use serde::de::{self, DeserializeSeed, IgnoredAny, MapAccess, Visitor};
    use std::borrow::Cow;

    struct Key<'de>(Cow<'de, str>);
    impl<'de> Deserialize<'de> for Key<'de> {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct V;
            impl<'de> Visitor<'de> for V {
                type Value = Key<'de>;
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("a field name")
                }
                fn visit_borrowed_str<E: de::Error>(self, v: &'de str) -> Result<Self::Value, E> {
                    Ok(Key(Cow::Borrowed(v)))
                }
                fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                    Ok(Key(Cow::Owned(v.to_owned())))
                }
                fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                    Ok(Key(Cow::Owned(v)))
                }
            }
            d.deserialize_str(V)
        }
    }

    struct Seed<'a> {
        sessions: &'a mut std::collections::BTreeMap<String, Session>,
    }

    impl<'de> DeserializeSeed<'de> for Seed<'_> {
        type Value = Vec<crate::jobs::JobRecord>;
        fn deserialize<D: serde::Deserializer<'de>>(
            self,
            deserializer: D,
        ) -> Result<Self::Value, D::Error> {
            struct EntryVisitor<'a>(&'a mut std::collections::BTreeMap<String, Session>);
            impl<'de> Visitor<'de> for EntryVisitor<'_> {
                type Value = Vec<crate::jobs::JobRecord>;
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("a provider_tasks::JournalEntry object")
                }
                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                    let mut native: Option<String> = None;
                    let mut session: Option<Session> = None;
                    let mut saw_session = false;
                    let mut records: Option<Vec<crate::jobs::JobRecord>> = None;
                    while let Some(key) = map.next_key::<Key<'de>>()? {
                        match key.0.as_ref() {
                            "native" => {
                                native = Some(map.next_value()?);
                            }
                            "session" => {
                                saw_session = true;
                                if let Some(nat) = native.as_deref()
                                    && self.0.contains_key(nat)
                                {
                                    let _: IgnoredAny = map.next_value()?;
                                } else {
                                    session = Some(map.next_value()?);
                                }
                            }
                            "records" => {
                                records = Some(map.next_value()?);
                            }
                            _ => {
                                let _: IgnoredAny = map.next_value()?;
                            }
                        }
                    }
                    let native = native.ok_or_else(|| de::Error::missing_field("native"))?;
                    if !saw_session {
                        return Err(de::Error::missing_field("session"));
                    }
                    let records = records.ok_or_else(|| de::Error::missing_field("records"))?;
                    if let Some(session) = session {
                        self.0.entry(native).or_insert(session);
                    }
                    Ok(records)
                }
            }
            deserializer.deserialize_map(EntryVisitor(self.sessions))
        }
    }

    let mut de = serde_json::Deserializer::from_slice(json);
    let records = Seed { sessions }.deserialize(&mut de)?;
    de.end()?;
    Ok(records)
}
