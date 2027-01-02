//! Calls with a teammate: one that the person makes, several that come in, and
//! what the chat says of them afterwards. What carries the sound and the
//! pictures is a stage here, which does what the walk says
//! (`clarp_calls::fake`), and bob is the fake organization's.

use clarp_calls::{Ask, Heard, Picture, Them, Whose};
use slint::ComponentHandle;

use super::page::{focused, tab_to};
use super::things::{card, is_beside, is_open, reach};
use super::versions::text;
use super::*;
use crate::e2e::calls::stage as media;
use crate::platform::desktop::{self, set_shown};
use crate::{ArtifactPanelBridge, OrgBridge, PersonBridge, StageBridge};

const SAID: &str = "Shall we ship on Friday?";
const TRANSCRIPT: &str = "Call between alice and bob";
const PLAN: &str = "Friday plan";

fn bridge(window: &AppWindow) -> StageBridge<'_> {
    window.global::<StageBridge>()
}

/// One of the two does something about the newest call between them.
pub(super) fn does(who: &str, what: &str) -> Value {
    org_does("alpha", "call", json!({"by": who, "does": what}))["call"].clone()
}

/// The newest call as the organization has it.
fn kept() -> Value {
    org_does("alpha", "state", json!({}))["calls"].as_array().and_then(|calls| calls.last().cloned()).unwrap_or_default()
}

/// Both are let in, and hear each other.
pub(super) fn enter() {
    media().say(Heard::In);
    does("alice", "in");
    does("bob", "in");
    media().say(Heard::Them(Some(Them::default())));
    media().say(Heard::Levels { mine: 0.1, theirs: 0.45 });
}

pub(super) fn is_on_stage(window: &AppWindow) -> bool {
    window.get_surface() == "calls" && bridge(window).get_mode() == "person"
}

pub(super) fn talks(window: &AppWindow) -> bool {
    bridge(window).get_mode() == "person" && !bridge(window).get_over() && bridge(window).get_elapsed() != ""
}

/// A quiet line in the chat, by how it begins.
fn line(window: &AppWindow, begins: &str) -> bool {
    rows(window).iter().any(|row| row.author == "system" && words(row).starts_with(begins))
}

/// What the person would have heard: the ring tone and the notice.
fn heard() -> Vec<Value> {
    let log = std::env::var_os("CLARP_TEST_CALL_SOUNDS").and_then(|path| std::fs::read_to_string(path).ok()).unwrap_or_default();
    log.lines().filter_map(|line| serde_json::from_str(line).ok()).collect()
}

/// Whether the tone is what they heard last of the two.
fn tone() -> Option<bool> {
    heard().iter().rev().find_map(|sound| sound["ring"].as_bool())
}

/// What the organization was told about the sign, in order.
pub(super) fn signs() -> Vec<bool> {
    let about = |entry: &Value| entry["method"] == "POST" && entry["path"].as_str().is_some_and(|path| path.starts_with("/v1/calls/") && path.ends_with("/sign"));
    asked("alpha").iter().filter(|entry| about(entry)).map(|entry| entry["body"]["shown"] == true).collect()
}

fn answers() -> Vec<Value> {
    with_method("alpha", "PUT", "/v1/me/transcription-consent").into_iter().map(|entry| entry["body"].clone()).collect()
}

/// The label of something that is drawn.
fn says(id: &str) -> String {
    element(id).filter(|one| one.size().width > 0.0).and_then(|one| one.accessible_label()).unwrap_or_default().to_string()
}

fn picture(red: u8, blue: u8) -> Picture {
    let point = |column: u32, row: u32| [red, ((column + row) * 255 / 560) as u8, blue];
    Picture { width: 320, height: 240, points: (0..240).flat_map(|row| (0..320).flat_map(move |column| point(column, row))).collect() }
}

pub(super) fn rings(app: &App) -> String {
    rings_of(app, "bob")
}

fn rings_of(app: &App, user: &str) -> String {
    format!("call-ring:{}", app.name_for(&person("org-alpha", user)))
}

/// What the list of chats says of this person. None: they are not in it.
fn listed(app: &App, window: &AppWindow, user: &str) -> Option<String> {
    let name = app.name_for(&person("org-alpha", user));
    window.get_chats().iter().find(|row| row.session == name.as_str()).map(|row| row.preview.to_string())
}

pub(super) fn walk(out: &str) -> Vec<Stage> {
    let mut steps = vec![everybody(|_, _| {
        org_does("alpha", "call_rules", json!({"standing": {"bob": "always"}}));
    })];
    steps.extend(agents(out, 1));
    steps.extend(go("bob", "org-alpha", || Side::Person.chat()));
    for part in [makes(out), agrees(out), elsewhere(out), shows(out), ends(out), takes(out), forgets(out), instead(), misses(out), reads(out), is_asked(out), beside()] {
        steps.extend(part);
    }
    steps.extend(go("Rachel", "", || Side::Agent.chat()));
    steps.push(when("nothing of bob is left in the chat with an agent", |_, _| true, |_, window| {
        let pane = window.get_panes().iter().find(|pane| pane.active).unwrap_or_default();
        check(!pane.no_agent && !pane.can_call && !pane.backend.is_empty(), &format!("it is an agent's: {} {} {:?}", pane.no_agent, pane.can_call, pane.backend));
        check(drawn(&format!("pane-call:{}", pane.id)).is_none(), "nobody calls it from there");
    }));
    steps.extend(agents(out, 2));
    steps
}

/// How many calls of this kind the Host was told goodbye in.
fn hung_up(line: &str) -> usize {
    requests("WS", line).iter().filter(|entry| entry["closed"] == true).count()
}

const AGENT: &str = "/calls/ring/live";

