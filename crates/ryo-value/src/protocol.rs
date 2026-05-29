//! Typed runtime protocol enums for internal stringly dispatch points.
//!
//! These enums centralize parsing/aliases for finite internal protocols so
//! dispatch code can use exhaustive `match` instead of repeated string tables.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConfigKind {
    Database,
    Mail,
    Cache,
    Queue,
    Storage,
    Secrets,
}

impl ConfigKind {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "database" => Some(Self::Database),
            "mail" => Some(Self::Mail),
            "cache" => Some(Self::Cache),
            "queue" => Some(Self::Queue),
            "storage" => Some(Self::Storage),
            "secrets" => Some(Self::Secrets),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Database => "database",
            Self::Mail => "mail",
            Self::Cache => "cache",
            Self::Queue => "queue",
            Self::Storage => "storage",
            Self::Secrets => "secrets",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TelemetryNamespace {
    Trace,
    Metric,
    Log,
}

impl TelemetryNamespace {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "trace" => Some(Self::Trace),
            "metric" => Some(Self::Metric),
            "log" => Some(Self::Log),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DatabaseDriver {
    Sqlite,
    Postgres,
    Mysql,
}

impl DatabaseDriver {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "sqlite" => Some(Self::Sqlite),
            "postgres" => Some(Self::Postgres),
            "mysql" => Some(Self::Mysql),
            _ => None,
        }
    }

    pub fn supported_list() -> &'static str {
        "sqlite, postgres, mysql"
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CacheDriver {
    Memory,
    Redis,
    Memcached,
}

impl CacheDriver {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "memory" => Some(Self::Memory),
            "redis" => Some(Self::Redis),
            "memcached" => Some(Self::Memcached),
            _ => None,
        }
    }

    pub fn supported_list() -> &'static str {
        "memory, redis, memcached"
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QueueDriver {
    Memory,
}

impl QueueDriver {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "memory" => Some(Self::Memory),
            _ => None,
        }
    }

    pub fn supported_list() -> &'static str {
        "memory"
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StorageDriver {
    Local,
    S3,
    Minio,
    Gcs,
    AzureBlob,
}

impl StorageDriver {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "local" => Some(Self::Local),
            "s3" => Some(Self::S3),
            "minio" => Some(Self::Minio),
            "gcs" => Some(Self::Gcs),
            "azure_blob" => Some(Self::AzureBlob),
            _ => None,
        }
    }

    pub fn supported_list() -> &'static str {
        "local, s3, minio, gcs, azure_blob"
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DatabaseMethod {
    Query,
    QueryOne,
    Execute,
    Transaction,
    Prepare, // not yet implemented
}

impl DatabaseMethod {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "query" => Some(Self::Query),
            "query_one" => Some(Self::QueryOne),
            "execute" | "exec" => Some(Self::Execute),
            "transaction" => Some(Self::Transaction),
            "prepare" => Some(Self::Prepare),
            _ => None,
        }
    }

    pub fn supported_list() -> &'static str {
        "query, query_one, execute, exec, transaction"
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UploadHashAlgorithm {
    Sha256,
    Sha1,
}

impl UploadHashAlgorithm {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "sha256" => Some(Self::Sha256),
            "sha1" => Some(Self::Sha1),
            _ => None,
        }
    }

    pub fn supported_list() -> &'static str {
        "sha256, sha1"
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WsSocketMethod {
    Send,
    SendJson,
    Close,
    Join,
    Leave,
    Broadcast,
    BroadcastAll,
    RoomSize,
}

impl WsSocketMethod {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "send" => Some(Self::Send),
            "send_json" | "sendJson" => Some(Self::SendJson),
            "close" => Some(Self::Close),
            "join" => Some(Self::Join),
            "leave" => Some(Self::Leave),
            "broadcast" => Some(Self::Broadcast),
            "broadcast_all" | "broadcastAll" => Some(Self::BroadcastAll),
            "room_size" | "roomSize" => Some(Self::RoomSize),
            _ => None,
        }
    }
}

// ── Mail ──────────────────────────────────────────────────────────────────────

/// Methods callable on a `MailNs` or `MailClient` resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MailMethod {
    Send,
    Enqueue,
    ClearSent,
}

