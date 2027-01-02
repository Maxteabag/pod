//! `GET /background-jobs` as a patch of the list an app holds (feature `list_delta`), and after
//! a revision (`background_jobs_delta`; the roster's `snapshot_delta` has the same numbers).
//! What an app holds with the answer applied is the full answer, byte for byte, and a base this
//! process does not know is answered in full.

use super::*;
use crate::bound_privacy::{agent_id, first_turn_token};
use clarp_kernel::jobs::{Job, JobBook, JobCommand, JobStatus, Worker};
use sha2::{Digest as _, Sha256};

const JOBS: &str = "/background-jobs";
const DAY_MS: i64 = 86_400_000;

/// A job of the computer that ended so long ago, and was heard from just now.
fn ended(id: &str, title: &str, ago_ms: i64) -> Job {
    ended_before(now_ms(), id, title, ago_ms)
}

/// The same, seen from a moment that is given.
fn ended_before(now: i64, id: &str, title: &str, ago_ms: i64) -> Job {
    let command = JobCommand::Register {
        id: id.into(),
        queued: true,
        kind: "fixture".into(),
        title: title.into(),
        detail: "Nothing of this job is real".into(),
        worker: Worker::none(),
        restart_cancelled: true,
        started_trace_id: String::new(),
        heartbeat_timeout_ms: Some(3_600_000),
        metadata: json!({}),
    };
    let made = JobBook::new().decide(command, now, now as u64 * 1_000);
    let mut job = made.unwrap().record.unwrap().job;
    job.status = JobStatus::Succeeded;
    job.updated_at_ms = now - ago_ms;
    job.terminal_at_ms = Some(now - ago_ms);
    job.heartbeat_at_ms = Some(now);
    job
}

/// The jobs `old-000`, `old-001` and so on, the last that ended first. They are a millisecond
/// apart, so all of them are counted from one moment: on a busy computer the clock moves on by more
/// than that from one to the next.
fn many(count: i64) -> Vec<Job> {
    let now = now_ms();
    let job = |n| ended_before(now, &format!("old-{n:03}"), &format!("Job {n}"), 60_000 + n);
    (0..count).map(job).collect()
}

fn keep(place: &Place, job: &Job) {
    let kept = json!({ "job": job, "timeline": [] });
    keep_record(place, "computer-jobs", &job.id, &kept);
}

/// A Host whose store holds these jobs, and whose clock a test sets.
fn start_with_jobs(place: &Place, jobs: &[Job]) -> Host {
    place.start_with_token("admin").kill();
    jobs.iter().for_each(|job| keep(place, job));
    start(place)
}

fn start(place: &Place) -> Host {
    let clock = place.root.join("clock-offset");
    let world = [("CLARP_TEST_CLOCK_OFFSET_FILE", clock.to_str().unwrap())];
    place.start_in("admin", &[], &world)
}

fn set_clock(place: &Place, offset_ms: i64) {
    let staged = place.root.join("clock-offset.next");
    std::fs::write(&staged, offset_ms.to_string()).unwrap();
    std::fs::rename(staged, place.root.join("clock-offset")).unwrap();
}

/// What an agent's worker says of a job.
fn bg(host: &Host, place: &Place, args: &[&str]) -> String {
    let args: Vec<&str> = ["clarp-agent-bg"].iter().chain(args).copied().collect();
    let (code, said, error) = tool(host, &place.root, None, &args);
    assert_eq!(code, 0, "{args:?}: {error}");
    said.trim().to_owned()
}

fn ids(rows: &Value) -> Vec<&str> {
    let rows = rows.as_array().unwrap().iter();
    rows.map(|row| row["job_id"].as_str().unwrap()).collect()
}

/// The whole answer a patch makes of `old`, or `None` where the patch does not fit it.
fn patched(old: &[u8], patch: &[u8]) -> Option<Vec<u8>> {
    let (digest, mut rest) = patch.split_at_checked(32)?;
    let number = |rest: &mut &[u8]| {
        let mut value = 0;
        for shift in [0, 7, 14, 21] {
            let (&byte, after) = rest.split_first()?;
            *rest = after;
            value |= usize::from(byte & 127) << shift;
            if byte < 128 {
                return Some(value);
            }
        }
        None
    };
    let size = number(&mut rest)?;
    let mut new = Vec::new();
    while !rest.is_empty() {
        let record = number(&mut rest)?;
        let count = record >> 1;
        if record & 1 == 1 {
            let from = number(&mut rest)?;
            new.extend_from_slice(old.get(from..from + count)?);
        } else {
            let (said, after) = rest.split_at_checked(count)?;
            new.extend_from_slice(said);
            rest = after;
        }
    }
    (new.len() == size && Sha256::digest(&new)[..] == *digest).then_some(new)
}

