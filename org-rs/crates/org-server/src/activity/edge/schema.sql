-- At most one outstanding wake/flush per Host, shared across Org processes.
-- A NULL due time is a quiet warm hint, never a periodic keepalive.
CREATE TABLE IF NOT EXISTS edge_wakes (
    host TEXT PRIMARY KEY,
    member TEXT NOT NULL,
    binding TEXT NOT NULL,
    actor TEXT NOT NULL,
    started INTEGER NOT NULL,
    ready INTEGER,
    hooked INTEGER NOT NULL DEFAULT 0,
    due INTEGER,
    lease TEXT,
    window_start INTEGER NOT NULL DEFAULT 0,
    intents INTEGER NOT NULL DEFAULT 0,
    attempts INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS edge_due ON edge_wakes(due) WHERE due IS NOT NULL;

CREATE TABLE IF NOT EXISTS edge_sends (
    id TEXT PRIMARY KEY,
    member TEXT NOT NULL,
    host TEXT NOT NULL,
    binding TEXT NOT NULL,
    actor TEXT NOT NULL,
    session TEXT NOT NULL,
    client_msg_id TEXT NOT NULL,
    digest TEXT NOT NULL,
    payload TEXT,
    created INTEGER NOT NULL,
    status TEXT NOT NULL CHECK (status IN
        ('buffered_at_edge','dispatched','delivered','failed','revoked')),
    receipt TEXT,
    error TEXT,
    UNIQUE(member,host,session,client_msg_id)
);
CREATE INDEX IF NOT EXISTS edge_pending ON edge_sends(host) WHERE payload IS NOT NULL;
CREATE INDEX IF NOT EXISTS edge_actor ON edge_sends(actor) WHERE payload IS NOT NULL;

-- Invalidate and erase the sealed backlog in the same transaction as retirement.
-- Late probe/dispatch completions must match both the lease and a pending row.
CREATE TRIGGER IF NOT EXISTS edge_retire AFTER DELETE ON edge_wakes
BEGIN
    UPDATE edge_sends SET status='revoked',payload=NULL,error='binding_revoked'
      WHERE host=OLD.host AND payload IS NOT NULL;
END;
CREATE TRIGGER IF NOT EXISTS edge_member AFTER UPDATE OF active,role ON users
WHEN NEW.active=0 OR NEW.role='external_guest'
BEGIN
    DELETE FROM edge_wakes WHERE member=OLD.id;
END;
CREATE TRIGGER IF NOT EXISTS edge_token AFTER UPDATE ON tokens
WHEN NEW.revoked!=0 OR NEW.user_id IS NOT OLD.user_id OR NEW.kind!=OLD.kind
  OR NEW.host_id IS NOT OLD.host_id OR NEW.device_id IS NOT OLD.device_id
BEGIN
    DELETE FROM edge_wakes WHERE binding=OLD.token_hash;
    UPDATE edge_sends SET status='revoked',payload=NULL,error='session_revoked'
      WHERE actor=OLD.token_hash AND payload IS NOT NULL;
END;
CREATE TRIGGER IF NOT EXISTS edge_token_removed AFTER DELETE ON tokens
BEGIN
    DELETE FROM edge_wakes WHERE binding=OLD.token_hash;
    UPDATE edge_sends SET status='revoked',payload=NULL,error='session_revoked'
      WHERE actor=OLD.token_hash AND payload IS NOT NULL;
END;
CREATE TRIGGER IF NOT EXISTS edge_device AFTER UPDATE OF revoked ON devices WHEN NEW.revoked!=0
BEGIN
    UPDATE edge_sends SET status='revoked',payload=NULL,error='device_revoked'
      WHERE actor IN (SELECT token_hash FROM tokens WHERE device_id=OLD.id) AND payload IS NOT NULL;
END;
CREATE TRIGGER IF NOT EXISTS edge_reassigned AFTER UPDATE ON managed_hosts
WHEN NEW.disabled!=0 OR NEW.user_id IS NOT OLD.user_id OR NEW.group_slug IS NOT OLD.group_slug
  OR NEW.org_id!=OLD.org_id OR NEW.host_mode!=OLD.host_mode OR NEW.host_url!=OLD.host_url
  OR NEW.host_token_enc!=OLD.host_token_enc
BEGIN
    DELETE FROM edge_wakes WHERE host=OLD.id;
END;
CREATE TRIGGER IF NOT EXISTS edge_removed AFTER DELETE ON managed_hosts
BEGIN
    DELETE FROM edge_wakes WHERE host=OLD.id;
END;
