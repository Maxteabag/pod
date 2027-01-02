//! What the tests of the organizations share: organizations on this computer's loopback, and a
//! Host of its own whose agents ask through its routes and its tools as themselves.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, header};
use clarp_kernel::conversation::{Entry, Message};
use clarp_kernel::turn::Admission;
use clarp_kernel::turn_identity::{KEY_BYTES, Standing, TURN_ENV, make};
use clarp_ports::clock::Clock as _;
use clarp_protocol::requests::CreateAgentRequest;
use serde_json::{Value, json};
use tower::ServiceExt as _;

use crate::agent::TerminalLease;
use crate::edge::{App, own_ask};
use crate::fleet::{AgentRecord, Member};
use crate::pairing::{Paired, Scope};
use crate::tools::{On, ToolCall};
use crate::unkept::at_the_port::{Place, place};

#[path = "../../tests/orgs/server.rs"]
mod server;
pub(crate) use server::{Broken, OrgServer, Received, Says};

/// What the organizations' contract has written down in this folder, by the names of its files:
/// what a server is asked, and what it answers and tells. None, in a tree that does not have the
/// records yet.
pub(crate) fn records(folder: &str) -> Vec<(String, Value)> {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../contract/org/fixtures");
    let Ok(files) = std::fs::read_dir(fixtures.join(folder)) else {
        return Vec::new();
    };
    let paths = files.map(|file| file.unwrap().path());
    let paths = paths.filter(|path| path.extension().is_some_and(|kind| kind == "json"));
    let read = |path: PathBuf| {
        let name = path.file_stem().unwrap().to_str().unwrap().to_owned();
        (
            name,
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap(),
        )
    };
    let records: Vec<_> = paths.map(read).collect();
    assert!(!records.is_empty(), "{folder}");
    records
}

/// What a photo of [`photo`] says beside its picture.
pub(crate) const TAKEN_AT: &str = "taken at home";

/// A photo as a telephone takes it: red on its left and blue on its right, with a note of how it
/// was held (`1`: upright, `6`: it is to be turned to the right by a quarter) and of where it was
/// taken.
pub(crate) fn photo(width: u32, height: u32, held: u8) -> Vec<u8> {
    let halves = image::RgbImage::from_fn(width, height, |x, _| {
        image::Rgb(if x < width / 2 {
            [220, 20, 20]
        } else {
            [20, 20, 220]
        })
    });
    let mut jpeg = std::io::Cursor::new(Vec::new());
    halves
        .write_to(&mut jpeg, image::ImageFormat::Jpeg)
        .unwrap();
    let jpeg = jpeg.into_inner();
    let mut note = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0".to_vec();
    note.extend([held, 0, 0, 0, 0, 0, 0]);
    note.extend(TAKEN_AT.as_bytes());
    let length = u16::try_from(note.len() + 2).unwrap().to_be_bytes();
    [&jpeg[..2], b"\xff\xe1", &length, &note, &jpeg[2..]].concat()
}

/// A folder of its own for one test, gone with it.
pub(crate) struct Scratch(PathBuf);

