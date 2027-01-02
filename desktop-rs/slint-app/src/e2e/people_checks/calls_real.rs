//! A call over the real servers, with a simulated teammate at the other end
//! (tests/real_calls.py). The sound and the pictures go through the process
//! that carries them in a release; only the microphone and the camera are
//! made up.

use std::sync::mpsc::{Receiver, channel};
use std::time::Instant;

use slint::ComponentHandle;

use super::things::{card, is_beside, is_open, reach};
use super::versions::text;
use super::*;
use crate::{OrgBridge, StageBridge};

const TRANSCRIPT: &str = "Call between alice and bob";
/// What bob says before anybody has agreed to anything.
const TOO_EARLY: (&str, &str) = ("bob-03", "zeppelin");

fn bridge(window: &AppWindow) -> StageBridge<'_> {
    window.global::<StageBridge>()
}

fn bob() -> Option<ChatKey> {
    let app = app_now();
    let people = app.people.borrow();
    people.chats().into_iter().find(|row| row.name == "bob").map(|row| row.chat)
}

/// Has bob do something, and waits for it.
fn has_bob(what: &str, ask: Value) -> Value {
    let begun = Instant::now();
    let done = org("alpha", what, ask);
    check(done.is_ok(), &format!("bob: {what}, after {} ms: {}", begun.elapsed().as_millis(), done.as_ref().err().cloned().unwrap_or_default()));
    done.unwrap_or_default()
}

/// Something that bob does for a while, and then what came of it.
type Later = Rc<RefCell<Option<Receiver<Result<Value, String>>>>>;

/// Has bob begin with something. The window goes on meanwhile.
fn has_bob_begin(later: &Later, what: &'static str, ask: Value) {
    let (tell, told) = channel();
    *later.borrow_mut() = Some(told);
    std::thread::spawn(move || tell.send(org("alpha", what, ask)));
}

fn is_done(later: &Later) -> Option<Value> {
    let done = later.borrow().as_ref()?.try_recv().ok()?;
    *later.borrow_mut() = None;
    check(done.is_ok(), &format!("bob is done: {}", done.as_ref().err().cloned().unwrap_or_default()));
    done.ok()
}

/// True once it was asked for this long.
pub(super) fn after(wait: Duration) -> impl FnMut(&Rc<App>, &AppWindow) -> bool {
    let mut since = None;
    move |_, _| since.get_or_insert_with(Instant::now).elapsed() >= wait
}

fn talks(window: &AppWindow) -> bool {
    bridge(window).get_mode() == "person" && !bridge(window).get_over() && bridge(window).get_elapsed() != "" && bridge(window).get_status().is_empty()
}

fn is_over(window: &AppWindow) -> bool {
    bridge(window).get_mode().is_empty() && window.get_surface() == "chats"
}

fn line(window: &AppWindow, begins: &str) -> bool {
    rows(window).iter().any(|row| row.author == "system" && words(row).starts_with(begins))
}

fn rings() -> String {
    format!("call-ring:{}", bob().map(|chat| app_now().name_for(&chat)).unwrap_or_default())
}

/// The lines were written down as they were said, by whom they were said.
fn has_lines(shown: &str, said: &Value) {
    for (name, words) in said.as_object().into_iter().flatten() {
        let (who, words) = (name.split('-').next().unwrap_or_default(), words.as_str().unwrap_or_default());
        let there = shown.lines().any(|line| line.contains(who) && line.contains(words));
        check(there, &format!("{who} said {words:?}"));
    }
}

pub(super) fn walk(out: &str) -> Vec<Stage> {
    let said = Rc::new(RefCell::new(json!({})));
    // The organization has another text about calls than this app can show,
    // and alice has not read it anywhere.
    if std::env::var_os("CLARP_TEST_UNREAD").is_some() {
        return [comes_in(), only_talks(out), sees(out), leaves_nothing(), is_called(out), declines()].into_iter().flatten().collect();
    }
    [comes_in(), calls(out, &said), sees(out), is_cut_off(&said), reads(out, &said), is_called(out), declines()].into_iter().flatten().collect()
}

/// By the link of an invitation, like everybody else.
fn comes_in() -> Vec<Stage> {
    vec![
        when("the app is there", |app, _| app.people.borrow().organizations().is_empty(), |_, _| {
            let done = commanded("org.join", json!({"link": std::env::var("CLARP_TEST_INVITE").unwrap_or_default()}));
            check(done.is_ok(), &format!("the form is filled in: {:?}", done.err()));
        }),
        when("the form is there", |_, window| window.get_surface() == "organization" && drawn("org-invite-join").is_some(), |_, _| {
            check(click("org-invite-join"), "the button takes the click");
        }),
        when("alice has read what becomes of calls", |app, _| drawn("org-join-agreement").is_some() || !app.people.borrow().organizations().is_empty(), |_, _| {
            if drawn("org-join-agreement").is_some() {
                check(click("org-invite-join"), "the button joins");
            }
        }),
        when("alice is in", |app, window| app.people.borrow().organizations().len() == 1 && window.global::<OrgBridge>().get_signed_in(), |_, _| {
            // This computer is new, so another device of alice allows it.
            check(has_bob("approve", json!({})).as_array().is_some_and(|allowed| allowed.iter().all(|status| *status == 200)), "the phone allows this computer");
            has_bob("writes", json!({"text": "Do you have a minute?"}));
        }),
        when("the chat with bob is in the list", |_, _| bob().is_some(), |app, window| {
            crate::people_view::open(app, window, &bob().expect("just seen"));
        }),
        when("bob can be called", |app, _| app.active_chat() == bob() && app.active_chat().is_some_and(|chat| app.people.borrow().can_call(&chat)), |_, _| ctrl_alt("c")),
    ]
}

