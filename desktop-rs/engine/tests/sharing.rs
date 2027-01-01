//! The sheet of an artifact: who can read it is asked when it opens, and
//! changed once, when the person says so.

#[path = "common/sheet.rs"]
mod sheet;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use clarp_core::chat_key::UserId;
use clarp_core::org_client::{ArtifactReader, ArtifactRole, Audience, OrgKey, Sharing, SharingChange};
use clarp_core::own_sharing::TakenOut;
use clarp_engine::sharing::{Outcome, Place};
use clarp_net::sharing::{Ended, Shared, SharingProblem, SharingSource, Soon};
use sheet::Desk;
use tokio::sync::Semaphore;

fn user(name: &str) -> UserId {
    UserId::new(&format!("usr_{name}")).unwrap()
}

fn alpha() -> Place {
    Place { org: OrgKey::new("org_alpha", "https://org.example.test"), me: user("alice") }
}

/// An artifact of alice whose readers a test holds.
struct Kept {
    now: Mutex<Option<Sharing>>,
    asked: Mutex<Vec<String>>,
    /// The next requests end like this.
    refusals: Mutex<VecDeque<SharingProblem>>,
    taken_out: TakenOut,
    /// The organization cannot be reached by whoever does it.
    away: bool,
    /// An answer waits for a permit, once a test gave none.
    gate: Semaphore,
    /// And how it was when somebody asked is told once there is one here.
    told: Semaphore,
}

fn read_by(names: &[&str], revision: u64) -> Sharing {
    let reader = |name: &&str| ArtifactReader { user: user(name), name: (*name).into(), role: ArtifactRole::View };
    Sharing {
        artifact_id: "art_plan".into(),
        owner: Some(user("alice")),
        audience: Audience::Named,
        audience_role: ArtifactRole::View,
        readers: names.iter().map(reader).collect(),
        revision,
        can_manage: true,
        my_role: Some(ArtifactRole::Owner),
    }
}

/// These can view it from now on.
fn only(names: &[&str], expected: u64) -> SharingChange {
    let readers = names.iter().map(|name| (user(name), ArtifactRole::View)).collect();
    SharingChange { audience: Audience::Named, audience_role: ArtifactRole::View, readers, expected }
}

impl Kept {
    fn with(now: Option<Sharing>) -> Self {
        Self {
            now: Mutex::new(now),
            asked: Mutex::default(),
            refusals: Mutex::default(),
            taken_out: TakenOut::default(),
            away: false,
            gate: Semaphore::new(Semaphore::MAX_PERMITS),
            told: Semaphore::new(Semaphore::MAX_PERMITS),
        }
    }

    fn of(names: &[&str]) -> Arc<Self> {
        Arc::new(Self::with(Some(read_by(names, 1))))
    }

    fn hold(&self) {
        self.gate.forget_permits(Semaphore::MAX_PERMITS);
    }

    fn let_go(&self) {
        self.gate.add_permits(Semaphore::MAX_PERMITS);
    }

    fn refuses(&self, why: SharingProblem) {
        self.refusals.lock().unwrap().push_back(why);
    }

    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut self.asked.lock().unwrap())
    }

    async fn asks(&self, what: String) -> Result<(), SharingProblem> {
        self.asked.lock().unwrap().push(what);
        self.gate.acquire().await.unwrap().forget();
        self.gate.add_permits(1);
        self.refusals.lock().unwrap().pop_front().map_or(Ok(()), Err)
    }
}

impl SharingSource for Kept {
    fn read(&self) -> Soon<'_, Option<Sharing>> {
        Box::pin(async move {
            let now = self.now.lock().unwrap().clone();
            self.asks("read".into()).await?;
            self.told.acquire().await.unwrap().forget();
            self.told.add_permits(1);
            Ok(now)
        })
    }

    fn write<'a>(&'a self, change: &'a SharingChange) -> Soon<'a, Shared> {
        Box::pin(async move {
            self.asks(format!("write for {} over {}", change.readers.len(), change.expected)).await?;
            let mut now = self.now.lock().unwrap();
            let mut next = read_by(&[], now.as_ref().map_or(0, |now| now.revision) + 1);
            next.readers = change.readers.iter().map(|(user, role)| ArtifactReader { user: user.clone(), name: String::new(), role: *role }).collect();
            *now = Some(next.clone());
            Ok(Shared { sharing: (!self.away).then_some(next), waits: self.away, taken_out: self.taken_out.clone() })
        })
    }

    fn stop(&self) -> Soon<'_, Ended> {
        Box::pin(async move {
            self.asks("stop".into()).await?;
            Ok(if self.away { Ended::Later } else { Ended::Now })
        })
    }
}

