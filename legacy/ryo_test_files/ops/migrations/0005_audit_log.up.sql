-- Audit log
CREATE TABLE IF NOT EXISTS audit_log (
    id             SERIAL PRIMARY KEY,
    actor_user_id  INTEGER,
    scope_type     TEXT        NOT NULL,
    scope_id       INTEGER,
    action         TEXT        NOT NULL,
    request_id     TEXT        NOT NULL DEFAULT '',
    ip_addr        TEXT        NOT NULL DEFAULT '',
    created_at     TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    before_json    TEXT        NOT NULL DEFAULT '{}',
    after_json     TEXT        NOT NULL DEFAULT '{}'
);

CREATE INDEX IF NOT EXISTS idx_audit_log_created_at ON audit_log(created_at DESC);
CREATE INDEX IF NOT EXISTS idx_audit_log_scope      ON audit_log(scope_type, scope_id);
CREATE INDEX IF NOT EXISTS idx_audit_log_actor      ON audit_log(actor_user_id);
