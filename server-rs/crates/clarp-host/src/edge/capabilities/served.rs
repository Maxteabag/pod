//! The first half of [`super::FEATURES`]: what a client can ask this Host to serve or do.
//!
//! A new feature goes at the top.

use super::Feature;

pub(super) const SERVED: &[Feature] = &[
    // The words of an app's page reach the one who asked for them. What is kept of a command has
    // none, and nothing that was typed. A chat its reader may not read is told only as one.
    ("client_control_page_words", 400),
    // An administrator of an organization sees somebody's computers there, and signs one out.
    ("org_member_hosts", 398),
    // The recording of an organization's call, and a text that its people add to it.
    ("org_call_recordings", 396),
    // The user says once that a device which an agent paired is theirs.
    ("paired_device_confirm", 395),
    // `by_agent` and `turn` on every command to an app: who has it done, by name, and whether the
    // user had asked for it. Both are null for the user's own.
    ("client_control_by_agent", 394),
    ("artifact_library_memberships", 390),
    ("transcription_fallbacks", 389),
    ("agent_folders", 388),
    // A signed personal turn on a Host not managed by an organization.
    ("personal_agent_commands", 387),
    ("agent_tags", 386),
    ("artifact_sync", 385),
    ("plugin_janitor_controls", 384),
    ("background_jobs_page_validator", 383),
    ("function_plugins", 382),
    ("recording_janitor", 381),
    ("recording_upload_options", 381),
    // `/artifacts/{id}/links` and `/received`: an artifact is sent to anybody with a link that
    // carries its key, and what such a link leads to is filed in the library `received`.
    ("share_links", 380),
    ("host_delayed_prompts", 377),
    ("janitor_job_readiness", 376),
    ("hotseat_switching", 375),
    ("janitor_provider_catalog", 372),
    ("pulse_lab_installed_tiers", 372),
    // Agent model selection and effort in proactive settings and audit entries.
    ("proactive_agent_model", 371),
    ("voice_message_thinking", 370),
    ("janitor_decisions", 367),
    ("codex_native_branches", 352),
    // `GET /artifacts/{id}/revisions`, `POST /artifacts/{id}/restore` and a `PATCH` that brings a new
    // file: every kind with content keeps what it was, and its next version has the id it has.
    ("artifact_history", 349),
    // `/orgs/{org_id}/artifacts/{id}/*`, `/orgs/{org_id}/pull`, `/changes`, `/subscriptions` and
    // `/settings`: an artifact that is shared is one for everybody there, with its files, its
    // history and who may read it, and an agent hears of what changes.
    ("org_artifact_refs", 349),
    // `/orgs/{org_id}/members*` and `/profile`: who is there, and what the owner is called there.
    ("org_people", 349),
    // `/orgs/{org_id}/dms*`: an agent asks to come into a chat of its owner's with somebody, and
    // writes there as itself.
    ("org_dm", 349),
    // What such a request came to is told the agent once, a no as well, and stands in `refused`
    // beside what still waits.
    ("org_dm_refused", 378),
    // `/orgs/{org_id}/rooms/{room_id}/calls` and `/calls/{call_id}*`: the calls of such a chat, and
    // what was said in them.
    ("org_call_transcripts", 349),
    // `POST /agents/{session}/warm`: an agent's lane started while its user still writes.
    ("agent_warm_on_intent", 347),
    // `/orgs` and `POST /agent-org`: organizations this computer belongs to, any number of them
    // at once, and which of them each agent works for.
    ("multi_org", 346),
    // `/orgs/{org_id}/rooms*`: its agents sit in an organization's rooms and answer there.
    ("org_rooms", 346),
    // `POST /artifacts/{id}/share-to-org`, `/org-sync` and `org_sync` on an artifact: an
    // organization has it too, and gets each change of it.
    ("org_artifact_share", 346),
    // `/orgs/{org_id}/shield*`: what a room can have done here, what was tried, and whether it
    // holds.
    ("org_shield", 346),
    // The card of a helper's `/browser-handoffs` is in the chat of the agent it works for, which
    // `card_session` names; the helper is told how it ended.
    ("browser_handoff_parent_chat", 345),
    // `POST /client-control/state/delta`: a device's state without the catalog the Host has of it.
    ("client_control_state_delta", 344),
    // `POST /browser-handoffs/{id}/cancel` by an agent in its own name, and `cancelled_by`.
    ("agent_browser_handoff_cancel", 343),
    // The rest of the owner's settings and actions, by an agent in its own name: an intention's
    // action, a Live Agent's switch, dismiss and undo, what another agent made, managed speech.
    ("agent_all_settings", 342),
    // `PUT /uploads/{id}/original`: an image sent small first gets its full-resolution original.
    ("upload_original_upgrade", 341),
    // `archived_ancestors` in the list without archived agents: the agents put away above the
    // listed ones, each with its own maker.
    ("archived_ancestors", 340),
    // `/call-thinking/sessions` and `call_thinking` on `POST /send`: a model looks things up while
    // the user still speaks in a call. Off until they switch it on (`/call-thinking/settings`).
    ("call_live_thinking", 339),
    // `POST /calls/floor`: the phone says whether its user talks. In a call the model of a check
    // chooses how its finding reaches the user, and it counts as said once it was heard.
    ("call_floor_state", 338),
    // `kind: "call"` on `POST /recordings/sessions`, `?kind=` on the lists, `POST /recordings/{id}/keep`.
    ("call_audio_backup", 337),
    ("oracle_work_timestamps", 336),
    // `/browser-handoffs`: an agent's live private browser, seen and worked by its owner.
    ("browser_handoff", 335),
    // `checks` and `unsettled` on `GET /recordings/sessions/{id}/live-agent`: what it made of the words.
    ("live_agent_inspector", 334),
    // Which Live Agent phone actions run at once and what their receipts can undo.
    ("live_agent_phone_actions", 333),
    // An agent that the Live Agent of a recording messages answers aloud where the phone is not muted.
    ("stream_of_thought_spoken_replies", 332),
    // `artifact_count`, `total_artifact_count` and `GET /artifacts?library_id=` leave out Stories.
    ("artifact_libraries_without_stories", 331),
    // `offset` on `GET /agent-files`, `total` and `next_offset` in its answer.
    ("agent_files_pages", 330),
    // `ended_next` on `GET /background-jobs`, and `ended_before` for the jobs that ended before.
    ("background_jobs_ended_pages", 330),
    // Four and more options in a question, libraries, chapters, tables, tags and checklists of any
    // count, a snooze to any later moment, a personality of 20000 characters: `docs/compatibility.md`.
    ("limits_lifted", 330),
    // `steps` and `steps_left_out` on an entry of `GET /proactive-audit`: what the check looked at.
    ("proactive_audit_steps", 329),
    // `remove_portrait` on `POST /agent-portraits`: a portrait the agent does not wear is let go.
    ("agent_portrait_remove", 328),
    // `add_media_asset` with three kept takes the place of the oldest the agent does not wear.
    ("agent_portrait_replace_oldest", 328),
    // A tap of proactive thinking is said aloud in the call the user is in with its agent: its
    // `audio` clip names the call (`call_id`). `freshness` on an entry of the audit trail.
    ("afterthoughts_in_calls", 327),
    // What is sent in Conversation view while a turn runs is judged (`casual_director`).
    ("conversation_fork_front_desk", 326),
    // The janitors `live_agent` and `live_listener` of `recordings`, with `effort` and `default_tier`.
    ("stream_of_thought_settings", 325),
    ("voice_decision_confirmation", 324),
    ("janitor_preserve_enabled_on_save", 323),
    ("janitor_capture_ready", 321),
    // `/recordings/sessions/{id}/live-agent`: what is asked for in passing while a recording runs.
    ("stream_of_thought", 320),
    // `POST /agents/{session}/branch` from an agent's own turn, `branched_by` on a row.
    ("agent_conversation_branch", 319),
    // What the owner may do, an agent does in its own name (`controls::owner_or_agent`), unless an
    // organization manages the Host; `"when": "turn_end"` for a saved chat; lists that leave out
    // a private agent's rows instead of refusing.
    ("agent_expanded_capabilities", 319),
    // `form_artifact_id` on a request that asks for a form, which is `blocking` meanwhile.
    ("html_form_attention", 318),
    ("audio_chapter_thumbnails", 317), // `thumbnail_url` on `chapters` and `chapter_sections`.
    // `level`, `parent_index` and `chapter_sections` on an audio artifact's chapters.
    ("nested_audio_chapters", 316),
    ("nested_artifact_libraries", 316), // `parent_library_id`, `include_sublibraries=true`
    ("recording_session_discard", 315), // `DELETE /recordings/sessions/{id}`
    ("message_self_edit", 314),         // `edited_at_ms` and `edit_history` on a reply's row.
    ("dashboard_validate_only", 312),   // `PUT /dashboards/{id}?validate_only=1`
    ("oracle_agent_mind", 311),         // `delegation_strategy: "agent_mind"` on an Oracle v2 call
    ("fluid_call_mode", 310),           // `call_mode` and `heard_playback` on `POST /send`
    // `WS /transcribe/live` with Scribe v3 Live or Gemini Live (`live_streaming_engine`).
    ("live_transcription_scribe_v3", 305),
    ("oracle_transcript_history", 308), // `GET /oracle/transcript`: whole Oracle threads.
    ("proactive_audit_log", 309),       // `audit_log`, and `GET`/`DELETE /proactive-audit`.
    // `/proactive-settings`, `/agent-proactive`, the agent row's choices, a tap's `proactive`.
    ("proactive_thinking", 304),
    // A turn whose agent's CLI is not installed, or is a version the Host cannot run, fails at
    // once as `tool_missing` with the install and sign-in commands; the CLI is found live, so
    // one installed after the Host started runs without a restart.
    ("tool_missing", 303),
    ("transcription_scribe_v3", 302), // `elevenlabs:scribe_v3` among the hosted engines.
    // OpenRouter's engines (`openrouter:microsoft/mai-transcribe-2.5` and two more) behind
    // one OpenRouter key; each accepts an agent's set of languages.
    ("transcription_openrouter", 302),
    // A routed send's `orchestrator.decision` carries `dispatches` and `unplaced`.
    ("multi_intent_routing", 301),
    // `playback_progress` on audio rows, and `GET`/`PUT /artifacts/{id}/playback-progress`.
    ("audio_playback_progress", 300),
    // `PUT /artifacts/{id}/playback-history`, and `GET /artifacts/playback-history`.
    ("audio_playback_history", 300),
    ("agent_conversations_etag", 299),
    ("artifact_libraries_etag", 307),
    ("server_release_date", 298),
    ("client_control_android", 297),
    ("steer_answered", 296),
    ("casual_view", 295),
    ("auto_model_discovery", 294),
    ("toolchain_update", 294),
    ("lockdown_device_scope", 293),
    ("lockdown_mode_v2", 292),
    ("pulse_lab", 291),
    ("pod_ui_multimodal", 290),
    ("pod_ui_v2", 289),
    ("voice_barge_in_arbiter", 288),
    ("managed_pod_v1", 287),
    ("local_computer_bridge", 287),
    ("lockdown_mode", 286),
    ("janitor_defaults", 285),
    ("janitor_default_tiers", 313), // `fast` and `deep` in `/janitors/defaults`.
    ("intentions_qa", 270),
    ("intentions_hygiene", 279),
    ("intentions_question_activity", 273),
    ("intentions_transparency", 271),
    ("decision_catcher_janitor", 272),
    ("client_control", 274),
    ("file_explorer_edit", 282),
    ("uploads_library", 281),
    ("recordings_chunked", 283),
    ("recordings_audio_only", 280),
    ("recordings", 277),
    ("chunked_uploads", 276),
    ("chunked_upload_resume", 278),
    ("client_control_v2", 275),
    ("audio_chapters", 269),
    ("artifact_libraries", 268),
    ("delegator_history", 267),
    ("e2e_tunnel_v1", 256),
    // What agents make and ask: the library, the inbox, requests and every way they end.
    // `GET /attention/inbox`: what agents made, a page at a time.
    ("attention_index", 2),
    // A failed turn says itself as every app draws it: `error` on the `/log` row that tells
    // it, on the live turn and on `agent-activity`, with a stable code, one sentence in
    // Norwegian and English, the actions that fit and the tool's raw words
    // (`docs/turn-errors.md`).
    ("turn_error_explained", 220),
    // `POST /turn-retry`: the message of a failed turn sent again, now, at a time, or after
    // the conversation was made shorter.
    ("turn_retry", 220),
    ("artifact_summary_v1", 73),
    // `GET /agents/snapshot` and `GET /artifacts` carry a weak `ETag` per caller, and
    // `If-None-Match` with it is answered 304 (issue 805).
    ("list_etags", 181),
    // Render specs: a small form drawn by the app from a closed catalog, answered once; a
    // spec only for an exact client name at its minimum. Contract 111 adds per-client
    // negotiation and administrator export while retaining the original feature number.
    ("render_spec", 102),
    ("render_spec_v2", 133),
    ("render_spec_answered_button", 138),
    ("flat_artifact_responses", 1),
    ("artifacts", 1),
    // What an agent publishes: `POST /media`, an agent's gallery, a file fetched whole or in parts.
    ("media", 1),
    ("media_manage", 113),
    // A report: a page of HTML an agent hands its user, served behind its policy; what it
    // was, version by version; and the origins its page may reach.
    ("html_reports", 19),
    ("html_report_revisions", 49),
    ("html_form_network", 59),
    ("html_form_events", 51),
    ("html_form_reply_audio", 50),
    ("form_answer_rows_hidden", 131),
    // Background jobs, and a cancel that names the run it means.
    ("background_jobs", 1),
    ("provider_background_tasks", 24),
    ("diagnostics", 1),
    ("client_events_kept", 146),
    ("stalled_turn", 149),
    ("agent_state", 156),
    // Pairing codes and devices with tokens of their own.
    ("pairing", 1),
    // Calls: the Host's record of who is in a phone's call, on hold and on the floor
    // (`/calls`, the `group-call` event, `call_id` of a send; `docs/group-calls.md`).
    ("group_calls", 60),
    // Rings: an agent calls its owner, and answering starts a call in which the agent's
    // opening line is heard first (`/calls/ring`, the `agent-ring` event and push;
    // `docs/agent-rings.md`). The ring whose line is said, and not the one that listens
    // first.
    ("agent_rings", 64),
    ("ring_answer_grace", 150),
    // A ring held as a live voice call: placed with what its producer says of an event,
    // answered with a grant, and held on a socket of its own between the phone and a voice
    // (`conversation_mode: agent_live_v1`, `GET /calls/ring/live`, its close and its switch).
    ("agent_ring_live", 71),
    // A phone switches rings off for itself (`/calls/ring/device`).
    ("agent_ring_device_optout", 72),
    ("agent_ring_listen_first", 74),
    ("call_transcription_policy", 74),
    // The user calls an agent that takes calls live (`POST /calls/live`; `call_mode` of an
    // agent in the list).
    ("agent_call_live", 76),
    ("agent_live_call_mode", 151),
    // The Oracle: the voice a user speaks with hands-free. Its calls of the second kind
    // (`GET /oracle/v2`, with what `GET /oracle/status` says of them) and the work it hands
    // to agents (`/oracle/delegations`); who its contact is (`/oracle/contact`); a call in
    // which everything goes to the contact; a call that goes on in the thread of its owner
    // and contact, or begins anew; and the cues of sound a call plays. Its calls of the
    // first kind are not built, and the status says so. A call is put through to an agent
    // and back (`oracle_handoff`; `docs/oracle-handoff.md`). Its second voice is Gemini Live.
    ("oracle", 1),
    ("oracle_contact", 7),
    ("oracle_direct_contact", 8),
    ("oracle_context_memory", 9),
    ("oracle_earcons", 15),
    ("oracle_handoff", 22),
    ("oracle_gemini_voice", 36),
    ("oracle_internal_primary", 231),
    // The chip a phone shows of the fleet on its lock screen is kept current by pushes
    // (`POST /devices/live-activity`; `docs/live-items.md` §8). Listed only by a Host that
    // can reach an activity: one with a relay and an account of its own there.
    (super::CHIP, 45),
    // `POST /turn-queue/resume`.
    ("turn_queue_resume", 7),
    // The heartbeat: the owner's settings, an agent's switch and cadence, and the turn an
    // idle agent that asked for it is given (`/heartbeat/settings`, `/agent-heartbeat`).
    ("heartbeat", 1),
    // A running turn as items that appear, grow and settle: `live` events on `/events?live=`
    // and `GET /live` (`docs/live-items.md`).
    ("live_items", 42),
    // A settled turn can be folded from the conversation alone: every row a turn writes
    // carries the turn's trace, what the agent said its phase, the turn's last row how the
    // turn ended, and a tool an interrupted turn cut off reads `interrupted`.
    ("log_turn_summary", 47),
    // Plans with goals: `/task-plan`, `/task-plans`, `/task-plan/action`.
    ("durable_task_goals", 21),
    // Native Codex goals, with a persistent app-server lane only while the goal needs it.
    ("agent_goals", 5),
    // Goals kept current by the Goal keeper: `plan.goal.updater` beside the owner's own
    // checkpoint, `plan.updater`, a criterion set aside, a paused goal's step that keeps
    // its place.
    ("goal_ledger", 52),
    ("goal_updater", 96),
    // A receipt for everything the keeper did with a goal: `plan.updater.last_receipt`,
    // `receipts` on the keeper's runs, `clarp-goal receipts`.
    ("goal_keeper_receipts", 97),
    // A goal older than the keeper's first look back is read from its start once, and a
    // goal that has stalled says so, by a rule.
    ("goal_keeper_stalled", 98),
    ("background_job_cancel_generation", 23),
    // A send that says it came from the desk is not pushed to the phone.
    ("desktop_send_quiet_push", 27),
    ("push_fcm", 88),
    ("agent_live_fcm", 94),
    ("live_activity_fcm", 95),
    ("decision_lifecycle", 28),
    // A session the owner names (`[agents] decision_on_behalf_sessions`) answers a request in his
    // place, in its own turn: the Host knows the turn by the token it gave it (`turn_identity.rs`).
    ("decision_on_behalf", 79),
    // A quiet agent (a janitor) never reaches its owner by itself: its row says so, its turns tell
    // nobody, and it is in none of the lists the roster's members make.
    ("quiet_agents", 56),
    // An agent nobody named takes a free contact of its tool's pool or one minted for it
    // (`POST /agents` with `auto_contact` or `mint_contact`), and a running agent is given one
    // (`POST /agent-assign`). A minted contact has no picture here yet: a Python Host with
    // pictures off or no key mints the same contact without one and lists this all the same.
    ("auto_contact_minting", 85),
    // A Stop says who stopped the agent and why, an agent's own turn known by its token; and a
    // turn nothing runs is repaired, which here gives nothing back: nothing can be busy with
    // no process behind it (`controls.rs`).
    ("turn_slot_repair", 61),
    ("text_input_requests", 29),
    ("artifact_pins", 38),
    // `POST /devices` takes a phone's own grant, and the Host pushes by it.
    ("push_grants", 39),
    // Agents that make agents: who made an agent, how a helper's work stands
    // (`/agent-helper-state`), and what an agent's row says of the ones it made.
    ("helper_agents", 13),
    ("helper_state_backend", 152),
    ("claude_subagent_cells", 14),
    // An agent forks itself into helpers that start from its conversation and each get a
    // task (`POST /agents/<session>/fork`). Each child starts from the conversation as
    // words (`fork: seed`): a tool's own copy of a conversation is not made here yet.
    ("agent_fork", 41),
    ("agent_creation_details", 1),
    // `GET /agents/snapshot?include_archived=0` and `GET /agents/archived`.
    ("snapshot_without_archived", 82),
    // `DELETE /devices` and `GET /devices/push-tokens`.
    ("push_unregister", 93),
    ("launch_directories", 1),
    // An agent's row says that its tool's account is used up (`backend_quota`), and the apps
    // are told to read the rows again when that changes (`agent-roster`, `backend-quota`):
    // for Codex by what Codex writes of its account and by a turn that failed for a usage
    // limit, for Claude by what Claude Code says as it runs. No provider is asked.
    ("backend_quota", 3),
    // A tool signed in and out from an app (`/backend-auth/login`, `/login-code`, `/logout`).
    // Listed only by the Host that keeps the machine's tools (`--accounts select`): every
    // other refuses the change.
    ("backend_auth", 1),
    // The desk of the machine's account seats (`GET /hotseat/desk`): every saved account of
    // the agents' tools with its windows, its state and its clocks, read with the owner's
    // own tool when an app asks for a reading. Listed only by a Host that was told the tool.
    (super::SEATS, 84),
    ("hotseat_desk_actions", 86),
    ("hotseat_desk_read_status", 148),
    // How the account seats stand as they were last read (`GET /hotseat/status`,
    // `clarp.hotseat-status/1`): served from what was kept, nothing read for it. Listed by
    // every Host, as there: the strict answer of a Host without the owner's tool says so.
    ("accounts_hotseat", 78),
    ("account_harness_metadata", 147),
    // Signing OpenCode and DeepSeek in to their providers of models from an app
    // (`/harness-providers`); with it an app lists every harness's login
    // (`/backend-auth?harnesses=all`). A change is made only by a Host that keeps this
    // machine's tools (`--accounts select`); any other refuses it in words.
    ("harness_model_providers", 75),
    ("transcription", 1),
    // What an agent says aloud (`/tts/providers`, `/voices`, `/voice-catalog`,
    // `/voice-preview`, the clips): five built-in engines, among them Google's Chirp 3 HD
    // voices and its refusal of an old adapter that took its id. Custom speech adapters are
    // not run here (docs/differences.md).
    ("tts", 1),
    ("controller_narration", 8),
    ("controller_actions", 63),
    ("remote_action", 1),
    ("tts_provider_google", 69),
    ("tts_google_id_guard", 70),
    // The clips of a reply, to play it again (`GET /clips/message`).
    ("message_audio_replay", 1),
    // How speech in is set from an app (`/transcription-providers`): the Host's language,
    // an agent's own language or set of up to three, an agent's own engines in the order
    // they are tried, Google's Chirp 3 among them; and the chat a recording is for, the one
    // its client names (`X-Transcription-Session`), else the one it last opened. Another
    // engine for long recordings is not built here (docs/differences.md).
    ("transcription_language", 31),
    ("transcription_agent_language", 32),
    ("transcription_agent_language_set", 53),
    ("transcription_session_header", 33),
    ("transcription_agent_engine", 34),
    ("transcription_agent_engine_fallback", 37),
    ("transcription_google_chirp", 35),
    // What a Host's janitors run: a scheduled task (`scheduled-prompt`), and the adaptive
    // interval every run of an interval ends with (worked, idle, failed; `cadence`).
    ("janitor_scheduled_tasks", 58),
    ("janitor_adaptive_intervals", 57),
    // A turn that fails is told: `interrupted` with its reason, its message and the
    // provider's own words, a row under its message, and `account_plan`.
    ("turn_failure_reason", 54),
    // Where the owner is (`/location`, an agent asks for it) and an event an agent asks to
    // be put in the owner's calendar (`/calendar/request`).
    ("location", 1),
    ("calendar", 1),
    // An agent whose user is with another raises its hand (`/herald/settings`).
    ("herald", 1),
    // How the agents speak: the owner's personalities and the humanness of a spoken reply.
    ("personalities", 1),
    // The skills kept installed for the tools (`/managed-skills`): listed only by a Host that
    // keeps them, one started with `--accounts select` and a tree of skills.
    ("managed_skills", 1),
    ("agent_portraits", 1),
    ("voice_humanness", 46),
    // The router of spoken messages (`/orchestrator/*`).
    ("orchestrator", 1),
    // Helpers and background processes counted apart, and one job's detail
    // (`GET /background-jobs/<id>`).
    ("background_process_detail", 16),
    // OpenCode's and DeepSeek's efforts, model by model.
    ("opencode_model_efforts", 25),
    // `GET /status` `runtime`: true of this Host, where nothing is drained: a turn lives in
    // its shim across a restart of the Host (docs/differences.md).
    ("runtime_drain_status", 62),
    // A quiet stream of events is sent a heartbeat as an event of its own, which EventSource
    // shows (`event: heartbeat`).
    ("sse_heartbeat", 44),
    // A work label that outlived the work behind it is retired: a job nobody can be asked
    // after goes stale and then is lost, a helper that sits idle has reported, and an idle
    // agent's own label older than two hours is taken back. The label checker among the
    // janitors is made here and does not run (docs/differences.md).
    ("stale_work_labels", 17),
    // The Host's own terminal (`GET /server-terminal`, a socket): a login shell in the
    // home of whoever the Host runs as, for the administrator and a device of full scope.
    ("server_home_terminal", 48),
    // What a user send's delivery is, on `GET /log` and its feed (`delivery_*`), and the
    // `delivery-updated` hint: in the in-process mode, the Host owning its turns itself.
    ("send_delivery_state", 81),
];
