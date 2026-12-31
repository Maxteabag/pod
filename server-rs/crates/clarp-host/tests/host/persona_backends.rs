//! Every tool is told who its agent is and how it speaks, once per conversation, and once more
//! after its persona is changed: Antigravity in its instructions, and Grok, Muse, OpenCode and
//! DeepSeek, which take none, in the words before the user's. Claude Code and Codex are in
//! `persona_edit.rs`.

use super::*;
use persona_edit::{SPEAKS, persona};

/// Has the persona speak `how` from here on.
fn edit(host: &Host, how: &str) {
    host.post(
        "/personas/update",
        json!({
            "original_name": "Scout", "name": "Scout", "voice_id": "",
            "personality": format!("{SPEAKS} {how}."),
        }),
    );
}

/// The prompts a stand-in noted, one JSON string on each line.
fn prompts(place: &Place) -> Vec<String> {
    std::fs::read_to_string(place.root.join("prompts"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// Four turns, the persona changed between the second and the third.
fn told_once_and_once_more(host: &Host, place: &Place, ask: impl Fn(&str)) {
    ask("ask-one");
    ask("ask-two");
    edit(host, "in rhyme");
    ask("ask-three");
    ask("ask-four");
    let said = prompts(place);
    assert_eq!(said.len(), 4, "{said:?}");
    assert!(
        said[0].contains(&format!("You are Scout. {SPEAKS} plainly.")),
        "{said:?}"
    );
    assert!(!said[0].contains("This replaces"), "{said:?}");
    assert_eq!(said[1], "ask-two", "told once");
    assert!(
        said[2].contains(&format!("You are Scout. {SPEAKS} in rhyme.")),
        "{said:?}"
    );
    assert!(
        said[2].contains("This replaces") && !said[2].contains("plainly"),
        "{said:?}"
    );
    assert_eq!(said[3], "ask-four", "told once more, and no more than once");
    // What the Host said before the words is nobody's message.
    let users: Vec<String> = host
        .conversation("scout")
        .into_iter()
        .filter(|(role, _)| role == "user")
        .map(|(_, text)| text)
        .collect();
    assert_eq!(users, ["ask-one", "ask-two", "ask-three", "ask-four"]);
}

#[test]
fn grok_is_told_who_its_agent_is_once_and_again_after_an_edit() {
    let place = Place::new("persona-grok");
    let grok = place.root.join("grok");
    program(
        &grok,
        r#"#!/usr/bin/env python3
import json, pathlib, sys
args = sys.argv[1:]
flag = "--resume" if "--resume" in args else "--session-id"
if flag not in args:
    print("stand-in 1")
    raise SystemExit(0)
with (pathlib.Path(__file__).resolve().parent / "prompts").open("a") as f:
    f.write(json.dumps(args[-1]) + "\n")
sid = args[args.index(flag) + 1]
for event in ({"type": "turn_started", "sessionId": sid}, {"type": "text", "data": "Answer."},
              {"type": "end", "sessionId": sid, "usage": {"input_tokens": 1, "output_tokens": 1}}):
    print(json.dumps(event), flush=True)
"#,
    );
    let home = place.root.to_str().unwrap();
    let world = [
        ("HOME", home),
        ("CLARP_GROK_PROGRAM", grok.to_str().unwrap()),
    ];
    let host = place.start_in("", &[], &world);
    persona(&host, "Scout", &format!("{SPEAKS} plainly."));
    host.post(
        "/agents",
        json!({"name": "Scout", "session": "scout", "backend": "grok"}),
    );
    told_once_and_once_more(&host, &place, |word| {
        let before = prompts(&place).len();
        host.send("scout", word, word);
        wait_for(word, || {
            prompts(&place).len() > before && host.state("scout") == "done"
        });
    });
}

#[test]
fn opencode_and_deepseek_are_told_who_their_agent_is_once_and_again_after_an_edit() {
    use opencode_chat_lane::{Lanes, SERVE, asked, world};
    for backend in ["opencode", "deepseek"] {
        let world = world(&format!("persona-{backend}"), "");
        let _lanes = Lanes(world.place.root.clone());
        let takes = "            text = body[\"parts\"][0][\"text\"]\n";
        assert!(SERVE.contains(takes));
        let notes = format!("{takes}            note(\"prompts\", json.dumps(text))\n");
        program(
            &world.place.root.join("opencode"),
            &SERVE.replacen(takes, &notes, 1),
        );
        std::fs::create_dir_all(world.place.root.join("work")).unwrap();
        let host = world.host();
        persona(&host, "Scout", &format!("{SPEAKS} plainly."));
        let made = host.post(
            "/agents",
            json!({"name": "Scout", "session": "scout", "backend": backend, "cwd": world.place.root.join("work")}),
        );
        assert_eq!(made["session"], "scout", "{made}");
        told_once_and_once_more(&host, &world.place, |word| asked(&host, "scout", word));
    }
}

#[test]
fn muse_is_told_on_its_lane_and_a_spoken_message_steered_after_an_edit_says_it_too() {
    use muse_chat_lane::{Lanes, MUSE, answered, noted};
    let place = Place::new("persona-muse");
    let _lanes = Lanes(place.root.clone());
    let muse = place.root.join("muse");
    let mut stand_in = MUSE.to_owned();
    for (takes, notes) in [
        (
            "    note(\"launches\", \"exec\")\n",
            "    note(\"prompts\", json.dumps(sys.argv[-1]))\n",
        ),
        (
            "        text = params[\"input\"][0][\"text\"]\n",
            "        note(\"prompts\", json.dumps(text))\n",
        ),
    ] {
        assert!(stand_in.contains(takes));
        stand_in = stand_in.replacen(takes, &format!("{takes}{notes}"), 1);
    }
    program(&muse, &stand_in);
    let config = place.root.join("config");
    std::fs::create_dir_all(config.join("clarp-host")).unwrap();
    std::fs::write(
        config.join("clarp-host/config.toml"),
        "muse_chat_lane = true\ncodex_lane_idle_minutes = 15\n",
    )
    .unwrap();
    let voice = cartesia_stand_in(vec![7; 2000]);
    let speech = place.root.join("speech.toml");
    std::fs::write(
        &speech,
        "[tts]\nprovider='cartesia'\nfallback='none'\n[cartesia]\napi_key='fixture'\n",
    )
    .unwrap();
    let host = place.start_in(
        "",
        &["--speech-keys", speech.to_str().unwrap()],
        &[
            ("CLARP_MUSE_PROGRAM", muse.to_str().unwrap()),
            ("XDG_CONFIG_HOME", config.to_str().unwrap()),
            ("CLARP_CARTESIA_ENDPOINT", voice.address.as_str()),
        ],
    );
    persona(&host, "Scout", &format!("{SPEAKS} plainly."));
    host.post(
        "/agents",
        json!({"name": "Scout", "session": "scout", "backend": "muse"}),
    );
    let done = |word: &str| {
        let answers = || {
            let said = host.conversation("scout");
            said.iter()
                .filter(|(role, text)| role == "assistant" && text.ends_with(word))
                .count()
        };
        wait_for(word, || answers() == 1 && host.state("scout") == "done");
    };
    told_once_and_once_more(&host, &place, |word| {
        host.send("scout", word, word);
        done(word);
    });
    assert_eq!(
        noted(&place, "launches").matches("serve").count(),
        1,
        "the words go to the kept process"
    );

    // Changed while a turn runs: a spoken message steered into it carries the new words.
    host.send("scout", "hold-five", "five");
    wait_for("the held turn", || place.root.join("holding-five").exists());
    edit(&host, "slowly");
    host.post(
        "/send",
        json!({
            "session": "scout", "text": "more-words", "client_msg_id": "more",
            "synthesize_audio": true,
        }),
    );
    wait_for("the steer", || {
        noted(&place, "steered").contains("more-words")
    });
    let steered = noted(&place, "steered");
    assert!(steered.contains(&format!("{SPEAKS} slowly.")), "{steered}");
    assert!(steered.contains("This replaces"), "{steered}");
    std::fs::write(place.root.join("release-five"), "").unwrap();
    answered(&host, "scout", "lane-hold-five");
}

#[test]
fn antigravity_is_told_in_its_instructions_and_an_edit_starts_its_kept_process_again() {
    use agy_acp::{FAKE, asked, prompt_text};
    for kept in [true, false] {
        let place = Place::new(&format!("persona-agy-{kept}"));
        let agy = place.root.join("agy");
        program(&agy, FAKE);
        let config = place.root.join("config");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(
            config.join("config.toml"),
            format!(
                "agy_acp_chat_lane = {kept}\nlane_limits = \"fixed\"\ncodex_lane_idle_minutes = 1\n"
            ),
        )
        .unwrap();
        let host = place.start_in(
            "",
            &["--config", config.to_str().unwrap()],
            &[
                ("HOME", place.root.to_str().unwrap()),
                ("CLARP_AGY_PROGRAM", agy.to_str().unwrap()),
            ],
        );
        persona(&host, "Scout", &format!("{SPEAKS} plainly."));
        host.post(
            "/agents",
            json!({"name": "Scout", "session": "scout", "backend": "agy-acp"}),
        );
        let ask = |n: usize| {
            host.send("scout", &format!("hello {n}"), &format!("m-{n}"));
            wait_for("one more answer", || {
                asked(&place, "session/prompt").len() == n && host.state("scout") == "done"
            });
            assert_eq!(
                prompt_text(&place, n - 1),
                format!("hello {n}"),
                "only the words"
            );
        };
        let added = |method: &str| -> Vec<Value> {
            asked(&place, method)
                .iter()
                .map(|sent| {
                    sent["params"]["_meta"]["antigravity"]["systemPrompt"]["append"].clone()
                })
                .collect()
        };
        ask(1);
        ask(2);
        let first = added("session/new")[0].as_str().unwrap().to_owned();
        assert!(
            first.starts_with(&format!("You are Scout. {SPEAKS} plainly.")),
            "{first}"
        );
        edit(&host, "in rhyme");
        ask(3);
        ask(4);
        assert_eq!(added("session/new").len(), 1, "one conversation all along");
        // The whole of what stands, since an addition takes the place of the one before it.
        let new = json!(first.replacen("plainly", "in rhyme", 1));
        assert_eq!(
            added("session/resume"),
            match kept {
                // The kept process is started again for the edit, and for nothing else.
                true => vec![new],
                false => vec![Value::Null, new, Value::Null],
            }
        );
        assert_eq!(asked(&place, "initialize").len(), if kept { 2 } else { 4 });
    }
}
