-- What keeps a direct message between two people, whatever a route forgets.
CREATE TRIGGER IF NOT EXISTS dm_member_added BEFORE INSERT ON room_members
WHEN (SELECT kind FROM rooms WHERE id = NEW.room_id) = 'dm' AND (NEW.is_guest <> 0 OR NOT EXISTS
     (SELECT 1 FROM dm_pairs WHERE room_id = NEW.room_id AND NEW.user_id IN (user_a, user_b)))
BEGIN SELECT RAISE(ABORT, 'dm_members_fixed'); END;
CREATE TRIGGER IF NOT EXISTS dm_member_changed BEFORE UPDATE ON room_members
WHEN 'dm' IN (SELECT kind FROM rooms WHERE id IN (OLD.room_id, NEW.room_id))
BEGIN SELECT RAISE(ABORT, 'dm_members_fixed'); END;
CREATE TRIGGER IF NOT EXISTS dm_room_made BEFORE INSERT ON rooms
WHEN NEW.kind = 'dm' AND NEW.group_slug IS NOT NULL
BEGIN SELECT RAISE(ABORT, 'dm_group_forbidden'); END;
CREATE TRIGGER IF NOT EXISTS dm_room_changed BEFORE UPDATE OF kind, group_slug ON rooms
WHEN 'dm' IN (OLD.kind, NEW.kind) AND (OLD.kind <> NEW.kind OR NEW.group_slug IS NOT NULL)
BEGIN SELECT RAISE(ABORT, 'dm_kind_fixed'); END;

-- The pair decides who may be in the room, so it is as fixed as they are. A room that others were
-- in before does not become that of two of them.
CREATE TRIGGER IF NOT EXISTS dm_pair_made BEFORE INSERT ON dm_pairs
WHEN (SELECT kind FROM rooms WHERE id = NEW.room_id) IS NOT 'dm' OR EXISTS
     (SELECT 1 FROM room_members WHERE room_id = NEW.room_id
      AND user_id NOT IN (NEW.user_a, NEW.user_b))
BEGIN SELECT RAISE(ABORT, 'dm_members_fixed'); END;
CREATE TRIGGER IF NOT EXISTS dm_pair_changed BEFORE UPDATE ON dm_pairs
BEGIN SELECT RAISE(ABORT, 'dm_members_fixed'); END;

-- An agent that has left stays in the conversation as a line, whoever sent it away.
CREATE TRIGGER IF NOT EXISTS dm_agent_left AFTER UPDATE OF state ON room_agents
WHEN OLD.state = 'active' AND NEW.state = 'removed'
BEGIN
    INSERT INTO dm_notices (room_id, user_id, type, ts_ms, said_json)
    VALUES (NEW.room_id, NEW.owner_user_id, 'agent_left', NEW.removed_at, json_object(
        'seat_id', NEW.id, 'agent_name', NEW.agent_name, 'history', NEW.history,
        'joined_at_ms', coalesce(NEW.joined_at, NEW.created_at)));
END;
-- Nothing lets a Host into the room whose agent is not let in, or not any more. So it hears by itself
-- that something became of it, and nobody else hears that.
CREATE TRIGGER IF NOT EXISTS dm_agent_out AFTER UPDATE OF state ON room_agents
WHEN OLD.state IN ('requested', 'active') AND NEW.state IN ('declined', 'removed')
BEGIN
    INSERT INTO org_events (event_type, room_id, at_ms, audience_user_id, audience_host_id, data_json)
    VALUES ('dm_updated', NEW.room_id, CAST(unixepoch('subsec') * 1000 AS INTEGER),
        NEW.owner_user_id, NEW.host_id, json_object(
        'org_id', (SELECT value FROM org_meta WHERE key = 'org_id'),
        'room_id', NEW.room_id, 'change', 'agents'));
END;
-- So does one whose agent goes on from another computer of its owner, and takes its place along.
CREATE TRIGGER IF NOT EXISTS dm_agent_moved AFTER UPDATE OF host_id ON room_agents
WHEN OLD.host_id <> NEW.host_id
BEGIN
    INSERT INTO org_events (event_type, room_id, at_ms, audience_user_id, audience_host_id, data_json)
    VALUES ('dm_updated', OLD.room_id, CAST(unixepoch('subsec') * 1000 AS INTEGER),
        OLD.owner_user_id, OLD.host_id, json_object(
        'org_id', (SELECT value FROM org_meta WHERE key = 'org_id'),
        'room_id', OLD.room_id, 'change', 'agents'));
