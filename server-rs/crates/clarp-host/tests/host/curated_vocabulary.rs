//! What a recording's engine is told to listen for: the list Claude curated in the background
//! for its agent's chat, exactly as Claude wrote it, and until there is one the list it curated
//! for the whole Host. Every tool and engine here is a stand-in.

use super::bound_privacy::{CODEX, bound_agent, own_home};
use super::*;

/// A stand-in Claude Code: it keeps each question it is asked to curate from, those for the
/// whole Host apart, and answers with a list that says which question it was.
const CLAUDE: &str = r#"#!/bin/sh
case "$*" in
  "auth status") echo '{"loggedIn":true}'; exit 0 ;;
  *"You curate the vocabulary list"*) ;;
  *) exit 0 ;;
esac
cd "$KEPT_BY_TEST"
cat > ".asked-$$"
of=chat
grep -q "<agent_spoken_to>(none" ".asked-$$" && of=host
asked=$(ls | grep -c "^$of-")
mv ".asked-$$" "$of-$asked"
printf "%s\n" "$@" > "../argv-$of-$asked"
if [ $of = host ]; then
  echo "[\"Host$asked\", \"Hobbles\"]"
else
  echo "[\"Curated$asked\", \"Hubbells\", \"Cartesia\"]"
fi
"#;

fn keyterms(request: &str) -> Vec<String> {
    request
        .split("name=\"keyterms\"\r\n\r\n")
        .skip(1)
        .filter_map(|rest| rest.split("\r\n").next())
        .map(str::to_string)
        .collect()
}