fn calls(out: &str, said: &Rc<RefCell<Value>>) -> Vec<Stage> {
    let (out, said, early, later) = (out.to_owned(), said.clone(), Later::default(), Later::default());
    let (spoken, lines) = (early.clone(), later.clone());
    vec![
        when("it rings at bob", |_, window| bridge(window).get_status() == "Ringing…", |_, _| {
            has_bob("rings", json!({}));
            has_bob("answer", json!({}));
        }),
        when("they talk", |_, window| talks(window), move |_, window| {
            check(!bridge(window).get_sign(), "nothing is written down yet");
            has_bob_begin(&early, "says", json!({"lines": [TOO_EARLY.0]}));
        }),
        when("bob is heard", |_, window| bridge(window).get_level() > 0.0, |_, _| {}),
        when("until bob has said it", move |_, _| is_done(&spoken).is_some(), |_, _| {}),
        // alice was here before, and wants to be asked each time.
        when("alice is asked about this call", |_, window| bridge(window).get_asks() && drawn("call-question-yes:call").is_some(), |_, _| {
            check(click("call-question-yes:call"), "Yes takes the click");
            has_bob("consent", json!({"answer": "yes"}));
        }),
        when("both have agreed, and the sign is there", |_, _| drawn("call-sign:stage").is_some(), |_, _| {}),
        when("it is written down", |app, _| {
            let people = app.people.borrow();
            people.call().and_then(|call| call.call()).is_some_and(|call| call.transcript.state.wants_sign())
                && has_bob("call", json!({}))["transcript_state"] == "recording"
        }, move |_, _| {
            shot(&out, "real-call");
            // Whoever is called speaks first. What takes the echo out of a
            // call learns in its first seconds, and takes quiet words of
            // alice along until then.
            has_bob_begin(&later, "says", json!({"lines": ["bob-01", "alice-01", "alice-02"]}));
        }),
        when("both have said their lines", move |_, _| {
            let done = is_done(&lines);
            done.is_some_and(|lines| {
                *said.borrow_mut() = lines;
                true
            })
        }, |_, _| {}),
    ]
}

/// Nobody asks alice about a text that this app cannot show. So bob's yes
/// stays alone, and nothing of the call is written down.
fn only_talks(out: &str) -> Vec<Stage> {
    let (out, later) = (out.to_owned(), Later::default());
    let lines = later.clone();
    vec![
        when("it rings at bob", |_, window| bridge(window).get_status() == "Ringing…", |_, _| {
            has_bob("rings", json!({}));
            has_bob("answer", json!({}));
        }),
        when("they talk, and the call says that nothing is written down", |_, window| talks(window) && bridge(window).get_note() == "Not transcribed", move |_, _| {
            has_bob("consent", json!({"answer": "yes"}));
            has_bob_begin(&later, "says", json!({"lines": ["bob-01", "alice-01"]}));
        }),
        when("bob is heard", |_, window| bridge(window).get_level() > 0.0, |_, _| {}),
        when("both have said a line", move |_, _| is_done(&lines).is_some(), move |_, window| {
            check(!bridge(window).get_asks() && drawn("call-question-yes:call").is_none(), "nobody is asked");
            check(!bridge(window).get_sign() && drawn("call-sign:stage").is_none(), "there is no sign");
            check(bridge(window).get_note() == "Not transcribed", "and the call still says so");
            is_not_kept();
            shot(&out, "real-call-unread");
        }),
    ]
}

/// The organization has nothing of what was said in it.
fn is_not_kept() {
    let call = has_bob("call", json!({}));
    check(call["transcript_state"] == "off" && call["recorded"] != true, &format!("nothing was recorded: {call}"));
}

fn leaves_nothing() -> Vec<Stage> {
    vec![
        when("they still talk", |_, window| talks(window), |_, _| ctrl_alt("k")),
        when("the call is a line in the chat", |_, window| is_over(window) && line(window, "Audio call, "), |app, window| {
            is_not_kept();
            check(card(window, TRANSCRIPT).is_none(), "and nothing stands below it");
            app.focus_composer();
        }),
    ]
}

