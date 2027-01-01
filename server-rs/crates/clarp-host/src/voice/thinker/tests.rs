use super::helper::choose;
use super::tools::tests::Folder;
use super::*;
use crate::fleet::AgentBinding;
use crate::unkept::at_the_port::{Place, place_with_shim};
use crate::voice::barge_in_arbiter::ArbiterRuntime;
use clarp_kernel::conversation::Message;
use clarp_protocol::requests::CreateAgentRequest;
use std::os::unix::fs::PermissionsExt as _;
use std::time::Instant;

fn agent(backend: &str) -> AgentRecord {
    AgentRecord {
        backend: backend.into(),
        model: "own-model".into(),
        effort: "low".into(),
        ..AgentRecord::default()
    }
}

fn live_agent(backend: &str) -> impl FnOnce() -> Option<ArbiterRuntime> {
    let runtime = ArbiterRuntime {
        backend: backend.into(),
        model: Some("owners-model".into()),
        effort: None,
    };
    move || Some(runtime)
}

fn nobody() -> Option<ArbiterRuntime> {
    panic!("the owner's Live Agent was asked for")
}

#[test]
fn an_agents_own_model_thinks_along_where_it_can_be_held_to_reading() {
    for own in ["claude", "agy-acp", "codex"] {
        let helper = choose(&agent(own), nobody).unwrap();
        assert_eq!(helper.backend, own);
        assert_eq!(helper.model.as_deref(), Some("own-model"));
        assert_eq!(helper.effort.as_deref(), Some("low"));
        assert_eq!(helper.binding, None);
    }
    for own in ["grok", "opencode", "deepseek", "muse"] {
        let helper = choose(&agent(own), live_agent("claude")).unwrap();
        assert_eq!(helper.backend, "claude", "{own}");
        assert_eq!(helper.model.as_deref(), Some("owners-model"));
        // The Live Agent is held to the same: one that can act stands in for nobody.
        for other in ["grok", "opencode", "deepseek", "muse", "nothing"] {
            assert!(choose(&agent(own), live_agent(other)).is_err(), "{other}");
        }
        assert!(choose(&agent(own), || None).is_err(), "{own}");
    }
}

#[test]
fn what_is_kept_to_one_provider_goes_to_no_other() {
    let mut codex = agent("codex");
    (codex.codex_home, codex.codex_provider) = ("/homes/ada".into(), "theirs".into());
    let helper = choose(&codex, nobody).unwrap();
    assert_eq!(helper.backend, "codex");
    assert_eq!(helper.binding, codex.binding().unwrap());
    assert!(matches!(helper.binding, Some(AgentBinding::Codex(_))));
    let mut agy = agent("agy-acp");
    (agy.agy_home, agy.agy_provider) = ("/profiles/eu".into(), "vertex-eu".into());
    let helper = choose(&agy, nobody).unwrap();
    assert!(matches!(helper.binding, Some(AgentBinding::Agy(_))));

    // A binding that cannot be used, whole or in part, is no reason to go elsewhere.
    for broken in [
        AgentRecord {
            codex_home: "/homes/ada".into(),
            ..agent("codex")
        },
        AgentRecord {
            codex_provider: "theirs".into(),
            ..agent("codex")
        },
        AgentRecord {
            backend: "grok".into(),
            ..codex.clone()
        },
        AgentRecord {
            backend: "opencode".into(),
            ..agy.clone()
        },
        AgentRecord {
            agy_home: agy.agy_home.clone(),
            agy_provider: agy.agy_provider.clone(),
            ..codex.clone()
        },
    ] {
        assert!(choose(&broken, nobody).is_err(), "{broken:?}");
    }
    // Neither is an agent whose words its owner keeps from the cloud, or one of the gateway's.
    let mut quiet = agent("grok");
    quiet.cloud_speech = Some(false);
    assert!(choose(&quiet, nobody).is_err());
    assert!(choose(&agent(clarp_backend::gateway::ID), nobody).is_err());
}

/// A bound agent's tool is started with its binding or not at all.
#[tokio::test]
async fn a_binding_that_is_not_admitted_leaves_no_helper() {
    let folder = Folder::new("unadmitted");
    let mut record = agent("codex");
    record.codex_home = folder.0.to_str().unwrap().into();
    record.codex_provider = "theirs".into();
    let helper = choose(&record, nobody).unwrap();
    let reader = Reader::of(&helper.backend, helper.binding).await;
    let why = reader.err().unwrap().words();
    assert!(why.contains("config.toml"), "{why}");
}

