-- A call between the two people of a direct message. What either of them says or shows in it is
-- nowhere in here.
CREATE TABLE IF NOT EXISTS calls (
    id TEXT PRIMARY KEY,
    room_id TEXT NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
    caller_user_id TEXT NOT NULL,
    callee_user_id TEXT NOT NULL,
    media TEXT NOT NULL CHECK (media IN ('audio', 'video')),
    state TEXT NOT NULL CHECK (state IN ('ringing', 'connecting', 'active', 'ended', 'declined',
                                         'cancelled', 'missed', 'failed')),
    end_reason TEXT,
    -- What the caller's app calls it, so that asking twice calls once.
    client_nonce TEXT NOT NULL,
    -- 1: the callee does not want to be rung in this conversation.
    silent INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    answered_at INTEGER,
    active_at INTEGER,
    ended_at INTEGER,
    -- The list is older than the word `none`, which stands here as `processing`.
    transcript_state TEXT NOT NULL DEFAULT 'off'
        CHECK (transcript_state IN ('off', 'waiting', 'recording', 'processing', 'ready',
                                    'partial', 'failed', 'deleted')),
    transcript_detail TEXT,
    -- When the two above became what they are.
    transcript_since INTEGER NOT NULL DEFAULT 0,
    transcript_artifact_id TEXT,
    revision INTEGER NOT NULL DEFAULT 1,
    -- 1 for as long as the media server may still have a room for it.
    sfu_open INTEGER NOT NULL DEFAULT 1,
    -- When the media server was last asked who is in it, and since when it has lost the room.
    checked_at INTEGER NOT NULL DEFAULT 0,
    sfu_lost_at INTEGER,
    UNIQUE (caller_user_id, client_nonce)
);
CREATE UNIQUE INDEX IF NOT EXISTS one_call_per_room ON calls(room_id)
    WHERE state IN ('ringing', 'connecting', 'active');
CREATE INDEX IF NOT EXISTS calls_by_room ON calls(room_id, created_at);
CREATE INDEX IF NOT EXISTS calls_under_way ON calls(state) WHERE sfu_open != 0;

