-- Rollback incidents and incident timeline
DROP INDEX IF EXISTS idx_incident_attachments_incident_id;
DROP INDEX IF EXISTS idx_incident_events_incident_id;
DROP INDEX IF EXISTS idx_incidents_severity;
DROP INDEX IF EXISTS idx_incidents_state;

DROP TABLE IF EXISTS incident_attachments;
DROP TABLE IF EXISTS incident_events;
DROP TABLE IF EXISTS incidents;