/// What an app holds: the bytes of the last whole answer and their tag.
#[derive(Clone)]
struct Held {
    body: Vec<u8>,
    tag: String,
}

impl Held {
    fn of(answer: &Fetched) -> Held {
        assert_eq!(answer.status, 200, "{}", answer.text());
        Held {
            body: answer.body.clone(),
            tag: answer.header("etag").to_owned(),
        }
    }

    /// The first 16 bytes of the SHA-256 of what is held, in hex.
    fn base(&self) -> String {
        let digest = Sha256::digest(&self.body);
        digest[..16].iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Asks for what changed since this.
    fn ask(&self, host: &Host, token: &str, path: &str) -> Fetched {
        ask(host, token, path, &self.tag, &[&self.base()])
    }

    /// Asks as the app does, and holds the answer. Says whether it was a patch.
    fn follow(&mut self, host: &Host, token: &str) -> bool {
        let answer = self.ask(host, token, JOBS);
        let is_patch = answer.status == 226;
        *self = if is_patch {
            Held {
                body: patch_of(&answer, self),
                tag: answer.header("etag").to_owned(),
            }
        } else {
            Held::of(&answer)
        };
        is_patch
    }

    fn list(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

fn offer(host: &Host, token: &str) -> Fetched {
    fetch(host, token, "GET", JOBS, &[("A-IM", "pod-copy")], b"")
}

fn ask(host: &Host, token: &str, path: &str, tag: &str, bases: &[&str]) -> Fetched {
    let mut headers = vec![("A-IM", "pod-copy"), ("If-None-Match", tag)];
    headers.extend(bases.iter().map(|base| ("X-Pod-Base", *base)));
    fetch(host, token, "GET", path, &headers, b"")
}

/// The body a patch rebuilds from what was held, its headers looked at.
fn patch_of(answer: &Fetched, held: &Held) -> Vec<u8> {
    assert_eq!(answer.status, 226, "{}", answer.text());
    assert_eq!(answer.header("im"), "pod-copy");
    assert_eq!(answer.header("delta-base"), held.tag);
    assert_eq!(answer.header("cache-control"), "no-store");
    assert_ne!(answer.header("etag"), held.tag);
    assert!(answer.body.len() < held.body.len());
    patched(&held.body, &answer.body).expect("the patch fits what is held")
}

/// The whole list, as a client that knows nothing of patches is given it.
fn assert_full(answer: &Fetched, why: &str) {
    assert_eq!(answer.status, 200, "{why}: {}", answer.text());
    assert_eq!(answer.header("im"), "", "{why}");
    let list: Value = serde_json::from_slice(&answer.body).unwrap();
    assert!(list["jobs"].as_array().unwrap().len() >= 30, "{why}");
}

#[test]
fn a_patch_rebuilds_the_full_answer_whether_it_is_made_now_or_kept() {
    let place = Place::new("jobs-patch-exact");
    let host = start_with_jobs(&place, &many(30));
    let session = host.new_agent("Builder");
    let a = bg(&host, &place, &[&session, "job-upsert", "a", "k", "A"]);
    let held = Held::of(&offer(&host, "admin"));
    bg(&host, &place, &[&session, "job-finish", &a]);

    // Made for this request. Nothing runs now, so the same bytes are kept for the next ones.
    let made = held.ask(&host, "admin", JOBS);
    let rebuilt = patch_of(&made, &held);
    let whole = fetch(&host, "admin", "GET", JOBS, &[], b"");
    assert_eq!(whole.body, rebuilt);
    assert_eq!(whole.header("etag"), made.header("etag"));
    let kept = held.ask(&host, "admin", JOBS);
    assert_eq!(patch_of(&kept, &held), whole.body);

    // What is held now is current: no body, with the offer and without.
    let now = Held::of(&whole);
    assert_eq!(now.ask(&host, "admin", JOBS).status, 304);
    let plain = fetch(
        &host,
        "admin",
        "GET",
        JOBS,
        &[("If-None-Match", &now.tag)],
        b"",
    );
    assert_eq!((plain.status, plain.body.len()), (304, 0));
    // Who does not ask for a patch gets none.
    let plain = fetch(
        &host,
        "admin",
        "GET",
        JOBS,
        &[("If-None-Match", &held.tag)],
        b"",
    );
    assert_full(&plain, "no offer");
}

#[test]
fn a_base_is_known_by_its_exact_bytes_and_not_by_its_tag_alone() {
    let place = Place::new("jobs-patch-base");
    let host = start_with_jobs(&place, &many(30));
    let session = host.new_agent("Builder");
    let first = Held::of(&offer(&host, "admin"));
    // Later than an answer is kept, and only the clock moved.
    set_clock(&place, 60_000);
    let second = Held::of(&offer(&host, "admin"));
    assert_eq!(first.tag, second.tag);
    assert_ne!(first.body, second.body);
    assert_eq!(first.ask(&host, "admin", JOBS).status, 304);

    bg(&host, &place, &[&session, "job-upsert", "a", "k", "A"]);
    for held in [&first, &second] {
        let list = patch_of(&held.ask(&host, "admin", JOBS), held);
        let list: Value = serde_json::from_slice(&list).unwrap();
        assert_eq!(ids(&list["jobs"])[0], "a");
    }
    // The tag of an answer with clock digits this Host never sent.
    let mut unsent = first.clone();
    let digits = b"\"observed_at\":";
    let at = unsent.body.windows(digits.len()).position(|w| w == digits);
    let digit = &mut unsent.body[at.unwrap() + digits.len() + 5];
    *digit = if *digit == b'0' { b'1' } else { b'0' };
    assert_full(&unsent.ask(&host, "admin", JOBS), "other exact bytes");

    let (good, other) = (first.base(), second.base());
    let upper = good.to_uppercase();
    let wrong: [(&str, &[&str]); 6] = [
        ("missing", &[]),
        ("empty", &[""]),
        ("no digest", &["pod"]),
        ("cut short", &[&good[..31]]),
        ("said twice", &[&good, &good]),
        ("two of them", &[&good, &other]),
    ];
    for (why, bases) in wrong {
        assert_full(&ask(&host, "admin", JOBS, &first.tag, bases), why);
    }
    if upper != good {
        assert_full(
            &ask(&host, "admin", JOBS, &first.tag, &[&upper]),
            "upper case",
        );
    }
    let tag = "W/\"00000000000000000000000000000000\"";
    assert_full(&ask(&host, "admin", JOBS, tag, &[&good]), "another tag");
}

#[test]
fn a_base_from_before_a_restart_is_answered_in_full() {
    let place = Place::new("jobs-patch-restart");
    let host = start_with_jobs(&place, &many(30));
    let mut held = Held::of(&offer(&host, "admin"));
    host.kill();
    keep(&place, &ended("old-000", "Another title", 60_000));
    let host = start(&place);
    assert_full(&held.ask(&host, "admin", JOBS), "a restart");
    assert!(!held.follow(&host, "admin"));
    assert_eq!(held.list()["jobs"][0]["title"], "Another title");
    // And from there on by patches again.
    let session = host.new_agent("Builder");
    bg(&host, &place, &[&session, "job-upsert", "a", "k", "A"]);
    assert!(held.follow(&host, "admin"));
}

#[test]
fn a_base_belongs_to_the_reader_and_the_token_it_was_given_to() {
    let place = Place::new("jobs-patch-readers");
    let host = start_with_jobs(&place, &many(30));
    let session = host.new_agent("Builder");
    let turn = first_turn_token(&place, &agent_id(&host, &session));
    let (phone, _) = pair(&host, "Phone", "full");
    let (other, _) = pair(&host, "Tablet", "full");
    let (limited, _) = pair(&host, "Reader", "limited");
    let held = Held::of(&offer(&host, &phone));
    bg(&host, &place, &[&session, "job-upsert", "a", "k", "A"]);

    assert_full(&held.ask(&host, &other, JOBS), "another device");
    assert_full(&held.ask(&host, "admin", JOBS), "the administrator");
    // A device of limited access is refused the list, whatever it holds.
    for answer in [held.ask(&host, &limited, JOBS), offer(&host, &limited)] {
        assert_eq!((answer.status, answer.header("im")), (403, ""));
        assert_eq!(answer.header("etag"), "");
    }
    // Who gets no tag gets the whole answer: an agent's tool, a turn, another Host.
    let tools = clarp_host::tool_token("admin");
    let answer = held.ask(&host, &tools, JOBS);
    assert_full(&answer, "an agent's tool");
    assert_eq!(answer.header("etag"), "");
    for as_whom in [
        ("X-Clarp-Turn", turn.as_str()),
        ("X-Clarp-Peer", "elsewhere"),
    ] {
        let base = held.base();
        let headers = [
            ("A-IM", "pod-copy"),
            ("If-None-Match", held.tag.as_str()),
            ("X-Pod-Base", base.as_str()),
            as_whom,
        ];
        let answer = fetch(&host, &phone, "GET", JOBS, &headers, b"");
        assert_full(&answer, as_whom.0);
        assert_eq!(answer.header("etag"), "", "{as_whom:?}");
    }
    // The phone's own base is still there.
    patch_of(&held.ask(&host, &phone, JOBS), &held);
}

#[test]
fn a_job_is_followed_by_patches_from_its_start_to_its_end_and_out_of_the_list() {
    let place = Place::new("jobs-patch-life");
    let host = start_with_jobs(&place, &many(101));
    let session = host.new_agent("Builder");
    let mut held = Held::of(&offer(&host, "admin"));
    let mut next = |after: &str| {
        assert!(held.follow(&host, "admin"), "a patch after {after}");
        held.list()
    };
    let a = bg(&host, &place, &[&session, "job-upsert", "a", "k", "A"]);
    let list = next("its start");
    assert_eq!(ids(&list["jobs"])[..2], ["a", "old-000"]);
    assert_eq!(list["jobs"].as_array().unwrap().len(), 101);
    bg(&host, &place, &[&session, "job-progress", &a, "half"]);
    assert_eq!(next("progress")["jobs"][0]["progress_text"], "half");

    // It ended, and is one more than the page has room for.
    bg(&host, &place, &[&session, "job-finish", &a]);
    let list = next("its end");
    assert_eq!(list["jobs"][0]["is_terminal"], true);
    assert_eq!(list["jobs"].as_array().unwrap().len(), 100);
    assert_eq!(ids(&list["jobs"])[99], "old-098");
    let pushed = list["ended_next"].as_str().unwrap();
    let older = host.get(&format!("{JOBS}?ended_before={pushed}"));
    assert_eq!(ids(&older["jobs"]), ["old-099", "old-100"]);

    // It runs again, and the one that was pushed off is back.
    bg(&host, &place, &[&session, "job-restart", "a", "k", "A"]);
    let list = next("a new run");
    assert_eq!(ids(&list["jobs"])[100], "old-099");
    // A day later what ended is gone, and too little is left to be worth a patch.
    set_clock(&place, DAY_MS + 60_000);
    held.follow(&host, "admin");
    assert!(
        ids(&held.list()["jobs"])
            .iter()
            .all(|id| !id.starts_with("old"))
    );
}

#[test]
fn only_the_first_page_is_patched() {
    let place = Place::new("jobs-patch-pages");
    let host = start_with_jobs(&place, &many(140));
    let session = host.new_agent("Builder");
    let next = host.get(JOBS)["ended_next"].as_str().unwrap().to_owned();
    for path in [
        format!("{JOBS}?ended_before={next}"),
        format!("{JOBS}?after_revision=0"),
    ] {
        let first = fetch(&host, "admin", "GET", &path, &[("A-IM", "pod-copy")], b"");
        assert_full(&first, &path);
        assert_eq!(first.header("etag"), "", "{path}");
        let page = Held::of(&offer(&host, "admin"));
        bg(&host, &place, &[&session, "job-upsert", "a", "k", &path]);
        for held in [Held::of(&first), page] {
            let answer = held.ask(&host, "admin", &path);
            assert_full(&answer, &path);
            assert_eq!(answer.header("etag"), "", "{path}");
        }
    }
}

#[test]
fn a_patch_is_sent_only_where_it_is_smaller_than_the_packed_answer() {
    let place = Place::new("jobs-patch-smaller");
    // Give the unchanged jobs distinct details. Thirty copies of the same words can gzip
    // so well that even the first new job costs more as a patch, including the headers.
    let mut jobs = many(30);
    for job in &mut jobs {
        job.detail = format!("{:x}", Sha256::digest(job.id.as_bytes()));
    }
    let host = start_with_jobs(&place, &jobs);
    let (phone, _) = pair(&host, "Phone", "full");
    let session = host.new_agent("Builder");
    // Handed on by a proxy of this machine, an answer is packed as it is for a phone.
    let ask = |held: Option<&Held>| {
        let base = held.map(Held::base).unwrap_or_default();
        let mut headers = vec![
            ("X-Forwarded-For", "100.101.102.103"),
            ("Accept-Encoding", "gzip"),
        ];
        if let Some(held) = held {
            headers.extend([("A-IM", "pod-copy"), ("If-None-Match", &held.tag)]);
            headers.push(("X-Pod-Base", &base));
        }
        fetch(&host, &phone, "GET", JOBS, &headers, b"")
    };
    let held = Held::of(&offer(&host, &phone));
    bg(&host, &place, &[&session, "job-upsert", "a", "k", "A"]);
    let (small, packed) = (ask(Some(&held)), ask(None));
    // The uncompressed patch has to win before the Host considers packing it too.
    let raw = held.ask(&host, &phone, JOBS);
    assert_eq!(raw.status, 226);
    assert!(raw.body.len() + 192 < packed.body.len());
    assert_eq!((small.status, packed.status), (226, 200));
    assert_eq!(packed.header("content-encoding"), "gzip");
    assert!(small.body.len() + 192 < packed.body.len());

    // New words that pack to half: as a patch they are more than the whole list, packed.
    let held = Held::of(&offer(&host, &phone));
    for n in 0..20 {
        let words: String = (0..8)
            .flat_map(|part| Sha256::digest(format!("{n} {part}")).to_vec())
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let id = format!("words-{n}");
        bg(
            &host,
            &place,
            &[&session, "job-upsert", &id, "k", "W", &words],
        );
    }
    let whole = ask(Some(&held));
    let raw = held.ask(&host, &phone, JOBS);
    assert_eq!(raw.status, 226);
    assert!(raw.body.len() > whole.body.len());
    assert_eq!((whole.status, whole.header("im")), (200, ""));
    assert_eq!(whole.header("content-encoding"), "gzip");
    // A short list is always sent whole.
    set_clock(&place, DAY_MS + 60_000);
    let fresh = Place::new("jobs-patch-short");
    let short = start_with_jobs(&fresh, &many(2));
    let held = Held::of(&offer(&short, "admin"));
    assert!(held.body.len() < 4096);
    let session = short.new_agent("Builder");
    bg(&short, &fresh, &[&session, "job-upsert", "a", "k", "A"]);
    assert_eq!(held.ask(&short, "admin", JOBS).status, 200);
}

#[test]
fn a_revision_brings_the_jobs_that_changed_and_the_ids_that_are_gone() {
    let place = Place::new("jobs-after");
    let host = start_with_jobs(&place, &[ended("old", "Old", 10)]);
    let session = host.new_agent("Builder");
    let a = bg(&host, &place, &[&session, "job-upsert", "a", "k", "A"]);
    bg(&host, &place, &[&session, "job-upsert", "b", "k", "B"]);
    let since = |revision: &Value| host.get(&format!("{JOBS}?after_revision={revision}"));
    let start = since(&json!(0));
    assert_eq!(start["full"], true);
    let nothing = since(&start["revision"]);
    assert_eq!(nothing["delta"], true);
    assert_eq!(
        (&nothing["jobs"], &nothing["removed"]),
        (&json!([]), &json!([]))
    );
    bg(&host, &place, &[&session, "job-progress", &a, "half"]);
    let one = since(&start["revision"]);
    assert_eq!(
        (ids(&one["jobs"]), &one["removed"]),
        (vec!["a"], &json!([]))
    );
    set_clock(&place, DAY_MS + 60_000);
    let gone = since(&one["revision"]);
    assert_eq!(
        (&gone["delta"], &gone["removed"]),
        (&json!(true), &json!(["old"]))
    );
}

#[test]
fn a_revision_from_before_a_restart_or_of_another_host_is_answered_in_full() {
    let place = Place::new("jobs-after-restart");
    let host = start_with_jobs(&place, &[ended("one", "One", 10), ended("two", "Two", 20)]);
    let revision = host.get(&format!("{JOBS}?after_revision=0"))["revision"].clone();
    host.kill();
    keep(&place, &ended("one", "One again", 10));
    let host = start(&place);
    // The list of neither process has changed since its first reading.
    let path = format!("{JOBS}?after_revision={revision}");
    let answer = host.get(&path);
    assert_eq!(answer["full"], true, "{answer}");
    assert_eq!(answer["jobs"][0]["title"], "One again");
    let elsewhere = Place::new("jobs-after-elsewhere");
    let other = start_with_jobs(&elsewhere, &[ended("theirs", "Theirs", 10)]);
    assert_eq!(other.get(&path)["full"], true);
}

#[test]
fn a_revision_of_the_roster_counts_for_its_list_and_its_process_only() {
    let place = Place::new("roster-after");
    let host = place.start_with_token("admin");
    let (limited, _) = pair(&host, "Reader", "limited");
    let ada = host.new_agent("Ada");
    let revision = host.get("/agents/snapshot?after_revision=0")["revision"].clone();
    let path = format!("/agents/snapshot?after_revision={revision}");
    host.post("/agent-mute", json!({ "session": ada, "muted": true }));
    // The first readings of two other lists.
    let of_limited = host.ask_as(&limited, "GET", &path, None).1;
    let without_archived = host.get(&format!("{path}&include_archived=0"));
    host.kill();
    let host = place.start_with_token("admin");
    let restarted = host.get(&path);
    for answer in [of_limited, without_archived, restarted] {
        assert_eq!(answer["full"], true, "{answer}");
        assert_eq!(answer["agents"][0]["muted"], true, "{answer}");
    }
}

#[test]
fn a_jobs_validator_follows_the_applied_page_across_deltas_and_removals() {
    const TAG: &str = "x-pod-page-validator";
    let place = Place::new("jobs-page-validator");
    let host = start_with_jobs(&place, &many(102));
    let session = host.new_agent("Builder");
    let (phone, _) = pair(&host, "Phone", "full");
    let (other, _) = pair(&host, "Other", "full");
    let poll = |token: &str, rev: u64, tag: &str| {
        let path = format!("{JOBS}?after_revision={rev}");
        fetch(&host, token, "GET", &path, &[("If-None-Match", tag)], b"")
    };
    let body = |r: &Fetched| serde_json::from_slice::<Value>(&r.body).unwrap();
    let rev = |r: &Fetched| body(r)["revision"].as_u64().unwrap();
    let first = fetch(
        &host,
        &phone,
        "GET",
        &format!("{JOBS}?after_revision=0"),
        &[],
        b"",
    );
    assert_eq!(body(&first)["full"], true);
    assert!(body(&first)["ended_next"].is_string());
    assert!(first.header(TAG).starts_with("W/\""));
    assert_eq!(first.header("etag"), "");
    let quiet = poll(&phone, rev(&first), first.header(TAG));
    assert_eq!((quiet.status, quiet.body.len()), (304, 0));
    assert_eq!(quiet.header("etag"), first.header(TAG));
    for miss in [
        poll(&other, rev(&first), first.header(TAG)),
        poll(&phone, 0, first.header(TAG)),
        poll(&phone, rev(&first), "*"),
    ] {
        assert_eq!(body(&miss)["full"], true);
    }
    let handle = bg(&host, &place, &[&session, "job-upsert", "new", "k", "New"]);
    let changed = poll(&phone, rev(&first), first.header(TAG));
    assert_eq!(body(&changed)["delta"], true);
    assert_eq!(ids(&body(&changed)["jobs"]), ["new"]);
    assert_ne!(changed.header(TAG), first.header(TAG));
    assert_eq!(poll(&phone, rev(&changed), changed.header(TAG)).status, 304);
    bg(&host, &place, &[&session, "job-finish", &handle]);
    let shifted = poll(&phone, rev(&changed), changed.header(TAG));
    assert_ne!(body(&shifted)["ended_next"], body(&changed)["ended_next"]);
    assert_eq!(body(&shifted)["removed"], json!(["old-099"]));
    assert_eq!(poll(&phone, rev(&shifted), shifted.header(TAG)).status, 304);
    let older = format!(
        "{JOBS}?ended_before={}",
        body(&shifted)["ended_next"].as_str().unwrap()
    );
    let next = fetch(
        &host,
        &phone,
        "GET",
        &older,
        &[("If-None-Match", shifted.header(TAG))],
        b"",
    );
    assert_eq!(next.status, 200);
    assert_eq!(next.header(TAG), "");
}
