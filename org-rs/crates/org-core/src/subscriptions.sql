-- What the agents of a Host ask to be told of. That opens nothing to them: whether an agent may know
-- of something is asked each time that it is told.
CREATE TABLE IF NOT EXISTS event_subscriptions (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    host_id TEXT NOT NULL,
    agent_name TEXT NOT NULL,
    -- One of these at most. Without any it is about everything that the agent may know of.
    artifact_id TEXT REFERENCES artifacts(id) ON DELETE CASCADE,
    room_id TEXT REFERENCES rooms(id) ON DELETE CASCADE,
    scope TEXT,
    topics_json TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
-- An agent asks for the same thing once, however often it says so.
CREATE UNIQUE INDEX IF NOT EXISTS one_subscription ON event_subscriptions(
    host_id, user_id, agent_name, coalesce(artifact_id, room_id, scope, ''));
CREATE INDEX IF NOT EXISTS subscriptions_by_artifact ON event_subscriptions(artifact_id);
CREATE INDEX IF NOT EXISTS subscriptions_by_room ON event_subscriptions(room_id);

-- An agent that is sent away takes along what it asked for there. If it is let in again, that is
-- for something else.
CREATE TRIGGER IF NOT EXISTS subscriptions_of_seat AFTER UPDATE OF state ON room_agents
WHEN OLD.state = 'active' AND NEW.state <> 'active'
BEGIN
    DELETE FROM event_subscriptions
    WHERE host_id = OLD.host_id AND agent_name = OLD.agent_name
      AND (room_id = OLD.room_id OR artifact_id IN
           (SELECT id FROM artifacts WHERE scope = 'room:' || OLD.room_id));
END;
-- So does whoever leaves the organization, for all of their Hosts.
CREATE TRIGGER IF NOT EXISTS subscriptions_of_person AFTER UPDATE OF active ON users
WHEN NEW.active = 0
BEGIN
    DELETE FROM event_subscriptions WHERE user_id = NEW.id;
END;
