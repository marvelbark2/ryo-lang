-- Rollback audit log
DROP INDEX IF EXISTS idx_audit_log_actor;
DROP INDEX IF EXISTS idx_audit_log_scope;
DROP INDEX IF EXISTS idx_audit_log_created_at;

DROP TABLE IF EXISTS audit_log;
