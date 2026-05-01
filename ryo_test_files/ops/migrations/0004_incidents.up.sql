-- Incidents and incident timeline
CREATE TABLE IF NOT EXISTS incidents (
    id             SERIAL PRIMARY KEY,
    title          TEXT        NOT NULL,
    severity       TEXT        NOT NULL DEFAULT 'sev3',
    state          TEXT        NOT NULL DEFAULT 'open',
    owner_user_id  INTEGER     NOT NULL REFERENCES users(id),
    release_id     INTEGER     REFERENCES releases(id),
    deployment_id  INTEGER     REFERENCES deployments(id),
    created_at     TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    resolved_at    TIMESTAMPTZ
);

CREATE INDEX IF NOT EXISTS idx_incidents_state    ON incidents(state);
CREATE INDEX IF NOT EXISTS idx_incidents_severity ON incidents(severity);

CREATE TABLE IF NOT EXISTS incident_events (
    id             SERIAL PRIMARY KEY,
    incident_id    INTEGER     NOT NULL REFERENCES incidents(id) ON DELETE CASCADE,
    actor_user_id  INTEGER     NOT NULL REFERENCES users(id),
    event_type     TEXT        NOT NULL DEFAULT 'note',
    body_md        TEXT        NOT NULL DEFAULT '',
    created_at     TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_incident_events_incident_id ON incident_events(incident_id);

CREATE TABLE IF NOT EXISTS incident_attachments (
    id            SERIAL PRIMARY KEY,
    incident_id   INTEGER     NOT NULL REFERENCES incidents(id) ON DELETE CASCADE,
    filename      TEXT        NOT NULL,
    content_type  TEXT        NOT NULL DEFAULT 'application/octet-stream',
    size_bytes    BIGINT      NOT NULL DEFAULT 0,
    sha256        TEXT        NOT NULL DEFAULT '',
    storage_path  TEXT        NOT NULL,
    uploaded_by   INTEGER     NOT NULL REFERENCES users(id),
    uploaded_at   TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_incident_attachments_incident_id ON incident_attachments(incident_id);
