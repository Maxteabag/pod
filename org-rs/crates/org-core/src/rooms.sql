-- The two people of a direct message, for good. There is one room for each two of them.
CREATE TABLE IF NOT EXISTS dm_pairs (
    user_a TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    user_b TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    room_id TEXT NOT NULL UNIQUE REFERENCES rooms(id) ON DELETE CASCADE,
    PRIMARY KEY (user_a, user_b),
    CHECK (user_a < user_b)
);
CREATE INDEX IF NOT EXISTS dm_pairs_by_second ON dm_pairs(user_b);

-- An agent that one of the two let into their direct message, or that asks to be. Its Host reads
-- the whole of it, or what came since.
CREATE TABLE IF NOT EXISTS room_agents (
    id TEXT PRIMARY KEY,
    room_id TEXT NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
    owner_user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    host_id TEXT NOT NULL,
    agent_name TEXT NOT NULL,
    history TEXT NOT NULL DEFAULT 'all' CHECK (history IN ('new', 'all')),
    from_seq INTEGER NOT NULL,
    from_ms INTEGER NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('requested', 'active', 'declined', 'removed')),
    created_at INTEGER NOT NULL,
    removed_at INTEGER,
    removed_by TEXT
);
CREATE UNIQUE INDEX IF NOT EXISTS one_active_seat ON room_agents(room_id, host_id, agent_name)
    WHERE state = 'active';
CREATE UNIQUE INDEX IF NOT EXISTS one_open_request ON room_agents(room_id, host_id, agent_name)
    WHERE state = 'requested';
CREATE INDEX IF NOT EXISTS seats_by_host ON room_agents(host_id, state);

-- The Hosts that had the seat of an agent before the one that has it now.
CREATE TABLE IF NOT EXISTS room_agents_before (
    seat_id TEXT NOT NULL REFERENCES room_agents(id) ON DELETE CASCADE,
    host_id TEXT NOT NULL,
    PRIMARY KEY (seat_id, host_id)
) WITHOUT ROWID;

-- What a room is to one of its people, and to nobody else.
CREATE TABLE IF NOT EXISTS room_prefs (
    room_id TEXT NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    last_read_seq INTEGER NOT NULL DEFAULT 0,
    muted_until INTEGER,
    notify TEXT NOT NULL DEFAULT 'all',
    calls TEXT NOT NULL DEFAULT 'ring',
    -- 'default': what they said of being recorded in general holds here too.
    transcribe TEXT NOT NULL DEFAULT 'default',
    -- What they had been told of it when they chose this. An 'always' holds for no more than that.
    transcribe_text_version INTEGER,
    transcribe_locality TEXT,
    -- When they opened it themselves. Until something happens in it, only then is it listed.
    opened_at INTEGER,
    PRIMARY KEY (room_id, user_id)
);

-- Whom a message in a room that is no direct message is meant for, as it was when it was sent.
CREATE TABLE IF NOT EXISTS room_mentions (
    room_id TEXT NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    seq INTEGER NOT NULL REFERENCES room_messages(seq) ON DELETE CASCADE,
    -- 1: it answers a message of theirs, and does not name them.
    is_answer INTEGER NOT NULL,
    PRIMARY KEY (room_id, user_id, seq)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS room_mention_of ON room_mentions(seq);

-- What a sender calls a message of theirs, so that sending it twice posts it once.
CREATE TABLE IF NOT EXISTS message_keys (
    room_id TEXT NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
    from_user_id TEXT NOT NULL,
    from_agent TEXT NOT NULL DEFAULT '',
    client_message_id TEXT NOT NULL,
    seq INTEGER NOT NULL REFERENCES room_messages(seq) ON DELETE CASCADE,
    PRIMARY KEY (room_id, from_user_id, from_agent, client_message_id)
);
CREATE INDEX IF NOT EXISTS message_key_of ON message_keys(seq);
CREATE INDEX IF NOT EXISTS messages_by_room ON room_messages(room_id, seq);

-- A file that was sent to a room. It is not among the files of the organization: a server that
-- does not know this table does not find it, rather than take it for one of those.
CREATE TABLE IF NOT EXISTS room_media (
    id TEXT PRIMARY KEY,
    room_id TEXT NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    content_type TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS room_media_by_room ON room_media(room_id);
CREATE INDEX IF NOT EXISTS room_media_by_hash ON room_media(sha256);

-- The artifacts that show it, or did at an earlier revision. That opens it to nobody: it says what
-- goes with an artifact that is deleted.
CREATE TABLE IF NOT EXISTS artifact_room_media (
    media_id TEXT NOT NULL REFERENCES room_media(id) ON DELETE CASCADE,
    artifact_id TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
    PRIMARY KEY (media_id, artifact_id)
);
CREATE INDEX IF NOT EXISTS room_media_of_artifact ON artifact_room_media(artifact_id);

-- Lines that the server itself has to say about somebody in a room, most of them in a direct message.
CREATE TABLE IF NOT EXISTS dm_notices (
    room_id TEXT NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    type TEXT NOT NULL,
    ts_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS notices_by_room ON dm_notices(room_id, ts_ms);