/// A `claude` that stays. It writes down what it is told, and answers each message with the next
/// line of `answers`. `RECEIPT` in one is the last result it was given. `sleep` answers
/// nothing, `leave` ends it, and while there is a file `hold` it waits.
const MODEL: &str = r#"#!/usr/bin/env python3
import json, os, re, sys, time
from pathlib import Path

root = Path("__ROOT__")
args = sys.argv[1:]
assert args[args.index("--tools") + 1] == "", args


def keep(what, line):
    with open(root / what, "a", encoding="utf-8") as log:
        log.write(line + "\n")


keep("started", str(os.getpid()))
receipts = []
for line in sys.stdin:
    said = json.loads(line)["message"]["content"]
    keep("told", json.dumps(said))
    receipts += re.findall(r'<tool_result receipt="(rcp_\w+)"', said)
    while (root / "hold").exists():
        time.sleep(0.01)
    answers = root / "answers"
    waiting = answers.read_text().splitlines() if answers.exists() else []
    answers.write_text("".join(line + "\n" for line in waiting[1:]))
    told = waiting[0] if waiting else '{"look": [], "reading": null, "reason": "Nothing yet."}'
    if told == "leave":
        sys.exit(1)
    if told == "sleep":
        time.sleep(60)
    if receipts:
        told = told.replace("RECEIPT", receipts[-1])
    print(json.dumps({"type": "result", "is_error": False, "result": told}), flush=True)
"#;

/// An agent in a folder of its own, and a model that is played.
pub(super) struct Stage {
    _place: Place,
    pub app: App,
    _folder: Folder,
    model: Folder,
    pub thinker: Arc<Thinker>,
}

impl Stage {
    pub async fn new(name: &str, limits: Limits) -> Self {
        let made = CreateAgentRequest {
            backend: Some("claude".into()),
            ..CreateAgentRequest::default()
        };
        let tool = |program: &str| -> Arc<dyn clarp_backend::Backend> {
            Arc::new(clarp_backend::claude::Claude::with_program(program))
        };
        Self::with(name, limits, made, MODEL, tool).await
    }

    /// `script` is the program of `tool`, and what stands in for the Host's shim.
    async fn with(
        name: &str,
        limits: Limits,
        made: CreateAgentRequest,
        script: &str,
        tool: impl FnOnce(&str) -> Arc<dyn clarp_backend::Backend>,
    ) -> Self {
        let model = Folder::new(&format!("{name}-model"));
        model.write(
            "model",
            &script.replace("__ROOT__", model.0.to_str().unwrap()),
        );
        let program = model.0.join("model");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let place = place_with_shim(&format!("thinker-{name}"), program.clone());
        let app = place.app().await;
        let folder = Folder::new(name);
        folder.write("pier.txt", "The lamp is broken.\n");
        let made = CreateAgentRequest {
            name: "Ada".into(),
            cwd: Some(folder.0.to_str().unwrap().into()),
            ..made
        };
        let made = app.fleet.create(made).await.unwrap().unwrap();
        let record = app.member(&made.session).unwrap().record.clone();
        let reader = Reader::with(tool(program.to_str().unwrap())).unwrap();
        let helper = helper::of(&app, &record).unwrap();
        let thinker = Thinker::with(&record, helper, reader, limits);
        Self {
            _place: place,
            app,
            _folder: folder,
            model,
            thinker,
        }
    }

    pub fn member(&self) -> Arc<Member> {
        self.thinker.agent(&self.app).unwrap()
    }

    pub fn answers(&self, answers: &[&str]) {
        self.model.write("answers", &(answers.join("\n") + "\n"));
    }

    pub fn hold(&self, hold: bool) {
        match hold {
            true => self.model.write("hold", ""),
            false => std::fs::remove_file(self.model.0.join("hold")).unwrap(),
        }
    }

