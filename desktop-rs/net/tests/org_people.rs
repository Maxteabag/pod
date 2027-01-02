//! The calls about people and direct messages against a server that answers
//! with the organization's own wire examples, and only to what they ask.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use clarp_core::chat_key::UserId;
use clarp_core::org_client::{DirectFrom, DirectPost, DirectSetting, OrgAbilities, OrgFailure, ProfileChange, RoomId, SeatHistory, SeatState, Transcribe, Turn};
use clarp_net::org::{OrgHttpClient, OrgAccess};
use clarp_net::org_people::Sent;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

fn examples() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../core/tests/fixtures/org/people-v1")
}

#[derive(Clone, Debug)]
struct Asked {
    method: String,
    path: String,
    access: String,
    content_type: String,
    length: Option<usize>,
    /// The agent that asks for the person, and whose words led to it.
    agent: [String; 2],
    body: Vec<u8>,
}

struct Reply(u16, &'static str, Vec<u8>);

struct Org {
    base: String,
    asked: Arc<Mutex<Vec<Asked>>>,
}

impl Org {
    async fn start(answer: impl Fn(&Asked) -> Reply + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let asked: Arc<Mutex<Vec<Asked>>> = Arc::default();
        let (record, answer) = (asked.clone(), Arc::new(answer));
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let (record, answer) = (record.clone(), answer.clone());
                tokio::spawn(async move {
                    let mut stream = BufReader::new(socket);
                    let mut line = String::new();
                    if stream.read_line(&mut line).await.unwrap_or(0) == 0 {
                        return;
                    }
                    let mut words = line.split_whitespace().map(str::to_owned);
                    let mut request = Asked {
                        method: words.next().unwrap(),
                        path: words.next().unwrap(),
                        access: String::new(),
                        content_type: String::new(),
                        length: None,
                        agent: Default::default(),
                        body: Vec::new(),
                    };
                    loop {
                        line.clear();
                        if stream.read_line(&mut line).await.unwrap_or(0) == 0 || line == "\r\n" {
                            break;
                        }
                        let (name, value) = line.trim().split_once(':').unwrap();
                        let value = value.trim().to_owned();
                        match name.to_ascii_lowercase().as_str() {
                            "authorization" => request.access = value,
                            "content-type" => request.content_type = value,
                            "content-length" => request.length = value.parse().ok(),
                            "pod-by-agent" => request.agent[0] = value,
                            "pod-turn" => request.agent[1] = value,
                            "transfer-encoding" => panic!("the server is told how long it is"),
                            _ => {}
                        }
                    }
                    request.body.resize(request.length.unwrap_or(0), 0);
                    stream.read_exact(&mut request.body).await.unwrap();
                    record.lock().unwrap().push(request.clone());
                    let Reply(status, kind, body) = answer(&request);
                    let head = format!(
                        "HTTP/1.1 {status} test\r\nConnection: close\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\r\n",
                        body.len()
                    );
                    let socket = stream.get_mut();
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        Self { base, asked }
    }

    fn client(&self) -> OrgHttpClient {
        OrgHttpClient::new(self.base.clone(), "access-alice")
    }

    fn asked(&self) -> Vec<Asked> {
        self.asked.lock().unwrap().clone()
    }
}

/// Answers each request with the example that asks the same. When there are
/// several, `prefer` names the one that is meant.
async fn org(prefer: &'static [&'static str]) -> Org {
    Org::start(move |asked| {
        let mut found: Vec<(String, Value)> = std::fs::read_dir(examples())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|kind| kind == "json"))
            .map(|path| {
                let example: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
                (path.file_stem().unwrap().to_str().unwrap().to_owned(), example)
            })
            .filter(|(_, example)| {
                let request = &example["request"];
                let body = match (request.get("file"), request.get("body")) {
                    (Some(file), _) => std::fs::read(examples().join(file.as_str().unwrap())).unwrap() == asked.body,
                    (None, Some(body)) => serde_json::from_slice::<Value>(&asked.body).is_ok_and(|mut asked| {
                        // What the app makes has a name of its own. An example that is not about it leaves it out.
                        if body.get("client_artifact_id").is_none() && let Some(fields) = asked.as_object_mut() {
                            fields.remove("client_artifact_id");
                        }
                        &asked == body
                    }),
                    (None, None) => asked.body.is_empty(),
                };
                request["method"] == asked.method && address(request["path"].as_str().unwrap()) == address(&asked.path) && body
            })
            .collect();
        found.sort_by_key(|(name, _)| (!prefer.contains(&name.as_str()), name.clone()));
        let (_, example) = found.first().unwrap_or_else(|| panic!("no example asks {} {}", asked.method, asked.path));
        let response = &example["response"];
        Reply(response["status"].as_u64().unwrap() as u16, "application/json", response["body"].to_string().into_bytes())
    })
    .await
}

