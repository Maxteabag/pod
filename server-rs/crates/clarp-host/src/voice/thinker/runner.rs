//! Asks the model about the newest words, looks up what it wants, and asks it again.
//!
//! One question is out at a time. Words that come meanwhile wait, the newest alone, and are in
//! the next question. What the model wanted is looked up also when newer words wait: they come
//! faster than it answers, and it judges what was found together with them.
use super::mind::{self, Answer};
use super::tools::{self, Asked};
use super::{Thinker, Utterance, lock};
use crate::edge::App;
use crate::fleet::Member;
use crate::live_agent::brief::{Checked, Reading};
use crate::live_agent::inspector::{Check, Outcome, Stage};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How much is spent on the words of one utterance. The model is told whenever one is reached.
#[derive(Clone, Copy, Debug)]
pub(super) struct Limits {
    /// How long one answer may take.
    pub answer: Duration,
    /// How long is spent on the same words.
    pub check: Duration,
    /// How long an answer is still waited for when the words were sent: the model is then at
    /// hand for the next.
    pub lingers: Duration,
    /// How often it is asked about the same words.
    pub asks: usize,
    /// How much is looked up at the same time.
    pub at_once: usize,
    /// How many bytes of results one utterance holds before nothing more is looked up for it.
    pub found: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            answer: Duration::from_secs(45),
            check: Duration::from_secs(90),
            lingers: Duration::from_secs(5),
            asks: 6,
            at_once: 6,
            found: 100_000,
        }
    }
}

const SENT: &str = "the words were sent before it answered";

/// The words the model is being asked about.
struct Round {
    revision: u64,
    began: Instant,
    asked: usize,
    problem: Option<String>,
}

/// Follows an utterance until nothing waits to be read.
pub(super) async fn drive(app: App, thinker: Arc<Thinker>, utterance: Arc<Utterance>) {
    let limits = thinker.limits;
    let mut round: Option<Round> = None;
    while let Some(newer) = utterance.next(round.is_some()) {
        thinker.changed();
        if let Some(revision) = newer {
            let problem = round.take().and_then(|round| round.problem);
            round = Some(Round {
                revision,
                began: Instant::now(),
                asked: 0,
                problem,
            });
        }
        let Some(now) = round.as_mut() else { continue };
        now.asked += 1;
        if !step(&app, &thinker, &utterance, now, &limits).await {
            round = None;
        }
    }
    thinker.changed();
    thinker.settle();
}