#[test]
fn a_recording_is_heard_with_the_list_the_model_wrote_and_nothing_beside_it() {
    let place = Place::new("curated-vocabulary");
    let kept = place.root.join("questions");
    std::fs::create_dir(&kept).unwrap();
    let claude = place.root.join("claude.sh");
    let program = CLAUDE.replace("$KEPT_BY_TEST", kept.to_str().unwrap());
    write_program(&claude, &program);
    let codex = place.root.join("codex.py");
    write_program(&codex, CODEX);
    let (speech, requests) = scribe_stand_in(r#"{"text":"Okay.","words":[]}"#);
    let world = [
        ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ("CLARP_CODEX_PROGRAM", codex.to_str().unwrap()),
        ("CLARP_SCRIBE_ENDPOINT", speech.as_str()),
        ("ELEVEN_API_KEY", "unit"),
    ];
    let host = place.start_in("", &[], &world);
    let questions = |of: &str| -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(&kept)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                let name = path.file_name().unwrap().to_str().unwrap();
                name.starts_with(of)
            })
            .collect();
        names.sort();
        names
            .iter()
            .map(|path| std::fs::read_to_string(path).unwrap())
            .collect()
    };
    let hear = |host: &Host, session: &str| {
        let headers = [
            ("Content-Type", "audio/wav"),
            ("X-Transcription-Model", "elevenlabs:scribe_v2"),
            ("X-Transcription-Session", session),
        ];
        let answer = fetch(host, "", "POST", "/transcribe", &headers, b"a clip");
        assert_eq!(answer.status, 200, "{}", answer.text());
        keyterms(requests.lock().unwrap().last().unwrap())
    };
    let preview = |host: &Host, session: &str| {
        let path = format!("/vocab/preview?session={session}&model=elevenlabs:scribe_v2");
        host.get(&path)["payload"].as_str().unwrap().to_string()
    };
    let say = |session: &str, text: &str, id: &str| {
        host.send(session, text, id);
        wait_for("the message in the chat", || {
            host.get(&format!("/log?session={session}"))
                .to_string()
                .contains(text)
        });
    };

    let deep =
        json!({"deep": {"backend": "claude", "model": "claude-fable-5-2", "effort": "high"}});
    let (status, set) = host.ask("PATCH", "/janitors/defaults", Some(&deep));
    assert_eq!(status, 200, "{set}");
    assert_eq!(
        set["fast"]["backend"], "",
        "the other tier stays as it was: {set}"
    );
    assert_eq!(host.get("/proactive-settings")["model"], "claude-fable-5-2");

    let koko = host.new_agent("Koko");
    let hobbles = host.new_agent("Hobbles");
    // Nothing was said yet: there is nothing to curate from, and no agent's name stands in.
    assert_eq!(hear(&host, &koko), Vec::<String>::new());
    say(&koko, "ask about the Rimfrostskraft demo", "m-1");
    // A preview is no recording, and has nothing made.
    assert_eq!(preview(&host, &koko), "");
    assert!(questions("").is_empty());

    // The first recording waits for no list. The chat's and the Host's are made behind it.
    assert_eq!(hear(&host, &koko), Vec::<String>::new());
    wait_for("the chat's list", || {
        preview(&host, &koko).contains("Curated0")
    });
    wait_for("the Host's list", || {
        preview(&host, &hobbles).contains("Host0")
    });
    let asked = &questions("chat")[0];
    assert!(asked.contains("[USER] ask about the Rimfrostskraft demo"));
    assert!(asked.contains("<agent_spoken_to>Koko</agent_spoken_to>"));
    assert!(asked.contains("<active_agents note=\"latest active first\">Hobbles</active_agents>"));
    let argv = std::fs::read_to_string(place.root.join("argv-chat-0")).unwrap();
    assert!(
        argv.contains("--model\nclaude-fable-5-2\n") && argv.contains("--effort\nhigh\n"),
        "it is asked on the Deep Janitor Default: {argv}"
    );
    let asked = &questions("host")[0];
    assert!(asked.contains("[USER] ask about the Rimfrostskraft demo"));
    assert!(asked.contains(">Koko, Hobbles</active_agents>"));

    // The list is used as the model wrote it, also what sounds like an agent: no name is added
    // and none is taken off. It is not made again for each recording.
    let first = ["Curated0", "Hubbells", "Cartesia"];
    assert_eq!(hear(&host, &koko), first);
    for n in 2..=4 {
        say(&koko, &format!("message number {n}"), &format!("m-{n}"));
        assert_eq!(hear(&host, &koko), first);
    }
    assert_eq!(questions("chat").len(), 1);
    // After the fourth message the old list still answers, and the next is made behind it.
    say(&koko, "message number 5", "m-5");
    assert_eq!(hear(&host, &koko), first);
    wait_for("the next list", || {
        preview(&host, &koko).contains("Curated1")
    });

    // A chat with no list of its own is heard with the Host's.
    assert_eq!(hear(&host, &hobbles), ["Host0", "Hobbles"]);

    // The words of an agent bound to a provider of its own go to no other model, also where
    // its owner lets a cloud engine hear it. It is heard with the Host's list.
    let ada = bound_agent(&host, "Ada", &own_home(&place, "codex-home"));
    let allowed = host.post(
        "/agent-provider",
        json!({"session": ada, "cloud_speech": true}),
    );
    assert_eq!(allowed["cloud_speech"], true, "{allowed}");
    say(&ada, "open the Vaultgate ledger with Vaultgate", "a-1");
    assert_eq!(hear(&host, &ada), ["Host0", "Hobbles"]);

    // A glossary is the model's to choose from. What was written down makes both lists due.
    host.post(
        "/transcription-guidance",
        json!({"technical_glossary": "Kestrelite"}),
    );
    assert_eq!(hear(&host, &koko), ["Curated1", "Hubbells", "Cartesia"]);
    assert_eq!(hear(&host, &ada), ["Host0", "Hobbles"]);
    wait_for("the lists made with the glossary", || {
        preview(&host, &koko).contains("Curated2") && preview(&host, &ada).contains("Host1")
    });
    for of in ["chat", "host"] {
        assert!(
            questions(of)
                .last()
                .unwrap()
                .contains("glossary: Kestrelite")
        );
    }
    let asked = questions("");
    assert_eq!(asked.len(), 5);
    assert!(asked.iter().all(|question| !question.contains("Vaultgate")));

    // A Host that starts again has its lists, and asks for none that is not due.
    host.kill();
    let host = place.start_in("", &[], &world);
    assert_eq!(hear(&host, &koko), ["Curated2", "Hubbells", "Cartesia"]);
    assert_eq!(hear(&host, &ada), ["Host1", "Hobbles"]);
}