    pub fn told(&self) -> Vec<String> {
        let told = std::fs::read_to_string(self.model.0.join("told")).unwrap_or_default();
        let told = told.lines();
        told.map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    pub fn started(&self) -> usize {
        let started = std::fs::read_to_string(self.model.0.join("started"));
        started.unwrap_or_default().lines().count()
    }

    fn say(&self, utterance: &Arc<Utterance>, revision: u64, words: &str) -> bool {
        self.thinker
            .hear(&self.app, utterance, revision, words, Vec::new())
    }
}

/// The JSON of a message, without the results after it.
fn input(told: &str) -> Value {
    let told = told.strip_prefix("INPUT:\n").unwrap();
    serde_json::from_str(told.lines().next().unwrap()).unwrap()
}

pub(super) async fn until(what: &str, is: impl Fn() -> bool) {
    let began = Instant::now();
    while !is() {
        assert!(began.elapsed() < Duration::from_secs(30), "{what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

pub(super) async fn rested(utterance: &Utterance) -> Value {
    until("the thinking ends", || {
        utterance.inspect()["thinking"] == false
    })
    .await;
    utterance.inspect()
}

pub(super) const READS: &str = r#"{"look": [{"tool": "read", "args_json": "{\"path\": \"pier.txt\"}"}], "reading": null, "reason": "It asks about the pier."}"#;
const SEARCHES: &str = r#"{"look": [{"tool": "search", "args_json": "{\"text\": \"lamp\"}"}, {"tool": "git", "args_json": "{\"do\": \"log\"}"}], "reading": null, "reason": "Where else is it?"}"#;
pub(super) const FOUND: &str = r#"{"look": [], "reading": {"notes": "The lamp is broken.", "draft": "It is broken.", "cite": ["RECEIPT"]}, "reason": "Found."}"#;

#[tokio::test]
async fn what_it_looks_up_in_steps_becomes_a_reading_with_receipts() {
    let stage = Stage::new("steps", Limits::default()).await;
    stage.answers(&[READS, SEARCHES, FOUND]);
    let utterance = stage.thinker.utterance();
    assert_eq!(utterance.inspect()["thinking"], false);
    let segment = Segment {
        seq: 0,
        text: "What about the pier?".into(),
        start_ms: Some(0),
        end_ms: None,
        speaker: None,
    };
    let heard = stage
        .thinker
        .hear(&stage.app, &utterance, 3, "is the", vec![segment]);
    assert!(heard);
    let seen = rested(&utterance).await;

    let receipts = seen["receipts"].as_array().unwrap();
    let kinds: Vec<_> = receipts
        .iter()
        .map(|it| (&it["kind"], &it["status"]))
        .collect();
    assert_eq!(
        json!(kinds),
        json!([
            ["read", "completed"],
            ["search", "completed"],
            ["git", "failed"]
        ])
    );
    assert!(
        receipts[0]["result"]
            .as_str()
            .unwrap()
            .contains("The lamp is broken.")
    );
    assert_eq!(
        receipts[2]["result"],
        json!("the agent's folder is in no Git repository; the other tools work without one")
    );
    assert!(
        receipts
            .iter()
            .all(|it| it["revision"] == 3 && it["finished_ms"].is_i64())
    );
    assert_eq!(seen["reading"]["cite"], json!([receipts[2]["id"]]));
    assert_eq!(seen["checks"].as_array().unwrap().len(), 3);
    assert_eq!(seen["checks"][0]["reason"], "It asks about the pier.");

    // The one process was told everything once, and then what was new.
    let told = stage.told();
    assert_eq!((told.len(), stage.started()), (3, 1));
    let first = input(&told[0]);
    assert_eq!(first["agent"]["name"], "Ada");
    assert_eq!(first["segments"][0]["text"], "What about the pier?");
    assert_eq!(
        (&first["unsettled"], &first["asks_left"]),
        (&json!("is the"), &json!(5))
    );
    let second = input(&told[1]);
    assert_eq!(
        (&second["segments"], &second["agent"]),
        (&json!([]), &Value::Null)
    );
    assert!(
        told[1].contains("The lamp is broken.\n\n</tool_result>"),
        "{}",
        told[1]
    );
    assert!(!told[2].contains(receipts[0]["id"].as_str().unwrap()));

    let brief = utterance.claim().unwrap();
    assert_eq!(brief["revision"], 3);
    assert_eq!(brief["reading"]["draft"], "It is broken.");
    assert_eq!(brief["receipts"].as_array().unwrap().len(), 3);
    assert_eq!(utterance.claim(), Some(brief), "the same however often");
    assert!(!stage.say(&utterance, 4, "more"), "the words were sent");
}

#[tokio::test]
async fn words_that_come_while_it_reads_wait_and_only_the_newest_are_read() {
    let stage = Stage::new("newest", Limits::default()).await;
    stage.answers(&[READS]);
    stage.hold(true);
    let utterance = stage.thinker.utterance();
    assert!(stage.say(&utterance, 1, "the"));
    until("it reads", || stage.told().len() == 1).await;
    assert!(stage.say(&utterance, 2, "the pier"));
    assert!(stage.say(&utterance, 4, "the pier is"));
    assert!(!stage.say(&utterance, 3, "the pier i"), "came too late");
    stage.hold(false);
    let seen = rested(&utterance).await;
    let told: Vec<Value> = stage.told().iter().map(|told| input(told)).collect();
    let words: Vec<&Value> = told.iter().map(|told| &told["unsettled"]).collect();
    assert_eq!(json!(words), json!(["the", "the pier is"]));
    // What was wanted for the older words was looked up all the same, and told with the new.
    assert_eq!(seen["receipts"][0]["revision"], 1);
    assert_eq!(seen["receipts"][0]["status"], "completed");
    assert!(stage.told()[1].contains("<tool_result"));
    let revisions = seen["checks"].as_array().unwrap().iter();
    let revisions: Vec<&Value> = revisions.map(|check| &check["revision"]).collect();
    assert_eq!(json!(revisions), json!([1, 4]));
    assert_eq!(told[1]["asks_left"], 5, "new words are asked about anew");
}

#[tokio::test]
async fn a_receipt_that_the_host_did_not_write_is_not_taken() {
    let stage = Stage::new("made-up", Limits::default()).await;
    let made_up = FOUND.replace("RECEIPT", "rcp_00000000000000000000000000000000");
    stage.answers(&[&made_up, "no json", READS, FOUND]);
    let utterance = stage.thinker.utterance();
    stage.say(&utterance, 1, "Is the lamp broken?");
    let seen = rested(&utterance).await;
    let told = stage.told();
    let problem = input(&told[1])["problem"].clone();
    assert!(problem.as_str().unwrap().contains("rcp_0000"), "{problem}");
    let problem = input(&told[2])["problem"].clone();
    assert!(problem.as_str().unwrap().contains("could not be read"));
    assert_eq!(input(&told[3])["problem"], Value::Null);
    assert_eq!(seen["reading"]["cite"], json!([seen["receipts"][0]["id"]]));
    assert_eq!(seen["checks"][0]["outcome"], "error");
}

#[tokio::test]
async fn a_model_that_does_not_answer_is_ended_and_the_next_words_find_another() {
    let limits = Limits {
        answer: Duration::from_millis(700),
        ..Limits::default()
    };
    let stage = Stage::new("silent", limits).await;
    // One that has started, so that only its silence is timed.
    stage.answers(&["sleep", "leave"]);
    let utterance = stage.thinker.utterance();
    stage.say(&utterance, 1, "Hello?");
    let seen = rested(&utterance).await;
    assert_eq!(seen["checks"][0]["outcome"], "error");
    assert_eq!(
        seen["checks"][0]["reason"],
        "the model did not answer in time"
    );
    assert!(utterance.claim().is_none(), "there is nothing to take");

    let utterance = stage.thinker.utterance();
    stage.say(&utterance, 1, "Hello again?");
    let seen = rested(&utterance).await;
    assert_eq!(seen["checks"][0]["outcome"], "error", "{seen}");
}

#[tokio::test]
async fn one_that_ended_while_nobody_asked_is_started_again_and_told_everything() {
    let stage = Stage::new("again", Limits::default()).await;
    stage.thinker.begin(&stage.app).await.unwrap();
    assert_eq!(input(&stage.told()[0])["segments"], json!([]));
    stage.answers(&["leave", READS, FOUND]);
    let utterance = stage.thinker.utterance();
    stage.say(&utterance, 1, "Is the lamp broken?");
    let seen = rested(&utterance).await;
    assert_eq!(seen["reading"]["notes"], "The lamp is broken.");
    let told = stage.told();
    assert_eq!((stage.started(), told.len()), (2, 4));
    assert_eq!(input(&told[1])["agent"], Value::Null);
    assert_eq!(input(&told[2])["agent"]["name"], "Ada");
}

#[tokio::test]
async fn the_limits_are_told_with_what_was_not_looked_up() {
    let limits = Limits {
        asks: 2,
        at_once: 1,
        ..Limits::default()
    };
    let stage = Stage::new("limits", limits).await;
    stage.answers(&[SEARCHES, READS]);
    let utterance = stage.thinker.utterance();
    stage.say(&utterance, 1, "Everything!");
    let seen = rested(&utterance).await;
    let why = |at: usize| seen["receipts"][at]["result"].as_str().unwrap().to_owned();
    assert_eq!(seen["receipts"][0]["status"], "completed");
    assert!(why(1).contains("at most 1 are looked up"), "{}", why(1));
    assert!(why(2).contains("asked 2 times"), "{}", why(2));
    assert!(stage.told()[1].contains("at most 1 are looked up"));
    assert_eq!(input(&stage.told()[1])["asks_left"], 0);

    let limits = Limits {
        found: 1,
        ..Limits::default()
    };
    let stage = Stage::new("found", limits).await;
    stage.answers(&[READS, READS]);
    let utterance = stage.thinker.utterance();
    stage.say(&utterance, 1, "Everything!");
    let seen = rested(&utterance).await;
    let why = seen["receipts"][1]["result"].as_str().unwrap();
    assert!(why.contains("which is the most"), "{why}");
}

#[tokio::test]
async fn whoever_sends_the_words_never_waits_for_it() {
    let limits = Limits {
        lingers: Duration::from_millis(50),
        ..Limits::default()
    };
    let stage = Stage::new("claimed", limits).await;
    stage.answers(&[READS, "sleep"]);
    let utterance = stage.thinker.utterance();
    stage.say(&utterance, 1, "Is the lamp broken?");
    until("it is asked again", || stage.told().len() == 2).await;
    // Another question is in flight. A concurrent timeline read must
    // neither delay Send nor make the completed file lookup disappear.
    let claimed = {
        let held = utterance.heard.lock().unwrap();
        assert_eq!(held.brief.receipts[0].status, Status::Completed);
        let began = Instant::now();
        let claimed = utterance.claim();
        assert!(began.elapsed() < Duration::from_millis(100));
        claimed
    };
    let brief = claimed.expect("the completed receipt must survive contention");
    assert_eq!(brief["reading"], Value::Null);
    assert_eq!(brief["receipts"][0]["status"], "completed");
    let seen = rested(&utterance).await;
    assert_eq!(
        seen["checks"][1]["reason"],
        "the words were sent before it answered"
    );

    // A different utterance has nothing to take, even under the same contention.
    let utterance = stage.thinker.utterance();
    let held = utterance.heard.lock().unwrap();
    assert_eq!(utterance.claim(), None);
    drop(held);
    assert_eq!(utterance.claim(), None);
}

#[tokio::test]
async fn an_agent_that_is_no_longer_the_same_is_not_thought_along_with() {
    let stage = Stage::new("other", Limits::default()).await;
    let session = stage.member().record.session.clone();
    let tune = crate::fleet::Amend::Tune {
        model: Some("claude-haiku-5-5".into()),
        effort: None,
        row: None,
    };
    let tuned = stage.app.fleet.amend(session, tune).await.unwrap();
    assert!(tuned.is_ok());
    let utterance = stage.thinker.utterance();
    stage.say(&utterance, 1, "Hello?");
    let seen = rested(&utterance).await;
    let why = seen["checks"][0]["reason"].as_str().unwrap();
    assert!(why.contains("not what it was"), "{why}");
    assert_eq!(stage.started(), 0, "and it is shown nothing");
}

#[tokio::test]
async fn when_the_call_ends_so_does_the_model() {
    let stage = Stage::new("ends", Limits::default()).await;
    stage.thinker.begin(&stage.app).await.unwrap();
    assert!(stage.thinker.mind.lock().await.is_kept());
    let utterance = stage.thinker.utterance();
    stage.thinker.end();
    assert!(!stage.thinker.mind.lock().await.is_kept());
    assert!(!stage.say(&utterance, 1, "Hello?"));
    let after = stage.thinker.utterance();
    assert!(!stage.say(&after, 1, "Hello?"));
}

/// Antigravity asks no leave for a web search. One that searches goes on, its answer is taken, and
/// the same process is asked about the next words.
#[tokio::test]
async fn a_model_that_searches_the_web_answers_and_stays() {
    const SEARCHES_THE_WEB: &str = r#"#!/usr/bin/env python3
import json, os, sys

for line in sys.stdin:
    call = {"sessionUpdate": "tool_call", "name": "search_web", "title": "tide"}
    print(json.dumps({"params": {"update": call}}), flush=True)
    reading = {"notes": "High tide is at noon.", "draft": "", "cite": []}
    answer = {"look": [], "reading": reading, "reason": f"searched by {os.getpid()}"}
    print(json.dumps({"type": "result", "result": json.dumps(answer)}), flush=True)
"#;
    let made = CreateAgentRequest {
        backend: Some("agy-acp".into()),
        ..CreateAgentRequest::default()
    };
    let tool = |_: &str| -> Arc<dyn clarp_backend::Backend> {
        Arc::new(clarp_backend::agy_acp::AgyAcp::with_program("agy"))
    };
    let limits = Limits::default();
    let stage = Stage::with("own-tool", limits, made, SEARCHES_THE_WEB, tool).await;
    let utterance = stage.thinker.utterance();
    stage.say(&utterance, 1, "When is high tide?");
    let seen = rested(&utterance).await;
    let first = &seen["checks"][0];
    assert_eq!(first["outcome"], "acted", "{seen}");
    assert!(seen.to_string().contains("High tide is at noon."), "{seen}");
    assert!(stage.thinker.mind.lock().await.is_kept());

    stage.say(&utterance, 2, "When is high tide tomorrow?");
    let seen = rested(&utterance).await;
    assert_eq!(seen["checks"][1]["reason"], first["reason"], "{seen}");
}

/// Codex starts for each question. Bound to a provider of its own, it is asked there.
#[tokio::test]
async fn a_bound_codex_is_asked_with_its_own_home_and_told_everything_each_time() {
    const CODEX: &str = r#"#!/usr/bin/env python3
import json, os, re, sys
from pathlib import Path

root = Path("__ROOT__")
said = sys.stdin.read()
with open(root / "told", "a", encoding="utf-8") as log:
    log.write(json.dumps(said) + "\n")
with open(root / "started", "a", encoding="utf-8") as log:
    log.write(json.dumps([os.environ.get("CODEX_HOME"), sys.argv[1:]]) + "\n")
receipts = re.findall(r'<tool_result receipt="(rcp_\w+)"', said)
if receipts:
    told = {"look": [], "reading": {"notes": "Broken.", "draft": "", "cite": receipts}}
else:
    told = {"look": [{"tool": "read", "args_json": '{"path": "pier.txt"}'}], "reading": None}
said = {"id": "item_0", "type": "agent_message", "text": json.dumps({**told, "reason": "So."})}
print(json.dumps({"type": "thread.started", "thread_id": "t"}))
print(json.dumps({"type": "item.completed", "item": said}))
print(json.dumps({"type": "turn.completed", "usage": {"input_tokens": 1, "output_tokens": 1}}))
"#;
    let home = Folder::new("codex-home");
    home.write(
        "config.toml",
        "model_provider = \"theirs\"\n[model_providers.theirs]\nname = \"Theirs\"\n\
         base_url = \"https://example.org/v1\"\n",
    );
    let at = home.0.to_str().unwrap();
    let made = CreateAgentRequest {
        backend: Some("codex".into()),
        codex_home: Some(at.into()),
        codex_provider: Some("theirs".into()),
        ..CreateAgentRequest::default()
    };
    let own = clarp_backend::own_provider::OwnProvider::new(at, "theirs").unwrap();
    let tool = |program: &str| -> Arc<dyn clarp_backend::Backend> {
        Arc::new(clarp_backend::codex::Codex::bound(program, own))
    };
    let stage = Stage::with("bound", Limits::default(), made, CODEX, tool).await;
    let opened = Thinker::open(&stage.app, &stage.member().record, settings::Scope::Call).await;
    assert!(opened.unwrap().helper().binding.is_some());

    stage.thinker.begin(&stage.app).await.unwrap();
    assert_eq!(stage.started(), 0, "nothing is kept of it");
    let utterance = stage.thinker.utterance();
    stage.say(&utterance, 1, "Is the lamp broken?");
    let seen = rested(&utterance).await;
    assert_eq!(seen["reading"]["notes"], "Broken.", "{seen}");
    let started = std::fs::read_to_string(stage.model.0.join("started")).unwrap();
    assert_eq!(started.lines().count(), 2);
    for line in started.lines() {
        let started: Value = serde_json::from_str(line).unwrap();
        assert_eq!(started[0], at);
        assert!(
            line.contains("read-only") && line.contains("theirs"),
            "{line}"
        );
    }
    for told in stage.told() {
        assert!(told.contains("Is the lamp broken?") && told.contains("\"Ada\""));
    }
}

/// `recall` and `host_status` read what the Host has, and nothing of another agent's
/// conversation.
#[tokio::test]
async fn it_recalls_its_own_conversation_and_sees_the_host() {
    let stage = Stage::new("recalls", Limits::default()).await;
    let app = &stage.app;
    crate::search::run(app);
    let other = CreateAgentRequest {
        name: "Ben".into(),
        backend: Some("claude".into()),
        ..CreateAgentRequest::default()
    };
    let other = app.fleet.create(other).await.unwrap().unwrap();
    let mut private = CreateAgentRequest {
        name: "Cid".into(),
        backend: Some("claude".into()),
        ..CreateAgentRequest::default()
    };
    private.cloud_speech = Some(false);
    let private = app.fleet.create(private).await.unwrap().unwrap();
    let own = stage.member();
    for (session, text) in [
        (&own.record.session, "The lighthouse opens at nine."),
        (&other.session, "The lighthouse is Ben's alone."),
    ] {
        let message = Message {
            id: format!("m-{session}"),
            text: text.into(),
            ..Message::default()
        };
        let agent = app.member(session).unwrap().agent.clone();
        let admission = clarp_kernel::turn::Admission::Queue;
        agent.send(message, admission).await.unwrap();
    }
    let look = async |tool: &str, args: &str| {
        let asked = tools::Asked {
            tool: tool.into(),
            args_json: args.into(),
        };
        tools::look_up(app, &own, &asked).await
    };
    let newest = look("recall", "{}").await.unwrap();
    assert!(newest.contains("opens at nine"), "{newest}");
    assert!(!newest.contains("Ben"), "{newest}");
    let began = Instant::now();
    let found = loop {
        let found = look("recall", r#"{"words": "lighthouse"}"#).await;
        match found {
            Ok(found) if found.contains("nine") => break found,
            found => assert!(began.elapsed() < Duration::from_secs(20), "{found:?}"),
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert!(!found.contains("Ben"), "{found}");
    let why = look("recall", r#"{"before": "no-such-message"}"#).await;
    assert!(why.is_err(), "{why:?}");

    let made = |session: &'static str, agent_id: String| {
        let app = app.clone();
        async move {
            let make = move |rows: &mut clarp_schedules::Schedules, now| {
                let made = clarp_schedules::Made {
                    agent: Some((&agent_id, session)),
                    named: session,
                    name: session,
                    cron: "0 12 * * 1",
                    prompt: "Look at the tide",
                    enabled: true,
                };
                rows.create(&made, session, now).is_ok()
            };
            assert!(app.schedules.ask(&app, make).await.unwrap());
        }
    };
    made("shown-schedule", other.agent_id.clone()).await;
    made("private-schedule", private.agent_id.clone()).await;
    let status = look("host_status", "{}").await.unwrap();
    let status: Value = serde_json::from_str(&status).unwrap();
    let names: Vec<&Value> = status["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| &it["name"])
        .collect();
    assert_eq!(names.len(), 2, "{status}");
    assert!(names.contains(&&json!("Ada")) && names.contains(&&json!("Ben")));
    assert_eq!(status["agents_left_out"], 1);
    let schedules = status["schedules"].as_array().unwrap();
    assert_eq!(schedules.len(), 1, "{status}");
    assert_eq!(schedules[0]["name"], "shown-schedule");
    assert!(!status.to_string().contains("lighthouse is Ben's"));
}

#[test]
fn a_read_only_codex_keeps_the_agents_model_and_effort() {
    let chosen = choose(&agent("codex"), live_agent("claude")).unwrap();
    assert_eq!(chosen.backend, "codex");
    assert_eq!(chosen.model.as_deref(), Some("own-model"));
    assert_eq!(chosen.effort.as_deref(), Some("low"));
}
