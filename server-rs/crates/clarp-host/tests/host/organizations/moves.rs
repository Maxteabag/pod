//! An agent of Alice's is moved from one of her computers to the other with `clarp-host import`, and
//! back. It goes on in its chats, follows what it followed and shares what it shared, and nobody in
//! the organization notices.

use super::*;

const AGENT: &str = "agent-alice";
const CHAT: &str = "room-two";

/// Alice's two computers, and her chat with Bob. Her agent lives on the old one.
struct Two {
    alpha: OrgServer,
    old: Computer,
    new: Computer,
    /// What the old one is known by at the organization.
    old_id: String,
}

impl Two {
    fn new(name: &str) -> Self {
        let alpha = OrgServer::start(ALPHA);
        let alice = alpha.person("alice", "admin");
        alpha.person("bob", "member");
        let old = Computer::new(&format!("{name}-old"));
        joins(&old, &alpha, &alice);
        old.agent(AGENT, Some(ALPHA));
        alpha.chat(CHAT, ["usr-alice", "usr-bob"]);
        let old_id = alpha.host_of(&alice);
        alpha.lets_in_from(CHAT, &alice, AGENT, &old_id, "new");
        let sits = [
            "room",
            "join",
            "--org",
            ALPHA,
            "--room",
            CHAT,
            "--session",
            AGENT,
        ];
        old.org(&sits).done();
        let new = Computer::new(&format!("{name}-new"));
        joins(&new, &alpha, &alice);
        Self {
            alpha,
            old,
            new,
            old_id,
        }
    }

    /// Bob asks her agent something, and it is answered once: by the one of the two that it lives
    /// on, which has read this much by then.
    fn is_asked(&self, question: &str) {
        let before = self.alpha.said_by(CHAT, AGENT).len();
        self.asks(question);
        wait_for("the answer", || {
            self.alpha.said_by(CHAT, AGENT).len() > before
        });
        assert_eq!(self.alpha.said_by(CHAT, AGENT).len(), before + 1);
    }

    fn asks(&self, question: &str) {
        self.alpha.say(
            CHAT,
            Says {
                person: "usr-bob",
                body: &format!("@{AGENT} {question}"),
                mentions: &[AGENT],
                ..Says::default()
            },
        );
    }

    /// How often the models of the two were given something to read.
    fn read(&self) -> (usize, usize) {
        (self.old.given("reads").len(), self.new.given("reads").len())
    }
}

/// Alice types `clarp-host import` at a computer, for her agent on the other one.
fn imports(at: &Computer, from: &Computer, more: &[&str]) -> String {
    let (here, there) = (&at.host().address, &from.host().address);
    let mut command = at.place.host_command();
    command
        .args([
            "import",
            "--from",
            there,
            "--host",
            here,
            "--session",
            AGENT,
        ])
        .args(more)
        .env("CLARP_SOURCE_TOKEN", OWNER)
        .env("CLARP_HOST_TOKEN", OWNER);
    let ended = command.ended();
    let (said, err) = (
        String::from_utf8(ended.stdout).unwrap(),
        String::from_utf8(ended.stderr).unwrap(),
    );
    assert!(ended.status.success(), "{said}{err}");
    said
}

#[test]
fn an_agent_goes_to_another_computer_and_back_with_all_it_has_in_an_organization() {
    let two = Two::new("moves-along");
    let (old, new) = (&two.old, &two.new);
    let id = old.writes(AGENT, "We meet on Friday.");
    let there = old.shares(AGENT, &id);
    let days = two.alpha.publish("usr-bob", "org", "Days", "One.");
    let follows = [
        "org",
        "subscribe",
        "--artifact",
        &days,
        "--brief",
        "Say when it changes.",
    ];
    old.run(AGENT, &[&["pod-admin"], &follows[..]].concat())
        .done();
    two.is_asked("when is it?");
    assert_eq!(two.read(), (1, 0));
    let all = "What it has in its organizations goes along: one room or chat it sits in, one thing it \
               follows and one shared artifact.";

    let said = imports(new, old, &[]);
    assert!(
        said.contains(all) && said.contains("It is resumed here."),
        "{said}"
    );
    two.is_asked("and where?");
    assert_eq!(two.read(), (1, 1));
    new.stands(&id, "live", 1);
    assert!(old.shown(&id)["org_sync"].is_null());
    new.rewrites(AGENT, &id, "We meet on Monday.");
    new.stands(&id, "live", 2);
    two.alpha.revise("usr-bob", &days, "Two.");
    wait_for("the change to be looked at", || two.read() == (1, 2));

    // Back again: the old one has what the others were given meanwhile, and goes on from there.
    let said = imports(new, old, &["--back"]);
    assert!(said.contains(all), "{said}");
    assert!(
        said.contains("is held here, and marked as moved back."),
        "{said}"
    );
    two.is_asked("are you there?");
    old.stands(&id, "live", 2);
    assert_eq!(old.text_of(&id), "We meet on Monday.");
    old.rewrites(AGENT, &id, "We meet on Tuesday.");
    old.stands(&id, "live", 3);
    assert!(new.shown(&id)["org_sync"].is_null());
    assert_eq!(two.read(), (2, 2));

    // And there once more, with the same command on the other computer.
    let said = imports(old, new, &["--back"]);
    assert!(said.contains(all), "{said}");
    two.is_asked("still there?");
    new.stands(&id, "live", 3);
    assert_eq!(new.text_of(&id), "We meet on Tuesday.");
    assert_eq!(two.read(), (2, 3));
    let texts = two.alpha.revisions(&there).into_iter();
    let texts: Vec<Value> = texts.map(|mut one| one["content"].take()).collect();
    let all = [
        "We meet on Friday.",
        "We meet on Monday.",
        "We meet on Tuesday.",
    ];
    assert_eq!(texts, all);
}

/// The old computer cannot reach the organization when its agent is moved, and is gone right after
/// that.
#[test]
fn where_the_old_computer_dies_in_the_middle_nothing_is_lost_and_nothing_answered_twice() {
    let mut two = Two::new("moves-dies");
    two.alpha.is_shut_to(&two.old_id, true);
    two.asks("when is it?");
    let said = imports(&two.new, &two.old, &[]);
    assert!(
        said.contains(&format!("({CHAT}) yet. The Host it was on goes on trying")),
        "{said}"
    );
    assert!(said.contains("It is resumed here."), "{said}");
    two.old.stops();
    two.asks("and where?");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        (two.alpha.said_by(CHAT, AGENT).len(), two.read()),
        (0, (0, 0))
    );

    // It starts again, and hands the place over. What was asked meanwhile is answered then.
    two.alpha.is_shut_to(&two.old_id, false);
    two.old.starts();
    let times = || {
        let read = two.new.given("reads");
        ["when is it?", "and where?"].map(|question| had_to_answer(&read, question))
    };
    wait_for("both to be read", || times() == [1, 1]);
    let has_answered = || two.alpha.said_by(CHAT, AGENT).len() == two.read().1;
    wait_for("its answer", has_answered);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(times(), [1, 1]);
    assert!(has_answered());
    assert_eq!(two.read().0, 0);
}

/// In how many of these a model had to answer this.
fn had_to_answer(read: &[Value], question: &str) -> usize {
    let its = format!("\n> @{AGENT} {question}");
    let has_to = |read: &&Value| {
        let asked = read["asked"].as_str().unwrap();
        let one = asked.rsplit_once("The message you answer:\n\n");
        asked.contains(&format!("| to you]{its}")) || one.is_some_and(|(_, one)| one.contains(&its))
    };
    read.iter().filter(has_to).count()
}