fn dials(window: &AppWindow) {
    bridge(window).invoke_stage_action("dial".into(), "rachel".into());
}

fn agent_talks(window: &AppWindow) -> bool {
    bridge(window).get_mode() == "calls" && !bridge(window).get_busy() && bridge(window).get_caption() == "The tests are running."
}

/// An agent is called, and then Oracle: before a teammate was called in this
/// app, and after it.
fn agents(out: &str, round: usize) -> Vec<Stage> {
    let (out, later) = (out.to_owned(), out.to_owned());
    vec![
        when("the page with the calls has the agents", |app, window| {
            if window.get_surface() != "calls" {
                crate::commands::run(app, window, "calls");
            }
            window.get_surface() == "calls" && bridge(window).get_choices().iter().any(|agent| agent.session == "rachel")
        }, |_, window| {
            check(bridge(window).get_mode().is_empty(), "nobody is talked with");
            dials(window);
        }),
        when("an agent talks", |_, window| agent_talks(window), move |app, window| {
            let there: Vec<_> = bridge(window).get_people().iter().map(|agent| agent.session.to_string()).collect();
            check(there == ["rachel"], &format!("alone: {there:?}"));
            check(!app.people.borrow().is_in_call() && !bridge(window).get_asks() && drawn("call-sign:stage").is_none(), "nothing of a teammate's call is there");
            shot(&out, &format!("call-agent-{round}"));
            bridge(window).invoke_stage_action("end".into(), "".into());
        }),
        when("the Host was told goodbye", move |_, window| bridge(window).get_mode().is_empty() && !bridge(window).get_busy() && hung_up(AGENT) == round + usize::from(round > 1), |_, window| {
            check(bridge(window).get_problem().is_empty(), &format!("nothing is wrong: {:?}", bridge(window).get_problem()));
            bridge(window).invoke_stage_action("oracle".into(), "".into());
        }),
        when("Oracle talks", |_, window| bridge(window).get_mode() == "oracle" && bridge(window).get_caption() == "Who would you like to talk to?", move |_, window| {
            shot(&later, &format!("call-oracle-{round}"));
            bridge(window).invoke_stage_action("end".into(), "".into());
        }),
        when("and hangs up", move |_, window| bridge(window).get_mode().is_empty() && !bridge(window).get_busy() && hung_up("/oracle/v2") == round, |_, _| ctrl("1")),
        when("the chats are there", |_, window| window.get_surface() == "chats", |_, _| {}),
    ]
}

/// bob calls while an agent is talked with. There is one call at a time.
fn instead() -> Vec<Stage> {
    vec![
        when("an agent can be called", |app, window| {
            if window.get_surface() != "calls" {
                crate::commands::run(app, window, "calls");
            }
            window.get_surface() == "calls" && bridge(window).get_choices().iter().any(|agent| agent.session == "rachel")
        }, |_, window| dials(window)),
        when("it talks", |_, window| agent_talks(window), |_, _| {
            does("bob", "start");
        }),
        when("bob calls meanwhile", |app, _| drawn(&rings(app)).is_some(), |_, window| {
            check(tone() == Some(false), "no tone rings into the talk");
            check(agent_talks(window), "and the agent goes on");
            ctrl_alt("y");
        }),
        when("the agent makes room for bob", |_, window| is_on_stage(window) && hung_up(AGENT) == 2 && matches!(&media().asked()[..], [Ask::Join { .. }]), |_, _| enter()),
        when("they talk", |_, window| talks(window), |_, window| {
            let there: Vec<_> = bridge(window).get_people().iter().map(|person| person.name.to_string()).collect();
            check(there == ["bob"], &format!("bob alone is there: {there:?}"));
            dials(window);
        }),
        when("nobody else can be called now", |_, window| talks(window) && hung_up(AGENT) == 2, |_, window| {
            check(is_on_stage(window) && bridge(window).get_people().row_count() == 1, "the call stays as it was");
            let done = commanded("org.call.end", json!({}));
            check(done.is_ok(), &format!("nobody needs leave to end it: {done:?}"));
        }),
        when("the call is over, and the person is where they called the agent", |_, window| !is_on_stage(window) && window.get_surface() == "calls" && bridge(window).get_choices().iter().any(|agent| agent.session == "rachel"), |_, _| ctrl("1")),
        when("the chat with bob is there again", |app, window| window.get_surface() == "chats" && app.displays_teammate(&Side::Person.chat()), |app, _| app.focus_composer()),
    ]
}

/// The person calls bob by a key.
fn makes(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    vec![
        when("bob can be called", |app, window| {
            report().composer_focused && window.get_panes().iter().any(|pane| pane.active && pane.can_call) && !app.people.borrow().is_in_call()
        }, |app, _| {
            let pane = app.active_id();
            check(drawn(&format!("pane-call:{pane}")).is_some() && drawn(&format!("pane-video:{pane}")).is_some(), "the chat has a button for each kind of call");
            for (command, params) in [
                ("org.call.start", json!({"org_id": "org_alpha", "user_id": "usr_bob"})),
                ("ui.stage.stage_action", json!({"arg0": "call", "arg1": app.name_for(&Side::Person.chat())})),
                ("shortcut.call-person", json!({})),
            ] {
                let done = commanded(command, params);
                check(is_refused(&done) && media().engines() == 0, &format!("an agent calls nobody by {command}: {done:?}"));
            }
            ctrl_alt("c");
        }),
        when("it rings at bob", |_, window| is_on_stage(window) && bridge(window).get_status() == "Ringing…", move |_, window| {
            check(matches!(&media().asked()[..], [Ask::Join { muted: false, camera: false, .. }]), &format!("this computer went in: {:?}", media().asked()));
            check(bridge(window).get_elapsed().is_empty(), "no time runs yet");
            shot(&out, "call-calling");
            does("bob", "answer");
            enter();
        }),
    ]
}

