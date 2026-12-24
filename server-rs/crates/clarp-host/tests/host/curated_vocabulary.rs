//! What a recording's engine is told to listen for: the names of its agent's chat at first,
//! then the list Claude curated in the background, which is made again after four messages.
//! Every tool and engine here is a stand-in.

use super::bound_privacy::{CODEX, bound_agent, own_home};
use super::*;

/// A stand-in Claude Code: it keeps each question it is asked to curate from, and answers with
/// a list that says which question it was.
const CLAUDE: &str = r#"#!/bin/sh
case "$*" in
  *"You curate the vocabulary list"*) ;;
  *) exit 0 ;;
esac
asked=$(ls "$KEPT_BY_TEST" | wc -l)
cat > "$KEPT_BY_TEST/.writing"
mv "$KEPT_BY_TEST/.writing" "$KEPT_BY_TEST/question-$asked"
echo "[\"Curated$asked\", \"Hubbells\", \"Cartesia\"]"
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
fn a_recording_takes_the_names_of_its_chat_until_a_curated_list_is_there() {
    let place = Place::new("curated-vocabulary");
    let kept = place.root.join("questions");
    std::fs::create_dir(&kept).unwrap();
    let claude = place.root.join("claude.sh");
    let program = CLAUDE.replace("$KEPT_BY_TEST", kept.to_str().unwrap());
    write_program(&claude, &program);
    let codex = place.root.join("codex.py");
    write_program(&codex, CODEX);
    let (speech, requests) = scribe_stand_in(r#"{"text":"Okay.","words":[]}"#);
    let host = place.start_in(
        "",
        &[],
        &[
            ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
            ("CLARP_CODEX_PROGRAM", codex.to_str().unwrap()),
            ("CLARP_SCRIBE_ENDPOINT", speech.as_str()),
            ("ELEVEN_API_KEY", "unit"),
        ],
    );
    let questions = || std::fs::read_dir(&kept).unwrap().count();
    let hear = |session: &str| {
        let headers = [
            ("Content-Type", "audio/wav"),
            ("X-Transcription-Model", "elevenlabs:scribe_v2"),
            ("X-Transcription-Session", session),
        ];
        let answer = fetch(&host, "", "POST", "/transcribe", &headers, b"a clip");
        assert_eq!(answer.status, 200, "{}", answer.text());
        keyterms(requests.lock().unwrap().last().unwrap())
    };
    let preview = |session: &str| {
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

    let koko = host.new_agent("Koko");
    host.new_agent("Hobbles");
    // Nothing was said yet: there is nothing to curate from.
    assert_eq!(hear(&koko), Vec::<String>::new());
    say(&koko, "ask about the Ringerikskraft demo", "m-1");
    // A preview is no recording, and has nothing made.
    assert!(preview(&koko).contains("Ringerikskraft"));
    assert_eq!(questions(), 0);

    let first = hear(&koko);
    assert!(first.contains(&"Ringerikskraft".to_string()), "{first:?}");
    assert!(first.contains(&"Hobbles".to_string()), "{first:?}");
    wait_for("the curated list", || preview(&koko).contains("Curated0"));
    let question = std::fs::read_to_string(kept.join("question-0")).unwrap();
    assert!(question.contains("[USER] ask about the Ringerikskraft demo"));
    assert!(question.contains("<active_peer_agents>Hobbles</active_peer_agents>"));

    // The list is used as it is, without what only sounds like an agent, and is not made
    // again for each recording.
    assert_eq!(hear(&koko), ["Curated0", "Cartesia"]);
    for n in 2..=4 {
        say(&koko, &format!("message number {n}"), &format!("m-{n}"));
        assert_eq!(hear(&koko), ["Curated0", "Cartesia"]);
    }
    assert_eq!(questions(), 1);
    // After the fourth message the old list still answers, and the next is made behind it.
    say(&koko, "message number 5", "m-5");
    assert_eq!(hear(&koko), ["Curated0", "Cartesia"]);
    wait_for("the next list", || preview(&koko).contains("Curated1"));

    // The words of an agent bound to a provider of its own go to no other model, also where
    // its owner lets a cloud engine hear it.
    let ada = bound_agent(&host, "Ada", &own_home(&place, "codex-home"));
    let allowed = host.post(
        "/agent-provider",
        json!({"session": ada, "cloud_speech": true}),
    );
    assert_eq!(allowed["cloud_speech"], true, "{allowed}");
    say(&ada, "open the Vaultgate ledger with Vaultgate", "a-1");
    for _ in 0..2 {
        let heard = hear(&ada);
        assert!(heard.contains(&"Vaultgate".to_string()), "{heard:?}");
    }
    // Koko's third list would have been asked for by now, had Ada's been.
    for n in 6..=9 {
        say(&koko, &format!("message number {n}"), &format!("m-{n}"));
    }
    hear(&koko);
    wait_for("the third list", || preview(&koko).contains("Curated2"));
    assert_eq!(questions(), 3);
    for question in std::fs::read_dir(&kept).unwrap() {
        let question = std::fs::read_to_string(question.unwrap().path()).unwrap();
        assert!(!question.contains("Vaultgate"));
    }
}
