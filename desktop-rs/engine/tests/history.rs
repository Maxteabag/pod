//! The versions of the artifact that is open: read as the person asks for
//! them, looked at one by one, and brought back over what the person saw.

#[path = "common/history.rs"]
mod panel;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use clarp_core::org_client::ArtifactEdit;
use clarp_core::versions::{Author, Version, VersionPage};
use clarp_engine::history::{Outcome, Shown};
use clarp_net::history::{HistoryProblem, HistorySource, Restored, Saved, Soon};
use panel::Panel;
use serde_json::{Value, json};
use tokio::sync::Semaphore;

/// An artifact whose versions a test holds.
struct Kept {
    named: &'static str,
    versions: Mutex<Vec<Version>>,
    asked: Mutex<Vec<String>>,
    /// The next requests end like this.
    refusals: Mutex<VecDeque<HistoryProblem>>,
    /// An answer waits for a permit, once a test gave none.
    gate: Semaphore,
}

fn version(number: u64, by: &str) -> Version {
    let author = if by == "me" { Author::Me } else { Author::Member(by.to_owned()) };
    Version { number, title: format!("Take {number}"), author, ..Default::default() }
}

impl Kept {
    /// `count` versions, all by bob.
    fn of(named: &'static str, count: u64) -> Arc<Self> {
        Arc::new(Self {
            named,
            versions: Mutex::new((1..=count).rev().map(|number| version(number, "bob")).collect()),
            asked: Mutex::default(),
            refusals: Mutex::default(),
            gate: Semaphore::new(Semaphore::MAX_PERMITS),
        })
    }

    fn hold(&self) {
        self.gate.forget_permits(Semaphore::MAX_PERMITS);
    }

    fn let_go(&self) {
        self.gate.add_permits(Semaphore::MAX_PERMITS);
    }

    fn refuses(&self, why: HistoryProblem) {
        self.refusals.lock().unwrap().push_back(why);
    }

    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut self.asked.lock().unwrap())
    }

    /// Somebody makes a version.
    fn add(&self, by: &str, restored_from: Option<u64>) -> u64 {
        let mut versions = self.versions.lock().unwrap();
        let number = versions[0].number + 1;
        versions.insert(0, Version { restored_from, ..version(number, by) });
        number
    }

    async fn asks(&self, what: String) -> Result<(), HistoryProblem> {
        self.asked.lock().unwrap().push(what);
        self.gate.acquire().await.unwrap().forget();
        self.gate.add_permits(1);
        self.refusals.lock().unwrap().pop_front().map_or(Ok(()), Err)
    }

    fn now(&self) -> u64 {
        self.versions.lock().unwrap()[0].number
    }
}

impl HistorySource for Kept {
    fn versions<'a>(&'a self, known: Option<&'a VersionPage>) -> Soon<'a, VersionPage> {
        Box::pin(async move {
            let before = known.and_then(|known| known.versions.last()).map(|last| last.number);
            self.asks(before.map_or("versions".into(), |before| format!("versions before {before}"))).await?;
            let all = self.versions.lock().unwrap().clone();
            let older: Vec<Version> = all.into_iter().filter(|v| before.is_none_or(|before| v.number < before)).collect();
            Ok(VersionPage { more: older.len() > 3, versions: older.into_iter().take(3).collect(), current: 0 })
        })
    }

    fn version<'a>(&'a self, number: u64, name: &'a str) -> Soon<'a, Value> {
        Box::pin(async move {
            self.asks(format!("version {number}")).await?;
            Ok(json!({"artifact_id": name, "title": format!("{} {number}", self.named)}))
        })
    }

    fn restore(&self, number: u64, expected: u64) -> Soon<'_, Restored> {
        Box::pin(async move {
            self.asks(format!("restore {number} over {expected}")).await?;
            if self.now() != expected {
                return Err(HistoryProblem::Outrun { current: self.now(), places: Vec::new() });
            }
            if number == expected {
                return Ok(Restored { current: expected, changed: false });
            }
            Ok(Restored { current: self.add("me", Some(number)), changed: true })
        })
    }

    fn save<'a>(&'a self, edit: &'a ArtifactEdit) -> Soon<'a, Saved> {
        Box::pin(async move {
            self.asks(format!("save over {}", edit.expected)).await?;
            let merged_from = if self.now() == edit.expected { Vec::new() } else { vec![edit.expected, self.now()] };
            Ok(Saved { current: self.add("me", None), merged_from })
        })
    }
}

/// A panel that has the newest versions, and nothing asked for since.
fn opens(kept: &Arc<Kept>) -> Panel {
    let panel = Panel::of(kept.clone());
    kept.asked();
    panel
}

