use super::*;

#[test]
fn a_loading_or_busy_transcription_has_fixed_client_and_call_words() {
    let place = Place::new("speech-loading-busy");
    // The normal settings endpoint admits cloud engines only. Seed an existing per-agent
    // chain using the store port, so a call can exercise its local attempt and cloud fallback.
    use clarp_ports::kv::KeyValueEngine as _;
    std::fs::create_dir(place.root.join("data")).unwrap();
    clarp_store_sqlite::SqliteKeyValue
        .open(&place.root.join("data/fleet.db"))
        .unwrap()
        .put(
            "setting",
            clarp_kernel::languages::AGENT_ENGINES_KEY,
            br#"{"listener":"faster-whisper:small.en,deepgram:nova-3"}"#,
        )
        .unwrap();
    let worker = place.root.join("worker.sh");
    let ready = place.root.join("allow-load");
    let began = place.root.join("clip-started");
    let release = place.root.join("allow-result");
    std::fs::write(
        &worker,
        r#"#!/bin/sh
await_file() {
  tries=0
  while [ ! -f "$1" ] && [ "$tries" -lt 350 ]; do
    sleep 0.05
    tries=$((tries+1))
  done
}
while IFS= read -r line; do
  case "$line" in
    *'"op":"load"'*) await_file "$1/allow-load"; echo '{"event":"ready"}' ;;
    *'"op":"transcribe"'*)
      id=${line#*\"id\":\"}; id=${id%%\"*}
      : > "$1/clip-started"
      await_file "$1/allow-result"
      echo "{\"id\":\"$id\",\"segments\":[{\"text\":\"Ready.\",\"no_speech_prob\":0.1}]}"
      ;;
    *'"op":"quit"'*) exit 0 ;;
  esac
done
"#,
    )
    .unwrap();
    // A wrapper gives the fake worker its gate directory. Each gate expires on its own.
    let wrapper = place.root.join("launch-worker.sh");
    std::fs::write(
        &wrapper,
        format!("exec sh '{}' '{}'", worker.display(), place.root.display()),
    )
    .unwrap();
    let (nova, _) = scribe_stand_in(
        r#"{"results":{"channels":[{"alternatives":[{"transcript":"Next engine."}]}]}}"#,
    );
    let host = place.start_in(
        "admin",
        &[
            "--whisper-python",
            "sh",
            "--whisper-worker",
            wrapper.to_str().unwrap(),
        ],
        &[
            ("HOME", place.root.to_str().unwrap()),
            ("CLARP_NOVA_ENDPOINT", nova.as_str()),
            ("DEEPGRAM_API_KEY", "test-deepgram"),
            ("ELEVEN_API_KEY", ""),
            ("CARTESIA_API_KEY", ""),
        ],
    );
    let (phone, _) = pair(&host, "Phone", "full");
    let (limited, _) = pair(&host, "Watch", "limited");
    let upload = |headers: &[(&str, &str)]| -> (u16, Value) {
        let response = fetch(
            &host,
            &phone,
            "POST",
            "/transcribe",
            headers,
            b"fixture clip",
        );
        (
            response.status,
            serde_json::from_slice(&response.body).unwrap(),
        )
    };
    let loading = upload(&[("X-Transcription-Model", "faster-whisper:small.en")]);
    assert_eq!(
        loading,
        (503, json!({"error":"transcription model loading"}))
    );
    std::fs::write(&ready, b"").unwrap();
    wait_for("Whisper to finish loading", || {
        host.get("/diagnostics/health")["checks"]["stt_ready"] == true
    });

    let agent = host.new_agent("Listener");
    let call = host
        .ask_as(&phone, "POST", "/calls", Some(&json!({"agents":[agent]})))
        .1;
    let id = call["call"]["call_id"].as_str().unwrap();
    let (ordinary, busy, tried) = std::thread::scope(|scope| {
        let ordinary = scope.spawn(|| upload(&[]));
        wait_for(
            "the first upload holding the Whisper inference slot",
            || began.exists(),
        );
        let busy = scope.spawn(|| upload(&[("X-Utterance-Id", "busy-clip")]));
        let tried = upload(&[("X-Clarp-Call-Id", id), ("X-Transcription-Session", &agent)]);
        let busy = busy.join().unwrap();
        std::fs::write(&release, b"").unwrap();
        (ordinary.join().unwrap(), busy, tried)
    });
    assert_eq!(ordinary.0, 200, "{}", ordinary.1);
    assert_eq!(busy, (429, json!({"error":"whisper busy"})));
    assert_eq!(tried.0, 200, "{}", tried.1);
    assert_eq!(tried.1["stt"]["attempts"][0]["reason"], "whisper busy");
    assert_eq!(tried.1["stt"]["effective_engine"], "deepgram:nova-3");
    let events = host.get("/voice-events?utterance_id=busy-clip&event=error");
    assert_eq!(
        events["events"][0]["detail"],
        json!({"message":"whisper busy"})
    );
    assert_eq!(
        host.ask_as(&limited, "GET", "/diagnostics/health", None).0,
        403
    );
    let health = host.get("/diagnostics/health");
    assert_eq!(health["subsystems"]["stt"]["last_error"], "busy");
}

