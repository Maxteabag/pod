"""The Rust Host's client contract against its record (docs/compatibility.md).

server-rs/crates/clarp-host/src/edge/capabilities.rs holds HOST_CONTRACT and FEATURES, whose rows stand in
capabilities/served.rs and capabilities/told.rs; the compatibility table records
every Rust contract number in a row of its own, newest first. These checks keep the two in step, as
tests/unit/test_client_contract.py did for the Python Host's constants.
"""
import pathlib
import re

ROOT = pathlib.Path(__file__).resolve().parents[3]
CAPABILITIES = ROOT / "server-rs/crates/clarp-host/src/edge"
TABLE = (ROOT / "docs/compatibility.md").read_text()
# The first Rust contract number with a row of its own (the rows before it are the Python Host's).
FIRST_RUST_ROW = 145


def host_contract():
    return int(re.search(r"pub const HOST_CONTRACT: u64 = (\d+);", (CAPABILITIES / "capabilities.rs").read_text())[1])


def features():
    found = []
    for half in ("served", "told"):
        text = (CAPABILITIES / f"capabilities/{half}.rs").read_text()
        body = re.search(r"&\[Feature\] = &\[(.*?)\n\];", text, re.S)
        assert body, f"the features of {half}.rs not found"
        rows = [(name, int(n)) for name, n in re.findall(r'\(\s*"([a-z0-9_]+)",\s*(\d+)\s*\)', body[1])]
        assert rows, f"no feature read in {half}.rs"
        found += rows
    return found


def rust_rows():
    """The table's numbered Rust rows, in the order they stand: (number, the row's text)."""
    return [(int(n), line) for line in TABLE.splitlines()
            for n in re.findall(r"^\|\s*`(\d+)`\s*\(Rust only\)", line)]


def test_the_newest_rust_row_is_the_host_contract():
    rows = rust_rows()
    assert rows, "docs/compatibility.md has no Rust contract row"
    assert rows[0][0] == host_contract(), (
        f"HOST_CONTRACT is {host_contract()} but the newest Rust row says {rows[0][0]}: add its row on top")


def test_the_rust_rows_stand_newest_first_each_once():
    numbers = [n for n, _ in rust_rows()]
    assert numbers == sorted(numbers, reverse=True), f"Rust rows out of order: {numbers[:12]}"
    assert len(numbers) == len(set(numbers)), "a Rust contract number has two rows"


def test_no_feature_is_newer_than_the_host_contract():
    late = [(name, n) for name, n in features() if n > host_contract()]
    assert not late, f"features numbered past HOST_CONTRACT {host_contract()}: {late}"


def test_each_rust_feature_has_the_row_of_its_number_and_the_row_names_it():
    rows = dict(rust_rows())
    missing = []
    for name, n in features():
        if n < FIRST_RUST_ROW:
            continue
        row = rows.get(n)
        if row is None or f"`{name}`" not in row:
            missing.append((name, n))
    assert not missing, f"features without a row of their number that names them: {missing}"


def test_numbered_releases_are_unique_across_the_whole_history():
    numbers = [int(n) for n in re.findall(
        r"^\|\s*`?(\d+)`?(?:\s*\(Rust only\))?\s*\|\s*\d+\s*\|", TABLE, re.M)]
    assert numbers == sorted(set(numbers), reverse=True), "duplicate or unordered Host contract"


