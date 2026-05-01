-- Rollback users & sessions
DROP INDEX IF EXISTS idx_sessions_expires_at;
DROP INDEX IF EXISTS idx_sessions_token_hash;

DROP TABLE IF EXISTS sessions;
DROP TABLE IF EXISTS users;
