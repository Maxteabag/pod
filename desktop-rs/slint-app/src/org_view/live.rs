//! Listens to the organizations the member is signed in to, as long as the app
//! runs: a teammate may write at any time. What happens in the one on screen
//! changes the page. In the others it counts as new, until the member looks
//! there.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use clarp_core::org_client::{OrgArtifactAccess, OrgEvent, OrgKey};
use clarp_net::org::OrgEventSignal;
use tokio::task::JoinHandle;

use super::{STATE, artifacts, members, renewal, rooms, switcher};
use crate::{App, AppWindow};

/// Ends with the last interest in it.
struct Stream(JoinHandle<()>);

impl Drop for Stream {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// One organization the member belongs to, and what was heard of it.
#[derive(Default)]
struct Line {
    user: String,
    /// The number of the stream. Signals of an earlier one may still arrive.
    run: u64,
    stream: Option<Stream>,
    /// It is there, and not waiting for its next try.
    open: bool,
    /// How far it was heard, so that the next stream goes on from there.
    place: Arc<Mutex<String>>,
    unseen: BTreeSet<String>,
    /// The server has no such stream, or the member may not listen.
    refused: bool,
}

/// What a signal leaves to be done.
enum Told {
    /// It is about what is on screen.
    Page(Box<OrgEventSignal>),
    /// There is something new elsewhere.
    Elsewhere,
}

thread_local! {
    static LINES: RefCell<HashMap<OrgKey, Line>> = RefCell::default();
    static RUNS: Cell<u64> = const { Cell::new(0) };
    /// The Organization page is open.
    static OPEN: Cell<bool> = const { Cell::new(false) };
}

impl Line {
    fn stop(&mut self) {
        self.run = 0;
        self.refused = false;
        self.open = false;
        self.stream = None;
    }

    /// Has the stream opened anew, if it is `dead` or waits for its next try.
    /// True when it was open: whoever listens has to hear that it is not.
    fn again(&mut self, dead: bool) -> bool {
        let was_open = self.open;
        if dead || !was_open {
            self.open = false;
            self.stream = None;
        }
        was_open && dead
    }