/// Both turn their cameras on.
fn sees(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    vec![
        when("alice turns the camera on", |_, window| talks(window), |_, _| {
            ctrl_alt("p");
            has_bob("camera", json!({"on": true}));
        }),
        when("both can be seen", |_, _| drawn("call-video:mine").is_some() && drawn("call-video:theirs").is_some(), |_, _| {
            has_bob("measure", json!({}));
        }),
        when("for a moment", after(Duration::from_secs(2)), move |_, _| {
            let seen = has_bob("measure", json!({}));
            check(seen["pictures"].as_i64().unwrap_or_default() > 10, &format!("bob sees alice: {seen}"));
            shot(&out, "real-call-video");
            has_bob("mute", json!({"on": true}));
        }),
        when("that bob is muted is seen", |_, window| bridge(window).get_status() == "bob is muted", |_, _| {
            has_bob("mute", json!({"on": false}));
            has_bob("camera", json!({"on": false}));
        }),
        when("that bob is there again too", |_, window| talks(window) && drawn("call-video:theirs").is_none(), |_, _| {}),
    ]
}

/// The network is gone for some seconds, here and then where bob is.
fn is_cut_off(said: &Rc<RefCell<Value>>) -> Vec<Stage> {
    let (said, cut, gone, later) = (said.clone(), Later::default(), Later::default(), Later::default());
    let (back, there, lines) = (cut.clone(), gone.clone(), later.clone());
    vec![
        when("the network goes", |_, window| talks(window), move |_, _| has_bob_begin(&cut, "cut", json!({"seconds": 8}))),
        when("that the line broke is said", |_, window| bridge(window).get_status() == "Reconnecting…", |_, _| {}),
        when("it is there again", move |_, _| is_done(&back).is_some(), |_, _| {}),
        when("they talk again by themselves", |_, window| talks(window), move |_, _| has_bob_begin(&gone, "drops", json!({"seconds": 8}))),
        when("that bob's line broke is said", |_, window| bridge(window).get_status() == "bob is reconnecting…", |_, _| {}),
        when("bob's is there again", move |_, _| is_done(&there).is_some(), |_, _| {}),
        when("they talk once more", |_, window| talks(window), |_, _| {}),
        when("the sign stays", |_, _| drawn("call-sign:stage").is_some() && has_bob("call", json!({}))["transcript_state"] == "recording", |_, _| ctrl_alt("m")),
        // Not before the line breaks: whoever said nothing since their microphone went on is not missed.
        when("alice is muted", |_, window| bridge(window).get_muted(), |_, _| ctrl_alt("m")),
        when("and not any more", |_, window| !bridge(window).get_muted(), move |_, _| {
            has_bob_begin(&later, "says", json!({"lines": ["bob-02", "alice-03"]}));
        }),
        when("both have said some more", move |_, _| {
            let done = is_done(&lines);
            done.is_some_and(|more| {
                more.as_object().into_iter().flatten().for_each(|(name, words)| said.borrow_mut()[name] = words.clone());
                true
            })
        }, |_, _| ctrl_alt("k")),
    ]
}

/// What was said is in the chat.
fn reads(out: &str, said: &Rc<RefCell<Value>>) -> Vec<Stage> {
    let (out, said) = (out.to_owned(), said.clone());
    vec![
        when("the call is a line in the chat", |_, window| is_over(window) && line(window, "Audio call, "), |_, _| {
            check(has_bob("call", json!({}))["end_reason"] == "hangup", "and over for bob too");
        }),
        when("what was said comes below it", |_, window| card(window, TRANSCRIPT).is_some(), |app, _| app.focus_transcript()),
        when("K reaches it", reach(TRANSCRIPT), |_, _| type_text("o")),
        when("it can be read", |_, window| is_beside(window) && text(window).contains("bob"), move |_, window| {
            let text = text(window);
            has_lines(&text, &said.borrow());
            check(!text.contains(TOO_EARLY.1), "and nothing of what bob said before both had agreed");
            for who in ["alice", "bob"] {
                check(text.contains(&format!("{who} was not heard")), &format!("it says when {who} was cut off"));
            }
            shot(&out, "real-call-transcript");
            press(Key::Escape);
        }),
        when("the panel is closed", |_, window| !is_open(window), |app, _| app.focus_composer()),
    ]
}

/// bob calls, with pictures.
fn is_called(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    vec![
        when("alice writes", |_, _| report().composer_focused, |_, _| {
            has_bob("calls", json!({"media": "video"}));
        }),
        when("bob calls", |_, _| drawn(&rings()).is_some(), |_, _| ctrl_alt("y")),
        when("they talk, and see each other", |_, window| talks(window) && drawn("call-video:mine").is_some() && drawn("call-video:theirs").is_some(), move |_, _| {
            shot(&out, "real-call-answered");
            has_bob("end", json!({}));
        }),
        when("bob hangs up", |_, window| is_over(window) && line(window, "Video call, "), |_, _| {
            has_bob("calls", json!({"media": "audio"}));
        }),
    ]
}

fn declines() -> Vec<Stage> {
    vec![
        when("bob calls again", |_, _| drawn(&rings()).is_some(), |_, _| ctrl_alt("k")),
        when("alice declines", |_, window| drawn(&rings()).is_none() && line(window, "Audio call, declined"), |_, _| {
            check(has_bob("call", json!({}))["state"] == "declined", "and bob hears it");
        }),
    ]
}