/// Path and query, read the way a server reads them. This one gives a list all
/// at once, and passes over how much of it is asked for at a time.
fn address(path: &str) -> (String, Vec<(String, String)>) {
    let url = url::Url::parse(&format!("http://server{path}")).unwrap();
    let asked = url.query_pairs().into_owned();
    (url.path().to_owned(), asked.filter(|(name, value)| (name.as_str(), value.as_str()) != ("limit", "200")).collect())
}

fn user(name: &str) -> UserId {
    UserId::new(&format!("usr_{name}")).unwrap()
}

fn room() -> RoomId {
    RoomId::new("room_alice_bob").unwrap()
}

/// What an upload said of its progress.
fn progress() -> (Sent, Arc<Mutex<Vec<u64>>>) {
    let told: Arc<Mutex<Vec<u64>>> = Arc::default();
    let record = told.clone();
    (Arc::new(move |sent| record.lock().unwrap().push(sent)), told)
}

#[tokio::test]
async fn a_member_reads_and_changes_their_profile() {
    let org = org(&["me", "me-patch"]).await;
    let client = org.client();
    let mine = client.my_profile().await.unwrap();
    assert_eq!((mine.member.name.as_str(), mine.member.revision), ("alice", 3));
    let change = ProfileChange { name: Some("alice".into()), bio: Some("Release planning".into()) };
    assert_eq!(client.change_profile(&change, 1).await.unwrap().member.revision, 2);
    let late = ProfileChange { bio: Some("Out of date".into()), ..ProfileChange::default() };
    let refused = client.change_profile(&late, 1).await.unwrap_err();
    assert!(refused.is("stale_revision"), "{refused:?}");
    assert_eq!(client.directory("ALI", None, 0).await.unwrap().members.len(), 1);
    assert_eq!(client.member_of(&user("alice")).await.unwrap().bio, "Release planning");
    assert!(client.my_devices().await.unwrap()[1].waits());
    assert!(client.approve_device("dev_alice_desktop").await.unwrap().approved);
    assert!(org.asked().iter().all(|asked| asked.access == "Bearer access-alice"));
}

/// The organization goes by which agent it was, whatever it is called, and by
/// whose words led to it. What one only reads, it reads as the person does.
#[tokio::test]
async fn what_an_agent_does_says_so() {
    let org = Org::start(|_| Reply(200, "application/json", b"{}".to_vec())).await;
    let person = org.client();
    let agents = [("agent-alice", Turn::Owner), ("Åse 100%", Turn::Other), ("agent-alice", Turn::Person)];
    for client in agents.map(|(agent, turn)| person.signed(agent, turn)).iter().chain([&person]) {
        client.let_host_act("hst_alice", false).await.unwrap();
        client.stop_room("room_alice_bob").await.unwrap();
        client.acting_hosts().await.unwrap();
    }
    let by = |method: &str| org.asked().into_iter().filter(|asked| asked.method == method).map(|asked| asked.agent).collect::<Vec<_>>();
    let named = [["agent-alice", "owner"], ["%C3%85se%20100%25", "other"], ["agent-alice", "person"], ["", ""]];
    assert_eq!((by("PATCH"), by("POST")), (named.map(|by| by.map(str::to_owned)).to_vec(), named.map(|by| by.map(str::to_owned)).to_vec()));
    assert_eq!(by("GET"), vec![<[String; 2]>::default(); 4]);
    for name in ["agent-invite-for-owner", "message-in-owners-name"] {
        let example: Value = serde_json::from_slice(&std::fs::read(examples().join(format!("{name}.json"))).unwrap()).unwrap();
        assert_eq!(example["request"]["headers"], json!({"Pod-By-Agent": named[0][0], "Pod-Turn": named[0][1]}), "{name}");
    }
}

