-- What the members are told of each other. The console, a directory and an identity provider all
-- write these tables, so the tables themselves put it into the log. Neither a name nor words are
-- in it: whoever hears of a change reads the member again.
CREATE TRIGGER IF NOT EXISTS member_joined AFTER INSERT ON users WHEN NEW.active != 0
BEGIN
    INSERT INTO org_events (event_type, data_json) VALUES ('member_updated', json_object(
        'org_id', (SELECT value FROM org_meta WHERE key = 'org_id'), 'user_id', NEW.id,
        'profile_revision', NEW.profile_revision, 'change', 'joined'));
END;
CREATE TRIGGER IF NOT EXISTS member_came_or_went AFTER UPDATE OF active ON users
WHEN (NEW.active != 0) != (OLD.active != 0)
BEGIN
    INSERT INTO org_events (event_type, data_json) VALUES ('member_updated', json_object(
        'org_id', (SELECT value FROM org_meta WHERE key = 'org_id'), 'user_id', NEW.id,
        'profile_revision', NEW.profile_revision,
        'change', CASE WHEN NEW.active != 0 THEN 'joined' ELSE 'left' END));
END;
CREATE TRIGGER IF NOT EXISTS member_changed AFTER UPDATE OF role, profile_revision ON users
WHEN NEW.role != OLD.role OR NEW.profile_revision != OLD.profile_revision
BEGIN
    INSERT INTO org_events (event_type, data_json) VALUES ('member_updated', json_object(
        'org_id', (SELECT value FROM org_meta WHERE key = 'org_id'), 'user_id', NEW.id,
        'profile_revision', NEW.profile_revision,
        'change', CASE WHEN NEW.role != OLD.role THEN 'role' ELSE 'profile' END));
END;
-- The groups of a member are part of what they are to the others.
CREATE TRIGGER IF NOT EXISTS member_entered_group AFTER INSERT ON group_members
BEGIN
    INSERT INTO org_events (event_type, data_json)
    SELECT 'member_updated', json_object(
        'org_id', (SELECT value FROM org_meta WHERE key = 'org_id'), 'user_id', id,
        'profile_revision', profile_revision, 'change', 'role')
    FROM users WHERE id = NEW.user_id AND active != 0;
END;
CREATE TRIGGER IF NOT EXISTS member_left_group AFTER DELETE ON group_members
BEGIN
    INSERT INTO org_events (event_type, data_json)
    SELECT 'member_updated', json_object(
        'org_id', (SELECT value FROM org_meta WHERE key = 'org_id'), 'user_id', id,
        'profile_revision', profile_revision, 'change', 'role')
    FROM users WHERE id = OLD.user_id AND active != 0;
END;

-- A device that an administrator's code signed in as somebody who was here already, before
-- devices were told apart, waits for that member like one that comes now. It is looked for once.
UPDATE devices SET private_from_ms = NULL
WHERE NOT EXISTS (SELECT 1 FROM org_meta WHERE key = 'admitted_devices_wait') AND id IN (
    SELECT json_extract(a.metadata_json, '$.device_id')
    FROM audit_log a JOIN invites i ON i.id = a.resource
    WHERE a.action = 'auth.join' AND a.outcome = 'success' AND i.target_user_id IS NOT NULL);
INSERT OR IGNORE INTO org_meta (key, value) VALUES ('admitted_devices_wait', '1');