#[test]
fn the_newest_versions_are_read_first_and_older_ones_when_they_are_wanted() {
    let kept = Kept::of("plan", 7);
    let mut panel = Panel::new();
    panel.history.open(kept.clone());
    assert!(panel.versions().reading);
    panel.until("the first page", |open| !open.reading);
    assert_eq!((panel.numbers(), panel.history.current()), (vec![7, 6, 5], 7));
    panel.history.more();
    // Once is enough while it is on its way.
    panel.history.more();
    panel.until("the second page", |open| !open.reading);
    assert_eq!(panel.numbers(), [7, 6, 5, 4, 3, 2]);
    panel.history.more();
    panel.until("the last page", |open| !open.reading);
    panel.history.more();
    assert_eq!(kept.asked(), ["versions", "versions before 5", "versions before 2"], "there is nothing more to ask for");
    // Somebody made a new one. What was read before stays.
    kept.add("carol", None);
    panel.history.again();
    panel.until("the new one", |open| open.page.versions[0].number == 8);
    assert_eq!(panel.numbers(), [8, 7, 6, 5, 4, 3, 2, 1]);
}

#[test]
fn an_answer_about_what_was_closed_is_dropped() {
    let (first, second) = (Kept::of("plan", 2), Kept::of("talk", 5));
    first.hold();
    let mut panel = Panel::new();
    panel.history.open(first.clone());
    panel.until("it is asked", |_| !first.asked.lock().unwrap().is_empty());
    panel.history.open(second.clone());
    panel.until("the second one", |open| open.page.versions.first().is_some_and(|newest| newest.number == 5));
    first.let_go();
    std::thread::sleep(Duration::from_millis(50));
    assert!(!panel.history.pump(), "nothing changed");
    assert_eq!(panel.history.current(), 5);
    panel.history.close();
    assert!(panel.history.versions().is_none());
}

#[test]
fn one_version_at_a_time_is_looked_at() {
    let kept = Kept::of("plan", 3);
    let mut panel = opens(&kept);
    kept.hold();
    panel.history.look_at(2, "shared:9:2");
    assert_eq!(panel.shown().map(|shown| (shown.number, shown.row.is_some())), Some((2, false)));
    panel.history.look_at(1, "shared:9:1");
    kept.let_go();
    panel.until("the first version", |open| open.shown.as_ref().is_some_and(|shown| shown.row.is_some()));
    let shown = panel.shown().unwrap();
    assert_eq!((shown.number, &shown.row.as_ref().unwrap()["title"]), (1, &json!("plan 1")));
    std::thread::sleep(Duration::from_millis(50));
    panel.history.pump();
    assert_eq!(panel.shown().unwrap().number, 1, "a late answer does not take its place");
    // Back to what counts now.
    panel.history.look_at_current();
    assert!(panel.shown().is_none());
    // One that is lost says so, and can be asked for again.
    kept.refuses(HistoryProblem::Lost);
    panel.history.look_at(2, "shared:9:2");
    panel.until("why not", |open| open.shown.as_ref().is_some_and(|shown| shown.problem.is_some()));
    assert_eq!(panel.shown().unwrap().problem, Some(HistoryProblem::Lost));
}

/// The differences with what is shown need another version beside it.
/// The person signed in again, so there is another way to ask for the same.
#[test]
fn what_was_read_stays_when_it_is_asked_for_another_way() {
    let (before, now) = (Kept::of("plan", 3), Kept::of("plan", 4));
    let mut panel = opens(&before);
    panel.looks_at(2, "second");
    before.asked();
    panel.history.through(now.clone());
    assert_eq!((panel.numbers(), panel.shown().map(|shown| shown.number)), (vec![3, 2, 1], Some(2)));
    panel.history.again();
    panel.until("the newest", |open| !open.reading);
    assert_eq!((panel.numbers(), now.asked()), (vec![4, 3, 2, 1], vec!["versions".to_owned()]));
    assert!(before.asked().is_empty());
    // Nothing is opened by it.
    let mut closed = Panel::new();
    closed.history.through(now.clone());
    assert!(closed.history.versions().is_none() && now.asked().is_empty());
}

#[test]
fn another_version_is_read_beside_the_one_that_is_looked_at() {
    let kept = Kept::of("plan", 4);
    let mut panel = opens(&kept);
    let here = |open: &Option<Shown>| open.as_ref().filter(|shown| shown.row.is_some()).map(|shown| shown.number);
    panel.history.look_at(3, "shared:9:3");
    panel.history.compare_with(2, "shared:9:2");
    panel.until("both", |open| here(&open.shown).is_some() && here(&open.beside).is_some());
    assert_eq!((here(&panel.versions().shown), here(&panel.versions().beside)), (Some(3), Some(2)));
    // It is here, so it is not read again.
    kept.asked();
    panel.history.compare_with(2, "shared:9:2");
    assert_eq!(kept.asked(), [] as [String; 0]);
    // A late answer does not take the place of what was asked for since.
    kept.hold();
    panel.history.compare_with(1, "shared:9:1");
    panel.history.compare_with(2, "shared:9:2");
    kept.let_go();
    panel.until("the second version", |open| here(&open.beside).is_some());
    std::thread::sleep(Duration::from_millis(50));
    panel.history.pump();
    assert_eq!(here(&panel.versions().beside), Some(2));
    // One that is lost takes nothing else with it, and is asked for again.
    kept.refuses(HistoryProblem::Lost);
    panel.history.compare_with(1, "shared:9:1");
    panel.until("why not", |open| open.beside.as_ref().is_some_and(|beside| beside.problem.is_some()));
    assert_eq!(here(&panel.versions().shown), Some(3));
    panel.history.compare_with(1, "shared:9:1");
    panel.until("the first version", |open| here(&open.beside).is_some());
    // Nothing of an artifact stays that was taken back.
    kept.refuses(HistoryProblem::Closed);
    panel.history.compare_with(2, "shared:9:2");
    panel.until("it is over", |open| open.problem == Some(HistoryProblem::Closed));
    assert!(panel.versions().shown.is_none() && panel.versions().beside.is_none());
}