/// The sheet of what `kept` has, with what was read, and nothing asked for
/// since.
fn of(kept: &Arc<Kept>) -> Desk {
    let desk = Desk::of(alpha(), kept.clone());
    kept.asked();
    desk
}

/// What was known before stands there until it was read, and longer where its
/// organization is away.
#[test]
fn what_was_known_before_is_there_at_once() {
    let kept = Kept::of(&["bob"]);
    kept.hold();
    kept.refuses(SharingProblem::Unreachable);
    let mut desk = Desk::new();
    desk.readers.open(alpha(), kept.clone());
    desk.readers.knows(read_by(&["bob"], 1));
    assert_eq!((desk.open().reading, desk.number()), (true, Some(1)));
    kept.let_go();
    desk.until("it was asked", |open| !open.reading);
    assert_eq!((desk.number(), &desk.open().problem), (Some(1), &Some(SharingProblem::Unreachable)));
    // What was read is not overruled by it.
    let mut desk = of(&kept);
    desk.readers.knows(read_by(&["bob", "carol"], 0));
    assert_eq!((desk.number(), desk.open().now.as_ref().unwrap().readers.len()), (Some(1), 1));
}

/// What was asked before the person changed it says nothing any more.
#[test]
fn an_answer_from_before_a_change_is_not_taken() {
    let kept = Kept::of(&["bob"]);
    kept.told.forget_permits(Semaphore::MAX_PERMITS);
    let mut desk = Desk::new();
    desk.readers.open(alpha(), kept.clone());
    desk.readers.knows(read_by(&["bob"], 1));
    desk.until("it was asked", |_| !kept.asked.lock().unwrap().is_empty());
    assert!(matches!(desk.writes(only(&["bob", "carol"], 1)), Outcome::Shared(_)));
    kept.told.add_permits(Semaphore::MAX_PERMITS);
    desk.readers.again();
    desk.until("it was read", |open| !open.reading);
    assert_eq!(desk.number(), Some(2));
}

#[test]
fn who_can_read_it_is_asked_when_the_sheet_opens() {
    let kept = Kept::of(&["bob"]);
    let mut desk = Desk::new();
    desk.readers.open(alpha(), kept.clone());
    assert!(desk.open().reading && desk.open().now.is_none(), "nothing is said before it is known");
    assert_eq!(desk.open().place, Some(alpha()));
    desk.until("it was read", |open| !open.reading);
    assert_eq!((desk.number(), kept.asked()), (Some(1), vec!["read".to_owned()]));
    desk.readers.close();
    assert!(desk.readers.sheet().is_none());
}

#[test]
fn what_the_person_chose_is_written_once() {
    let kept = Kept::of(&["bob"]);
    let mut desk = of(&kept);
    kept.hold();
    desk.readers.write(only(&["bob", "carol"], 1));
    assert!(desk.open().busy);
    // Once is enough while it is on its way.
    desk.readers.write(only(&["carol"], 1));
    desk.readers.stop();
    kept.let_go();
    assert!(matches!(desk.told(), Outcome::Shared(shared) if shared.taken_out.is_nothing()));
    assert!(!desk.open().busy);
    assert_eq!((desk.number(), kept.asked()), (Some(2), vec!["write for 2 over 1".to_owned()]));
}

#[test]
fn what_others_are_not_shown_is_told() {
    let taken_out = TakenOut { count: 2, kinds: vec![("email_address".into(), Some(2))] };
    let kept = Arc::new(Kept { taken_out: taken_out.clone(), ..Kept::with(None) });
    let mut desk = of(&kept);
    assert!(desk.open().now.is_none(), "nobody else could read it");
    desk.readers.write(only(&["bob"], 0));
    assert!(matches!(desk.told(), Outcome::Shared(shared) if shared.taken_out == taken_out));
}