impl Scratch {
    pub(crate) fn new(name: &str) -> Self {
        let folder = format!("clarp-org-{name}-{}", crate::ids::hex(8));
        let folder = std::env::temp_dir().join(folder);
        std::fs::create_dir_all(&folder).unwrap();
        Self(folder)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What the turns of a test's Host are signed with.
const KEY: [u8; KEY_BYTES] = [7; KEY_BYTES];

/// A Host that keeps its memberships in a folder of its own.
pub(crate) struct Host {
    pub(crate) app: App,
    pub(crate) data: Scratch,
    /// The token of one turn of each agent that asked something, with the agent's id, by session.
    turns: tokio::sync::Mutex<HashMap<String, (String, String)>>,
    /// A terminal at each agent, while the turns that begin run.
    terminals: tokio::sync::Mutex<Option<Vec<TerminalLease>>>,
    place: Place,
}

/// What a tool printed.
#[derive(Debug)]
pub(crate) struct Printed {
    pub(crate) exit: i32,
    /// The JSON on standard output, where that is what it holds.
    pub(crate) out: Value,
    pub(crate) said: String,
    pub(crate) err: String,
}

impl Host {
    /// `name` is the test's own: two that run at once must not share one.
    pub(crate) async fn new(name: &str) -> Self {
        // Many of them run at once, each with its books and its connections. A Host does the same
        // when it starts.
        crate::process::raise_nofile_limit();
        let place = place(name);
        let app = place.app().await;
        let data = Scratch::new(name);
        app.org.open(data.path()).unwrap();
        let hex: String = KEY.iter().map(|byte| format!("{byte:02x}")).collect();
        let key = json!({ "key": hex }).to_string().into_bytes();
        let (kind, named) = (crate::turn_identity::KIND, crate::turn_identity::KEY);
        app.fleet
            .keep(kind, named.to_string(), Some(key))
            .await
            .unwrap();
        Self {
            app,
            data,
            turns: tokio::sync::Mutex::default(),
            terminals: tokio::sync::Mutex::default(),
            place,
        }
    }

    /// The next start of this Host, which goes on with nothing yet. Its agents open when that is
    /// begun, and where it `breaks`, none of them can be opened.
    pub(crate) fn starts_again(&self, breaks: bool) -> (App, crate::fleet::Unopened) {
        let (fleet, unopened) = self.place.again(breaks);
        let mut app = self.app.clone();
        app.fleet = fleet;
        app.share_links = Arc::default();
        (app, unopened)
    }

    /// Time goes by for this Host.
    pub(crate) fn passes(&self, ms: i64) {
        self.place.clock.advance_ms(ms);
    }

    /// Sets this Host's clock to the time it is. It stands still in between.
    pub(crate) fn sets_its_clock(&self) {
        let clock = &self.place.clock;
        clock.advance_ms(crate::org::members::now_ms() - clock.now_ms());
    }

    /// Has the owner join as this person, who belongs to the organization already.
    pub(crate) async fn joins(&self, org: &OrgServer, person: &str) -> Value {
        let asked = json!({ "url": org.url, "token": org.sign_in(person) });
        let (status, said) = self.asks(Method::POST, "/orgs", asked).await;
        assert_eq!(status, 201, "{said}");
        said["org"].clone()
    }

    /// Changes the policy of an organization this Host has joined, and waits until it goes by it.
    pub(crate) async fn goes_by(
        &self,
        org: &OrgServer,
        change: impl FnOnce(&mut serde_json::Map<String, Value>),
    ) {
        org.policy(change);
        let joined = self.app.org.members().into_iter();
        let member = joined
            .into_iter()
            .find(|member| member.joined().url == org.url)
            .unwrap();
        until("the policy", async || {
            member.look_now();
            member.state.revision() == org.revision()
        })
        .await;
    }

    /// A new agent, which works for this organization or for the owner alone.
    pub(crate) async fn agent(&self, name: &str, org_id: Option<&str>) -> AgentRecord {
        self.agent_with(name, org_id, "claude").await
    }

    pub(crate) async fn agent_with(
        &self,
        name: &str,
        org_id: Option<&str>,
        backend: &str,
    ) -> AgentRecord {
        let asked = CreateAgentRequest {
            name: name.to_string(),
            backend: Some(backend.to_string()),
            org_id: org_id.map(str::to_string),
            ..CreateAgentRequest::default()
        };
        let record = self.app.fleet.create(asked).await.unwrap().unwrap();
        if let Some(open) = self.terminals.lock().await.as_mut() {
            let member = self.app.member(&record.session).unwrap();
            open.push(member.agent.open_terminal().await.unwrap());
        }
        record
    }

    /// An agent as it is known now.
    pub(crate) fn record(&self, session: &str) -> AgentRecord {
        self.app.member(session).unwrap().record.clone()
    }

    /// The owner asks one of the Host's routes.
    pub(crate) async fn asks(&self, method: Method, path: &str, body: Value) -> (u16, Value) {
        let body = (!body.is_null()).then_some(body);
        own_ask(&self.app, &ToolCall::default(), true, method, path, body).await
    }

    /// An agent asks it, in a turn of its own.
    pub(crate) async fn agent_asks(
        &self,
        session: &str,
        method: Method,
        path: &str,
        body: Value,
    ) -> (u16, Value) {
        let body = (!body.is_null()).then_some(body);
        let call = self.call_of(session, &[]).await;
        own_ask(&self.app, &call, false, method, path, body).await
    }

    /// What was written to this agent in its own conversation, whole. Of what is for the agent alone
    /// the log shows its owner that there is such a note, and not what it says.
    pub(crate) async fn told(&self, session: &str) -> String {
        let agent = self.app.member(session).unwrap().agent.clone();
        let mut told = Vec::new();
        for shown in self.log(session).await {
            let id = shown["id"].as_str().unwrap().to_owned();
            if let Some(Entry::Message(message)) = agent.row(id).await.unwrap().map(|row| row.entry)
            {
                told.push(message.text);
            }
        }
        told.join("\n")
    }

    /// What its owner sees of this agent's conversation.
    pub(crate) async fn log(&self, session: &str) -> Vec<Value> {
        let log = format!("/log?session={session}");
        let log = done(self.asks(Method::GET, &log, Value::Null).await);
        log["turns"].as_array().unwrap().clone()
    }

    /// The quiet lines of the Host's that stand there, with what each says in both languages. Why a
    /// turn failed is a row of its own, and every turn does here, where no tool runs it.
    pub(crate) async fn lines(&self, session: &str) -> Vec<(String, Value)> {
        let mut log = self.log(session).await;
        log.retain(|row| row["origin"] == "system" && row["said"].is_object());
        let text = |row: &Value| row["text"].as_str().unwrap().to_owned();
        log.iter()
            .map(|row| (text(row), row["said"].clone()))
            .collect()
    }

    /// The owner says this to an agent, and the turn it gets for that is over: at once, since
    /// there is no tool here that would run it. Its chat stays as it is then.
    pub(crate) async fn tells(&self, session: &str, text: &str) {
        let said = json!({ "session": session, "text": text });
        done(self.asks(Method::POST, "/send", said).await);
        let log = format!("/log?session={session}");
        until("the turn to be over", async || {
            let log = done(self.asks(Method::GET, &log, Value::Null).await);
            let mut said = log["turns"].as_array().unwrap().iter();
            said.any(|one| one["text"] == text && one["turn"]["ended_at_ms"].is_number())
        })
        .await;
    }

    /// `pod-admin` with these words: from a turn of this agent's, or by the owner (`""`).
    pub(crate) async fn admin(&self, session: &str, words: &[&str]) -> Printed {
        self.tool(session, "pod-admin", words).await
    }

    pub(crate) async fn tool(&self, session: &str, tool: &str, words: &[&str]) -> Printed {
        let owner = session.is_empty();
        let mut call = match owner {
            true => called(words),
            false => self.call_of(session, words).await,
        };
        call.tool = tool.to_string();
        let (began, mut before) = (Instant::now(), On::default());
        let done = loop {
            let done = crate::tools::run(&self.app, &call, owner).await;
            if done.again_ms.is_some() {
                tokio::time::sleep(Duration::from_millis(20)).await;
                continue;
            }
            let Some(on) = done.on else {
                break done;
            };
            // It goes on, as the program does that an agent runs.
            before.stdout.push_str(&on.stdout);
            before.stderr.push_str(&on.stderr);
            call.argv = on.argv;
            let so_far = i64::try_from(began.elapsed().as_millis()).unwrap();
            call.started_ms = self.app.clock.now_ms() - so_far;
        };
        let said = before.stdout + &done.stdout;
        Printed {
            exit: done.exit,
            out: serde_json::from_str(&said).unwrap_or(Value::Null),
            said,
            err: before.stderr + &done.stderr,
        }
    }

    /// Asks as a tool that cannot say whose turn it is.
    pub(crate) async fn nobody_asks(
        &self,
        method: Method,
        path: &str,
        body: Value,
    ) -> (u16, Value) {
        let body = (!body.is_null()).then_some(body);
        own_ask(&self.app, &ToolCall::default(), false, method, path, body).await
    }

    /// A phone that this agent pairs, and that nobody has said yet is its user's.
    pub(crate) async fn pairs_a_phone(&self, session: &str) -> Paired {
        let (fleet, by) = (&self.app.fleet, Some(format!("agent:{session}")));
        let code = fleet.issue_for("Phone".to_owned(), Scope::Full, 60, by);
        let code = code.await.unwrap().unwrap().code;
        let phone = fleet.exchange(code, String::new()).await;
        phone.unwrap().unwrap()
    }

    /// An app on this phone asks it, as one does over the network. `is_used`: an agent has it do so.
    pub(crate) async fn phone_asks(
        &self,
        phone: &Paired,
        is_used: bool,
        (method, path, body): (Method, &str, &Value),
    ) -> (u16, Value) {
        let mut app = self.app.clone();
        // A Host without a token of its owner's takes everybody for them.
        let mut config = (*app.config).clone();
        config.auth_token = "sandbox-owner-token".to_owned();
        app.config = Arc::new(config);
        // Of a body whose length is not told, nothing is read.
        let body = body.to_string();
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::AUTHORIZATION, format!("Bearer {}", phone.token))
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::CONTENT_LENGTH, body.len());
        if is_used {
            request = request.header("x-pod-agent-action", "1");
        }
        let request = request.body(Body::from(body)).unwrap();
        let answer = crate::edge::router(app).oneshot(request).await.unwrap();
        let status = answer.status().as_u16();
        let said = to_bytes(answer.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&said).unwrap_or_default())
    }

    async fn call_of(&self, session: &str, words: &[&str]) -> ToolCall {
        let mut call = called(words);
        call.env
            .insert(TURN_ENV.to_string(), self.turn_of(session).await);
        call.env
            .insert(clarp_backend::SESSION_ENV.to_string(), session.to_string());
        call
    }

    /// The turns that begin from now on run until [`Self::turns_end`]: whoever asks in one that its
    /// user wrote to it in is working on their word. A terminal is open at each agent, and a turn
    /// waits for that before its tool is started, so there need be none here.
    pub(crate) async fn turns_run(&self) {
        self.turns.lock().await.clear();
        let mut open = Vec::new();
        for member in &self.app.fleet.directory().members {
            open.push(member.agent.open_terminal().await.unwrap());
        }
        *self.terminals.lock().await = Some(open);
    }

    /// The turns that run come to their end.
    pub(crate) async fn turns_end(&self) {
        *self.terminals.lock().await = None;
        let turns: Vec<_> = self.turns.lock().await.values().cloned().collect();
        for (agent_id, token) in turns {
            let claim = clarp_kernel::turn_identity::read(&KEY, &token).unwrap();
            let directory = self.app.fleet.directory();
            if let Some(member) = directory.by_id(&agent_id) {
                Self::comes_to(member, claim.turn, false).await;
            }
        }
    }

    /// Has what this agent asks from now on come from the turn that this message of its chat began.
    pub(crate) async fn works_on(&self, session: &str, message_id: &str) {
        let member = self.app.member(session).unwrap();
        let turn = self.turn_of_message(&member, message_id).await;
        self.turns.lock().await.insert(session.to_string(), turn);
    }

    /// The token of a turn of this agent's. That turn is over at once, since there is no tool here
    /// that would run it ([`Self::turns_run`]); for some days its token still says whose it was.
    pub(crate) async fn turn_of(&self, session: &str) -> String {
        let mut turns = self.turns.lock().await;
        let member = self.app.member(session);
        // Another agent may have the session since.
        let is_its = |id: &str| member.as_ref().is_none_or(|it| it.record.agent_id == id);
        if let Some((agent_id, token)) = turns.get(session)
            && is_its(agent_id)
        {
            return token.clone();
        }
        let member = member.unwrap();
        let message = Message {
            id: format!("u-{}", crate::ids::hex(8)),
            text: "Begin.".to_string(),
            ..Message::default()
        };
        let (agent_id, token) = self.turn_begun_by(&member, message).await;
        turns.insert(session.to_string(), (agent_id, token.clone()));
        token
    }

    /// Its owner writes to this agent, which is at work on that from here on.
    pub(crate) async fn is_told_to(&self, session: &str) {
        self.turns_run().await;
        let member = self.app.member(session).unwrap();
        let message = Message {
            id: format!("u-{}", crate::ids::hex(8)),
            text: "Do it.".to_owned(),
            in_person: true,
            ..Message::default()
        };
        self.began(session, &member, message).await;
    }

    /// Has what this agent asks from now on come from a turn that this message began.
    pub(crate) async fn began(&self, session: &str, member: &Member, message: Message) {
        let turn = self.turn_begun_by(member, message).await;
        self.turns.lock().await.insert(session.to_string(), turn);
    }

    /// The agent's id, and the token of the turn.
    async fn turn_begun_by(&self, member: &Member, message: Message) -> (String, String) {
        let id = message.id.clone();
        member.agent.send(message, Admission::Queue).await.unwrap();
        self.turn_of_message(member, &id).await
    }

    /// The agent's id and the token of the turn that this message of its chat began, once that
    /// turn runs, or is over where none runs.
    async fn turn_of_message(&self, member: &Member, message_id: &str) -> (String, String) {
        let number = async || {
            let row = member.agent.row(message_id.to_owned()).await.unwrap();
            row.and_then(|row| row.turn_number)
        };
        until("the turn of the message", async || number().await.is_some()).await;
        let turn = number().await.unwrap();
        let runs = self.terminals.lock().await.is_some();
        Self::comes_to(member, turn, runs).await;
        let agent_id = member.record.agent_id.clone();
        let token = make(&KEY, &agent_id, turn);
        (agent_id, token)
    }

    /// Waits until this turn runs, or is over.
    async fn comes_to(member: &Member, turn: u64, runs: bool) {
        let what = match runs {
            true => "the turn to run",
            false => "the turn to be over",
        };
        until(what, async || {
            let standing = member.agent.standing(turn).await.unwrap();
            match runs {
                true => standing == Standing::Live,
                false => matches!(standing, Standing::Ended { .. }),
            }
        })
        .await;
    }
}

/// What a request that was carried out answered.
pub(crate) fn done((status, said): (u16, Value)) -> Value {
    assert!((200..300).contains(&status), "{status} {said}");
    said
}

fn called(words: &[&str]) -> ToolCall {
    ToolCall {
        tool: "pod-admin".to_string(),
        argv: words.iter().map(ToString::to_string).collect(),
        ..ToolCall::default()
    }
}

/// How long a test waits for something: long enough for a computer that runs many of them at once.
pub(crate) const PATIENCE: Duration = Duration::from_secs(60);

/// Waits until this holds. Fails where it does not in good time.
pub(crate) async fn until(what: &str, holds: impl AsyncFn() -> bool) {
    let began = Instant::now();
    while !holds().await {
        assert!(began.elapsed() < PATIENCE, "waited for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Lets everything that was set going come to its end, for a test that shows that nothing came
/// of it.
pub(crate) async fn settled() {
    tokio::time::sleep(Duration::from_millis(300)).await;
}