    fn take(&mut self, run: u64, on_screen: bool, signal: OrgEventSignal) -> Option<Told> {
        if run != self.run {
            return None;
        }
        self.open = matches!(signal, OrgEventSignal::Event(_) | OrgEventSignal::Connected(true));
        match signal {
            OrgEventSignal::SignedOut => {
                self.stream = None;
                None
            }
            OrgEventSignal::Unsupported => {
                self.stream = None;
                self.refused = true;
                None
            }
            signal if on_screen => Some(Told::Page(Box::new(signal))),
            OrgEventSignal::Event(event) => {
                let what = match event {
                    OrgEvent::Artifact(change) => format!("artifact:{}", change.artifact_id),
                    OrgEvent::ArtifactAccess(change) if change.role.is_some() => format!("artifact:{}", change.artifact_id),
                    OrgEvent::ArtifactAccess(OrgArtifactAccess { artifact_id: id, .. }) | OrgEvent::ArtifactGone(id) => {
                        return self.unseen.remove(&format!("artifact:{id}")).then_some(Told::Elsewhere);
                    }
                    OrgEvent::Room(notice) if matches!(notice.notice.as_str(), "created" | "message") => {
                        format!("room:{}", notice.room_id)
                    }
                    // A person's chat counts what is new in it by itself.
                    OrgEvent::Room(_) | OrgEvent::Member(_) | OrgEvent::Direct(_) | OrgEvent::AtWork(_) | OrgEvent::Call(_) | OrgEvent::Own(_) => return None,
                };
                self.unseen.insert(what).then_some(Told::Elsewhere)
            }
            OrgEventSignal::Connected(_) => None,
        }
    }
}

/// Listens to every organization the member is signed in to.
pub(super) fn sync(window: &AppWindow) {
    members::sync();
    let open = window.get_surface() == "organization";
    let opened = !OPEN.replace(open) && open;
    let (members, shown) = STATE.with_borrow(|st| {
        let members: Vec<_> = st.orgs.all().filter(|org| org.is_member()).cloned().collect();
        (members, st.orgs.active.key())
    });
    let mut lines = LINES.take();
    lines.retain(|key, line| members.iter().any(|org| org.key() == *key && org.user_id == line.user));
    for org in members {
        let key = org.key();
        let line = lines.entry(key.clone()).or_insert_with(|| Line { user: org.user_id.clone(), ..Default::default() });
        if !org.has_session() {
            line.stop();
            continue;
        }
        // A server that had no such stream is asked again on every visit.
        line.refused &= !opened;
        if line.stream.is_some() || line.refused {
            continue;
        }
        if key == shown {
            // What is on screen is read when the stream is there.
            line.place = Arc::default();
        }
        let run = RUNS.get() + 1;
        RUNS.set(run);
        line.run = run;
        let runtime = crate::platform::runtime::handle();
        let place = line.place.clone();
        let stream = renewal::client(&org).spawn_events_stream(&runtime, org.org_id.clone(), place, move |signal| {
            let key = key.clone();
            let _ = slint::invoke_from_event_loop(move || heard(&key, run, signal));
        });
        line.stream = Some(Stream(stream));
    }
    LINES.set(lines);
    if opened {
        // The page kept what it showed last, and did not follow since.
        seen(&shown);
        artifacts::catch_up();
    }
}

/// Opens the streams anew that wait for their next try. After a sleep that is
/// all of them, since what was open then is `dead`.
pub(crate) fn again(app: &App, window: &AppWindow, dead: bool) {
    let ended: Vec<_> = LINES.with_borrow_mut(|lines| lines.iter_mut().filter_map(|(key, line)| line.again(dead).then(|| key.clone())).collect());
    for key in ended {
        app.people.borrow_mut().heard(&key, OrgEventSignal::Connected(false));
    }
    sync(window);
}

fn ends_access(signal: &OrgEventSignal) -> bool {
    match signal {
        OrgEventSignal::Event(OrgEvent::ArtifactGone(_)) => true,
        OrgEventSignal::Event(OrgEvent::ArtifactAccess(change)) => change.role.is_none(),
        _ => false,
    }
}

fn heard(key: &OrgKey, run: u64, signal: OrgEventSignal) {
    let (Some(app), Some(window)) = (crate::app(), crate::window()) else { return };
    if !LINES.with_borrow(|lines| lines.get(key).is_some_and(|line| line.run == run)) {
        return;
    }
    app.people.borrow_mut().heard(key, signal.clone());
    // In one step: nothing says that it is over while it can still be had.
    if ends_access(&signal) {
        crate::people_view::settle(&app, &window);
    }
    let on_screen = OPEN.get() && STATE.with_borrow(|st| st.orgs.active.key() == *key);
    let told = LINES.with_borrow_mut(|lines| lines.get_mut(key)?.take(run, on_screen, signal));
    match told {
        Some(Told::Page(signal)) => match *signal {
            OrgEventSignal::Connected(true) => artifacts::catch_up(),
            OrgEventSignal::Event(OrgEvent::Artifact(change)) => artifacts::follow(&window, &change),
            OrgEventSignal::Event(OrgEvent::ArtifactAccess(change)) => {
                artifacts::access_changed(&window, &change.artifact_id, change.role.is_some());
            }
            OrgEventSignal::Event(OrgEvent::ArtifactGone(id)) => artifacts::access_changed(&window, &id, false),
            OrgEventSignal::Event(OrgEvent::Room(notice)) => rooms::follow(&window, &notice),
            _ => {}
        },
        Some(Told::Elsewhere) => switcher::sync(&window),
        None => {}
    }
}

/// How many artifacts and rooms there have something new.
pub(super) fn unseen(key: &OrgKey) -> usize {
    LINES.with_borrow(|lines| lines.get(key).map_or(0, |line| line.unseen.len()))
}

/// The member looks there now.
pub(super) fn seen(key: &OrgKey) {
    LINES.with_borrow_mut(|lines| {
        if let Some(line) = lines.get_mut(key) {
            line.unseen.clear();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use clarp_core::org_client::{ArtifactRole, OrgArtifactChange, OrgRoomNotice};

    fn artifact(id: &str) -> OrgEventSignal {
        OrgEventSignal::Event(OrgEvent::Artifact(OrgArtifactChange { artifact_id: id.into(), ..Default::default() }))
    }

    fn room(id: &str, notice: &str) -> OrgEventSignal {
        OrgEventSignal::Event(OrgEvent::Room(OrgRoomNotice { room_id: id.into(), notice: notice.into(), seq: 0 }))
    }

    #[test]
    fn what_happens_elsewhere_counts_once_until_the_member_looks_there() {
        let mut line = Line { run: 4, ..Default::default() };
        assert!(matches!(line.take(4, false, artifact("plan")), Some(Told::Elsewhere)));
        assert!(line.take(4, false, artifact("plan")).is_none(), "the same artifact again");
        assert!(matches!(line.take(4, false, room("plan", "message")), Some(Told::Elsewhere)), "a room of that name");
        assert!(line.take(4, false, room("lobby", "stopped")).is_none(), "nothing to read there");
        assert!(line.take(4, false, OrgEventSignal::Connected(true)).is_none());
        assert_eq!(line.unseen.len(), 2);

        assert!(matches!(line.take(4, true, artifact("notes")), Some(Told::Page(_))));
        assert_eq!(line.unseen.len(), 2, "what is on screen is not new");
    }

    #[test]
    fn what_is_shared_with_the_member_elsewhere_is_new_until_it_is_taken_back() {
        let access = |role: Option<ArtifactRole>| {
            OrgEventSignal::Event(OrgEvent::ArtifactAccess(OrgArtifactAccess { artifact_id: "plan".into(), role, sharing_revision: 2 }))
        };
        let gone = |id: &str| OrgEventSignal::Event(OrgEvent::ArtifactGone(id.into()));
        let mut line = Line { run: 1, ..Default::default() };
        assert!(matches!(line.take(1, false, access(Some(ArtifactRole::View))), Some(Told::Elsewhere)));
        assert!(line.take(1, false, access(Some(ArtifactRole::Edit))).is_none(), "it is new already");
        assert_eq!(line.unseen.len(), 1);
        assert!(matches!(line.take(1, false, access(None)), Some(Told::Elsewhere)), "the mark goes");
        assert!(line.unseen.is_empty());
        assert!(line.take(1, false, access(None)).is_none(), "nothing of it was new");

        line.take(1, false, artifact("notes"));
        assert!(matches!(line.take(1, false, gone("notes")), Some(Told::Elsewhere)), "it was deleted");
        assert!(line.take(1, false, gone("plan")).is_none() && line.unseen.is_empty());

        assert!(matches!(line.take(1, true, access(None)), Some(Told::Page(_))), "the page itself has to know");
    }

    #[test]
    fn an_earlier_stream_says_nothing_any_more() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let mut line = Line { run: 1, ..Default::default() };
        let stream = runtime.spawn(std::future::pending::<()>());
        let watch = stream.abort_handle();
        line.stream = Some(Stream(stream));
        line.stop();
        runtime.block_on(tokio::task::yield_now());
        assert!(watch.is_finished());
        assert!(line.take(1, false, artifact("plan")).is_none());
        line.run = 2;
        assert!(line.take(1, true, OrgEventSignal::SignedOut).is_none());
        assert!(line.take(2, false, artifact("plan")).is_some());
    }

    #[test]
    fn after_a_sleep_every_stream_is_opened_anew_and_else_only_those_that_wait() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let stream = || Some(Stream(runtime.spawn(std::future::pending::<()>())));
        let mut line = Line { run: 1, stream: stream(), ..Default::default() };
        assert!(line.take(1, false, OrgEventSignal::Connected(true)).is_none());
        assert!(!line.again(false));
        assert!(line.stream.is_some(), "it is open, and nothing says that it is dead");
        assert!(line.again(true), "it was open until now");
        assert!(line.stream.is_none());

        line.stream = stream();
        assert!(!line.again(false), "nobody had heard that it was open");
        assert!(line.stream.is_none(), "it does not wait for its next try");

        line.stream = stream();
        line.take(1, false, OrgEventSignal::Connected(true));
        line.take(1, false, OrgEventSignal::Connected(false));
        assert!(!line.again(false) && line.stream.is_none());
    }

    #[test]
    fn a_server_without_the_stream_is_asked_again_only_on_the_next_visit() {
        let mut line = Line { run: 1, ..Default::default() };
        assert!(line.take(1, true, OrgEventSignal::Unsupported).is_none());
        assert!(line.refused);
        line.stop();
        assert!(!line.refused);
    }
}
