-- Rollback environments & deployments
DROP INDEX IF EXISTS idx_deployments_started_at;
DROP INDEX IF EXISTS idx_deployments_release_id;
DROP INDEX IF EXISTS idx_deployments_env_id;

DROP TABLE IF EXISTS deployments;
DROP TABLE IF EXISTS environments;