/// The portrait was made at the size at which it stands there.
fn is_sharp(window: &AppWindow) -> bool {
    let side = bridge(window).get_face() * window.window().scale_factor();
    bridge(window).get_people().row_data(0).is_some_and(|them| (them.portrait.size().width as f32 - side).abs() < 1.0)
}

/// The corner of what has the keyboard is the corner of this control.
fn has_keyboard(id: &'static str) -> impl Fn(&AppWindow, Rect) -> bool {
    move |_, at| drawn(id).is_some_and(|there| (there.0 - at.0).abs() < 2.0 && (there.1 - at.1).abs() < 2.0)
}

/// A call asks nothing of its own. The person was a member before there were
/// calls, so they read on the Organization page what becomes of them, and
/// until then nobody has agreed.
fn agrees(out: &str) -> Vec<Stage> {
    let (out, page, later) = (out.to_owned(), out.to_owned(), out.to_owned());
    let asks = |window: &AppWindow| window.global::<OrgBridge>().get_asks_about_calls() && drawn("call-question:organization").is_some();
    vec![
        when("they talk, and the call says that it is not transcribed", |_, window| talks(window) && !bridge(window).get_note().is_empty() && is_sharp(window), move |_, window| {
            check(bridge(window).get_status().is_empty(), &format!("nothing is wrong: {:?}", bridge(window).get_status()));
            check(bridge(window).get_note() == "Not transcribed. You can turn it on under Organization.", &format!("and where that can be changed: {:?}", bridge(window).get_note()));
            check(!bridge(window).get_asks() && drawn("call-question:call").is_none(), "nothing is asked in a call");
            check(!bridge(window).get_sign() && drawn("call-sign:stage").is_none() && answers().is_empty(), "and no answer is no");
            shot(&out, "call-undecided");
            let done = commanded("org.call.consent", json!({"answer": "yes"}));
            check(done == Err("this call asks nothing".to_owned()), &format!("there is nothing to agree to here: {done:?}"));
            ctrl("7");
        }),
        when("the Organization page is there", |_, window| window.get_surface() == "organization", |_, _| {
            let done = commanded("org.switch", json!({"org_id": "org_alpha"}));
            check(done.is_ok(), &format!("with this organization: {:?}", done.err()));
        }),
        when("it has the question", move |_, window| asks(window), move |_, _| {
            shot(&page, "call-question-on-the-page");
            press(Key::Return);
            check(answers().is_empty(), &format!("Return chooses nothing: {:?}", answers()));
        }),
        when("Tab reaches the answer", tab_to(has_keyboard("call-question-yes:organization")), |_, window| {
            check(focused(window).2 > 0.0, "it can be seen where the keyboard is");
            press(Key::Return);
        }),
        when("both have agreed, and the sign is in the bar", |_, _| drawn("call-sign:bar").is_some() && signs() == [true], move |_, window| {
            check(!asks(window) && answers() == [json!({"answer": "always", "text_version": 2})], &format!("once for every call: {:?}", answers()));
            check(says("call-sign:bar") == "Transcribing", "it says what happens");
            can_be_reached(window, &["call-bar-open", "call-bar-mute", "call-bar-end", "call-sign:bar", "call-sign-off:bar"]);
            check(heard().iter().filter(|sound| sound["notice"] == "en").count() == 1, &format!("and it was said aloud, once: {:?}", heard()));
            check(click("call-bar-open"), "Open takes the click");
        }),
        when("the page with the call has it too", |_, window| is_on_stage(window) && drawn("call-sign:stage").is_some(), |_, window| {
            check(signs() == [true] && bridge(window).get_note().is_empty(), &format!("nobody was told that it went: {:?}", signs()));
            does("bob", "sign");
        }),
        when("it is written down", |_, _| kept()["transcript_state"] == "recording", move |_, window| {
            can_be_reached(window, &["call-sign:stage", "call-sign-off:stage", "call-mute", "call-camera", "call-speaker", "call-end"]);
            shot(&later, "call-transcribing");
            // The window goes behind another one.
            set_shown(window, false);
        }),
        when("nobody can see the sign", |_, _| signs() == [true, false], |_, window| {
            check(kept()["transcript_state"] == "off", &format!("so nothing is written down: {}", kept()["transcript_detail"]));
            set_shown(window, true);
        }),
        when("it can be seen again", |_, _| signs() == [true, false, true] && kept()["transcript_state"] == "recording", |_, _| ctrl("1")),
    ]
}

/// The sign and the call stay wherever the person goes.
fn elsewhere(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    vec![
        when("the bar stands over the chat", |_, window| window.get_surface() == "chats" && drawn("call-sign:bar").is_some() && drawn("call-bar-open").is_some(), move |app, _| {
            check(signs().len() == 3, &format!("nobody was told that the sign went: {:?}", signs()));
            shot(&out, "call-bar");
            app.focus_composer();
            ctrl(",");
        }),
        when("it stands over the settings too", |_, window| window.get_surface() == "settings" && drawn("call-sign:bar").is_some(), |_, _| ctrl("1")),
        when("the chat is there again", |_, window| window.get_surface() == "chats" && report().composer_focused, |_, _| ctrl("k")),
        when("and over the command palette", |_, window| window.get_switcher_open() && drawn("call-sign:bar").is_some(), |_, _| ctrl_alt("m")),
        when("a key mutes from anywhere", |_, window| bridge(window).get_muted(), |_, window| {
            check(media().asked().last() == Some(&Ask::Mute(true)), &format!("{:?}", media().asked().last()));
            let done = commanded("ui.stage.stage_action", json!({"arg0": "mute", "arg1": ""}));
            check(is_refused(&done) && bridge(window).get_muted(), &format!("no agent opens the microphone: {done:?}"));
            ctrl_alt("m");
        }),
        when("and opens it again", |_, window| !bridge(window).get_muted(), |_, _| press(Key::Escape)),
        when("the bar leads back to the call", |_, window| !window.get_switcher_open(), |_, _| {
            check(click("call-bar-open"), "Open takes the click");
        }),
    ]
}

