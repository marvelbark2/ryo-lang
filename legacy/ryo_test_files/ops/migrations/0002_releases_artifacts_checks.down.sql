-- Rollback releases & artifacts & checks
DROP INDEX IF EXISTS idx_checks_release_id;
DROP INDEX IF EXISTS idx_artifacts_release_id;
DROP INDEX IF EXISTS idx_releases_created_at;
DROP INDEX IF EXISTS idx_releases_status;

DROP TABLE IF EXISTS check_runs;
DROP TABLE IF EXISTS release_artifacts;
DROP TABLE IF EXISTS releases;
