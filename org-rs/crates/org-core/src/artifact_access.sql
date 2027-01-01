-- What an artifact that its owner deleted was called by, and whose it was. Whoever deletes it again
-- is told that it is done, and to anybody else it was never there.
CREATE TABLE IF NOT EXISTS deleted_artifacts (
    artifact_id TEXT PRIMARY KEY,
    owner_user_id TEXT NOT NULL,
    deleted_at INTEGER NOT NULL
);

-- A file that no artifact shows is open to every member who has its ID. One that an artifact has
-- shown does not come to be that again when the artifact is gone.
CREATE TRIGGER IF NOT EXISTS media_shown AFTER INSERT ON artifact_media
BEGIN
    UPDATE media_blobs SET shown = 1 WHERE id = NEW.media_id;
END;
UPDATE media_blobs SET shown = 1
WHERE shown = 0 AND id IN (SELECT media_id FROM artifact_media);

-- A front desk answers with what a group published, as it was then. When the artifact says
-- something else, or is not the group's any more, the desk has to be asked again. Who else may
-- read it is nothing to the desk.
CREATE TRIGGER IF NOT EXISTS withdraw_changed_publication AFTER UPDATE ON artifacts
WHEN OLD.revision != NEW.revision OR OLD.title != NEW.title OR OLD.content != NEW.content
  OR OLD.content_type != NEW.content_type OR OLD.sha256 != NEW.sha256 OR OLD.scope != NEW.scope
  OR OLD.source_room_id IS NOT NEW.source_room_id OR OLD.source_agent IS NOT NEW.source_agent
BEGIN
    DELETE FROM desk_publications WHERE artifact_id = OLD.id;
END;

-- What somebody may do with an artifact also hangs on their groups and on their role. An
-- administrator, a directory and an identity provider all change these, so the tables themselves
-- tell them. It is the rule of `artifacts::allowed`, and a test there holds the two together.
CREATE INDEX IF NOT EXISTS artifacts_by_scope ON artifacts(scope);
CREATE TRIGGER IF NOT EXISTS artifacts_opened_to_group AFTER INSERT ON group_members
WHEN (SELECT active != 0 AND role IN ('member', 'group_admin') FROM users WHERE id = NEW.user_id)
BEGIN
    INSERT INTO org_events (event_type, audience_user_id, at_ms, data_json)
    SELECT 'artifact_access_changed', NEW.user_id, CAST(unixepoch('subsec') * 1000 AS INTEGER),
        json_object('org_id', (SELECT value FROM org_meta WHERE key = 'org_id'),
            'artifact_id', a.id, 'access', a.scope_role, 'sharing_revision', a.sharing_revision,
            'ts_ms', CAST(unixepoch('subsec') * 1000 AS INTEGER))
    FROM artifacts a
    LEFT JOIN artifact_grants g ON g.artifact_id = a.id AND g.user_id = NEW.user_id
    WHERE a.scope = 'group:' || (SELECT slug FROM groups WHERE id = NEW.group_id)
      AND a.owner_user_id != NEW.user_id
      AND (g.role IS NULL OR g.role = 'view' AND a.scope_role = 'edit');
END;
CREATE TRIGGER IF NOT EXISTS artifacts_closed_with_group AFTER DELETE ON group_members
WHEN (SELECT active != 0 AND role IN ('member', 'group_admin') FROM users WHERE id = OLD.user_id)
BEGIN
    INSERT INTO org_events (event_type, audience_user_id, at_ms, data_json)
    SELECT 'artifact_access_changed', OLD.user_id, CAST(unixepoch('subsec') * 1000 AS INTEGER),
        json_object('org_id', (SELECT value FROM org_meta WHERE key = 'org_id'),
            'artifact_id', a.id, 'access', coalesce(g.role, 'none'),
            'sharing_revision', a.sharing_revision,
            'ts_ms', CAST(unixepoch('subsec') * 1000 AS INTEGER))
    FROM artifacts a
    LEFT JOIN artifact_grants g ON g.artifact_id = a.id AND g.user_id = OLD.user_id
    WHERE a.scope = 'group:' || (SELECT slug FROM groups WHERE id = OLD.group_id)
      AND a.owner_user_id != OLD.user_id
      AND (g.role IS NULL OR g.role = 'view' AND a.scope_role = 'edit');
END;
-- 0 to 2: nothing, to read, to change. The columns say what each of the two roles comes to.
CREATE TRIGGER IF NOT EXISTS artifacts_by_new_role AFTER UPDATE OF role ON users
WHEN NEW.role != OLD.role AND NEW.active != 0
BEGIN
    INSERT INTO org_events (event_type, audience_user_id, at_ms, data_json)
    SELECT 'artifact_access_changed', NEW.id, CAST(unixepoch('subsec') * 1000 AS INTEGER),
        json_object('org_id', (SELECT value FROM org_meta WHERE key = 'org_id'),
            'artifact_id', id, 'access', CASE is_now WHEN 0 THEN 'none' WHEN 1 THEN 'view'
                                                     ELSE 'edit' END,
            'sharing_revision', sharing_revision,
            'ts_ms', CAST(unixepoch('subsec') * 1000 AS INTEGER))
    FROM (
        SELECT id, sharing_revision,
            CASE WHEN OLD.role = 'external_guest' THEN min(given, 1)
                 WHEN is_in OR OLD.role IN ('org_admin', 'org_owner') THEN max(given, of_all)
                 ELSE given END AS was,
            CASE WHEN NEW.role = 'external_guest' THEN min(given, 1)
                 WHEN is_in OR NEW.role IN ('org_admin', 'org_owner') THEN max(given, of_all)
                 ELSE given END AS is_now
        FROM (
            SELECT a.id, a.sharing_revision,
                CASE WHEN a.scope = 'private' THEN 0 WHEN a.owner_user_id = NEW.id THEN 2
                     ELSE 1 + (a.scope_role = 'edit') END AS of_all,
                CASE g.role WHEN 'edit' THEN 2 WHEN 'view' THEN 1 ELSE 0 END AS given,
                a.scope = 'org' OR a.owner_user_id = NEW.id OR EXISTS (
                    SELECT 1 FROM group_members m JOIN groups ON groups.id = m.group_id
                    WHERE m.user_id = NEW.id AND a.scope = 'group:' || groups.slug) AS is_in
            FROM artifacts a
            LEFT JOIN artifact_grants g ON g.artifact_id = a.id AND g.user_id = NEW.id
            WHERE a.scope = 'org' OR a.scope LIKE 'group:%' OR g.role = 'edit'))
    WHERE was != is_now;
    -- What a guest was given holds for a guest. It is not more again when they are one no longer.
    UPDATE artifact_grants SET role = 'view'
    WHERE user_id = NEW.id AND NEW.role = 'external_guest' AND role = 'edit';
END;
