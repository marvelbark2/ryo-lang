-- Environments & deployments
CREATE TABLE IF NOT EXISTS environments (
    id         SERIAL PRIMARY KEY,
    name       TEXT    NOT NULL UNIQUE,
    kind       TEXT    NOT NULL,
    is_active  BOOLEAN NOT NULL DEFAULT TRUE
);

CREATE TABLE IF NOT EXISTS deployments (
    id              SERIAL PRIMARY KEY,
    release_id      INTEGER     NOT NULL REFERENCES releases(id),
    environment_id  INTEGER     NOT NULL REFERENCES environments(id),
    status          TEXT        NOT NULL DEFAULT 'started',
    summary         TEXT        NOT NULL DEFAULT '',
    started_by      INTEGER     NOT NULL REFERENCES users(id),
    started_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    finished_at     TIMESTAMPTZ
);

CREATE INDEX IF NOT EXISTS idx_deployments_env_id     ON deployments(environment_id);
CREATE INDEX IF NOT EXISTS idx_deployments_release_id ON deployments(release_id);
CREATE INDEX IF NOT EXISTS idx_deployments_started_at ON deployments(started_at DESC);

-- Seed environments (idempotent)
INSERT INTO environments (name, kind)
VALUES  ('staging',       'staging'),
        ('internal-prod', 'internal_prod'),
        ('public-pilot',  'public_pilot')
ON CONFLICT (name) DO NOTHING;
