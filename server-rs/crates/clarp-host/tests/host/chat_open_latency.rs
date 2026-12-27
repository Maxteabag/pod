//! What opening a chat costs on a Host that has been in use for a week: how long the answer to
//! `GET /log` takes and how many bytes it is. A measurement, run by hand on a release build:
//!
//!   cargo build --release -p clarp-shim
//!   cargo test --release -p clarp-host --test host chat_open_latency -- --ignored --nocapture

use super::*;

/// The turns a live Host had kept the use of on 27 Dec 2026, and the agents that ran them.
const KEPT_TURNS: usize = 10_206;
const KEPT_AGENTS: usize = 494;
/// Chats beside the one that is opened: the list of them is what an app asks for with it.
const OTHER_CHATS: usize = 300;
const EXCHANGES: usize = 50;
const OPENINGS: usize = 60;
/// As a phone asks. A caller on the Host's own machine is answered plain unless it refuses that.
const GZIP: (&str, &str) = ("Accept-Encoding", "gzip, identity;q=0");
const BROTLI: (&str, &str) = ("Accept-Encoding", "br, identity;q=0");

fn words(n: usize) -> String {
    const WORDS: [&str; 12] = [
        "the", "page", "of", "a", "chat", "is", "read", "from", "its", "log", "and", "packed",
    ];
    let said = (0..60).map(|k| WORDS[(n * 7 + k * k + k * n) % WORDS.len()]);
    format!("{n} {}", said.collect::<Vec<_>>().join(" "))
}

/// Says something in the chat, and waits until it is answered and the agent rests.
fn say(host: &Host, session: &str, n: usize) {
    let said = words(n);
    host.send(session, &said, &format!("said-{n}"));
    wait_for("the answer", || {
        let rows = host.turns(session);
        let [.., asked, answer] = rows.as_slice() else {
            return false;
        };
        asked["text"] == said.as_str() && answer["role"] == "assistant" && rests(host, session)
    });
}

fn rests(host: &Host, session: &str) -> bool {
    ["done", "idle"].contains(&host.state(session).as_str())
}

struct Bench {
    host: Host,
    path: String,
}

impl Bench {
    /// The chat as a phone opens it.
    fn open(&self, headers: &[(&str, &str)]) -> (Duration, Fetched) {
        let began = Instant::now();
        let got = fetch(&self.host, "", "GET", &self.path, headers, b"");
        (began.elapsed(), got)
    }

    /// What the tools of working agents do all the time: a request that is no read.
    fn write_elsewhere(&self) {
        fetch(&self.host, "", "POST", "/tools/run", &[], b"{}");
    }

    /// Opens the chat [`OPENINGS`] times, each after `before`, and says how it went.
    fn measure(
        &self,
        what: &str,
        status: u16,
        headers: &[(&str, &str)],
        mut before: impl FnMut(usize),
    ) {
        let mut took = Vec::new();
        let mut bytes = 0;
        for n in 0..OPENINGS {
            before(n);
            let (elapsed, got) = self.open(headers);
            assert_eq!(got.status, status, "{what}: {}", got.text());
            let packed = if status == 200 && headers.contains(&GZIP) {
                "gzip"
            } else {
                ""
            };
            assert_eq!(got.header("content-encoding"), packed, "{what}");
            took.push(elapsed.as_secs_f64() * 1_000.0);
            bytes = got.body.len();
        }
        took.sort_by(f64::total_cmp);
        let at = |share: usize| took[(took.len() * share / 100).min(took.len() - 1)];
        println!(
            "PERF {what}: p50 {:.2} ms, p95 {:.2} ms, {bytes} bytes",
            at(50),
            at(95)
        );
    }
}

fn keep_a_week_of_turns(place: &Place) {
    use clarp_ports::kv::KeyValueEngine as _;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as usize;
    let turns: Vec<_> = (0..KEPT_TURNS)
        .map(|n| {
            let at_ms = now - 3_600_000 - n * 50_000;
            let agent = format!("agent-of-last-week-{}", n % KEPT_AGENTS);
            let used = json!({
                "tool": "claude", "at_ms": at_ms, "tokens_in": 120_000 + n, "tokens_out": 900,
                "cost_usd": 0.25, "agent_id": agent, "turn_id": format!("turn-{n}"),
            });
            let name = format!("{at_ms:013}-{agent}-{n}");
            (fixture_table("used"), name, Some(used.to_string().into()))
        })
        .collect();
    clarp_store_sqlite::SqliteKeyValue
        .open(&place.root.join("data/fleet.db"))
        .unwrap()
        .put_together(&turns)
        .unwrap();
}

#[test]
#[ignore = "a measurement: run it on a release build, with --nocapture"]
fn what_opening_a_chat_costs() {
    let place = Place::new("chat-open-latency");
    let host = place.start();
    let session = host.new_agent("Opened");
    for n in 0..OTHER_CHATS {
        host.new_agent(&format!("Other {n}"));
    }
    for n in 0..EXCHANGES {
        say(&host, &session, n);
    }
    host.kill();
    keep_a_week_of_turns(&place);

    let path =
        format!("/log?session={session}&limit=100&include_automated=1&include_tool_details=0");
    let bench = Bench {
        host: place.start(),
        path,
    };
    wait_for("the chat after the restart", || {
        bench.host.turns(&session).len() >= EXCHANGES * 2 && rests(&bench.host, &session)
    });
    let gzip = [GZIP];

    bench.measure("opened again, nothing written", 200, &gzip, |_| {});
    bench.measure("opened again after a write elsewhere", 200, &gzip, |_| {
        bench.write_elsewhere();
    });
    bench.measure("the same, not packed", 200, &[], |_| {
        bench.write_elsewhere();
    });
    let etag = bench.open(&[]).1.header("etag").to_owned();
    let held = [GZIP, ("If-None-Match", etag.as_str())];
    bench.measure("held already, after a write elsewhere", 304, &held, |_| {
        bench.write_elsewhere();
    });
    bench.measure("opened after something was said in it", 200, &gzip, |n| {
        say(&bench.host, &session, 1_000 + n);
    });

    // An app that comes to the front asks for the list of chats and for the open chat at once.
    let address = bench.host.address.clone();
    let list = std::cell::RefCell::new(None);
    bench.measure("opened while the list is made", 200, &gzip, |n| {
        if let Some(asked) = list.borrow_mut().take() {
            let asked: std::thread::JoinHandle<Fetched> = asked;
            assert_eq!(asked.join().unwrap().status, 200);
        }
        // A list that is not packed yet, and a page that is not made yet.
        say(&bench.host, &session, 2_000 + n);
        bench.write_elsewhere();
        let address = address.clone();
        *list.borrow_mut() = Some(std::thread::spawn(move || {
            fetch_at(&address, "", "GET", "/agents/snapshot", &[BROTLI], b"")
        }));
        std::thread::sleep(Duration::from_millis(3));
    });
    let last = list.borrow_mut().take().unwrap().join().unwrap();
    assert_eq!(last.header("content-encoding"), "br");
    println!("PERF the list, packed: {} bytes", last.body.len());
}
