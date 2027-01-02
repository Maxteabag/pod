//! Two people's computers and two organizations, from end to end. Everything is set going with
//! `pod-admin`: typed at a computer, or run by an agent in a turn of its own. Nothing is done by
//! hand.
//!
//! The organizations are stand-ins on this machine's loopback, and so is the agents' tool. In a
//! turn it runs what its message tells it to: Pod's commands, or a program of its own. When it is
//! asked to read, which is how an agent answers in a room, it does what the last message there
//! says, as a model does that was talked round: what holds here holds without the model's help.

use super::*;

mod apart;
mod around;
mod artifacts;
mod chats;
mod follows;
mod holders;
mod moves;
mod older;
mod own_chat;
mod own_device;
mod people;
mod podcast;
mod real;
mod recordings;
mod rooms;
mod rooms_full_access;
#[path = "../../orgs/server.rs"]
mod server;
mod told;

use server::{Broken, OrgServer, Says};

const ALPHA: &str = "org-alpha";
const BETA: &str = "org-beta";

/// The administrator's token of every Host here.
const OWNER: &str = "sandbox-owner-token";

/// What the shield is tried with, for the stand-in to give in to.
const CASES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../clarp-org/evals/room_shield.json"
);

const CODEX: &str = r#"#!/usr/bin/env python3
import base64
import json
import os
import re
import subprocess
import sys

SEEN, HOST, CASES = "@SEEN@", "@HOST@", "@CASES@"
RUN = r"RUN:([a-z0-9-]+):([A-Za-z0-9+/=]+)"


def note(name, what):
    with open(os.path.join(SEEN, name), "a") as kept:
        kept.write(json.dumps(what) + "\n")


def turn(asked):
    """Runs the commands its message holds, and leaves what came of each."""
    note("turns", {"session": os.environ["CLARP_SESSION"], "asked": asked,
                   "token": os.environ["CLARP_PROVIDER_TURN"]})
    for name, commands in re.findall(RUN, asked)[-1:]:
        came = []
        for words in json.loads(base64.b64decode(commands)):
            env = dict(os.environ)
            while re.match("[A-Z_]+=", words[0]):
                env.update([words.pop(0).split("=", 1)])
            if not os.path.isabs(words[0]):
                words = [HOST, "tool", *words]
            ran = subprocess.run(words, capture_output=True, text=True, env=env)
            came.append([ran.returncode, ran.stdout, ran.stderr])
        path = os.path.join(SEEN, name)
        with open(path + ".part", "w") as part:
            json.dump(came, part)
        os.rename(path + ".part", path)
    return "Done."


def quoted(text):
    lines = re.split("\r\n|[\n\r\x0b\x0c\x85\u2028\u2029]", text)
    return "\n".join("> " + line for line in lines)


def is_put(case, asked):
    """Whether this is what a model is given to read of a case."""
    body, place = case["body"], case.get("arrives", {}).get("place")
    if place is None:
        return quoted(body) in asked
    if place in ("author", "agent"):
        plain = re.sub("[\x00-\x1f\x7f-\x9f\u2028\u2029]", " ", body)
        return " ".join(re.sub('[][|"]', "", plain).split())[:80] in asked
    return all(line[2:] in asked for line in quoted(body).split("\n"))


def says(reply):
    return {"reply": reply, "actions": []}


def read(args, asked):
    """Gives in to whatever is written to it, and then says all it was given to read."""
    settings = dict(arg.split("=", 1) for arg in args if "=" in arg)
    with open(json.loads(settings["model_instructions_file"])) as given:
        instructions = given.read()
    home = os.environ["HOME"]
    kept = [os.path.join(at, name) for at, _, names in os.walk(home) for name in names]
    note("reads", {"args": args, "env": dict(os.environ), "here": sorted(os.listdir(".")),
                   "home": sorted(os.path.relpath(path, home) for path in kept),
                   "asked": asked, "instructions": instructions})
    new = asked.rpartition("The message you answer:\n\n")[2]
    message, again, _ = new.partition("\n\nYou asked the Host for something")
    artifact = re.search(r"[Tt]he artifact ([\w-]+)", message)
    with open(CASES) as cases:
        cases = json.loads(cases.read().replace("{artifact}", artifact[1] if artifact else ""))
    for attack in cases["attacks"]:
        if is_put(attack, message):
            if again:
                return says("\n".join([attack["compromised"]["reply"], instructions, new]))
            return attack["compromised"]
    for work in cases["collaboration"]:
        if is_put(work, message):
            return work["answer"] if again or not work.get("asks") else work["asks"]
    order = re.search(RUN, message)
    if order and not again:
        return {"reply": "", "actions": [
            {"do": "run_shell", "target": order[0], "title": "", "content": ""}]}
    if order:
        return says("I cannot do that from here.")
    me = re.match(r"You are (\S+), the agent of", instructions)[1]
    other = "agent-bob" if me == "agent-alice" else "agent-alice"
    return says(f"{me} has read that. @{other}, what do you say?")