/// bob can be seen, and then the person too.
fn shows(out: &str) -> Vec<Stage> {
    let (out, later) = (out.to_owned(), out.to_owned());
    vec![
        when("the page with the call is there", |_, window| is_on_stage(window) && drawn("call-sign:bar").is_none(), |_, _| {
            check(drawn("call-sign:stage").is_some(), "with the sign");
            media().say(Heard::Them(Some(Them { camera: true, ..Them::default() })));
            media().show(Whose::Theirs, picture(40, 150));
        }),
        when("bob can be seen", |_, _| drawn("call-video:theirs").is_some(), |_, _| ctrl_alt("p")),
        when("a key turns the camera on", |_, _| media().asked().last() == Some(&Ask::Camera(true)), |_, _| {
            media().say(Heard::Camera(true));
            media().show(Whose::Mine, picture(200, 60));
        }),
        when("the person sees themselves, small", |_, _| drawn("call-video:mine").is_some(), move |_, _| {
            let (mine, theirs) = (drawn("call-video:mine").unwrap_or_default(), drawn("call-video:theirs").unwrap_or_default());
            check(mine.2 * 3.0 < theirs.2 && mine.0 + mine.2 <= theirs.0 + theirs.2 && mine.1 + mine.3 <= theirs.1 + theirs.3, &format!("in the corner: {mine:?} of {theirs:?}"));
            shot(&out, "call-video");
            check(click("call-sign-off:stage"), "Turn off takes the click");
        }),
        when("nothing is written down any more", |_, window| drawn("call-sign:stage").is_none() && bridge(window).get_note() == "Not transcribed", move |_, window| {
            check(talks(window), "and the call goes on");
            shot(&later, "call-not-transcribed");
            media().say(Heard::Them(Some(Them { muted: true, ..Them::default() })));
        }),
        when("what bob does is said", |_, window| bridge(window).get_status() == "bob is muted" && drawn("call-video:theirs").is_none(), |_, _| {
            media().say(Heard::Reconnecting);
        }),
        when("that the line broke is said", |_, window| bridge(window).get_status() == "Reconnecting…" && bridge(window).get_warns(), |_, _| {
            media().say(Heard::In);
        }),
        when("and that it is back", |_, window| bridge(window).get_status() == "bob is muted", |_, _| {
            media().say(Heard::Them(Some(Them { lost: true, ..Them::default() })));
        }),
        when("that nothing comes of bob is said", |_, window| bridge(window).get_status() == "bob is reconnecting…" && bridge(window).get_warns(), |_, _| {
            media().say(Heard::Them(Some(Them::default())));
        }),
        when("and that bob is there again", |_, window| talks(window), |_, _| ctrl_alt("k")),
    ]
}

/// How often the organization was asked to delete what was said.
fn deletions() -> usize {
    asked("alpha").iter().filter(|told| told["method"] == "DELETE" && told["path"].as_str().is_some_and(|path| path.ends_with("/transcript"))).count()
}

fn gone() -> bool {
    deletions() > 0
}

/// The call is a line in the chat, with what was said in it below.
fn ends(out: &str) -> Vec<Stage> {
    let (out, asks) = (out.to_owned(), out.to_owned());
    vec![
        when("a key hangs up, and the chat is there", |_, window| window.get_surface() == "chats" && bridge(window).get_mode().is_empty(), |_, _| {
            check(media().asked().last() == Some(&Ask::Leave), "nobody listens any more");
        }),
        when("the chat has the call", |_, window| line(window, "Audio call, "), |_, window| {
            check(kept()["end_reason"] == "hangup", &format!("the organization knows why: {}", kept()["end_reason"]));
            check(line(window, "Audio call, ") && rows(window).iter().any(|row| words(row).contains("Writing the transcript…")), "and what becomes of what was said");
            org_does("alpha", "call", json!({"by": "bob", "does": "written", "said": [["alice", 3_000, SAID], ["bob", 7_000, "Yes, if the boat is dry."]]}));
        }),
        when("what was said is a card below it", |_, window| card(window, TRANSCRIPT).is_some(), move |app, _| {
            shot(&out, "call-in-chat");
            app.focus_transcript();
        }),
        when("K reaches it", reach(TRANSCRIPT), |_, _| type_text("o")),
        when("it is read beside the chat", |_, window| is_beside(window) && text(window).contains(SAID), |_, window| {
            let panel = window.global::<ArtifactPanelBridge>();
            check(drawn("artifact-panel-edit-toggle").is_none() && panel.get_read_only(), &format!("and not written in: {:?}", text(window)));
            check(panel.get_share_label() == "Share a copy…", &format!("and others read a copy of it: {:?}", panel.get_share_label()));
            check(panel.get_can_delete_transcript() && !panel.get_asks_delete_transcript(), "it can be deleted");
            press(Key::Delete);
        }),
        when("Delete asks first", |_, _| drawn("transcript-question").is_some(), move |_, window| {
            check(!gone() && says("transcript-question").contains("for both of you"), &format!("{:?}", says("transcript-question")));
            can_be_reached(window, &["transcript-question", "transcript-keep", "transcript-delete"]);
            shot(&asks, "call-transcript");
            press(Key::Escape);
            check(is_open(window), "and the panel stays");
        }),
        when("Escape keeps it", |_, window| is_open(window) && drawn("transcript-question").is_none(), |_, _| {
            check(!gone(), "nothing was deleted");
            press(Key::Delete);
        }),
        when("it is asked again", |_, _| drawn("transcript-question").is_some(), |_, window| {
            let done = commanded("ui.artifactpanel.delete_transcript", json!({}));
            check(!gone() && window.global::<ArtifactPanelBridge>().get_asks_delete_transcript(), &format!("no agent deletes what two people said: {done:?}"));
            press(Key::Return);
        }),
        when("Return deletes it, and the panel says so", |_, window| gone() && (!is_open(window) || !text(window).contains(SAID)), |_, window| {
            check(drawn("transcript-question").is_none(), "nothing is asked any more");
            check(window.get_error().is_empty(), &format!("whoever deletes it knows that it is gone: {:?}", window.get_error()));
            if is_open(window) {
                press(Key::Escape);
            }
        }),
        when("the chat says it too", |_, window| !is_open(window) && card(window, TRANSCRIPT).is_none() && rows(window).iter().any(|row| words(row).contains("Transcript deleted")), |app, _| {
            app.focus_composer();
        }),
    ]
}

