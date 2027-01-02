//! The second half of [`super::FEATURES`]: what a client is told of turns, conversations and
//! agents, and the numbered features that came after it.

use super::Feature;

pub(super) const TOLD: &[Feature] = &[
    // `GET` and `PATCH /orgs/{org_id}/settings`: `scrub_secrets`, `room_full_access` and
    // `org_agents_reach_owner` beside `scrub_contact_info` and `personal_agent_read`; verified
    // agents change them in the owner's own turn and put a card otherwise.
    ("org_owner_settings", 399),
    // `left` in `GET /orgs`: the organizations that this computer has left while agents here work
    // for them. `DELETE /orgs/{org_id}?agents=release` makes those their owner's own with it.
    ("orgs_left", 397),
    // `DELETE /orgs/{org_id}/artifacts/{id}`: the owner has something of theirs be at an
    // organization no more that is not on this computer.
    ("org_artifact_removal", 383),
    // `POST /orgs/{org_id}/rooms/{room_id}/limit`: how many turns the agents here have in a room in
    // an hour at most, where their owner wants a limit.
    ("room_answer_limit", 383),
    // `POST /orgs/{org_id}/subscriptions/limit`: how often what an agent follows gives it a turn,
    // and how long agents go on among themselves there, where their owner wants a number for it.
    ("org_follow_limit", 383),
    // `said` on the message that tells an agent how a card in the Host's own words was answered:
    // what its owner was asked, with the names and in both languages.
    ("answered_card_words", 383),
    // A heartbeat names itself on live events. A settled turn names its closing log revision.
    ("live_turn_provenance", 369),
    // `said` on a line of the Host's own in a chat: what kind of thing it is, the names in it, and
    // the same in both languages. What the Host tells an agent about an organization is an automated
    // row (`automation_kind` `organization`), and its owner reads such a line instead.
    ("host_words", 357),
    // A new agent with no picture, symbol or face of its name has a robot of its tool as its
    // `avatar_url` (`/static/avatars/robots/<tool>/<file>`), the same one until it has a picture.
    ("robot_pre_avatars", 348),
    // `GET` and `POST /agent-profile`: how one agent speaks and the picture it wears, changed for
    // that agent and no contact.
    ("agent_profile_edit", 350),
    // `POST /personas/update` changes the name, voice and personality of a built-in contact too,
    // kept as the owner's version; `original_name` and `POST /personas/restore` are the way back.
    ("built_in_contact_edit", 355),
    // A changed built-in contact says its `revision`; an update or a restore with `if_revision` is
    // refused where another version stands there by now.
    ("built_in_contact_revision", 368),
    // `POST /transcribe` for a janitor (`X-Transcription-Session`): a recording it writes down,
    // heard as its owner set the Host to hear and answered to nobody.
    ("transcribe_for_janitor", 366),
    ("chat_view", 145),
    // Fork replies share the same conversation and carry their provider session ID.
    ("conversation_fork", 153),
    ("helper_ended_unreported", 155),
    ("agent_api_status", 154),
    // `POST /agent-transit`: an agent moves to another tool with its conversation.
    ("agent_backend_transit", 158),
    // A move carries the tools the agent used and what they gave back, and attached files as
    // their paths: what an app says is carried (issue 720).
    ("agent_backend_transit_tools", 161),
    ("agent_backend_transit_queue", 202),
    ("agent_backend_transit_account_wait", 203),
    ("agent_backend_transit_checkpoint", 204),
    ("agent_backend_transit_recorded_checkpoint", 205),
    // An agent can move to Muse Code (`muse`) with its conversation: the tool's row of
    // `GET /agent-model-options` says `available` instead of `not_supported`, and the move
    // writes a session of its own the agent's next turn resumes.
    ("agent_backend_transit_muse", 229),
    // The `turn` object of a row that closes a turn that did not complete carries `reason`:
    // the Host's sentence of why it ended (issue 729).
    ("turn_end_reason", 162),
    // The prompt a goal's owner is woken with is an automated row (`automation_kind` `goal`,
    // text "Goal check-in"), in the queue as well, and is not edited there (owner, 23 Nov).
    ("goal_wake_quiet", 163),
    // In a turn for another agent that the user wrote into, a note that answers the user gives
    // the live turn back to the agents (a `turn` op, `audience` `agents`) and a later message of
    // the user's gives it back to the user; what the agent writes after such a note is the
    // agents' from the first read on, so nothing is shown and then hidden (rule FU, by place).
    ("turn_audience_returns", 164),
    // A backend `agy-acp`: Antigravity driven over the Agent Client Protocol (`agy acp`),
    // beside `agy`, with its program, sign-in, models and conversations (`runs_through`).
    ("backend_agy_acp", 165),
    ("antigravity_acp_only", 217),
    // A turn whose conversation no longer fits its model fails as `prompt_too_long`, its own
    // kind, which says to compact the conversation or start a new one; never tried again.
    ("prompt_too_long", 166),
    // Before an agent's account is used up, its row says that it is near a limit
    // (`backend_quota` with `state` `near`, `used_percentage`, `window`, `resets_at` and
    // `failover`): from four fifths of the five hours and nine tenths of the week, and only
    // where no other seat of its tool would take its turn (`clarp_kernel::quota_near`). The
    // apps are told when it appears, changes or clears (`agent-roster`, `backend-quota`).
    ("backend_quota_near", 167),
    // A message the user sends to a busy `agy-acp` agent is offered to its running turn, as
    // one to a busy Claude agent is: read into it, or answered as a turn of its own in the
    // same process, and otherwise run after it.
    ("agy_acp_steering", 168),
    // The user's messages that wait behind a turn go to the tool together, in order and
    // numbered, as one turn when it starts; a queue item and the event it joined with say
    // `read_together` while a turn runs that cannot take it (owner, 23 Nov 2026).
    ("queued_read_together", 169),
    ("agent_messages_read_together", 306), // other agents' too, each under its sender's name
    // A Codex agent can be bound to a model provider of its own (`codex_home`,
    // `codex_provider` on `POST /agents` and `POST /agent-provider`): its turns run in that
    // Codex home and on that provider only, and fail as `provider_mismatch` otherwise. An
    // agent's `cloud_speech` keeps its words from speech providers in the cloud.
    ("codex_own_provider", 170),
    // A turn is over when its tool says so in its own end line (Claude Code's `result`,
    // Grok's end, Codex's `turn.completed`), not when its process exits a moment later: its
    // `turn.ended_at_ms`, `worked_ms` and the agent's state say that line. The next
    // turn is launched once the process is gone (`clarp_actor::lingering`, issue 750).
    ("turn_over_at_answer", 172),
    // A turn whose agent's folder is gone fails at once, never tried again, as the kind
    // `folder_missing`, with a sentence that names the folder (issue 758).
    ("folder_missing", 173),
    // The conversation view only grows: a reply enters `view=conversation` once what it is can
    // no longer change (other words or a message read into the turn come next, or the turn
    // ends), each answer to each message of the user's stays there, and no row ever leaves it
    // (`clarp_actor::conversation::anchors`, issue 745).
    ("conversation_view_grows", 174),
    // An answer is spoken only when its send asks for it (`synthesize_audio: true`), on every
    // tool and for every sender: a send that says nothing is answered in text, a person's
    // too, and its tool is not told how to speak. A person's words in a call are speech, as
    // before (owner, 24 Nov 2026). A reword and a Send now take the app's setting now in
    // place of the waiting message's, and an answer to a request is spoken when it asks.
    ("spoken_when_asked", 171),
    // The usage warnings know the pool of seats: an agent's row says that its tool's account
    // is used up only where no seat of the tool's pool would take its turn (`failover`), with
    // the soonest moment a seat regains room; `GET /backend-usage` gives each tool with a pool
    // a summary of it (`pool`: seats, with room, the one in use, the next one, the next reset);
    // a hard limit (`provider-limit`) is not told while a seat would take the turn, and a turn
    // that waits for an account shows the pool's reset.
    ("quota_pool", 176),
    // The owner's settings of lanes from his apps: `GET /lane-settings` gives each tool's
    // switch, the count and memory all lanes share, the idle time and what the lanes hold now
    // (an agent's tools may read it too); `POST /lane-settings` changes them with the owner's
    // token only, in the Host's `config.toml`, and every app is told
    // (`lane-settings-updated`, issue 779).
    ("lane_settings", 178),
    // The lanes' limits follow the memory the machine has free (issue 792): `GET /lane-settings`
    // says `limits` (`"auto"`, the default, or `"fixed"`), `reserve_percent`, `ceiling`, and in
    // `held` what the machine has free, what auto keeps free of new lanes and what is left
    // (`available_mb`, `reserve_mb`, `room_mb`); `POST` sets any of them.
    ("lane_auto_limits", 180),
    // `transcript-updated` says the head revision and conversation the row has. An
    // `agent-roster` event about one agent of the kind `helper-state`, `mute-changed`,
    // `chat_view` or `agent-transit` (as a change of backend begins) carries `fields`, the
    // fields of the agent's snapshot row its change moved, as the row has them; a helper's
    // also carries `parent` with the maker's `fields` that its helpers decide. An app patches
    // its rows and reads nothing (`crate::roster_fields`, issue 809).
    ("roster_fields", 182),
    // `GET /agents/{session}` answers one agent's row exactly as `GET /agents/snapshot` has
    // it, for an event about one agent that does not carry its change (issue 809).
    ("agent_row", 183),
    // The live turn carries `read_rows`: the rows of the messages read into it as it ran, so a
    // client puts its working line below a message steered into it (issue 808).
    ("live_read_rows", 185),
    // A person's send never waits behind a turn that is not a person's: that turn makes way at
    // once, and the agent is left a note to take it up again (issue 839).
    ("owner_preempts", 187),
    // A `limited` turn says what it waits for, as a word an app keys on rather than its words:
    // `waits_for` `"network"` or `"quota"` (the only usage limit), in `live_activity`,
    // `agent-activity` and `agent-state`'s `detail` (issue 834). Hosts of contracts 188 to 193
    // also said `"machine"`, for a start held for the machine's pressure; no turn is held for it
    // from 194 (`lanes_live`).
    ("waits_for", 188),
    // A message's `/log` row read into a turn other than its own carries `read_into`, that
    // turn's trace (its `turn_id`) and number, from its first revision: the row alone tells a
    // message read into the running turn from one that waits (issue 845).
    ("read_into", 189),
    // A turn whose process something outside the Host ended with a signal fails as the kind
    // `ended_from_outside`, in the Host's words with the signal, never as the tool's failure,
    // never tried again (issue 829).
    ("ended_from_outside", 190),
    // A failed turn names its failure's kind (`ended_from_outside`, `usage_limit`, `auth`, ...)
    // as `kind` on the `turn` object of the row that closes it, and as `failure_kind` on the
    // `/log` row that says why it failed, so an app tells a turn ended from outside from the
    // tool's error without reading words (issue 829).
    ("failure_kind", 191),
    // The owner's send to an agent whose running turn is not a person's is read into that turn
    // where its tool takes it now (Claude Code, agy-acp, a Codex turn on its lane): nothing is
    // cut, and from its reading on the turn is the owner's in his chat. Only where it cannot be
    // steered does the turn make way (`owner_preempts`, issue 839).
    ("owner_steers", 192),
    // An agent's tools need not present the administrator's token (#795): with the token of the
    // agents' tools they read `GET /agents/snapshot`, `/attention/inbox` and `/turn-queue`
    // (through bound privacy, as the turn they present), and `clarp-admin persona create`,
    // `portrait add|select` and `agent archive` act for the agent of a verified turn and its
    // own helpers. Outside a turn a tool finds that token in `tools.toml`, which install-host
    // writes beside `config.toml`. A call with the administrator's token from no app and no
    // turn is named in the Host's log, as is one in the owner's mode (`X-Clarp-Owner-Mode`).
    ("tools_owner_free", 193),
    // `GET /lane-settings` says `live` (the lanes that live, per tool, busy and idle) and
    // `cold_starts_last_hour` (the turns that started their tool anew, per tool), as it has since
    // 186, and nothing of the machine's pressure: no turn waits for it (the owner, 25 Nov 2026).
    // `turn_pressure_admission`, its thresholds and `held_for_pressure` are gone.
    ("lanes_live", 194),
    // How a message was read into a turn other than its own: `read_into.at` on its `/log` row,
    // and `read_rows_at` beside the live turn's `read_rows`, `start` (with the turn's own
    // message, in the prompt it started with) or `steer` (as it ran). A message read at the
    // start splits none of the turn's work (issue 859).
    ("read_into_at", 195),
    // `GET /search?q=` (and `clarp-admin search`): the rows of every conversation the caller
    // may read that have the words, newest first, paged, from an index kept as rows change,
    // `partial` while older history is still being read into it (issue 803).
    ("message_search", 196),
    // The live turn says whether its tool takes a message of the owner's into it now
    // (`steerable`, also on `GET /turn-queue`). `POST /turn-queue/<id>/steer` reads one of the
    // owner's waiting messages into it now, older ones first; `POST /turn-queue/<id>/take-over`
    // has one take over a running turn: the turn ends as stopped for a newer message and that
    // message runs next; the queue is not held (issue 867).
    ("queue_steer", 197),
    // `GET /events?gzip=1` with `Accept-Encoding: gzip` sends the stream gzipped, one gzip stream
    // flushed at each event, so each event is read the moment it comes and what the events
    // repeat is sent once (issue 879). Without `gzip=1` the stream goes plain, as before.
    ("events_gzip", 198),
    // `GET /events?rows=1`: a `transcript-updated` carries `rows_from` (the head the previous one
    // of the same conversation told) and, to such a connection, the rows above it (`rows`,
    // `rows_latest`) where they are at most 20 and 16 KB and read within 200 ms (issue 879).
    ("events_rows", 199),
    // Any agent puts any agent away or takes it back (`clarp-admin agent archive [--restore]`,
    // from its own verified turn), not only itself and its own helpers (the owner, 26 Nov 2026).
    // An agent that is away says who put it there: `archived_by` on its row, on the answer and
    // on the `archive-changed` event; each archive and restore is a line in the Host's log.
    ("archive_by_anyone", 200),
    // On `/events?compact=1`, a resume that missed events, and a connection that fell behind
    // (which is then not cut off), is told so first (`agent-roster` with `resync`, `truncated`, `skipped`)
    // and given only the newest `transcript-updated` of each chat and `agent-activity`
    // of each agent of what it missed, the rest as before; such a connection without
    // `Last-Event-ID` is given no replay. Without `compact=1` all is as before (issue 882).
    ("compact_resume", 201),
    // Every agent row says whether the agent can answer now, and if not why and until when:
    // `availability {state, text, since_ms, back_at_ms, queue_ahead, last_alive_ms}`, live as an
    // `agent-roster` event of kind `availability`; and every event stream is sent one
    // `host-updating` before the Host stops (`crate::availability`, issue 918).
    ("agent_availability", 206),
    // `GET /events?rows=1&rows_automated=0|1&rows_coordination=auto`: the carried rows are read
    // with the reader's own `/log` options, echo `/log`'s coordination fields (`rows_coordination`,
    // `hidden_after`), and are not carried where the chat's visibility changed since the
    // connection's last rows of it; one read per event and set of options (issue 928).
    ("events_rows_options", 207),
    // What the owner's Send does while the agent works, one setting of the Host's for every app
    // (issue 920): `GET /send-settings` says `while_busy` (`steer`, the default, `after_turn` or
    // `take_over`), `POST /send-settings` changes it and every app is told
    // (`send-settings-updated`). `POST /send` takes `while_busy`: for the owner's own send while
    // a turn runs, read in, wait for the turn, or stop it and run next; where the turn cannot
    // take words at all, `steer` stops it instead. The answer says `while_busy` (what was done)
    // and, where that is not what was asked, `fallback` with the chip's line.
    ("send_while_busy", 208),
    // `GET /events?live_change=1` says its `stream_id` first (a `stream` event), and
    // `POST /events/{stream_id}/live` from the token that opened it changes the chats it follows;
    // the stream says `live-changed` where the change takes effect (issue 892).
    ("events_live_change", 209),
    // `GET /host/start` says which run of the Host answers (`instance`) and how far its start has
    // come (`stage`: `starting`, `agents`, `started`). The Host answers `/server-info`,
    // `/host/start`, `/events` (a call's ring once the calls are recovered) and a named agent's
    // `/log` and `/live` from the first moment of its start, the last two from what the agent's
    // log committed until it is open; an owner's plain `/send` once it is kept on disk, any
    // other once its agent is open (in a call once `started`), the roster once every agent's row is read or open, everything else once
    // `started`: a request is held, never refused. An installer holds an install good once the
    // run that answered says `started` (issue 935).
    ("host_start_readiness", 210),
    // A helper reads `running` while a helper below it, at any depth and not put away, works,
    // and its own state again once the last of them stops; its makers count it as working
    // meanwhile, and each helper above one that starts or stops is told by a `helper-state`
    // event of its own (issue 936).
    ("helper_state_below", 211),
    // `GET /events?chat_previews=1&visible=...` sends, of every chat not both followed and on
    // screen, an `agent-roster` of kind `preview` with its list fields at most every 5 s in
    // place of its transcript, activity, state and status lines; `POST /events/{id}/live`
    // sets `visible` with `live` (issues 905 and 913).
    ("events_chat_previews", 212),
    // The owner's optional visible first acknowledgment for a newly started text turn.
    ("text_turn_ack", 214),
    // Provider-attributed OpenCode turn accounting and OpenRouter's own key usage.
    ("opencode_provider_usage", 215),
    // The local tools token reaches HTTP routes with the agent's own identity and privacy.
    ("agent_token_api", 216),
    // `GET /search` with `session=` says how many rows of that chat match (`total`); with
    // `positions=1` also where each stands, oldest first (`positions`, the newest 2000), for a
    // bar in the chat that steps from match to match.
    ("search_positions", 218),
    // The chat list's line of a message is what it holds, never its Markdown: an agent row's
    // `last_message_preview`, a notification's `preview_parts`, a kind and its values each app
    // words in the user's language, and `GET /log` carries the chat's line too.
    ("chat_preview_parts", 219),
    ("host_health_metrics", 221),
    ("oracle_eleven_realtime", 224),
    ("oracle_eleven_norwegian_transcription", 224),
    // The owner's notifications per event (`clarp_kernel::notify_events`): `GET` and
    // `POST /notification-settings` (one choice per event and per agent, kept on the Host,
    // told as `notification-settings-changed`; `call` is the ring switch), `event`, `alert` and
    // `message_id` on `user-notification`, the events `failed`, `job_done` and
    // `helper_report`, and `POST /chat-read` (`chat-read`, and a silent `read` push that takes
    // a chat's notifications down, also when a chat is opened or a request ends).
    ("notification_events", 227),
    // `undo_ms` on a resolve or a form submit holds the answer from the agent so that the user
    // can take it back: `undoable`/`undo_until` while held, `POST /decisions/{id}/undo` and
    // `POST /artifacts/{id}/submissions/{submission_id}/undo`, also of a queued message the
    // agent has not started.
    ("decision_undo", 228),
    // An approval takes the user's own words (`answer: {"text"}`), told to the agent as no
    // approval; approval rows say `allow_custom_text: true`.
    ("approval_custom_text", 228),
    // `POST /decisions/{id}/match`: what a spoken answer to a request means
    // (`contract/fixtures/decision-voice-match.json`).
    ("decision_voice_match", 228),
    // `POST /agent-snooze` keeps a chat's `snoozed_until` epoch-ms deadline on the Host across
    // every app, clears it on expiry or a new agent message, and broadcasts `agent-roster`
    // `snooze-changed` (issue #871).
    ("chat_snooze", 234),
    // A helper's chat holds the turns other agents give it as its conversation: in its `/log`
    // a turn another agent started has its prompt and its answers in `view=conversation`,
    // anchored as a user's turn's are, its audience still the agents'
    // (`clarp_actor::conversation::in_conversation_view`, issue 745).
    ("helper_conversation", 175),
    // An agent's row of `GET /agents/snapshot` says `helper_chat: true` where its chat was a
    // helper's, whatever its role is now; a move takes it along, so a moved helper's chat keeps
    // the turns other agents gave it (issue 777).
    ("helper_chat", 177),
    // The words of an agent bound to a model provider of its own are read by its owner, by
    // itself and the agents bound as it is, and by the agents its owner lets in (`readers`);
    // every other agent, another Host and a tool that cannot say whose turn it is is refused
    // (403 `bound_conversation`), given rows and events blank (`words_withheld`), and given
    // that a message of it came, not its words. An agent asks for a reader on a card
    // (`crate::bound_privacy`, issue 751).
    ("bound_privacy", 179),
    // A Stop in one sentence for people, built from what it left: the answer to `POST /stop`
    // says it as `text`, and the agent's activity (snapshot, `agent-activity`) and the Stop's
    // `agent-state` detail as `stop_text`, so every app shows the same line (issue 811).
    ("stop_receipt_text", 184),
    // `&px=64|128|256` on the address of an agent's or a persona's picture, its own or one
    // this Host ships (`/static/avatars/`, `/static/janitor-avatars/`), gives a square JPEG
    // of it made once and kept; an address with the picture's current `v` may be kept by
    // whoever fetched it.
    ("avatar_thumbnails", 160),
    ("waited_send_order", 115),
    // GET /turn-queue reads the same priority order the mailbox dispatches.
    ("queue_user_first", 118),
    // What the user's last compaction of an agent did, on its row (`last_compaction`).
    ("compaction_outcome", 107),
    ("voice_profile", 109),
    ("voice_pool", 123),
    ("voice_for_helpers", 135),
    ("cross_origin_read", 139),
    ("peer_snapshot", 140),
    ("voice_provider_maps", 122),
    ("speech_outcome", 109),
    ("pairing_identity", 114),
    ("previous_server_ids", 144),
    ("hidden_coordination", 120),
    ("coordination_working_state", 124),
    ("agent_moved", 125),
    // `GET /agents/places`, and `hosts` and `along` in `POST /agent-moved`: what an agent has in its
    // organizations goes along with it.
    ("agent_places", 397),
    // An `agy-acp` agent can be bound to an isolated Antigravity profile and provider of its own
    // (`agy_home`, `agy_provider` on `POST /agents` and `POST /agent-provider`): its turns run
    // with isolated `--gemini-dir`, `--app-data-dir`, `--disable-telemetry`, and validated
    // `provider.toml` credentials, failing closed as `provider_mismatch` and protected by
    // `bound_privacy`.
    ("agy_own_provider", 230),
    // Per-contact lossless session history and fresh/compacted session rotation:
    // `GET /agents/{session}/sessions`, `GET /agents/{session}/sessions/{history_id}`,
    // `POST /agents/{session}/sessions/new` (`mode: "fresh" | "compacted"`),
    // `POST /agents/{session}/sessions/{history_id}/restore`, and
    // `DELETE /agents/{session}/sessions/{history_id}`.
    ("contact_session_history", 232),
    // Host module manifest: top-level sorted `modules` array on `GET /server-info` advertising
    // enabled canonical module IDs (`[modules]` preset/enable/disable in `config.toml`).
    ("module_manifest", 233),
    // Pending decision IDs and counts embedded on agent snapshot rows with caller-specific
    // bound-privacy visibility (issue 934).
    ("snapshot_pending_decisions", 235),
    // Byte-budgeted `GET /log?...&budget=1` pages (256 KiB page cap, >128 KiB preview rows cut
    // to 16 KiB with `truncated: true` and `full_bytes`) plus `GET /log-row?session=&id=` (issue 881).
    ("log_budget", 236),
    // Model-accurate `context_window` across all backends, non-Claude `context_tokens`, and
    // full per-window `account_quota` on snapshot rows and `GET /live` (issue 869).
    ("agent_context_quota", 237),
    // Opt-in incremental delta responses on `GET /agents/snapshot?after_revision=N` and
    // `GET /background-jobs?after_revision=N` with `removed` IDs and `full: true` fallback (issue 890).
    ("snapshot_delta", 238),
    ("background_jobs_delta", 238),
    // Structured git diff inspection (`GET /agents/{session}/diff`) and line-comment submission
    // (`POST /agents/{session}/diff-comments`) for an agent's worktree (issue 872).
    ("review_diff", 239),
    // Helper turn token/cost rollups onto launching parent `/log` turns and daily per-agent cost
    // summary via `GET /agents/{session}/cost` (issue 903).
    ("turn_helper_cost", 240),
    // Read-only conversation forks across Claude, Codex, OpenCode/DeepSeek, and Grok (issue 891).
    ("multi_backend_conversation_forks", 241),
    ("transcription_gemini", 242),
    ("live_transcription", 242),
    ("host_mode_managed", 243),
    ("gateway_backend", 243),
    ("loaded_skills", 243),
    ("audio_central", 244),
    ("managed_tiers", 245),
    ("org_speech", 245),
    ("centralized_oracle", 245),
    ("managed_host_activity", 245),
    ("org_front_desk", 246),
    ("org_skill_content", 246),
    ("pod_ui_v1", 247),
    ("oauth_connectors", 248),
    ("list_delta", 249),
    ("mobile_events", 249),
    ("oracle_pcm16", 249),
    ("events_log_delta", 249),
    ("chat_read_cursor", 250),
    ("notification_action_target", 250),
    ("conversation_branches", 251),
    ("guarded_session_switch", 251),
    ("session_history_origins", 251),
    ("oracle_handoff_resume_receipt", 252),
    ("oracle_gemini_playback_drain", 252),
    ("oracle_managed_model_receipt", 252),
    ("tts_google_chirp_locales", 252),
    ("oracle_openai_realtime", 252),
    ("agy_acp_startup", 253),
    ("upload_image", 254),
    ("decision_snooze", 255),
    ("teams_retired", 256),
    ("first_class_modules", 257),
    ("custom_widgets", 258),
    ("host_auto_update", 259),
    ("oracle_gemini_models", 260),
    ("oracle_live_video", 260),
    ("goals_module_janitor", 261),
    ("oracle_muse_voice", 262),
    ("conversation_fork_all_turns", 263),
    ("oracle_openai_live_model", 264),
    ("oracle_openai_live_video", 265),
    ("oracle_openai_live_1_2_pack", 266),
    ("claude_mcp_mode", 284),
];