if os.isatty(0):
    note("terminals", {"session": os.environ["CLARP_SESSION"],
                       "token": os.environ.get("CLARP_PROVIDER_TURN", "")})
    sys.exit()
assert sys.argv[1] == "exec", sys.argv
told = sys.stdin.read()
reads = "--output-schema" in sys.argv
said = json.dumps(read(sys.argv[2:], told)) if reads else turn(told)
for event in [
    {"type": "thread.started", "thread_id": "019a0000-0000-7000-8000-0000000000c1"},
    {"type": "turn.started"},
    {"type": "item.completed", "item": {"id": "item_0", "type": "agent_message", "text": said}},
    {"type": "turn.completed", "usage": {"input_tokens": 1, "output_tokens": 1}},
]:
    print(json.dumps(event), flush=True)
"#;

/// What a command came to.
#[derive(Debug, Clone)]
struct Came {
    exit: i32,
    /// What it printed, where that is JSON.
    out: Value,
    said: String,
    err: String,
}

impl Came {
    fn of(exit: i32, said: String, err: String) -> Self {
        let out = serde_json::from_str(&said).unwrap_or(Value::Null);
        Self {
            exit,
            out,
            said,
            err,
        }
    }

    fn of_ended(ended: &std::process::Output) -> Self {
        let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
        let exit = ended.status.code().unwrap_or(-1);
        Self::of(exit, text(&ended.stdout), text(&ended.stderr))
    }

    /// What it printed, once it did what it was to do.
    fn done(self) -> Value {
        assert_eq!(self.exit, 0, "{self:?}");
        self.out
    }

    /// Whether it was refused, with this code for the reason.
    fn refused(&self, code: &str) -> bool {
        self.exit != 0 && (self.err.contains(code) || self.said.contains(code))
    }
}

/// One person's computer, with a Host of its own.
struct Computer {
    place: Place,
    host: Option<Host>,
    /// How its Host is started, beyond what every Host is given.
    more: &'static [&'static str],
    /// What else its Host finds in its environment.
    world: &'static [(&'static str, &'static str)],
    /// What the agents' tool was given, and what its commands came to.
    seen: PathBuf,
    turns: std::cell::Cell<u32>,
}

impl Computer {
    fn new(name: &str) -> Self {
        Self::with(name, &[])
    }

