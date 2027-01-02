-- Who is in a room that is no direct message: its members, and those of its group.
CREATE VIEW IF NOT EXISTS room_people AS
SELECT r.id AS room_id, m.user_id FROM rooms r JOIN room_members m ON m.room_id = r.id
WHERE r.kind = 'group'
UNION
SELECT r.id, m.user_id FROM rooms r JOIN groups g ON g.slug = r.group_slug
JOIN group_members m ON m.group_id = g.id WHERE r.kind = 'group';

-- Whoever comes into such a room can read all that was said there, and none of it is unread.
CREATE TRIGGER IF NOT EXISTS room_member_comes BEFORE INSERT ON room_members
BEGIN
    INSERT INTO room_prefs (room_id, user_id, last_read_seq)
    SELECT r.id, NEW.user_id, (SELECT coalesce(max(seq), 0) FROM room_messages WHERE room_id = r.id)
    FROM rooms r WHERE r.id = NEW.room_id AND r.kind = 'group' AND NOT EXISTS
        (SELECT 1 FROM room_people WHERE room_id = r.id AND user_id = NEW.user_id)
    ON CONFLICT (room_id, user_id) DO UPDATE SET last_read_seq = excluded.last_read_seq;
END;
CREATE TRIGGER IF NOT EXISTS group_member_comes BEFORE INSERT ON group_members
BEGIN
    INSERT INTO room_prefs (room_id, user_id, last_read_seq)
    SELECT r.id, NEW.user_id, (SELECT coalesce(max(seq), 0) FROM room_messages WHERE room_id = r.id)
    FROM rooms r JOIN groups g ON g.slug = r.group_slug
    WHERE g.id = NEW.group_id AND r.kind = 'group' AND NOT EXISTS
        (SELECT 1 FROM room_people WHERE room_id = r.id AND user_id = NEW.user_id)
    ON CONFLICT (room_id, user_id) DO UPDATE SET last_read_seq = excluded.last_read_seq;
END;
