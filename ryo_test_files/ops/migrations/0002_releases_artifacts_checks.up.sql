-- Releases & artifacts & checks
CREATE TABLE IF NOT EXISTS releases (
    id          SERIAL PRIMARY KEY,
    version     TEXT        NOT NULL UNIQUE,
    git_sha     TEXT        NOT NULL,
    title       TEXT        NOT NULL,
    notes_md    TEXT        NOT NULL DEFAULT '',
    status      TEXT        NOT NULL DEFAULT 'draft',
    created_by  INTEGER     NOT NULL REFERENCES users(id),
    created_at  TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_releases_status ON releases(status);
CREATE INDEX IF NOT EXISTS idx_releases_created_at ON releases(created_at DESC);

CREATE TABLE IF NOT EXISTS release_artifacts (
    id            SERIAL PRIMARY KEY,
    release_id    INTEGER     NOT NULL REFERENCES releases(id) ON DELETE CASCADE,
    filename      TEXT        NOT NULL,
    content_type  TEXT        NOT NULL DEFAULT 'application/octet-stream',
    size_bytes    BIGINT      NOT NULL DEFAULT 0,
    sha256        TEXT        NOT NULL DEFAULT '',
    storage_path  TEXT        NOT NULL,
    uploaded_by   INTEGER     NOT NULL REFERENCES users(id),
    uploaded_at   TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_artifacts_release_id ON release_artifacts(release_id);

CREATE TABLE IF NOT EXISTS check_runs (
    id           SERIAL PRIMARY KEY,
    release_id   INTEGER     NOT NULL REFERENCES releases(id) ON DELETE CASCADE,
    check_key    TEXT        NOT NULL,
    status       TEXT        NOT NULL DEFAULT 'pass',
    evidence_md  TEXT        NOT NULL DEFAULT '',
    recorded_by  INTEGER     NOT NULL REFERENCES users(id),
    recorded_at  TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_checks_release_id ON check_runs(release_id);