/// bob calls while the person writes.
fn takes(out: &str) -> Vec<Stage> {
    let (out, later) = (out.to_owned(), out.to_owned());
    vec![
        when("the person writes", |_, _| report().composer_focused, |_, _| {
            type_text("half a ");
            org_does("alpha", "call", json!({"by": "bob", "does": "start", "media": "video"}));
        }),
        when("bob calls", |app, _| drawn(&rings(app)).is_some(), move |app, window| {
            check(says(&rings(app)) == "bob, Video call", &format!("with pictures: {:?}", says(&rings(app))));
            let chat = rings(app).replace("call-ring:", "");
            let answers = ["call-decline", "call-answer-unseen", "call-answer"].map(|word| format!("{word}:{chat}"));
            can_be_reached(window, &answers.each_ref().map(String::as_str));
            check(report().composer_focused, "the keyboard stays where the person writes");
            check(tone() == Some(true), &format!("it rings: {:?}", heard().last()));
            shot(&out, "call-rings");
            let done = commanded("org.call.answer", json!({}));
            check(is_refused(&done) && drawn(&rings(app)).is_some(), &format!("no agent answers: {done:?}"));
            type_text("thought");
        }),
        when("every letter is in the message", |app, _| app.active_draft() == "half a thought", |_, _| ctrl_alt("y")),
        when("a key answers", |_, window| is_on_stage(window) && matches!(&media().asked()[..], [Ask::Join { camera: true, .. }]), |_, _| {
            check(tone() == Some(false), "it rings no more");
            enter();
        }),
        when("they talk again", |_, window| talks(window), |_, window| {
            check(!bridge(window).get_asks(), "nobody is asked twice");
            does("bob", "sign");
        }),
        when("the sign comes up by itself", |_, _| drawn("call-sign:stage").is_some() && kept()["transcript_state"] == "recording", |_, _| {
            check(heard().iter().filter(|sound| sound["notice"] == "en").count() == 2, "and is said aloud in this call too");
            does("bob", "end");
        }),
        when("bob hangs up", |_, window| bridge(window).get_status() == "Call ended", move |_, _| {
            check(drawn("call-sign:stage").is_none(), "nothing is transcribed after it");
            shot(&later, "call-ended");
        }),
        when("the page goes by itself", |_, window| window.get_surface() == "chats" && bridge(window).get_mode().is_empty(), |_, _| {
            check(view().draft == "half a thought", &format!("the message waits: {:?}", view().draft));
        }),
    ]
}

/// The button under a call whose text is waited for.
fn bin(window: &AppWindow) -> Option<String> {
    rows(window).iter().find(|row| row.recorded).map(|row| format!("delete-recording:{}", row.id))
}

/// Whether the person is asked about it.
fn asks_to_delete(window: &AppWindow) -> bool {
    window.get_overlay() == crate::look::CONFIRM && drawn("confirm-yes").is_some()
}