/// Asks once and looks up what is wanted. Whether there is more to ask about the same words.
async fn step(
    app: &App,
    thinker: &Arc<Thinker>,
    utterance: &Arc<Utterance>,
    round: &mut Round,
    limits: &Limits,
) -> bool {
    let mut words = utterance.shown();
    let mut began = Instant::now();
    let ready = async {
        let member = thinker.agent(app)?;
        let view = thinker.view(app, &member).await?;
        Ok((view, thinker.mind.lock().await))
    };
    let ready = tokio::select! {
        ready = ready => ready,
        () = utterance.sent(limits.lingers) => Err(SENT.to_owned()),
    };
    let raw = match ready {
        Err(why) => Err(why),
        Ok((mut view, mut mind)) => {
            if utterance.is_closed() {
                return false;
            }
            // Words may have come while the model was not free.
            if let Some(revision) = utterance.show(&mut view) {
                (round.revision, round.began, round.asked) = (revision, Instant::now(), 1);
            }
            words = (view.segments.clone(), view.unsettled.clone());
            began = Instant::now();
            view.asks_left = limits.asks.saturating_sub(round.asked);
            view.problem = round.problem.take();
            let time = limits.check.saturating_sub(round.began.elapsed());
            if time.is_zero() {
                Err("the time for these words was up".to_owned())
            } else {
                tokio::select! {
                    raw = mind.ask(app, &view, limits.answer.min(time)) => raw,
                    () = utterance.sent(limits.lingers) => Err(SENT.to_owned()),
                }
            }
        }
    };
    let left = limits.asks.saturating_sub(round.asked);
    let revision = round.revision;
    let write = |outcome: Outcome, reason: &str| {
        let shown = (words.0.as_slice(), words.1.as_str());
        let now = app.clock.now_ms();
        let check = Check::new(now, Stage::Handler, began, shown, outcome, reason);
        let checked = Checked { revision, check };
        lock(&utterance.heard).brief.checks.push(checked);
        thinker.changed();
    };
    let raw = match raw {
        Ok(raw) => raw,
        Err(why) => {
            write(Outcome::Error, &why);
            return false;
        }
    };
    let Answer {
        look,
        reading,
        reason,
    } = match mind::answer(&raw) {
        Ok(answer) => answer,
        Err(why) => {
            let why = format!("your last answer could not be read: {why}");
            write(Outcome::Error, &why);
            round.problem = Some(why);
            return left > 0;
        }
    };
    let did = !look.is_empty() || reading.is_some();
    if did {
        // Use the snapshot sent to the model, never the newer words waiting
        // when its answer arrives. Publish it before any receipt can be claimed.
        lock(&utterance.heard)
            .evidence
            .entry(revision)
            .or_insert_with(|| super::Heard::joined(words.0.iter(), &words.1));
    }
    round.problem = reading.and_then(|said| {
        let reading = Reading {
            revision,
            notes: said.notes,
            draft: said.draft,
            cite: said.cite,
        };
        utterance.adopt(reading).err()
    });
    match &round.problem {
        Some(problem) => write(Outcome::Error, problem),
        None if did => write(Outcome::Acted, &reason),
        None => write(Outcome::Waited, &reason),
    }
    let more = !look.is_empty() || round.problem.is_some();
    look_up(app, thinker, utterance, (revision, left), look).await;
    more && left > 0
}

/// Looks up what the model wants, all at the same time, each with its receipt. What is not looked
/// up has one too, which says why.
async fn look_up(
    app: &App,
    thinker: &Thinker,
    utterance: &Utterance,
    (revision, left): (u64, usize),
    look: Vec<Asked>,
) {
    let limits = &thinker.limits;
    let member = thinker.agent(app);
    let full = lock(&utterance.heard).found() >= limits.found;
    let looking = look.into_iter().enumerate().map(|(at, asked)| {
        let id = lock(&utterance.heard).brief.start(
            app.clock.now_ms(),
            revision,
            (&asked.tool, &asked.args_json),
            None,
        );
        let may: Result<&Arc<Member>, String> = match &member {
            Err(why) => Err(why.clone()),
            Ok(_) if utterance.is_closed() => {
                Err("not looked up: the words had been sent".to_owned())
            }
            Ok(_) if left == 0 => Err(format!(
                "not looked up: you were asked {} times about these words, which is the most",
                limits.asks
            )),
            Ok(_) if at >= limits.at_once => Err(format!(
                "not looked up: at most {} are looked up at a time; ask again",
                limits.at_once
            )),
            Ok(_) if full => Err(format!(
                "not looked up: the results for this utterance hold {} bytes already, which is \
                 the most",
                limits.found
            )),
            Ok(member) => Ok(member),
        };
        async move {
            let found = match may {
                Ok(member) => tools::look_up(app, member, &asked).await,
                Err(why) => Err(why),
            };
            let now = app.clock.now_ms();
            {
                let mut heard = lock(&utterance.heard);
                heard.brief.finish(now, &id, found);
                utterance.publish(&heard);
            }
            thinker.changed();
        }
    });
    // The receipts are all written before the first is looked up.
    let looking: Vec<_> = looking.collect();
    if !looking.is_empty() {
        utterance.publish(&lock(&utterance.heard));
    }
    thinker.changed();
    futures_util::future::join_all(looking).await;
}