#[test]
fn a_version_is_brought_back_and_so_is_the_one_before() {
    let kept = Kept::of("plan", 3);
    let mut panel = opens(&kept);
    panel.history.look_at(1, "shared:9:1");
    panel.history.restore(1);
    assert!(panel.versions().busy);
    // Pressing twice brings back one.
    panel.history.restore(1);
    assert_eq!(panel.told(), Outcome::Restored { number: 1, before: 3 });
    let open = panel.versions();
    assert!(!open.busy && open.shown.is_none(), "what counts now is shown");
    assert_eq!((panel.numbers(), open.page.versions[0].restored_from), (vec![4, 3, 2, 1], Some(1)));
    // Undo is one more version, and nothing of the history goes.
    panel.history.restore(3);
    assert_eq!(panel.told(), Outcome::Restored { number: 3, before: 4 });
    assert_eq!(panel.numbers(), [5, 4, 3, 2, 1]);
    let asked = kept.asked();
    assert_eq!(asked.iter().filter(|asked| asked.starts_with("restore")).collect::<Vec<_>>(), ["restore 1 over 3", "restore 3 over 4"]);
}

#[test]
fn what_it_says_already_is_no_new_version() {
    let kept = Kept::of("plan", 3);
    let mut panel = opens(&kept);
    panel.history.restore(3);
    assert_eq!(panel.told(), Outcome::Same { number: 3 });
    assert_eq!(panel.numbers(), [3, 2, 1]);
}

/// Who it was is known when it is said that somebody was first.
#[test]
fn somebody_who_was_first_is_named_and_then_it_is_up_to_the_person() {
    let kept = Kept::of("plan", 3);
    let mut panel = opens(&kept);
    kept.add("carol", None);
    panel.history.restore(1);
    assert_eq!(panel.told(), Outcome::Outrun { number: 1, current: 4 });
    assert_eq!(panel.versions().page.version(4).map(|v| v.author.clone()), Some(Author::Member("carol".into())));
    assert_eq!(kept.now(), 4, "nothing was brought back over carol’s");
    // Restore anyway.
    panel.history.restore(1);
    assert_eq!(panel.told(), Outcome::Restored { number: 1, before: 4 });
    assert_eq!(kept.asked(), ["restore 1 over 3", "versions", "restore 1 over 4", "versions"]);
}

#[test]
fn a_change_is_saved_on_top_of_the_version_it_was_made_from() {
    let kept = Kept::of("plan", 3);
    let mut panel = opens(&kept);
    let edit = |on: u64| ArtifactEdit { content: Some("One boat.".into()), ..ArtifactEdit::on(on) };
    panel.history.save(edit(3));
    assert_eq!(panel.told(), Outcome::Saved { current: 4, with: None });
    kept.add("carol", None);
    panel.history.save(edit(4));
    assert_eq!(panel.told(), Outcome::Saved { current: 6, with: Some(5) }, "carol’s version 5 is in it");
    assert_eq!(panel.versions().page.version(5).map(|v| v.author.clone()), Some(Author::Member("carol".into())));
    // Both changed the same place: nothing is stored, and the person is asked.
    kept.refuses(HistoryProblem::Outrun { current: 6, places: vec!["content".into()] });
    panel.history.save(edit(5));
    assert_eq!(panel.told(), Outcome::Clash { current: 6, places: vec!["content".into()] });
    assert_eq!(kept.now(), 6);
}

#[test]
fn trouble_is_told_and_what_was_read_stays() {
    let kept = Kept::of("plan", 7);
    let mut panel = opens(&kept);
    kept.refuses(HistoryProblem::Unreachable);
    panel.history.more();
    panel.until("why not", |open| open.problem.is_some());
    assert_eq!((panel.numbers(), panel.versions().problem.clone()), (vec![7, 6, 5], Some(HistoryProblem::Unreachable)));
    // It is asked again, and the trouble is over.
    panel.history.more();
    panel.until("the second page", |open| open.page.versions.len() == 6);
    assert_eq!(panel.versions().problem, None);
    kept.refuses(HistoryProblem::Said("Not today.".into()));
    panel.history.restore(2);
    assert_eq!(panel.told(), Outcome::Failed(HistoryProblem::Said("Not today.".into())));
    assert!(!panel.versions().busy);
    // Nothing of an artifact stays that was taken back.
    kept.refuses(HistoryProblem::Closed);
    panel.history.look_at(2, "shared:9:2");
    panel.until("it is over", |open| open.problem == Some(HistoryProblem::Closed));
    let open = panel.versions();
    assert!(open.page.versions.is_empty() && open.shown.is_none());
}