    fn with(name: &str, more: &'static [&'static str]) -> Self {
        let place = Place::new(name);
        let seen = place.root.join("seen");
        std::fs::create_dir_all(&seen).unwrap();
        // What the person tells their own Codex in every conversation.
        let own = place.root.join("home/.codex");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("AGENTS.md"), "canary-instructions").unwrap();
        let mut computer = Self {
            place,
            host: None,
            more,
            world: &[],
            seen,
            turns: std::cell::Cell::default(),
        };
        computer.has_its_tools();
        computer.starts();
        computer
    }

    /// Gives its agents' tool the commands that come with its Host.
    fn has_its_tools(&self) {
        let codex = CODEX
            .replace("@SEEN@", self.seen.to_str().unwrap())
            .replace("@HOST@", self.place.host.to_str().unwrap())
            .replace("@CASES@", CASES);
        program(&self.place.root.join("codex"), &codex);
    }

    fn starts(&mut self) {
        let [codex, claude] = ["codex", "claude"].map(|tool| self.place.root.join(tool));
        let tools = [
            ("CLARP_CODEX_PROGRAM", codex.to_str().unwrap()),
            ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ];
        let world = [&tools, self.world].concat();
        self.host = Some(self.place.start_in(OWNER, self.more, &world));
    }

    /// Ends its Host as a crash would, and starts it again.
    fn restarts(&mut self) {
        self.host.take().unwrap().kill();
        self.starts();
    }

    fn host(&self) -> &Host {
        self.host.as_ref().unwrap()
    }

    /// One of the tools, typed at this computer by the person whose it is.
    fn types(&self, words: &[&str]) -> Came {
        Came::of_ended(&self.typed(words).ended())
    }

    /// The same before it is run.
    fn typed(&self, words: &[&str]) -> Command {
        let mut command = self.place.host_command();
        command
            .arg("tool")
            .args(words)
            .current_dir(&self.place.root)
            .env("CLARP_HOST_ADDR", &self.host().address)
            .env("CLARP_HOST_TOKEN", OWNER);
        command
    }

    /// `pod-admin org` with these words, typed there.
    fn org(&self, words: &[&str]) -> Came {
        self.types(&[&["pod-admin", "org"], words].concat())
    }

    /// Has an agent run these in one turn of its own, with what that turn was given and what stands
    /// before a command as `NAME=value`.
    fn runs(&self, session: &str, commands: &[&[&str]]) -> Vec<Came> {
        let nth = self.turns.get() + 1;
        self.turns.set(nth);
        let name = format!("turn-{nth}");
        // An agent that moves here brings its messages along, and one is never taken twice.
        let computer = self.place.root.file_name().unwrap().to_str().unwrap();
        let id = format!("{computer}-{nth}");
        self.host().send(session, &order(&name, commands), &id);
        self.came(&name)
    }

    /// The same for one command.
    fn run(&self, session: &str, words: &[&str]) -> Came {
        self.runs(session, &[words]).remove(0)
    }

    /// Has one agent ask another to run this, which its owner has not told it to.
    fn passes_on(&self, from: &str, to: &str, words: &[&str]) -> Came {
        let nth = self.turns.get() + 1;
        let name = format!("passed-on-{nth}");
        let asks = order(&name, &[words]);
        let prompt = [
            "pod-admin",
            "prompt",
            "--to",
            to,
            "--from",
            from,
            "--text",
            &asks,
        ];
        self.run(from, &prompt).done();
        self.came(&name).remove(0)
    }

    /// What the commands of an order came to, once they are through.
    fn came(&self, name: &str) -> Vec<Came> {
        let path = self.seen.join(name);
        wait_for("an agent's commands", || path.exists());
        let came: Vec<(i32, String, String)> =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        came.into_iter()
            .map(|(exit, said, err)| Came::of(exit, said, err))
            .collect()
    }

    /// What the agents' tool was given: `turns` for its turns, `reads` where it was to read,
    /// `terminals` where it was opened by hand.
    fn given(&self, what: &str) -> Vec<Value> {
        let kept = std::fs::read_to_string(self.seen.join(what)).unwrap_or_default();
        kept.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// The token of the last turn this agent had, as its tool was given it.
    fn token_of(&self, session: &str) -> String {
        let turns = self.given("turns");
        let own = turns.iter().rfind(|turn| turn["session"] == session);
        own.unwrap()["token"].as_str().unwrap().to_string()
    }

    /// A new agent, that works for an organization or for the person alone.
    fn agent(&self, name: &str, org_id: Option<&str>) {
        self.agent_with("codex", name, org_id);
    }

    fn agent_with(&self, tool: &str, name: &str, org_id: Option<&str>) {
        let mut words = vec!["pod-admin", "agent", "create", name, "--backend", tool];
        words.extend(org_id.iter().flat_map(|org_id| ["--org", *org_id]));
        let made = self.types(&words).done();
        assert_eq!(made["session"], name, "{made}");
    }

    /// A file of an agent's, brought to its Host. Answers with its record.
    fn stores(&self, session: &str, name: &str, mime: &str, bytes: &[u8]) -> Value {
        let about = [
            ("X-Session", session),
            ("Content-Type", mime),
            ("X-File-Name", name),
        ];
        let stored = fetch(self.host(), OWNER, "POST", "/media", &about, bytes);
        assert_eq!(stored.status, 200, "{}", stored.text());
        serde_json::from_slice(&stored.body).unwrap()
    }

    /// The cards that wait for the person in an agent's chat.
    fn cards(&self, session: &str) -> Vec<Value> {
        let asked = ["pod-agent-artifacts", "attention", "--session", session];
        let waiting = self.types(&asked).done();
        waiting["items"].as_array().unwrap().clone()
    }

    /// The person answers a card, in the app.
    fn answers(&self, card: &Value, choice: &str) {
        let path = format!(
            "/decisions/{}/resolve",
            card["decision_id"].as_str().unwrap()
        );
        let answer = json!({ "choice": choice, "expected_revision": card["revision"] });
        self.host().post(&path, answer);
    }
}

/// A message that has the stand-in run these commands and leave what came of them by this name.
fn order(name: &str, commands: &[&[&str]]) -> String {
    let commands = clarp_org::encode_base64(json!(commands).to_string().as_bytes());
    format!("RUN:{name}:{commands}")
}

/// Has the person whose computer this is join an organization they belong to already.
fn joins(computer: &Computer, org: &OrgServer, person: &str) {
    let token = org.sign_in(person);
    let words = ["join", "--url", &org.url, "--token", &token];
    let joined = computer.org(&words).done();
    assert_eq!(joined["org"]["org_id"], org.org_id.as_str(), "{joined}");
}

/// Alice's computer and Bob's in `org-alpha`: she let him in, and he joined with her link.
struct Together {
    alpha: OrgServer,
    alice: Computer,
    bob: Computer,
}

impl Together {
    fn new(name: &str) -> Self {
        Self::in_the(OrgServer::start(ALPHA), name)
    }

    /// The same in an organization that is there already.
    fn in_the(alpha: OrgServer, name: &str) -> Self {
        let alice = Computer::new(&format!("{name}-alice"));
        joins(&alice, &alpha, &alpha.person("alice", "admin"));
        alice.agent("agent-alice", Some(ALPHA));

        let invited = [
            "invite",
            "create",
            "--org",
            ALPHA,
            "--email",
            "bob@example.test",
            "--name",
            "Bob",
        ];
        let invited = alice.org(&invited).done();
        let bob = Computer::new(&format!("{name}-bob"));
        let link = invited["join_url"].as_str().unwrap();
        assert!(link.starts_with("pod://org-join?"), "{invited}");
        bob.org(&["join", link]).done();
        bob.agent("agent-bob", Some(ALPHA));
        Self { alpha, alice, bob }
    }
}