-- The two of them, each on the one device that is in the call.
CREATE TABLE IF NOT EXISTS call_people (
    call_id TEXT NOT NULL REFERENCES calls(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL,
    device_id TEXT,
    joined_at INTEGER,
    left_at INTEGER,
    consent TEXT NOT NULL DEFAULT 'unasked'
        CHECK (consent IN ('unasked', 'yes', 'no', 'withdrawn')),
    consent_at INTEGER,
    -- 'call', 'chat_setting' or 'standing': where a yes came from, and what they had read.
    consent_source TEXT,
    consent_text_version INTEGER,
    consent_locality TEXT,
    -- Whether their app shows that the call is recorded.
    sign_shown INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (call_id, user_id)
);

-- When a call was recorded. Of any other time there is no sound.
CREATE TABLE IF NOT EXISTS call_windows (
    call_id TEXT NOT NULL REFERENCES calls(id) ON DELETE CASCADE,
    start_ms INTEGER NOT NULL,
    end_ms INTEGER,
    -- Why it ended.
    reason TEXT,
    -- From when an engine made text of it, which could be somewhere else. Always `local`.
    locality TEXT NOT NULL,
    PRIMARY KEY (call_id, start_ms)
);
-- When one of the two was cut off.
CREATE TABLE IF NOT EXISTS call_absences (
    call_id TEXT NOT NULL REFERENCES calls(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL,
    start_ms INTEGER NOT NULL,
    end_ms INTEGER,
    PRIMARY KEY (call_id, user_id, start_ms)
);

-- What the recorder has to do: to record a call, as long as both agree, and then to put together what
-- it has of it, which stands here as `transcribe`. It holds a job for as long as it keeps saying so.
CREATE TABLE IF NOT EXISTS call_jobs (
    call_id TEXT PRIMARY KEY REFERENCES calls(id) ON DELETE CASCADE,
    phase TEXT NOT NULL CHECK (phase IN ('capture', 'transcribe')),
    -- The run of the recorder that has it.
    run TEXT,
    -- 1 once that run is in the call and ready.
    ready INTEGER NOT NULL DEFAULT 0,
    -- The number of the last thing that this run said. Something older may still arrive.
    beat INTEGER NOT NULL DEFAULT 0,
    lease_until INTEGER NOT NULL DEFAULT 0,
    due_ms INTEGER NOT NULL DEFAULT 0,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT
);

-- The recording of a call that is over. Either of the two deletes it, or its time is over. What is
-- known of it stays.
CREATE TABLE IF NOT EXISTS call_recordings (
    call_id TEXT PRIMARY KEY REFERENCES calls(id) ON DELETE CASCADE,
    state TEXT NOT NULL CHECK (state IN ('processing', 'ready', 'deleted', 'failed')),
    expires_at INTEGER NOT NULL,
    size_bytes INTEGER,
    -- NULL: nobody did.
    deleted_by TEXT,
    -- The times of which there is no sound, and why.
    gaps_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS recordings_by_end ON call_recordings(expires_at)
    WHERE state IN ('processing', 'ready');

-- What one of the two, or an agent of theirs, wrote down of a call, as they sent it. What people read
-- is the artifact.
CREATE TABLE IF NOT EXISTS call_transcripts (
    call_id TEXT PRIMARY KEY REFERENCES calls(id) ON DELETE CASCADE,
    transcript_json TEXT NOT NULL
);

-- What each member said of being recorded once and for all. The latest one holds, and the earlier
-- ones stay, for they are the evidence. NULL: nothing they said before holds any more.
CREATE TABLE IF NOT EXISTS transcription_consents (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id TEXT NOT NULL,
    answer TEXT CHECK (answer IN ('always', 'ask', 'off')),
    text_version INTEGER NOT NULL,
    locality TEXT,
    answered_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS consents_by_user ON transcription_consents(user_id, id);

-- Whoever comes back to the organization is asked again.
CREATE TRIGGER IF NOT EXISTS consent_of_person_away AFTER UPDATE OF active, role ON users
WHEN NEW.active = 0 OR NEW.role = 'external_guest'
BEGIN
    INSERT INTO transcription_consents (user_id, answer, text_version, locality, answered_at)
    SELECT user_id, NULL, text_version, locality, CAST(unixepoch('subsec') * 1000 AS INTEGER)
    FROM transcription_consents WHERE user_id = NEW.id AND answer IS NOT NULL
      AND id = (SELECT max(id) FROM transcription_consents WHERE user_id = NEW.id);
END;

-- A call and its transcript are of two people in their direct message, whatever a route forgets.
CREATE TRIGGER IF NOT EXISTS call_made BEFORE INSERT ON calls
WHEN NOT EXISTS (SELECT 1 FROM dm_pairs WHERE room_id = NEW.room_id
    AND min(NEW.caller_user_id, NEW.callee_user_id) = user_a
    AND max(NEW.caller_user_id, NEW.callee_user_id) = user_b)
BEGIN SELECT RAISE(ABORT, 'call_of_two'); END;
CREATE TRIGGER IF NOT EXISTS call_person_made BEFORE INSERT ON call_people
WHEN NOT EXISTS (SELECT 1 FROM calls WHERE id = NEW.call_id
    AND NEW.user_id IN (caller_user_id, callee_user_id))
BEGIN SELECT RAISE(ABORT, 'call_of_two'); END;
-- Whoever added a transcript corrects it, and nobody else puts other words in its place.
DROP TRIGGER IF EXISTS transcript_changed;
CREATE TRIGGER IF NOT EXISTS transcript_corrected BEFORE UPDATE ON artifacts
WHEN OLD.artifact_kind = 'call_transcript' AND NOT (NEW.artifact_kind IS OLD.artifact_kind
    AND NEW.scope IS OLD.scope AND NEW.owner_user_id IS OLD.owner_user_id
    AND NEW.updated_by IS OLD.owner_user_id)
BEGIN SELECT RAISE(ABORT, 'transcript_fixed'); END;