/// It would take what such a one does for the person's own.
#[tokio::test]
async fn an_agent_that_the_organization_cannot_be_told_of_only_reads() {
    let org = Org::start(|_| Reply(200, "application/json", b"{}".to_vec())).await;
    let untold = org.client().only_reading();
    let note = examples().join("release-notes.txt");
    let refused = [
        untold.let_host_act("hst_alice", false).await,
        untold.upload_my_picture("image/png", vec![1], progress().0).await.map(drop),
        untold.upload_direct_file(&room(), "text/plain", &note, progress().0).await.map(drop),
        // It is not let off by being given its name again and then not.
        untold.signed("agent-alice", Turn::Owner).only_reading().let_host_act("hst_alice", true).await,
    ];
    assert!(refused.iter().all(|done| done.as_ref().is_err_and(|why| why.is("agents_may_not"))), "{refused:?}");
    assert_eq!(untold.stop_room("room_alice_bob").await.unwrap_err(), "You don’t let your agents do this.");
    assert!(org.asked().is_empty());
    untold.acting_hosts().await.unwrap();
    assert_eq!(org.asked().len(), 1, "what the person reads, it reads too");
}

/// Somebody new is not known there yet, and neither is what it goes by. The
/// person needs not ask.
#[tokio::test]
async fn an_agent_hears_first_whether_it_is_told_from_the_person() {
    for (card, told) in [(r#"{"capabilities": ["calls", "acts_by_agent"]}"#, true), (r#"{"capabilities": ["calls"]}"#, false)] {
        let org = Org::start(move |asked| match asked.path.as_str() {
            "/v1/peers/self/card" => Reply(200, "application/json", card.as_bytes().to_vec()),
            _ => Reply(200, "application/json", b"{}".to_vec()),
        }).await;
        let person = org.client();
        assert!(person.can_be_told().await.unwrap() && !person.only_reading().can_be_told().await.unwrap());
        assert!(org.asked().is_empty());
        let agent = person.signed("agent-alice", Turn::Owner);
        assert_eq!(agent.can_be_told().await.unwrap(), told);
        agent.join_invite("a code", "alice desktop", None, Some(2)).await.unwrap();
        let asked: Vec<_> = org.asked().into_iter().map(|asked| (asked.method, asked.path, asked.agent)).collect();
        let by = |names: [&str; 2]| names.map(str::to_owned);
        assert_eq!(asked, [
            ("GET".to_owned(), "/v1/peers/self/card".to_owned(), by(["", ""])),
            ("POST".to_owned(), "/v1/auth/join".to_owned(), by(["agent-alice", "owner"])),
        ]);
    }
    let gone = Org::start(|_| Reply(503, "application/json", b"{}".to_vec())).await;
    assert!(gone.client().signed("agent-alice", Turn::Owner).can_be_told().await.is_err(), "nobody knows");
}

/// A file says it as everything else does.
#[tokio::test]
async fn a_file_says_which_agent_sends_it() {
    let org = Org::start(|_| Reply(201, "application/json", br#"{"media_id": "med_note"}"#.to_vec())).await;
    let agent = org.client().signed("agent-alice", Turn::Other);
    let _ = agent.upload_my_picture("image/png", vec![1], progress().0).await;
    agent.upload_direct_file(&room(), "text/plain", &examples().join("release-notes.txt"), progress().0).await.unwrap();
    let said: Vec<_> = org.asked().into_iter().map(|asked| (asked.method, asked.agent)).collect();
    let by = ["agent-alice", "other"].map(str::to_owned);
    assert_eq!(said, [("PUT".to_owned(), by.clone()), ("POST".to_owned(), by)]);
}

#[tokio::test]
async fn a_picture_goes_as_it_is_with_its_type_and_its_length() {
    let org = org(&["me-avatar-put", "me-avatar-delete"]).await;
    let picture = std::fs::read(examples().join("avatar.png")).unwrap();
    let (sent, told) = progress();
    let mine = org.client().upload_my_picture("image/png", picture.clone(), sent).await.unwrap();
    assert_eq!(mine.member.picture.as_deref(), Some("3f9a1c20"));
    let asked = org.asked().remove(0);
    assert_eq!((asked.content_type.as_str(), asked.length), ("image/png", Some(picture.len())));
    assert!(asked.body == picture);
    assert_eq!(told.lock().unwrap().last(), Some(&(picture.len() as u64)));
    assert_eq!(org.client().remove_my_picture().await.unwrap().member.picture, None);
}

#[tokio::test]
async fn a_large_file_is_sent_piece_by_piece_and_again_whole_with_new_access() {
    let folder = std::env::temp_dir().join(format!("pod-people-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("large.bin");
    let bytes: Vec<u8> = (0..700_001_u32).map(|n| (n % 251) as u8).collect();
    std::fs::write(&file, &bytes).unwrap();
    let org = Org::start(|asked| match asked.access.as_str() {
        "Bearer access-new" => Reply(201, "application/json", br#"{"media_id": "med_large"}"#.to_vec()),
        _ => Reply(401, "application/json", b"{}".to_vec()),
    })
    .await;
    let client = org.client().renewing(Arc::new(|refused| {
        assert_eq!(refused, "access-alice");
        Box::pin(async { Ok::<_, OrgAccess>("access-new".to_owned()) })
    }));
    let (sent, told) = progress();
    let id = client.upload_direct_file(&room(), "application/octet-stream", &file, sent).await.unwrap();
    assert_eq!(id, "med_large");
    let asked = org.asked();
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[1].path, "/v1/media?room_id=room_alice_bob");
    assert!(asked[1].body == bytes, "every byte, in order");
    let told = told.lock().unwrap();
    assert!(told.len() > 10 && told.contains(&(bytes.len() as u64)), "{told:?}");
    std::fs::remove_dir_all(folder).unwrap();
}

#[tokio::test]
async fn a_chat_is_opened_read_and_written_in() {
    let org = org(&["dms-list", "dms-open", "message-post", "history-tail"]).await;
    let client = org.client();
    assert_eq!(client.direct_chats().await.unwrap()[0].unread, 1);
    assert_eq!(client.open_direct(&user("bob")).await.unwrap().room, room());
    assert!(client.direct_history(&room(), DirectFrom::Newest, 1).await.unwrap().more);
    let written = DirectPost { body: "Shall we ship on Friday?", agents: &[], artifacts: &[], client_id: "example-1", written_by: None };
    let message = client.post_direct(&room(), &written).await.unwrap();
    assert_eq!((message.id.as_str(), message.seq), ("msg_1", 1));
    assert_eq!(client.mark_read(&room(), 1).await.unwrap(), (1, 0));
    let quiet = [
        DirectSetting::MutedUntil(Some(1_767_229_200_000)),
        DirectSetting::Notify(false),
        DirectSetting::Ring(false),
        DirectSetting::Transcribe(Transcribe::Always),
    ];
    assert!(!client.change_direct(&room(), &quiet).await.unwrap().notify);
    assert_eq!(client.search_direct("FRIDAY", None, None, 0).await.unwrap().messages.len(), 1);
    let seat = client.invite_agent(&room(), "hst_alice", "agent-alice-2", SeatHistory::All).await.unwrap();
    assert_eq!(client.remove_seat(&room(), &seat.id).await.unwrap().state, SeatState::Removed);
    let name = || serde_json::from_slice::<Value>(&org.asked().last().unwrap().body).unwrap()["client_artifact_id"].clone();
    assert_eq!(client.publish_direct_file(&room(), "Release notes", "med_notes").await.unwrap(), "art_notes");
    let first = name();
    assert!(first.is_string(), "it has a name");
    client.publish_direct_file(&room(), "Release notes", "med_notes").await.unwrap();
    assert_eq!(name(), first, "asked for again, it is the same one");
    assert_eq!(client.direct_artifacts(&room(), "release").await.unwrap()[0].artifact_id, "art_notes");
}

#[tokio::test]
async fn a_server_that_is_away_is_told_from_one_that_says_no() {
    let closed = {
        let port = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
        OrgHttpClient::new(format!("http://{port}"), "access-alice")
    };
    assert_eq!(closed.direct_chats().await.unwrap_err(), OrgFailure::Unreachable);
    let (sent, _) = progress();
    assert_eq!(closed.upload_my_picture("image/png", vec![1], sent).await.unwrap_err(), OrgFailure::Unreachable);

    let answers = |status, kind, body: &'static str| async move {
        Org::start(move |_| Reply(status, kind, body.into())).await.client().direct_chats().await.unwrap_err()
    };
    assert_eq!(answers(200, "text/html", "<h1>Sign in to the hotel</h1>").await, OrgFailure::Unreachable);
    assert_eq!(answers(401, "application/json", "{}").await, OrgFailure::SignedOut);
    assert!(answers(503, "application/json", "{}").await.passes());
    let refused = answers(403, "application/json", r#"{"error": "device_not_approved"}"#).await;
    assert!(refused.is("device_not_approved") && !refused.passes());
}

/// A session from before this app said what kind of device it is on says it
/// with its next renewal, and that need not wait until the access runs out.
#[tokio::test]
async fn a_session_that_never_said_what_it_is_on_is_renewed_at_once() {
    let ask = |knows_after: bool| async move {
        let org = Org::start(move |asked| match asked.access.as_str() {
            "Bearer access-new" if knows_after => Reply(200, "application/json", br#"{"dms": []}"#.to_vec()),
            _ => Reply(403, "application/json", br#"{"error": "app_update_required"}"#.to_vec()),
        })
        .await;
        let renewals = Arc::new(Mutex::new(Vec::new()));
        let record = renewals.clone();
        let client = org.client().renewing(Arc::new(move |refused| {
            record.lock().unwrap().push(refused);
            Box::pin(async { Ok("access-new".to_owned()) })
        }));
        let answers = [client.direct_chats().await, client.direct_chats().await];
        let asked = org.asked().len();
        let renewals = renewals.lock().unwrap().clone();
        (answers.map(|answer| answer.map(|chats| chats.len())), asked, renewals)
    };
    let (answers, asked, renewals) = ask(true).await;
    assert_eq!((answers, asked, renewals), ([Ok(0), Ok(0)], 3, vec!["access-alice".to_owned()]));
    let (answers, asked, renewals) = ask(false).await;
    assert!(answers.iter().all(|answer| answer.as_ref().is_err_and(|failure| failure.is("app_update_required"))));
    assert_eq!((asked, renewals.len()), (3, 1), "asked again, it would say the same");
}

#[tokio::test]
async fn an_older_server_can_do_none_of_it() {
    let card = |status, body: Value| async move {
        let body = body.to_string();
        Org::start(move |asked| {
            assert_eq!(asked.path, "/v1/peers/self/card");
            Reply(status, "application/json", body.clone().into())
        })
        .await
        .client()
        .abilities()
        .await
    };
    assert_eq!(card(404, json!({})).await, Ok(OrgAbilities::default()));
    assert_eq!(card(200, json!({"capabilities": ["rooms"]})).await, Ok(OrgAbilities::default()));
    assert!(card(200, json!({"capabilities": ["direct_messages"]})).await.unwrap().direct_messages);
    assert!(card(503, json!({})).await.is_err(), "that is no answer");
}

#[tokio::test]
async fn a_picture_that_is_none_or_too_long_is_not_taken() {
    let fetch = |status: u16, body: Vec<u8>| async move {
        Org::start(move |asked| {
            assert_eq!(asked.path, "/v1/members/usr_alice/avatar?v=3f9a1c20");
            Reply(status, "image/jpeg", body.clone())
        })
        .await
        .client()
        .member_picture(&user("alice"), "3f9a1c20")
        .await
    };
    assert_eq!(fetch(200, b"jpeg".to_vec()).await.unwrap(), b"jpeg");
    assert!(fetch(404, br#"{"error": "avatar_not_found"}"#.to_vec()).await.unwrap_err().is("avatar_not_found"));
    assert!(fetch(200, vec![0; 5 * 1024 * 1024]).await.is_err());
}

/// Runs in a process of its own, whose output the next test reads.
#[tokio::test]
#[ignore = "started by what_a_person_asks_for_is_in_no_log"]
async fn asks_a_server_that_is_away() {
    let client = OrgHttpClient::new("http://127.0.0.1:9", "access-alice");
    let bob = user("bob");
    let _ = client.member_of(&bob).await;
    let _ = client.member_picture(&bob, "1").await;
    let _ = client.search_direct("marigold", Some(&room()), None, 0).await;
    let written = DirectPost { body: "marigold", agents: &["marigold".to_owned()], artifacts: &[], client_id: "example-1", written_by: None };
    let _ = client.post_direct(&room(), &written).await;
    let _ = client.upload_direct_file(&room(), "text/plain", &examples().join("release-notes.txt"), progress().0).await;
    let _ = client.upload_direct_file(&room(), "text/plain", Path::new("/no/such/marigold.txt"), progress().0).await;
}

#[test]
fn what_a_person_asks_for_is_in_no_log() {
    let run = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "asks_a_server_that_is_away", "--ignored", "--nocapture"])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&run.stderr).into_owned() + &String::from_utf8_lossy(&run.stdout);
    assert!(run.status.success(), "{said}");
    assert!(said.contains("Organization: "), "it says that something went wrong: {said}");
    for private in ["usr_bob", "marigold", "room_alice_bob", "access-alice"] {
        assert!(!said.contains(private), "{private}: {said}");
    }
}
