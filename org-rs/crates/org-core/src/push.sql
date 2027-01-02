-- The phones that are told of something while their app is not running. What reaches one is as good
-- as a key to it, so it is in no answer, no log and no event.
CREATE TABLE IF NOT EXISTS push_devices (
    device_id TEXT PRIMARY KEY REFERENCES devices(id) ON DELETE CASCADE,
    platform TEXT NOT NULL,
    environment TEXT NOT NULL,
    -- What it is reached by: for what a person is shown, and for a call.
    alert TEXT,
    voip TEXT,
    features_json TEXT NOT NULL DEFAULT '[]',
    -- The address at which the app knows this organization, for it may know several.
    origin TEXT,
    previews INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL
);

-- What a phone is still to be told: one line for each conversation, each call, and each thing that
-- needs an administrator, however much happened. What there is to say is looked up when it is said.
CREATE TABLE IF NOT EXISTS push_queue (
    device_id TEXT NOT NULL REFERENCES push_devices(device_id) ON DELETE CASCADE,
    topic TEXT NOT NULL CHECK (topic IN ('message', 'call', 'attention')),
    id TEXT NOT NULL,
    -- Grows with everything that happens, so that whoever sent the one leaves the next.
    mark INTEGER NOT NULL,
    due_ms INTEGER NOT NULL,
    tries INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (device_id, topic, id)
);
CREATE INDEX IF NOT EXISTS pushes_by_time ON push_queue(due_ms);

-- A device that is signed out, and one that turns out to be a Host, is told nothing any more.
CREATE TRIGGER IF NOT EXISTS push_forgotten AFTER UPDATE OF revoked, kind ON devices
WHEN NEW.revoked != 0 OR NEW.kind = 'host'
BEGIN
    DELETE FROM push_devices WHERE device_id = NEW.id;
END;
