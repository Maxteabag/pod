-- What a member decided for themselves. What is not in here is as it is for everybody at the start.
CREATE TABLE IF NOT EXISTS member_settings (
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    word TEXT NOT NULL,
    -- From when on the device reads their direct messages on which they decided it. What they open
    -- with it is open no further back.
    from_ms INTEGER NOT NULL,
    decided_at INTEGER NOT NULL,
    PRIMARY KEY (user_id, name)
);

-- A member hears on their other devices that somebody signed in as them, and what became of it.
CREATE TRIGGER IF NOT EXISTS device_came AFTER INSERT ON devices
BEGIN
    INSERT INTO org_events (event_type, audience_user_id, at_ms, data_json)
    VALUES ('me_updated', NEW.user_id, CAST(unixepoch('subsec') * 1000 AS INTEGER), json_object(
        'org_id', (SELECT value FROM org_meta WHERE key = 'org_id'), 'change', 'devices'));
END;
CREATE TRIGGER IF NOT EXISTS device_changed
AFTER UPDATE OF kind, private_from_ms, revoked ON devices
WHEN NEW.kind != OLD.kind OR NEW.private_from_ms IS NOT OLD.private_from_ms
  OR NEW.revoked != OLD.revoked
BEGIN
    INSERT INTO org_events (event_type, audience_user_id, at_ms, data_json)
    VALUES ('me_updated', NEW.user_id, CAST(unixepoch('subsec') * 1000 AS INTEGER), json_object(
        'org_id', (SELECT value FROM org_meta WHERE key = 'org_id'), 'change', 'devices'));
END;

-- A code that a device shows, so that its member lets in their next one. It is good for minutes, and
-- what lets somebody in with it is not in here, only its hash.
CREATE TABLE IF NOT EXISTS device_codes (
    id TEXT PRIMARY KEY,
    code_hash TEXT NOT NULL UNIQUE,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    shown_by TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    -- What the device says of itself that asks with it, the number that it shows, and what it waits
    -- with. NULL until one does.
    device_name TEXT,
    device_kind TEXT,
    number TEXT,
    wait_hash TEXT UNIQUE,
    -- What the member says to that. NULL until they do.
    let_in INTEGER
);

-- What an agent on a Host of a member's asks them for: to let in a phone or another app, or a
-- computer that shows a code. It lets nobody in.
CREATE TABLE IF NOT EXISTS device_asks (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    host_id TEXT NOT NULL,
    by_agent TEXT NOT NULL,
    -- `app` or `host`, and what it is called.
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    user_code TEXT,
    asked_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    -- `yes` or `no`. NULL until the member says it.
    answer TEXT
);

-- What an agent on a Host of a member's may only do once they have said yes to it in an app of
-- theirs. `request` is the hash of the very request.
CREATE TABLE IF NOT EXISTS act_cards (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    host_id TEXT NOT NULL,
    by_agent TEXT NOT NULL,
    request TEXT NOT NULL,
    -- What its owner is asked, and the same in parts.
    question TEXT NOT NULL,
    about_json TEXT NOT NULL,
    -- `pending`, `approved` or `rejected`, and `used` once the request was done.
    status TEXT NOT NULL DEFAULT 'pending',
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    resolved_at INTEGER
);
CREATE INDEX IF NOT EXISTS act_cards_by_user ON act_cards(user_id);

-- And so they hear that a Host was signed in as theirs, or out.
CREATE TRIGGER IF NOT EXISTS host_came AFTER INSERT ON tokens
WHEN NEW.kind = 'host' AND NEW.user_id IS NOT NULL
BEGIN
    INSERT INTO org_events (event_type, audience_user_id, at_ms, data_json)
    VALUES ('me_updated', NEW.user_id, CAST(unixepoch('subsec') * 1000 AS INTEGER), json_object(
        'org_id', (SELECT value FROM org_meta WHERE key = 'org_id'), 'change', 'hosts'));
END;
CREATE TRIGGER IF NOT EXISTS host_went AFTER UPDATE OF revoked ON tokens
WHEN NEW.kind = 'host' AND NEW.user_id IS NOT NULL AND NEW.revoked != OLD.revoked
BEGIN
    INSERT INTO org_events (event_type, audience_user_id, at_ms, data_json)
    VALUES ('me_updated', NEW.user_id, CAST(unixepoch('subsec') * 1000 AS INTEGER), json_object(
        'org_id', (SELECT value FROM org_meta WHERE key = 'org_id'), 'change', 'hosts'));
END;

-- What a member's own Hosts are called, and whether each works for its owner in person.
CREATE TABLE IF NOT EXISTS member_hosts (
    host_id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name TEXT,
    -- NULL: they said nothing of it, and it goes by the device on which they approved it.
    for_owner INTEGER,
    -- Since when they say so, and from when on the app reads on which they did.
    said_at INTEGER,
    from_ms INTEGER
);

-- All of this ends with the membership. Whoever is let in again decides anew, for by then the
-- address may be somebody else's. What a chat was set to goes with it, a yes to being recorded too.
CREATE TRIGGER IF NOT EXISTS settings_of_person_away AFTER UPDATE OF active, role ON users
WHEN NEW.active = 0 OR NEW.role = 'external_guest'
BEGIN
    DELETE FROM member_settings WHERE user_id = NEW.id;
    DELETE FROM member_hosts WHERE user_id = NEW.id;
    UPDATE room_prefs SET muted_until = NULL, notify = 'all', calls = 'ring',
        transcribe = 'default', transcribe_text_version = NULL, transcribe_locality = NULL
    WHERE user_id = NEW.id;
END;