#[test]
fn transcribe_retains_raw_audio_clip_on_upstream_402_and_502_even_when_retain_audio_is_off() {
    let place = Place::new("retain-raw-on-failure");
    let (failing_402, _) =
        speech_reply_stand_in("402 Payment Required", r#"{"error":"credits depleted"}"#);
    let (failing_502, _) =
        speech_reply_stand_in("502 Bad Gateway", r#"{"error":"upstream overloaded"}"#);
    let host = place.start_in(
        "admin",
        &["--transcription-engine", "elevenlabs:scribe_v2"],
        &[
            ("HOME", place.root.to_str().unwrap()),
            ("CLARP_SCRIBE_ENDPOINT", failing_402.as_str()),
            ("CLARP_NOVA_ENDPOINT", failing_502.as_str()),
            ("ELEVEN_API_KEY", "test-eleven"),
            ("DEEPGRAM_API_KEY", "test-deepgram"),
        ],
    );
    let (phone, _) = pair(&host, "Phone", "full");
    let session = host.new_agent("Kasper");
    assert_eq!(
        host.post("/transcription-providers", json!({"retain_audio": false}))["retain_audio"],
        false
    );

    let payload_402 = b"RIFF-norwegian-utterance-402-payload";
    let res_402 = fetch(
        &host,
        &phone,
        "POST",
        "/transcribe",
        &[
            ("Content-Type", "audio/wav"),
            ("X-Transcription-Model", "elevenlabs:scribe_v2"),
            ("X-Transcription-Session", &session),
            ("X-Utterance-ID", "5AFF6CDD-7F5C-4FA1-AC84-C32E06C92E29"),
            ("X-Transcription-ID", "job-402"),
        ],
        payload_402,
    );
    assert_eq!(res_402.status, 402, "{}", res_402.text());
    let trace_402 = res_402.header("x-retained-clip-trace").to_string();
    assert!(
        !trace_402.is_empty(),
        "failed transcribe must report retained clip trace"
    );
    let clip_402_path = place
        .root
        .join("data/heard")
        .join(format!("{trace_402}.clip"));
    assert!(
        clip_402_path.is_file(),
        "raw .clip must exist after 402 failure"
    );
    let clip_402_raw = std::fs::read(&clip_402_path).unwrap();
    let (meta_402, bytes_402) = clarp_vocabulary::audio::decode_clip_frame(&clip_402_raw).unwrap();
    assert_eq!(bytes_402, payload_402);
    assert_eq!(meta_402["session"], session);
    assert_eq!(
        meta_402["utterance_id"],
        "5AFF6CDD-7F5C-4FA1-AC84-C32E06C92E29"
    );
    assert_eq!(meta_402["job_id"], "job-402");
    assert_eq!(meta_402["content_type"], "audio/wav");

    // Also verify upstream 502 retains the exact raw audio bytes on disk.
    let payload_502 = b"RIFF-norwegian-utterance-502-payload";
    let res_502 = fetch(
        &host,
        &phone,
        "POST",
        "/transcribe",
        &[
            ("Content-Type", "audio/wav"),
            ("X-Transcription-Model", "deepgram:nova-3"),
            ("X-Transcription-Session", &session),
            ("X-Utterance-ID", "utt-502"),
            ("X-Transcription-ID", "job-502"),
        ],
        payload_502,
    );
    assert_eq!(res_502.status, 500, "{}", res_502.text());
    let trace_502 = res_502.header("x-retained-clip-trace").to_string();
    assert!(!trace_502.is_empty());
    let clip_502_raw = std::fs::read(
        place
            .root
            .join("data/heard")
            .join(format!("{trace_502}.clip")),
    )
    .unwrap();
    let (meta_502, bytes_502) = clarp_vocabulary::audio::decode_clip_frame(&clip_502_raw).unwrap();
    assert_eq!(bytes_502, payload_502);
    assert_eq!(meta_502["utterance_id"], "utt-502");
    assert_eq!(meta_502["job_id"], "job-502");
}

#[test]
fn transcribe_updates_retained_clip_metadata_on_success_and_keeps_empty_transcript_clips() {
    let place = Place::new("retain-raw-on-success-and-empty");
    let (ok_scribe, _) = scribe_stand_in(r#"{"text":"Hei Kasper."}"#);
    let (empty_nova, _) =
        scribe_stand_in(r#"{"results":{"channels":[{"alternatives":[{"transcript":""}]}]}}"#);
    let host = place.start_in(
        "admin",
        &["--transcription-engine", "elevenlabs:scribe_v2"],
        &[
            ("HOME", place.root.to_str().unwrap()),
            ("CLARP_SCRIBE_ENDPOINT", ok_scribe.as_str()),
            ("CLARP_NOVA_ENDPOINT", empty_nova.as_str()),
            ("ELEVEN_API_KEY", "test-eleven"),
            ("DEEPGRAM_API_KEY", "test-deepgram"),
        ],
    );
    let (phone, _) = pair(&host, "Phone", "full");
    let session = host.new_agent("Kasper");

    // 1. With retain_audio=true, success updates metadata (run_id, model) in place without duplicates.
    assert_eq!(
        host.post("/transcription-providers", json!({"retain_audio": true}))["retain_audio"],
        true
    );
    let ok_payload = b"RIFF-retained-ok-audio";
    let ok_res = fetch(
        &host,
        &phone,
        "POST",
        "/transcribe",
        &[
            ("Content-Type", "audio/wav"),
            ("X-Transcription-Model", "elevenlabs:scribe_v2"),
            ("X-Transcription-Session", &session),
            ("X-Transcription-ID", "job-ok-retained"),
        ],
        ok_payload,
    );
    assert_eq!(ok_res.status, 200, "{}", ok_res.text());
    let ok_body: Value = serde_json::from_slice(&ok_res.body).unwrap();
    let ok_trace = ok_body["trace_id"].as_str().unwrap();
    let ok_run = ok_body["vocab_run_id"].as_i64().unwrap();
    assert!(ok_run > 0);
    let clip_files: Vec<_> = std::fs::read_dir(place.root.join("data/heard"))
        .unwrap()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "clip"))
        .collect();
    assert_eq!(
        clip_files.len(),
        1,
        "must update single clip in place without duplicates"
    );
    let raw = std::fs::read(
        place
            .root
            .join("data/heard")
            .join(format!("{ok_trace}.clip")),
    )
    .unwrap();
    let (meta, bytes) = clarp_vocabulary::audio::decode_clip_frame(&raw).unwrap();
    assert_eq!(bytes, ok_payload);
    assert_eq!(meta["run_id"], ok_run);
    assert_eq!(meta["model"], "elevenlabs:scribe_v2");

    // 2. With retain_audio=false, non-empty success removes the temporary pre-STT clip,
    //    while an empty/unheard transcript STILL keeps its raw clip on disk.
    assert_eq!(
        host.post("/transcription-providers", json!({"retain_audio": false}))["retain_audio"],
        false
    );
    let non_empty_res = fetch(
        &host,
        &phone,
        "POST",
        "/transcribe",
        &[
            ("Content-Type", "audio/wav"),
            ("X-Transcription-Model", "elevenlabs:scribe_v2"),
            ("X-Transcription-Session", &session),
            ("X-Transcription-ID", "job-ok-non-retained"),
        ],
        b"RIFF-non-retained-ok",
    );
    assert_eq!(non_empty_res.status, 200, "{}", non_empty_res.text());
    let non_empty_trace = serde_json::from_slice::<Value>(&non_empty_res.body).unwrap()["trace_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        !place
            .root
            .join("data/heard")
            .join(format!("{non_empty_trace}.clip"))
            .exists(),
        "temporary pre-STT clip should be removed after non-empty authoritative success when retain_audio=false"
    );

    let empty_payload = b"RIFF-silent-or-misheard-clip";
    let empty_res = fetch(
        &host,
        &phone,
        "POST",
        "/transcribe",
        &[
            ("Content-Type", "audio/wav"),
            ("X-Transcription-Model", "deepgram:nova-3"),
            ("X-Transcription-Session", &session),
            ("X-Transcription-ID", "job-empty-kept"),
        ],
        empty_payload,
    );
    assert_eq!(empty_res.status, 200, "{}", empty_res.text());
    let empty_body: Value = serde_json::from_slice(&empty_res.body).unwrap();
    assert_eq!(empty_body["text"], "");
    let empty_trace = empty_body["trace_id"].as_str().unwrap();
    let empty_raw = std::fs::read(
        place
            .root
            .join("data/heard")
            .join(format!("{empty_trace}.clip")),
    )
    .unwrap();
    let (_, empty_bytes) = clarp_vocabulary::audio::decode_clip_frame(&empty_raw).unwrap();
    assert_eq!(empty_bytes, empty_payload);
}

#[test]
fn listening_stream_retains_raw_wav_when_stream_fails_mid_turn_with_retain_audio_off() {
    let place = Place::new("stream-retain-on-failure");
    // A stand-in Flux server that accepts audio and immediately closes without EndOfTurn.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let flux_addr = format!("ws://{}/v2/listen", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        if let Ok((tcp, _)) = listener.accept()
            && let Ok(mut ws) = tungstenite::accept(tcp)
        {
            // Read first binary audio chunk, send an upstream error, then close.
            let _ = ws.read();
            let _ = ws.send(tungstenite::Message::Text(
                r#"{"type":"Error","description":"credits depleted"}"#.into(),
            ));
            let _ = ws.close(None);
        }
    });
    let host = place.start_in(
        "admin",
        &[],
        &[
            ("HOME", place.root.to_str().unwrap()),
            ("CLARP_FLUX_ENDPOINT", flux_addr.as_str()),
            ("DEEPGRAM_API_KEY", "test-deepgram"),
        ],
    );
    let session = host.new_agent("Kasper");
    assert_eq!(
        host.post("/transcription-providers", json!({"retain_audio": false}))["retain_audio"],
        false
    );
    let (mut stream, _ready) = stream_at(
        &host,
        "admin",
        &format!("?model=deepgram:nova-3&session={session}"),
    );
    stream.send(sound_of(3200)).unwrap();
    let err_msg = told_on(&mut stream);
    assert_eq!(err_msg["type"], "error");
    let closed_msg = told_on(&mut stream);
    assert_eq!(closed_msg["type"], "closed");
    drop(stream);

    wait_for("failed stream WAV clip written to data/heard", || {
        std::fs::read_dir(place.root.join("data/heard"))
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| e.path().extension().is_some_and(|ext| ext == "clip"))
    });
    let clip_path = std::fs::read_dir(place.root.join("data/heard"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|ext| ext == "clip"))
        .unwrap();
    let raw = std::fs::read(&clip_path).unwrap();
    let (meta, wav_bytes) = clarp_vocabulary::audio::decode_clip_frame(&raw).unwrap();
    assert_eq!(meta["session"], session);
    assert_eq!(meta["content_type"], "audio/wav");
    assert!(
        wav_bytes.starts_with(b"RIFF"),
        "retained stream clip must be a valid WAV"
    );
    assert_eq!(wav_bytes.len(), 44 + 3200);
}