END;
-- Whoever leaves takes their agents along, and the other one is told.
CREATE TRIGGER IF NOT EXISTS dm_person_left AFTER DELETE ON room_members
WHEN (SELECT kind FROM rooms WHERE id = OLD.room_id) = 'dm'
BEGIN
    UPDATE room_agents SET state = 'removed', removed_at = CAST(unixepoch('subsec') * 1000 AS INTEGER)
    WHERE room_id = OLD.room_id AND owner_user_id = OLD.user_id
      AND state IN ('requested', 'active');
    INSERT INTO org_events (event_type, room_id, at_ms, data_json)
    VALUES ('dm_updated', OLD.room_id, CAST(unixepoch('subsec') * 1000 AS INTEGER), json_object(
        'org_id', (SELECT value FROM org_meta WHERE key = 'org_id'),
        'room_id', OLD.room_id, 'change', 'closed'));
END;
-- Nobody can say yes to an agent of the other one then, so its request is over as well.
CREATE TRIGGER IF NOT EXISTS dm_requests_over AFTER DELETE ON room_members
WHEN (SELECT kind FROM rooms WHERE id = OLD.room_id) = 'dm'
BEGIN
    UPDATE room_agents SET state = 'removed', removed_at = CAST(unixepoch('subsec') * 1000 AS INTEGER)
    WHERE room_id = OLD.room_id AND state = 'requested';
END;
-- Whoever is no member any more, or only a guest, is in none. An identity provider writes this too.
CREATE TRIGGER IF NOT EXISTS dm_person_away AFTER UPDATE OF active, role ON users
WHEN NEW.active = 0 OR NEW.role = 'external_guest'
BEGIN
    DELETE FROM room_members WHERE user_id = NEW.id
    AND room_id IN (SELECT room_id FROM dm_pairs WHERE NEW.id IN (user_a, user_b));
END;
-- Whoever comes back to the organization is in their direct messages again.
CREATE TRIGGER IF NOT EXISTS dm_person_returned AFTER UPDATE OF active, role ON users
WHEN NEW.active != 0 AND NEW.role != 'external_guest'
 AND (OLD.active = 0 OR OLD.role = 'external_guest')
BEGIN
    INSERT OR IGNORE INTO room_members (room_id, user_id, is_guest)
    SELECT room_id, NEW.id, 0 FROM dm_pairs WHERE NEW.id IN (user_a, user_b);
END;

-- What was made in a direct message, or for a room alone, stays there. Nobody else is given it,
-- and it does not come to belong anywhere else.
CREATE TRIGGER IF NOT EXISTS dm_artifact_made BEFORE INSERT ON artifacts
WHEN (SELECT kind FROM rooms WHERE id = NEW.source_room_id) = 'dm'
 AND NEW.scope <> 'room:' || NEW.source_room_id
BEGIN SELECT RAISE(ABORT, 'dm_scope_required'); END;
CREATE TRIGGER IF NOT EXISTS dm_artifact_moved BEFORE UPDATE OF scope, source_room_id ON artifacts
WHEN (OLD.scope <> NEW.scope OR OLD.source_room_id IS NOT NEW.source_room_id)
 AND (OLD.scope LIKE 'room:%' OR NEW.scope LIKE 'room:%'
      OR 'dm' IN (SELECT kind FROM rooms WHERE id IN (OLD.source_room_id, NEW.source_room_id)))
BEGIN SELECT RAISE(ABORT, 'dm_scope_fixed'); END;
CREATE TRIGGER IF NOT EXISTS dm_artifact_granted BEFORE INSERT ON artifact_grants
WHEN EXISTS (SELECT 1 FROM artifacts a WHERE a.id = NEW.artifact_id AND (a.scope LIKE 'room:%'
     OR (SELECT kind FROM rooms WHERE id = a.source_room_id) = 'dm'))
BEGIN SELECT RAISE(ABORT, 'dm_scope_fixed'); END;
CREATE TRIGGER IF NOT EXISTS dm_artifact_published BEFORE INSERT ON desk_publications
WHEN EXISTS (SELECT 1 FROM artifacts a WHERE a.id = NEW.artifact_id AND (a.scope LIKE 'room:%'
     OR (SELECT kind FROM rooms WHERE id = a.source_room_id) = 'dm'))
BEGIN SELECT RAISE(ABORT, 'dm_scope_fixed'); END;