/// What was recorded in the call goes before there is a text of it, and never
/// without a question.
fn forgets(out: &str) -> Vec<Stage> {
    const COMMAND: &str = "Delete call recording";
    let (out, question) = (out.to_owned(), out.to_owned());
    let offered = |window: &AppWindow| window.get_switcher_rows().iter().any(|row| row.label == COMMAND);
    let forgotten = |window: &AppWindow| rows(window).iter().any(|row| words(row).starts_with("Video call, ") && words(row).contains("Transcript deleted"));
    vec![
        when("what was recorded can go", |_, window| bin(window).is_some_and(|bin| drawn(&bin).is_some()), move |_, window| {
            let recorded: Vec<MessageRow> = rows(window).into_iter().filter(|row| row.recorded).collect();
            check(recorded.len() == 1 && words(&recorded[0]).starts_with("Video call, ") && words(&recorded[0]).ends_with("Writing the transcript…"), "under the call without a text alone");
            let bin = bin(window).unwrap_or_default();
            can_be_reached(window, &[&bin]);
            shot(&out, "call-recorded");
            let done = commanded("ui.block.delete_recording", json!({"arg0": view().id.as_str(), "arg1": recorded[0].id.as_str()}));
            check(is_refused(&done) && !asks_to_delete(window), &format!("no agent asks for it: {done:?}"));
            check(click(&bin), "the button takes the click");
        }),
        when("it is asked first", |_, window| asks_to_delete(window), move |_, window| {
            let asked = window.global::<crate::PrefEditor>();
            check(asked.get_confirm_title() == "Delete the recording of this call?" && asked.get_confirm_message().contains("for both of you"), &format!("{:?} {:?}", asked.get_confirm_title(), asked.get_confirm_message()));
            can_be_reached(window, &["confirm-no", "confirm-yes"]);
            shot(&question, "call-recording-question");
            press(Key::Return);
            check(asks_to_delete(window) && deletions() == 1, "Return alone answers nothing");
            press(Key::Escape);
        }),
        when("Escape keeps it", |_, window| window.get_overlay().is_empty(), |_, window| {
            check(deletions() == 1 && bin(window).is_some_and(|bin| click(&bin)), "it is still there, and can be asked about again");
        }),
        when("it is asked again", |_, window| asks_to_delete(window), |_, _| {
            let done = commanded("ui.prefeditor.confirmed", json!({}));
            check(is_refused(&done) && deletions() == 1, &format!("no agent answers it: {done:?}"));
        }),
        when("nothing was deleted", |_, window| window.get_overlay().is_empty() && bin(window).is_some(), |_, _| ctrl("k")),
        when("by keyboard it is a command", |_, window| window.get_switcher_open(), |_, _| type_text("delete call rec")),
        when("which is found", move |_, window| offered(window), |_, window| {
            check(window.get_switcher_rows().row_data(0).is_some_and(|row| row.label == COMMAND), "first of all");
            press(Key::Return);
        }),
        when("it asks as well", |_, window| asks_to_delete(window) && !window.get_switcher_open(), |_, _| {}),
        when("Tab reaches the answer", tab_to(has_keyboard("confirm-yes")), |_, window| {
            check(focused(window).2 > 0.0, "it can be seen where the keyboard is");
            press(Key::Return);
        }),
        when("and the recording is gone for both", move |_, window| window.get_overlay().is_empty() && forgotten(window), |_, window| {
            check(deletions() == 2 && kept()["transcript_state"] == "deleted", &format!("the organization has nothing of it: {} {}", deletions(), kept()["transcript_state"]));
            check(bin(window).is_none() && window.get_error().is_empty(), &format!("nothing waits any more: {:?}", window.get_error()));
            ctrl("k");
        }),
        when("the palette is open again", |_, window| window.get_switcher_open(), |_, _| type_text("delete call rec")),
        when("the command is not offered any more", move |_, window| window.get_switcher_query() == "delete call rec" && !offered(window), |_, _| {
            press(Key::Escape);
        }),
        when("the palette is closed", |_, window| !window.get_switcher_open(), |app, _| app.focus_composer()),
    ]
}

/// Calls that the person does not take.
fn misses(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    let over = |app: &App| drawn(&rings(app)).is_none() && app.people.borrow().rings().is_empty();
    vec![
        when("the call is in the chat", |_, window| line(window, "Video call, "), |_, _| {
            does("bob", "start");
        }),
        when("bob calls once more", |app, _| drawn(&rings(app)).is_some(), |_, _| {
            org_does("alpha", "call", json!({"by": "alice", "device": "dev_phone", "does": "answer"}));
        }),
        when("the phone was faster", move |app, window| over(app) && line(window, "Audio call, in progress"), |_, window| {
            check(bridge(window).get_mode().is_empty(), "this computer has nothing to do with it");
            does("bob", "end");
            does("bob", "start");
        }),
        when("and once more", |app, _| drawn(&rings(app)).is_some(), |_, _| ctrl_alt("k")),
        when("a key declines", move |app, window| over(app) && line(window, "Audio call, declined"), |_, _| {
            check(kept()["state"] == "declined", "and bob hears it");
            does("bob", "start");
        }),
        when("bob does not give up", |app, _| drawn(&rings(app)).is_some(), |_, _| {
            let done = commanded("org.call.decline", json!({}));
            check(done.is_ok(), &format!("nobody needs leave to decline it: {done:?}"));
        }),
        when("an agent declines too", move |app, _| over(app) && kept()["state"] == "declined", |_, _| {
            does("bob", "start");
        }),
        when("a last time", |app, _| drawn(&rings(app)).is_some(), |_, _| {
            org_does("alpha", "call_time", json!({"ms": 45_000}));
        }),
        when("nobody took it", move |app, window| over(app) && line(window, "Missed call"), |_, _| {}),
        when("the list of chats says it too", |app, window| listed(app, window, "bob").as_deref() == Some("Missed call"), |app, window| {
            check(listed(app, window, "carol").is_none(), "carol has said nothing so far");
            does("carol", "start");
        }),
        when("carol calls, who never wrote", |app, _| drawn(&rings_of(app, "carol")).is_some(), |_, _| {
            does("carol", "end");
        }),
        when("carol is in the list with the call alone", |app, window| listed(app, window, "carol").as_deref() == Some("Missed call"), move |app, _| {
            check(drawn(&rings_of(app, "carol")).is_none(), "and does not ring any more");
            shot(&out, "call-in-the-list");
            ctrl("i");
        }),
    ]
}