def test_optional_features_keep_their_introduction_contract():
    # Older clients use the introduction number for diagnostics even on a newer Host.
    expected = {
        395: {"paired_device_confirm", "org_owner_settings"},
        387: {"personal_agent_commands"},
        377: {"host_delayed_prompts"},
        376: {"janitor_job_readiness"},
        372: {"pulse_lab_installed_tiers", "janitor_provider_catalog"},
        246: {"org_front_desk", "org_skill_content"},
        247: {"pod_ui_v1"},
        248: {"oauth_connectors"},
        249: {"list_delta", "mobile_events", "oracle_pcm16", "events_log_delta"},
        250: {"chat_read_cursor", "notification_action_target"},
        251: {"conversation_branches", "guarded_session_switch", "session_history_origins"},
        252: {"oracle_handoff_resume_receipt", "oracle_gemini_playback_drain",
              "tts_google_chirp_locales", "oracle_openai_realtime", "oracle_managed_model_receipt"},
        253: {"agy_acp_startup"},
        256: {"teams_retired"},
        257: {"first_class_modules"},
        258: {"custom_widgets"},
        260: {"oracle_gemini_models", "oracle_live_video"},
        262: {"oracle_muse_voice"},
        264: {"oracle_openai_live_model"},
        265: {"oracle_openai_live_video"},
        268: {"artifact_libraries"},
        269: {"audio_chapters"},
        270: {"intentions_qa"},
        271: {"intentions_transparency"},
        272: {"decision_catcher_janitor"},
        273: {"intentions_question_activity"},
        274: {"client_control"},
        275: {"client_control_v2"},
        276: {"chunked_uploads"},
        277: {"recordings"},
        279: {"intentions_hygiene"},
        281: {"uploads_library"},
        280: {"recordings_audio_only"},
        282: {"file_explorer_edit"},
        283: {"recordings_chunked"},
        286: {"lockdown_mode"},
        288: {"voice_barge_in_arbiter"},
        295: {"casual_view"},
        298: {"server_release_date"},
        300: {"audio_playback_progress", "audio_playback_history"},
        301: {"multi_intent_routing"},
        302: {"transcription_scribe_v3", "transcription_openrouter"},
        303: {"tool_missing"},
        304: {"proactive_thinking"},
        305: {"live_transcription_scribe_v3"},
        306: {"agent_messages_read_together"},
        307: {"artifact_libraries_etag"},
        308: {"oracle_transcript_history"},
        309: {"proactive_audit_log"},
        310: {"fluid_call_mode"},
        311: {"oracle_agent_mind"},
        337: {"call_audio_backup"},
        336: {"oracle_work_timestamps"},
        348: {"robot_pre_avatars"},
        347: {"agent_warm_on_intent"},
        345: {"browser_handoff_parent_chat"},
        346: {"multi_org", "org_rooms", "org_artifact_share", "org_shield"},
        371: {"proactive_agent_model"},
        366: {"transcribe_for_janitor"},
        378: {"org_dm_refused"},
        383: {
            "org_artifact_removal",
            "room_answer_limit",
            "org_follow_limit",
            "answered_card_words",
            "background_jobs_page_validator",
        },
        357: {"host_words"},
        386: {"agent_tags"},
        382: {"function_plugins"},
        385: {"artifact_sync"},
        384: {"plugin_janitor_controls"},
        388: {"agent_folders"},
        381: {"recording_janitor", "recording_upload_options"},
        352: {"codex_native_branches"},
        350: {"agent_profile_edit"},
        355: {"built_in_contact_edit"},
        370: {"voice_message_thinking"},
        369: {"live_turn_provenance"},
        368: {"built_in_contact_revision"},
        367: {"janitor_decisions"},
        349: {
            "artifact_history",
            "org_artifact_refs",
            "org_people",
            "org_dm",
            "org_call_transcripts",
        },
        344: {"client_control_state_delta"},
        343: {"agent_browser_handoff_cancel"},
        342: {"agent_all_settings"},
        341: {"upload_original_upgrade"},
        340: {"archived_ancestors"},
        339: {"call_live_thinking"},
        338: {"call_floor_state"},
        335: {"browser_handoff"},
        334: {"live_agent_inspector"},
        333: {"live_agent_phone_actions"},
        332: {"stream_of_thought_spoken_replies"},
        331: {"artifact_libraries_without_stories"},
        330: {"agent_files_pages", "background_jobs_ended_pages", "limits_lifted"},
        328: {"agent_portrait_remove", "agent_portrait_replace_oldest"},
        329: {"proactive_audit_steps"},
        327: {"afterthoughts_in_calls"},
        326: {"conversation_fork_front_desk"},
        325: {"stream_of_thought_settings"},
        324: {"voice_decision_confirmation"},
        323: {"janitor_preserve_enabled_on_save"},
        321: {"janitor_capture_ready"},
        320: {"stream_of_thought"},
        319: {"agent_conversation_branch", "agent_expanded_capabilities"},
        317: {"audio_chapter_thumbnails"},
        316: {"nested_audio_chapters", "nested_artifact_libraries"},
        315: {"recording_session_discard"},
        314: {"message_self_edit"},
        299: {"agent_conversations_etag"},
        297: {"client_control_android"},
    }
    offered = features()
    for number, names in expected.items():
        for name in names:
            assert [n for key, n in offered if key == name] == [number], name