impl MailMethod {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "send" => Some(Self::Send),
            "enqueue" => Some(Self::Enqueue),
            "clear_sent" => Some(Self::ClearSent),
            _ => None,
        }
    }

    pub fn supported_list() -> &'static str {
        "send, enqueue, clear_sent"
    }
}

/// SMTP encryption mode stored in `SmtpConfig`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MailEncryption {
    /// STARTTLS — the default (`"tls"` or `"starttls"`).
    Tls,
    /// Implicit TLS on port 465 (`"ssl"`).
    Ssl,
    /// No encryption, dangerous — testing only (`"none"`).
    None_,
}

impl MailEncryption {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "tls" | "starttls" => Some(Self::Tls),
            "ssl" => Some(Self::Ssl),
            "none" => Some(Self::None_),
            _ => None,
        }
    }

    pub fn supported_list() -> &'static str {
        "tls, starttls, ssl, none"
    }
}

impl Default for MailEncryption {
    fn default() -> Self {
        Self::Tls
    }
}

/// Mail transport backend stored in `MailClientConfig`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MailTransport {
    /// Real SMTP send via lettre.
    Smtp,
    /// In-memory store — for tests.
    Memory,
    /// Log to stderr, no actual send.
    Log,
}

impl MailTransport {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "smtp" => Some(Self::Smtp),
            "memory" => Some(Self::Memory),
            "log" => Some(Self::Log),
            _ => None,
        }
    }

    pub fn supported_list() -> &'static str {
        "smtp, memory, log"
    }
}

impl Default for MailTransport {
    fn default() -> Self {
        Self::Smtp
    }
}

// ── File ──────────────────────────────────────────────────────────────────────

/// Mode argument for `file.open(path, mode)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileOpenMode {
    /// Read-only (`"r"`).
    Read,
    /// Truncate-and-write (`"w"`).
    Write,
    /// Append / create (`"a"`).
    Append,
}

impl FileOpenMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "r" => Some(Self::Read),
            "w" => Some(Self::Write),
            "a" => Some(Self::Append),
            _ => None,
        }
    }

    pub fn supported_list() -> &'static str {
        "r, w, a"
    }
}

// ── Telemetry method dispatch ─────────────────────────────────────────────────

/// Methods on the `trace` namespace resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TelemetryTraceMethod {
    SetAttribute,
    AddEvent,
    SetStatus,
}

impl TelemetryTraceMethod {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "set_attribute" => Some(Self::SetAttribute),
            "add_event" => Some(Self::AddEvent),
            "set_status" => Some(Self::SetStatus),
            _ => None,
        }
    }

    pub fn as_builtin(self) -> &'static str {
        match self {
            Self::SetAttribute => "__telemetry_active_set_attribute",
            Self::AddEvent => "__telemetry_active_add_event",
            Self::SetStatus => "__telemetry_active_set_status",
        }
    }

    pub fn supported_list() -> &'static str {
        "set_attribute, add_event, set_status"
    }
}

/// Methods on the `metric` namespace resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MetricKind {
    Counter,
    Histogram,
    Gauge,
}

impl MetricKind {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "counter" => Some(Self::Counter),
            "histogram" => Some(Self::Histogram),
            "gauge" => Some(Self::Gauge),
            _ => None,
        }
    }

    pub fn supported_list() -> &'static str {
        "counter, histogram, gauge"
    }
}

/// Log level used by the `log` namespace and `__telemetry_log` builtin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TelemetryLogLevel {
    Info,
    Warn,
    Error,
    Debug,
}

impl TelemetryLogLevel {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "info" => Some(Self::Info),
            "warn" | "warning" => Some(Self::Warn),
            "error" => Some(Self::Error),
            "debug" => Some(Self::Debug),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
            Self::Debug => "debug",
        }
    }

    pub fn supported_list() -> &'static str {
        "info, warn, error, debug"
    }
}

// ── Duration unit ─────────────────────────────────────────────────────────────

/// Duration unit produced by the lexer's duration literal tokenizer.
///
/// All variants are produced by the lexer; the `_ =>` fallback in the original
/// `duration_to_ms` free function can therefore be eliminated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DurationUnit {
    Ms,
    S,
    M,
    H,
}

