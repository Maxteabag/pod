-- What an artifact is, and what it was at each revision before.
CREATE TABLE IF NOT EXISTS artifact_revisions (
    artifact_id TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
    revision INTEGER NOT NULL,
    title TEXT NOT NULL,
    summary TEXT NOT NULL,
    content_type TEXT NOT NULL,
    content TEXT NOT NULL,
    media_id TEXT,
    sha256 TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    updated_by TEXT NOT NULL,
    PRIMARY KEY (artifact_id, revision)
);

-- A list has the newest first, and is read from somewhere in the middle. Without this every part of
-- it would put all artifacts in order anew, with all that they say.
CREATE INDEX IF NOT EXISTS artifacts_by_time ON artifacts(created_at);

-- The bytes are kept once, under their SHA-256. Sent as another type they get another ID, so that
-- nobody decides for others what the same bytes are taken for.
CREATE TABLE IF NOT EXISTS media_blobs (
    id TEXT PRIMARY KEY,
    sha256 TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    content_type TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    UNIQUE (sha256, content_type)
);

-- Who sent them. A runner is not among the users.
CREATE TABLE IF NOT EXISTS media_uploads (
    media_id TEXT NOT NULL REFERENCES media_blobs(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL,
    PRIMARY KEY (media_id, user_id)
);

-- Files that come in pieces, until nobody has asked for them for a while. The answer that one is whole
-- may have been lost, so the row stays for as long. What has arrived is beside the other files.
CREATE TABLE IF NOT EXISTS file_uploads (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    -- What a Host began is its own, and not its owner's.
    host_id TEXT,
    -- What whoever sends it calls it.
    client_upload_id TEXT NOT NULL,
    room_id TEXT,
    content_type TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    -- Once it is whole.
    media_id TEXT,
    touched_at INTEGER NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS file_uploads_by_name
    ON file_uploads(user_id, COALESCE(host_id, ''), client_upload_id);

-- The artifacts that show them, or did at an earlier revision.
CREATE TABLE IF NOT EXISTS artifact_media (
    media_id TEXT NOT NULL REFERENCES media_blobs(id) ON DELETE CASCADE,
    artifact_id TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
    PRIMARY KEY (media_id, artifact_id)
);

-- What its sender calls an artifact, so that sending it twice makes one. This stays when the artifact
-- goes, for whoever sends it again after that wants to hear that it is gone.
CREATE TABLE IF NOT EXISTS artifact_keys (
    user_id TEXT NOT NULL,
    -- What a Host sends is its own, and not its owner's.
    host_id TEXT NOT NULL,
    client_artifact_id TEXT NOT NULL,
    artifact_id TEXT NOT NULL,
    PRIMARY KEY (user_id, host_id, client_artifact_id)
);

-- What happened, in the order it was committed. A place in it is what a client sends as
-- Last-Event-ID, so a number is never used again.
CREATE TABLE IF NOT EXISTS org_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    event_type TEXT NOT NULL,
    artifact_id TEXT REFERENCES artifacts(id) ON DELETE CASCADE,
    room_id TEXT REFERENCES rooms(id) ON DELETE CASCADE,
    message_seq INTEGER UNIQUE,
    data_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS events_by_room ON org_events(room_id, event_type, seq);

-- It took back from a front desk what changed in any way. `artifact_access.sql` has another.
DROP TRIGGER IF EXISTS withdraw_desk_publication;