#[test]
fn unwritable_storage_does_not_lose_words_or_promise_a_saved_clip() {
    let place = Place::new("speech-storage");
    let (url, sent) = scribe_stand_in(r#"{"text":"Understood.","words":[]}"#);
    let (failed, _) = speech_reply_stand_in("402 Payment Required", "{}");
    let host = place.start_in(
        "admin",
        &["--transcription-engine", "elevenlabs:scribe_v3"],
        &[
            ("HOME", place.root.to_str().unwrap()),
            ("CLARP_SCRIBE_ENDPOINT", &url),
            ("CLARP_OPENROUTER_STT_ENDPOINT", &failed),
            ("OPENROUTER_API_KEY", "test-router"),
            ("ELEVEN_API_KEY", "test-eleven"),
        ],
    );
    let (phone, _) = pair(&host, "Phone", "full");
    let session = host.new_agent("Listener");
    let store = place.root.join("data/heard");
    let answers = place.root.join("data/transcriptions");
    let upload = |id: &str, model: &str| {
        fetch(
            &host,
            &phone,
            "POST",
            "/transcribe",
            &[
                ("X-Transcription-Session", &session),
                ("X-Transcription-ID", id),
                ("X-Transcription-Model", model),
            ],
            b"example",
        )
    };
    let words = |id: &str| {
        let reply = upload(id, "elevenlabs:scribe_v3");
        assert_eq!(reply.status, 200, "{}", reply.text());
        assert!(reply.header("x-retained-clip-trace").is_empty());
        let body: Value = serde_json::from_slice(&reply.body).unwrap();
        assert_eq!(body["text"], "Understood.");
    };
    words("complete");
    std::fs::rename(&store, place.root.join("aside")).unwrap();
    std::fs::write(&store, b"blocked").unwrap();
    words("complete");
    assert_eq!(sent.lock().unwrap().len(), 1);
    words("clip-blocked");
    let failure = upload("both-failed", "openrouter:microsoft/mai-transcribe-2.5");
    assert_eq!(failure.status, 402);
    assert!(failure.header("x-retained-clip-trace").is_empty());
    let body: Value = serde_json::from_slice(&failure.body).unwrap();
    assert_eq!(body["clip_retained"], false);
    assert_eq!(body["error_code"], "provider_quota_exceeded");
    assert!(body["error"].as_str().unwrap().contains("couldn’t save"));
    // Neither the incoming audio nor the answer can be stored. Do not
    // turn already transcribed words into a retryable failure.
    std::fs::rename(&answers, place.root.join("answers")).unwrap();
    std::fs::write(&answers, b"blocked").unwrap();
    words("both-stores-blocked");
    assert_eq!(sent.lock().unwrap().len(), 3);
}