impl DurationUnit {
    /// Parse a duration unit string produced by the lexer.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "ms" => Some(Self::Ms),
            "s" => Some(Self::S),
            "m" => Some(Self::M),
            "h" => Some(Self::H),
            _ => None,
        }
    }

    /// Convert a numeric value in this unit to milliseconds.
    pub fn to_ms(self, value: f64) -> u64 {
        let ms = match self {
            Self::Ms => value,
            Self::S => value * 1_000.0,
            Self::M => value * 60_000.0,
            Self::H => value * 3_600_000.0,
        };
        ms as u64
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    // ── ConfigKind ──────────────────────────────────────────────────────────
    #[test]
    fn config_kind_parse_valid() {
        assert_eq!(ConfigKind::parse("database"), Some(ConfigKind::Database));
        assert_eq!(ConfigKind::parse("mail"), Some(ConfigKind::Mail));
        assert_eq!(ConfigKind::parse("cache"), Some(ConfigKind::Cache));
        assert_eq!(ConfigKind::parse("queue"), Some(ConfigKind::Queue));
        assert_eq!(ConfigKind::parse("storage"), Some(ConfigKind::Storage));
        assert_eq!(ConfigKind::parse("secrets"), Some(ConfigKind::Secrets));
    }

    #[test]
    fn config_kind_parse_invalid() {
        assert_eq!(ConfigKind::parse(""), None);
        assert_eq!(ConfigKind::parse("db"), None);
        assert_eq!(ConfigKind::parse("DATABASE"), None);
    }

    // ── DatabaseDriver ──────────────────────────────────────────────────────
    #[test]
    fn database_driver_parse_valid() {
        assert_eq!(
            DatabaseDriver::parse("sqlite"),
            Some(DatabaseDriver::Sqlite)
        );
        assert_eq!(
            DatabaseDriver::parse("postgres"),
            Some(DatabaseDriver::Postgres)
        );
        assert_eq!(DatabaseDriver::parse("mysql"), Some(DatabaseDriver::Mysql));
    }

    #[test]
    fn database_driver_parse_invalid() {
        assert_eq!(DatabaseDriver::parse("mssql"), None);
        assert_eq!(DatabaseDriver::parse(""), None);
    }

    // ── DatabaseMethod ──────────────────────────────────────────────────────
    #[test]
    fn database_method_parse_valid() {
        assert_eq!(DatabaseMethod::parse("query"), Some(DatabaseMethod::Query));
        assert_eq!(
            DatabaseMethod::parse("query_one"),
            Some(DatabaseMethod::QueryOne)
        );
        assert_eq!(
            DatabaseMethod::parse("execute"),
            Some(DatabaseMethod::Execute)
        );
        assert_eq!(DatabaseMethod::parse("exec"), Some(DatabaseMethod::Execute)); // alias
        assert_eq!(
            DatabaseMethod::parse("transaction"),
            Some(DatabaseMethod::Transaction)
        );
    }

    #[test]
    fn database_method_parse_invalid() {
        assert_eq!(DatabaseMethod::parse("insert"), None);
        assert_eq!(DatabaseMethod::parse(""), None);
    }

    // ── CacheDriver ─────────────────────────────────────────────────────────
    #[test]
    fn cache_driver_parse_valid() {
        assert_eq!(CacheDriver::parse("memory"), Some(CacheDriver::Memory));
        assert_eq!(CacheDriver::parse("redis"), Some(CacheDriver::Redis));
        assert_eq!(
            CacheDriver::parse("memcached"),
            Some(CacheDriver::Memcached)
        );
    }

    // ── QueueDriver ─────────────────────────────────────────────────────────
    #[test]
    fn queue_driver_parse_valid() {
        assert_eq!(QueueDriver::parse("memory"), Some(QueueDriver::Memory));
        assert_eq!(QueueDriver::parse("sqs"), None);
    }

    // ── StorageDriver ───────────────────────────────────────────────────────
    #[test]
    fn storage_driver_parse_valid() {
        assert_eq!(StorageDriver::parse("local"), Some(StorageDriver::Local));
        assert_eq!(StorageDriver::parse("s3"), Some(StorageDriver::S3));
        assert_eq!(StorageDriver::parse("minio"), Some(StorageDriver::Minio));
        assert_eq!(StorageDriver::parse("gcs"), Some(StorageDriver::Gcs));
        assert_eq!(
            StorageDriver::parse("azure_blob"),
            Some(StorageDriver::AzureBlob)
        );
    }

    // ── WsSocketMethod ──────────────────────────────────────────────────────
    #[test]
    fn ws_method_parse_aliases() {
        assert_eq!(
            WsSocketMethod::parse("send_json"),
            Some(WsSocketMethod::SendJson)
        );
        assert_eq!(
            WsSocketMethod::parse("sendJson"),
            Some(WsSocketMethod::SendJson)
        );
        assert_eq!(
            WsSocketMethod::parse("broadcast_all"),
            Some(WsSocketMethod::BroadcastAll)
        );
        assert_eq!(
            WsSocketMethod::parse("broadcastAll"),
            Some(WsSocketMethod::BroadcastAll)
        );
        assert_eq!(
            WsSocketMethod::parse("room_size"),
            Some(WsSocketMethod::RoomSize)
        );
        assert_eq!(
            WsSocketMethod::parse("roomSize"),
            Some(WsSocketMethod::RoomSize)
        );
    }

    #[test]
    fn ws_method_parse_invalid() {
        assert_eq!(WsSocketMethod::parse("ping"), None);
        assert_eq!(WsSocketMethod::parse(""), None);
    }

    // ── MailMethod ──────────────────────────────────────────────────────────
    #[test]
    fn mail_method_parse_valid() {
        assert_eq!(MailMethod::parse("send"), Some(MailMethod::Send));
        assert_eq!(MailMethod::parse("enqueue"), Some(MailMethod::Enqueue));
        assert_eq!(MailMethod::parse("clear_sent"), Some(MailMethod::ClearSent));
    }

    #[test]
    fn mail_method_parse_invalid() {
        assert_eq!(MailMethod::parse("dispatch"), None);
    }

    // ── MailEncryption ──────────────────────────────────────────────────────
    #[test]
    fn mail_encryption_parse_valid() {
        assert_eq!(MailEncryption::parse("tls"), Some(MailEncryption::Tls));
        assert_eq!(MailEncryption::parse("starttls"), Some(MailEncryption::Tls)); // alias
        assert_eq!(MailEncryption::parse("ssl"), Some(MailEncryption::Ssl));
        assert_eq!(MailEncryption::parse("none"), Some(MailEncryption::None_));
    }

    #[test]
    fn mail_encryption_parse_invalid() {
        assert_eq!(MailEncryption::parse(""), None);
        assert_eq!(MailEncryption::parse("plain"), None);
    }

    #[test]
    fn mail_encryption_default_is_tls() {
        assert_eq!(MailEncryption::default(), MailEncryption::Tls);
    }

    // ── MailTransport ───────────────────────────────────────────────────────
    #[test]
    fn mail_transport_parse_valid() {
        assert_eq!(MailTransport::parse("smtp"), Some(MailTransport::Smtp));
        assert_eq!(MailTransport::parse("memory"), Some(MailTransport::Memory));
        assert_eq!(MailTransport::parse("log"), Some(MailTransport::Log));
    }

    #[test]
    fn mail_transport_parse_invalid() {
        assert_eq!(MailTransport::parse("sendgrid"), None);
        assert_eq!(MailTransport::parse(""), None);
    }

    #[test]
    fn mail_transport_default_is_smtp() {
        assert_eq!(MailTransport::default(), MailTransport::Smtp);
    }

    // ── FileOpenMode ────────────────────────────────────────────────────────
    #[test]
    fn file_open_mode_parse_valid() {
        assert_eq!(FileOpenMode::parse("r"), Some(FileOpenMode::Read));
        assert_eq!(FileOpenMode::parse("w"), Some(FileOpenMode::Write));
        assert_eq!(FileOpenMode::parse("a"), Some(FileOpenMode::Append));
    }

    #[test]
    fn file_open_mode_parse_invalid() {
        assert_eq!(FileOpenMode::parse("read"), None);
        assert_eq!(FileOpenMode::parse(""), None);
        assert_eq!(FileOpenMode::parse("x"), None);
    }

    // ── TelemetryTraceMethod ────────────────────────────────────────────────
    #[test]
    fn telemetry_trace_method_parse_valid() {
        assert_eq!(
            TelemetryTraceMethod::parse("set_attribute"),
            Some(TelemetryTraceMethod::SetAttribute)
        );
        assert_eq!(
            TelemetryTraceMethod::parse("add_event"),
            Some(TelemetryTraceMethod::AddEvent)
        );
        assert_eq!(
            TelemetryTraceMethod::parse("set_status"),
            Some(TelemetryTraceMethod::SetStatus)
        );
    }

    #[test]
    fn telemetry_trace_method_as_builtin() {
        assert_eq!(
            TelemetryTraceMethod::SetAttribute.as_builtin(),
            "__telemetry_active_set_attribute"
        );
    }

    // ── MetricKind ──────────────────────────────────────────────────────────
    #[test]
    fn metric_kind_parse_valid() {
        assert_eq!(MetricKind::parse("counter"), Some(MetricKind::Counter));
        assert_eq!(MetricKind::parse("histogram"), Some(MetricKind::Histogram));
        assert_eq!(MetricKind::parse("gauge"), Some(MetricKind::Gauge));
    }

    #[test]
    fn metric_kind_parse_invalid() {
        assert_eq!(MetricKind::parse("timer"), None);
    }

    // ── TelemetryLogLevel ───────────────────────────────────────────────────
    #[test]
    fn telemetry_log_level_parse_valid() {
        assert_eq!(
            TelemetryLogLevel::parse("info"),
            Some(TelemetryLogLevel::Info)
        );
        assert_eq!(
            TelemetryLogLevel::parse("warn"),
            Some(TelemetryLogLevel::Warn)
        );
        assert_eq!(
            TelemetryLogLevel::parse("warning"),
            Some(TelemetryLogLevel::Warn)
        ); // alias
        assert_eq!(
            TelemetryLogLevel::parse("error"),
            Some(TelemetryLogLevel::Error)
        );
        assert_eq!(
            TelemetryLogLevel::parse("debug"),
            Some(TelemetryLogLevel::Debug)
        );
    }

    #[test]
    fn telemetry_log_level_as_str_roundtrip() {
        for level in [
            TelemetryLogLevel::Info,
            TelemetryLogLevel::Warn,
            TelemetryLogLevel::Error,
            TelemetryLogLevel::Debug,
        ] {
            assert_eq!(TelemetryLogLevel::parse(level.as_str()), Some(level));
        }
    }

    // ── DurationUnit ────────────────────────────────────────────────────────
    #[test]
    fn duration_unit_parse_valid() {
        assert_eq!(DurationUnit::parse("ms"), Some(DurationUnit::Ms));
        assert_eq!(DurationUnit::parse("s"), Some(DurationUnit::S));
        assert_eq!(DurationUnit::parse("m"), Some(DurationUnit::M));
        assert_eq!(DurationUnit::parse("h"), Some(DurationUnit::H));
    }

    #[test]
    fn duration_unit_parse_invalid() {
        assert_eq!(DurationUnit::parse("d"), None);
        assert_eq!(DurationUnit::parse(""), None);
        assert_eq!(DurationUnit::parse("minutes"), None);
    }

    #[test]
    fn duration_unit_to_ms() {
        assert_eq!(DurationUnit::Ms.to_ms(500.0), 500);
        assert_eq!(DurationUnit::S.to_ms(1.0), 1_000);
        assert_eq!(DurationUnit::M.to_ms(1.0), 60_000);
        assert_eq!(DurationUnit::H.to_ms(1.0), 3_600_000);
    }

    // ── UploadHashAlgorithm ─────────────────────────────────────────────────
    #[test]
    fn upload_hash_algorithm_parse_valid() {
        assert_eq!(
            UploadHashAlgorithm::parse("sha256"),
            Some(UploadHashAlgorithm::Sha256)
        );
        assert_eq!(
            UploadHashAlgorithm::parse("sha1"),
            Some(UploadHashAlgorithm::Sha1)
        );
    }

    #[test]
    fn upload_hash_algorithm_parse_invalid() {
        assert_eq!(UploadHashAlgorithm::parse("md5"), None);
    }

    // ── TelemetryNamespace ──────────────────────────────────────────────────
    #[test]
    fn telemetry_namespace_parse_valid() {
        assert_eq!(
            TelemetryNamespace::parse("trace"),
            Some(TelemetryNamespace::Trace)
        );
        assert_eq!(
            TelemetryNamespace::parse("metric"),
            Some(TelemetryNamespace::Metric)
        );
        assert_eq!(
            TelemetryNamespace::parse("log"),
            Some(TelemetryNamespace::Log)
        );
    }
}
