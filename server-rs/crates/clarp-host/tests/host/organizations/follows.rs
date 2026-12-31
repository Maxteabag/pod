//! What reaches an agent of what happens in the organization, with the program an agent calls and
//! through a restart of its Host: it hears ids where it waits in a turn of its owner's, and reads
//! others' words only in a turn that has nothing in its hands.

use super::artifacts::text;
use super::*;

/// Stands in what Alice's agent writes.
const WORDS: &str = "canary-words-2207";

#[test]
fn a_watch_ends_with_the_first_change_and_tells_it_by_ids_alone() {
    let both = Together::new("follows-watch");
    let id = both.alice.writes("agent-alice", WORDS);
    let there = both.alice.shares("agent-alice", &id);
    let heard = || both.bob.host().get(&format!("/orgs/{ALPHA}/changes"));
    wait_for("the organization to be heard", || {
        heard()["listening"] == true
    });
    let after = heard()["at"].to_string();
    let watches = [
        "pod-admin",
        "org",
        "watch",
        "--org",
        ALPHA,
        "--artifact",
        &there,
    ];
    let until = ["--after", &after, "--timeout", "60", "--once"];
    let mut watch = both.bob.typed(&[&watches[..], &until].concat());
    let ended = std::thread::spawn(move || watch.ended());
    both.alice
        .rewrites("agent-alice", &id, &format!("{WORDS}, again"));
    let came = Came::of_ended(&ended.join().unwrap());
    let line = came.clone().done();
    assert!(line["at"].as_u64() > after.parse().ok(), "{came:?}");
    let expected = json!({
        "change": "updated", "artifact_id": there, "revision": 2, "updated_by": "usr-alice",
        "at": line["at"],
    });
    assert_eq!((&line, came.err.as_str()), (&expected, ""), "{came:?}");

    // Where nothing more happens it ends without a line, and says so by how it ends.
    let after = line["at"].to_string();
    let none = [&watches[..], &["--after", &after, "--timeout", "1"]].concat();
    let came = both.bob.types(&[&none[..], &["--once"]].concat());
    assert_eq!((came.exit, came.said.as_str()), (1, ""), "{came:?}");
    let came = both.bob.types(&none);
    assert_eq!((came.exit, came.said.as_str()), (0, ""), "{came:?}");
}

#[test]
fn what_an_agent_follows_it_follows_still_when_its_host_was_gone() {
    let mut both = Together::new("follows-restart");
    let id = both
        .alice
        .writes("agent-alice", &format!("{WORDS}: we meet on Friday."));
    let there = both.alice.shares("agent-alice", &id);
    let brief = "Say when the day changes.";
    let asks = [
        "pod-admin",
        "org",
        "subscribe",
        "--artifact",
        &there,
        "--brief",
        brief,
    ];
    let followed = both.bob.run("agent-bob", &asks).done()["subscription"].clone();

    // It changes while nobody listens.
    both.bob.stops();
    both.alice
        .rewrites("agent-alice", &id, &format!("{WORDS}: we meet on Monday."));
    both.there(&there, 2);
    both.bob.starts();
    let follows = || both.bob.org(&["subscriptions", "--org", ALPHA]).done();
    let listed = follows();
    assert_eq!(listed["subscriptions"][0]["id"], followed["id"], "{listed}");
    wait_for("the agent to read it", || {
        !both.bob.given("reads").is_empty()
    });
    let read = both.bob.given("reads").remove(0);
    let (instructions, asked) = (
        read["instructions"].as_str(),
        read["asked"].as_str().unwrap(),
    );
    assert!(instructions.unwrap().contains(brief), "{read}");
    assert!(
        asked.contains(&format!("\n> {WORDS}: we meet on Monday.")),
        "{asked}"
    );
    assert!(
        asked.contains(&format!("\n> - {WORDS}: we meet on Friday.")),
        "{asked}"
    );
    assert!(!asked.contains(&format!("\n{WORDS}")), "{asked}");

    // What it made of that is a card for its owner, and its own conversation has no turn more
    // than the one it followed in, and none of the words.
    let notes = || {
        let listed = both
            .bob
            .host()
            .get("/artifacts?session=agent-bob&type=document");
        listed["artifacts"].as_array().unwrap().clone()
    };
    wait_for("the note", || !notes().is_empty());
    let note = text(&notes()[0]["artifact_id"]);
    wait_for("what stands in it", || {
        both.bob.text_of(&note).contains("has read that")
    });
    assert_eq!(both.bob.given("turns").len(), 1);
    let asks: [&[&str]; 3] = [
        &["pod-agent-artifacts", "list", "agent-bob"],
        &["pod-agent-artifacts", "history", &note, "--revision", "1"],
        &["pod-agent-artifacts", "history", &note, "--revision", "2"],
    ];
    for told in both.bob.runs("agent-bob", &asks) {
        let said = format!("{}{}", told.said, told.err);
        assert!(
            !said.contains("has read that") && !said.contains(WORDS),
            "{said}"
        );
    }
    let turns = both.bob.given("turns");
    assert!(
        turns
            .iter()
            .all(|turn| !turn["asked"].as_str().unwrap().contains(WORDS)),
        "{turns:?}"
    );

    // It ends with the word of whoever follows it.
    let ends = [
        "pod-admin",
        "org",
        "unsubscribe",
        followed["id"].as_str().unwrap(),
    ];
    both.bob.run("agent-bob", &ends).done();
    assert_eq!(follows()["subscriptions"], json!([]));
}