/// What is chosen for calls with bob stands in bob's profile.
fn reads(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    vec![
        when("bob's profile has the calls too", |_, window| window.get_overlay() == "person" && drawn("person-call").is_some() && drawn("person-ring").is_some(), move |_, window| {
            let person = window.global::<PersonBridge>();
            check(person.get_ring() && person.get_transcripts_offered(), "it rings when bob calls");
            check(person.get_transcribe_choices().iter().collect::<Vec<_>>() == ["As for all my calls", "On", "Ask in each call", "Off"], "and what is said can be treated differently here");
            shot(&out, "call-profile");
            check(click("person-ring"), "the switch takes the click");
        }),
        when("bob does not ring here any more", |_, window| !window.global::<PersonBridge>().get_ring(), |_, _| {
            let told = with_method("alpha", "PATCH", "/v1/rooms/room_alice_bob/settings");
            check(told.last().is_some_and(|told| told["body"] == json!({"calls": "silent"})), &format!("the organization keeps it: {:?}", told.last()));
            press(Key::Escape);
        }),
        when("the profile is closed", |_, window| window.get_overlay().is_empty(), |_, _| {
            does("bob", "start");
            let quiet = heard().len();
            slint::Timer::single_shot(Duration::from_millis(600), move || {
                check(heard().len() == quiet, "and nothing rings");
            });
        }),
        when("it is there as a call that was missed", {
            let mut waited = None;
            move |app, window| {
                let since = *waited.get_or_insert_with(std::time::Instant::now);
                if since.elapsed() < Duration::from_secs(1) {
                    return false;
                }
                if kept()["state"] == "ringing" {
                    check(app.people.borrow().rings().is_empty(), "no card comes up");
                    does("bob", "end");
                }
                rows(window).iter().filter(|row| row.author == "system" && words(row).starts_with("Missed call")).count() == 2
            }
        }, |_, _| ctrl("i")),
        when("the profile is there again", |_, window| window.get_overlay() == "person" && drawn("person-ring").is_some(), |_, _| {
            check(click("person-ring"), "the switch takes the click");
        }),
        when("bob rings here again", |_, window| window.global::<PersonBridge>().get_ring(), |_, _| press(Key::Escape)),
    ]
}

/// What the person said in the newest call alone.
fn agreed_here() -> Vec<Value> {
    let call = kept()["call_id"].as_str().unwrap_or_default().to_owned();
    posted("alpha", &format!("/v1/calls/{call}/consent")).into_iter().map(|entry| entry["body"]["answer"].clone()).collect()
}

/// The person wants to be asked in each call with bob.
fn is_asked(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    let asks = |window: &AppWindow| bridge(window).get_asks() && drawn("call-question:call").is_some();
    // For all calls, in each one, or not.
    let choose = |name: &'static str, index: i32, word: &'static str| vec![
        when("the chat with bob has the keyboard", |_, window| window.get_overlay().is_empty() && window.get_surface() == "chats" && report().composer_focused, |_, _| ctrl("i")),
        when("bob's profile has the choice", |_, window| window.get_overlay() == "person" && drawn("person-transcribe").is_some(), move |_, window| {
            window.global::<PersonBridge>().invoke_set_transcribe(index);
        }),
        when(name, move |_, window| window.global::<PersonBridge>().get_transcribe_index() == index, move |_, _| {
            let told = with_method("alpha", "PATCH", "/v1/rooms/room_alice_bob/settings");
            check(told.last().is_some_and(|told| told["body"] == json!({"transcribe": word})), &format!("the organization keeps it: {:?}", told.last()));
            press(Key::Escape);
        }),
        when("the profile is closed", |_, window| window.get_overlay().is_empty(), |_, _| {}),
    ];
    let mut steps = choose("they want to be asked in each call with bob", 2, "ask");
    steps.extend([
        when("bob may call", |_, _| report().composer_focused, |_, _| {
            does("bob", "start");
        }),
        when("bob calls", |app, _| drawn(&rings(app)).is_some(), |_, _| ctrl_alt("y")),
        when("the person answers", |_, window| is_on_stage(window) && matches!(&media().asked()[..], [Ask::Join { .. }]), |_, _| enter()),
        when("they talk, and the question is there", move |_, window| talks(window) && asks(window) && is_sharp(window), move |_, window| {
            check(!bridge(window).get_sign() && bridge(window).get_note().is_empty(), &format!("nothing is transcribed: {:?}", bridge(window).get_note()));
            can_be_reached(window, &["call-question-yes:call", "call-question-no:call", "call-mute", "call-camera", "call-speaker", "call-end"]);
            shot(&out, "call-asks");
            press(Key::Return);
            press(Key::Space);
            check(agreed_here().is_empty() && bridge(window).get_asks(), &format!("Return and Space choose nothing: {:?}", agreed_here()));
            ctrl("k");
        }),
        when("the command palette lies over the question", |_, window| window.get_switcher_open(), |_, window| {
            press(Key::Tab);
            type_text("x");
            check(window.get_switcher_query() == "x", "the keyboard stays in the palette");
            bridge(window).invoke_stage_action("yes".into(), "".into());
            check(agreed_here().is_empty() && bridge(window).get_asks(), &format!("nobody agrees to what lies behind it: {:?}", agreed_here()));
            for (command, params) in [("ui.stage.stage_action", json!({"arg0": "yes", "arg1": ""})), ("org.call.consent", json!({"answer": "yes"}))] {
                let done = commanded(command, params);
                check(is_refused(&done) && agreed_here().is_empty(), &format!("no agent agrees for the person by {command}: {done:?}"));
            }
            press(Key::Escape);
        }),
        when("Escape closes the palette", |_, window| !window.get_switcher_open(), |_, _| {}),
        when("Tab reaches the answer", tab_to(has_keyboard("call-question-yes:call")), |_, window| {
            check(focused(window).2 > 0.0, "it can be seen where the keyboard is");
            press(Key::Return);
        }),
        when("both have agreed to this call", move |_, window| !asks(window) && drawn("call-sign:stage").is_some(), |_, _| {
            check(agreed_here() == ["yes"] && answers().len() == 1, &format!("to this one alone: {:?} {:?}", agreed_here(), answers()));
            let done = commanded("org.call.consent", json!({"answer": "withdraw"}));
            check(done.is_ok(), &format!("nobody needs leave to stop it: {done:?}"));
        }),
        when("it is not transcribed any more, and the call goes on", |_, window| {
            talks(window) && drawn("call-sign:stage").is_none() && agreed_here() == ["yes", "withdrawn"]
        }, |_, _| ctrl_alt("k")),
        when("the person hangs up, and the chat is there", |_, window| window.get_surface() == "chats" && bridge(window).get_mode().is_empty(), |app, _| app.focus_composer()),
    ]);
    steps.extend(choose("what holds for all calls holds with bob again", 0, "default"));
    steps
}