/// While its organization is away nothing says that anybody else can read it.
#[test]
fn it_waits_for_its_organization() {
    let kept = Arc::new(Kept { away: true, ..Kept::with(None) });
    let mut desk = of(&kept);
    desk.readers.write(only(&["bob"], 0));
    assert!(matches!(desk.told(), Outcome::Shared(shared) if shared.waits && shared.sharing.is_none()));
    assert!(desk.open().now.is_none() && desk.open().waits);
    // And nothing says that it ended before it did.
    let kept = Arc::new(Kept { away: true, ..Kept::with(Some(read_by(&["bob"], 1))) });
    let mut desk = of(&kept);
    desk.readers.stop();
    assert_eq!((desk.told(), desk.number()), (Outcome::WillStop, Some(1)));
}

#[test]
fn it_ends_for_everybody_else() {
    let kept = Kept::of(&["bob"]);
    let mut desk = of(&kept);
    desk.readers.stop();
    assert_eq!((desk.told(), desk.number()), (Outcome::Stopped, None));
    assert_eq!(kept.asked(), ["stop"]);
}

/// Two people never undo each other without knowing. What somebody else
/// decided is there at once.
#[test]
fn somebody_else_was_faster() {
    let kept = Kept::of(&["bob"]);
    let mut desk = of(&kept);
    kept.refuses(SharingProblem::Outrun(Box::new(read_by(&["bob", "dave"], 2))));
    desk.readers.write(only(&["bob", "carol"], 1));
    assert_eq!((desk.told(), desk.number()), (Outcome::Outrun, Some(2)));
    desk.readers.write(only(&["bob", "carol", "dave"], 2));
    assert!(matches!(desk.told(), Outcome::Shared(_)));
}

#[test]
fn why_it_was_not_done_is_told_and_what_was_read_stays() {
    let kept = Kept::of(&["bob"]);
    let mut desk = of(&kept);
    for why in [SharingProblem::Unreachable, SharingProblem::Away, SharingProblem::Said("No.".into())] {
        kept.refuses(why.clone());
        desk.readers.write(only(&["carol"], 1));
        assert_eq!((desk.told(), desk.number()), (Outcome::Failed(why), Some(1)));
        assert!(!desk.open().busy);
    }
}

#[test]
fn it_is_asked_again_when_it_could_not_be_read() {
    let kept = Kept::of(&["bob"]);
    kept.refuses(SharingProblem::Unreachable);
    let mut desk = of(&kept);
    assert_eq!((desk.open().problem.clone(), desk.number()), (Some(SharingProblem::Unreachable), None));
    desk.readers.again();
    desk.until("it was read", |open| !open.reading);
    assert_eq!((desk.open().problem.clone(), desk.number()), (None, Some(1)));
    // What is known stays while it is asked for once more, also where nobody answers then.
    kept.refuses(SharingProblem::Unreachable);
    desk.readers.again();
    assert_eq!(desk.number(), Some(1));
    desk.until("nobody answered", |open| !open.reading);
    assert_eq!(desk.number(), Some(1));
}

/// Nothing stays of what the person may not read any more.
#[test]
fn access_ended_meanwhile() {
    let kept = Kept::of(&["bob"]);
    let mut desk = of(&kept);
    kept.refuses(SharingProblem::Closed);
    desk.readers.write(only(&["carol"], 1));
    desk.until("it is over", |open| open.problem.is_some());
    assert_eq!((desk.open().problem.clone(), desk.number()), (Some(SharingProblem::Closed), None));
    assert!(!desk.open().busy && desk.open().outcome.is_none());
}

/// A late answer says nothing of the sheet that is open by then.
#[test]
fn an_answer_about_another_artifact_is_dropped() {
    let (slow, other) = (Kept::of(&["bob"]), Arc::new(Kept::with(Some(read_by(&["dave"], 7)))));
    slow.hold();
    let mut desk = Desk::new();
    desk.readers.open(alpha(), slow.clone());
    desk.readers.open(alpha(), other.clone());
    desk.until("the other was read", |open| !open.reading);
    slow.let_go();
    std::thread::sleep(Duration::from_millis(50));
    assert!(!desk.readers.pump(), "nothing changed");
    assert_eq!(desk.number(), Some(7));
}