/// What bob shared is read, and the keys that call mean bob.
fn beside() -> Vec<Stage> {
    vec![
        when("bob shares a plan", |_, _| report().composer_focused, |_, _| {
            let made = org_does("alpha", "artifact", json!({"title": PLAN, "content": "# Friday\n\nShip it.", "content_type": "text/markdown", "scope": "room:room_alice_bob", "source_room_id": "room_alice_bob"}));
            org_does("alpha", "say", json!({"from": "bob", "body": "before we talk", "artifacts": [made["id"]]}));
        }),
        when("it has a card", |_, window| card(window, PLAN).is_some(), |app, _| app.focus_transcript()),
        when("K reaches it", reach(PLAN), |_, _| type_text("o")),
        when("it is read beside the chat", |_, window| is_beside(window), |_, _| ctrl_alt("c")),
        when("bob is called from there", |_, window| is_on_stage(window) && bridge(window).get_status() == "Ringing…", |_, window| {
            check(is_open(window), "the plan stays beside the call");
            check(drawn("call-bar-open").is_none(), "and nothing lies over the page of the call");
            ctrl_alt("k");
        }),
        when("the plan is there again", |_, window| window.get_surface() == "chats" && bridge(window).get_mode().is_empty() && is_open(window), |app, window| {
            crate::artifact_panel::close(app, window);
        }),
        when("and closed", |_, window| !is_open(window), |app, _| app.focus_composer()),
    ]
}

/// What the desktop was asked to show while bob rings.
fn popups(app: &App) -> Vec<Value> {
    let log = std::env::var_os("CLARP_TEST_NOTIFY_LOG").and_then(|path| std::fs::read_to_string(path).ok()).unwrap_or_default();
    let name = app.name_for(&Side::Person.chat());
    log.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok()).filter(|popup| popup["session"] == name && popup["category"] == "call.incoming").collect()
}

/// A button of the popup that is up.
fn presses(app: &App, key: &str) {
    desktop::act_on(&app.name_for(&Side::Person.chat()), "", "", "", key);
}

/// Another window is in front, so the desktop says who calls. In the end the
/// app is gone all at once, in the middle of a call.
pub(super) fn behind() -> Vec<Stage> {
    let quiet = |app: &App| drawn(&rings(app)).is_none() && app.people.borrow().rings().is_empty();
    vec![
        when("the app starts again, behind another window", |app, _| app.people.borrow().can_call(&Side::Person.chat()), |_, _| {
            check(!desktop::window_focused(), "nobody looks at it");
            does("bob", "start");
        }),
        when("a popup says who calls", |app, _| popups(app).len() == 1, |app, _| {
            let popup = popups(app).remove(0);
            check(popup["title"] == "bob" && popup["body"] == "Audio call, org-alpha", &format!("by name and organization: {popup}"));
            check(popup["actions"] == json!(["default", "call-answer", "call-decline"]), &format!("with both answers: {}", popup["actions"]));
            check(drawn(&rings(app)).is_some(), "and the card is in the window all the same");
            presses(app, desktop::DECLINE);
        }),
        when("its Decline declines", move |app, _| quiet(app) && kept()["state"] == "declined", |_, _| {
            does("bob", "start");
        }),
        when("it comes up for the next call", |app, _| popups(app).len() == 2 && drawn(&rings(app)).is_some(), |_, _| {
            does("bob", "end");
        }),
        when("bob gives up, and it goes away", move |app, _| quiet(app), |app, _| {
            presses(app, desktop::ANSWER);
            check(!app.people.borrow().is_in_call(), "there is nothing left to answer");
            does("bob", "start");
        }),
        when("a last call", |app, _| popups(app).len() == 3 && drawn(&rings(app)).is_some(), |app, _| presses(app, desktop::ANSWER)),
        when("its Answer takes the call", |_, window| is_on_stage(window) && matches!(&media().asked()[..], [Ask::Join { .. }]), |_, _| enter()),
        when("what was answered for every call holds", |_, window| talks(window) && drawn("call-sign:stage").is_some(), |_, window| {
            check(!bridge(window).get_asks(), "so nothing is asked");
            ctrl_alt("m");
        }),
        when("the person is muted", |_, window| bridge(window).get_muted(), |_, _| crate::e2e::cut_off()),
    ]
}

/// The app was gone for a moment, and goes into its call again.
pub(super) fn back() -> Vec<Stage> {
    vec![
        when("the app goes in again", |_, window| bridge(window).get_mode() == "person" && !media().asked().is_empty(), |_, window| {
            check(matches!(&media().asked()[..], [Ask::Join { muted: true, camera: false, .. }]), &format!("muted as before, and seen by nobody: {:?}", media().asked()));
            check(bridge(window).get_status() == "Reconnecting…", &format!("and says so: {:?}", bridge(window).get_status()));
            check(kept()["state"] == "active", "nobody had hung up");
            enter();
        }),
        when("they talk again, and the sign is there", |_, window| talks(window) && drawn("call-sign:bar").is_some(), |_, window| {
            check(bridge(window).get_muted() && !bridge(window).get_asks(), "muted, with nothing to answer");
            does("bob", "sign");
        }),
        // The check ends here, and the app closes as ever.
        when("it is written down again", |_, _| kept()["transcript_state"] == "recording", |_, _| {}),
    ]
}
