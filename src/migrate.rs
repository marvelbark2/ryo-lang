//! Schema migration tool (roadmap #87).
//!
//! `ryo migrate <up|down|status|new>` operates on a directory of
//! paired SQL files:
//!
//! ```text
//! migrations/
//!   0001_init.up.sql
//!   0001_init.down.sql
//!   0002_add_index.up.sql
//!   0002_add_index.down.sql
//! ```
//!
//! Applied migrations are recorded in a `ryo_schema_migrations` table,
//! along with a SHA-256 of the `.up.sql` file. When a previously
//! applied migration's on-disk hash no longer matches, `up` and
//! `status` refuse to proceed — the user has edited history.
//!
//! Up, down, and the ledger insert all run in a single transaction per
//! migration; on Postgres a session advisory lock prevents two
//! deployers from racing.
//!
//! The tool supports:
//!
//! * **SQLite** — `DATABASE_URL=sqlite://./app.db` or a bare file path.
//! * **Postgres** — `DATABASE_URL=postgres://…` (drives `tokio-postgres`
//!   inside a one-off current-thread runtime so the CLI stays
//!   synchronous).
//!
//! Anything else returns `E-MIG-005: unsupported database scheme`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

// ─── Public entry points ───────────────────────────────────────────────────

pub fn up(dir: &str, database_url: Option<&str>, dry_run: bool) -> Result<(), String> {
    let url = resolve_db_url(database_url)?;
    let migrations = load_migrations(dir)?;
    let backend = open(&url)?;
    let applied = backend.applied()?;

    verify_no_divergence(&migrations, &applied)?;

    println!(
        "migrate up: {} migration(s) on disk, {} applied",
        migrations.len(),
        applied.len()
    );

    let pending: Vec<_> = migrations
        .iter()
        .filter(|m| !applied.contains_key(&m.version))
        .collect();

    if pending.is_empty() {
        println!(
            "migrate up: nothing to do (ledger at version {})",
            applied.keys().last().copied().unwrap_or(0)
        );
        return Ok(());
    }

    if dry_run {
        for m in &pending {
            println!("-- [DRY RUN] would apply {:04}_{}", m.version, m.name);
            println!("{}\n", m.up_sql.trim_end());
        }
        return Ok(());
    }

    backend.apply_up(&pending)?;
    println!(
        "migrate up: applied {} migration(s); ledger now at version {}",
        pending.len(),
        pending.last().unwrap().version
    );
    Ok(())
}

pub fn down(dir: &str, database_url: Option<&str>, dry_run: bool) -> Result<(), String> {
    let url = resolve_db_url(database_url)?;
    let migrations = load_migrations(dir)?;
    let backend = open(&url)?;
    let applied = backend.applied()?;

    verify_no_divergence(&migrations, &applied)?;

    let Some((&top_version, _)) = applied.iter().last() else {
        println!("migrate down: nothing to roll back (ledger is empty)");
        return Ok(());
    };

    let target = migrations
        .iter()
        .find(|m| m.version == top_version)
        .ok_or_else(|| {
            format!(
                "E-MIG-002: ledger references version {top_version} but no matching \
                 file found in {dir:?}; refusing to roll back blind"
            )
        })?;

    if dry_run {
        println!(
            "-- [DRY RUN] would roll back {:04}_{}",
            target.version, target.name
        );
        println!("{}\n", target.down_sql.trim_end());
        return Ok(());
    }

    backend.apply_down(target)?;
    println!(
        "migrate down: rolled back {:04}_{}; ledger now at version {}",
        target.version,
        target.name,
        applied
            .keys()
            .filter(|v| **v != top_version)
            .next_back()
            .copied()
            .unwrap_or(0)
    );
    Ok(())
}

pub fn status(dir: &str, database_url: Option<&str>) -> Result<(), String> {
    let url = resolve_db_url(database_url)?;
    let migrations = load_migrations(dir)?;
    let backend = open(&url)?;
    let applied = backend.applied()?;

    println!(
        "  version  state     hash                                                              name"
    );
    println!(
        "  -------  --------  ----------------------------------------------------------------  ----"
    );

    for m in &migrations {
        let state = match applied.get(&m.version) {
            Some(applied_hash) if applied_hash == &m.up_hash => "applied",
            Some(_) => "DIVERGED",
            None => "pending",
        };
        println!("  {:07}  {state:<8}  {}  {}", m.version, m.up_hash, m.name);
    }

    // Surface ledger entries with no matching file (orphaned).
    for (&v, hash) in &applied {
        if !migrations.iter().any(|m| m.version == v) {
            println!("  {v:07}  ORPHAN    {hash}  <no file on disk>");
        }
    }

    Ok(())
}

pub fn new_pair(dir: &str, name: &str) -> Result<(), String> {
    let sanitized = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect::<String>();
    if sanitized.is_empty() {
        return Err("E-MIG-004: migration name must be non-empty".into());
    }

    let path = PathBuf::from(dir);
    fs::create_dir_all(&path).map_err(|e| format!("E-MIG-001: cannot create {dir:?}: {e}"))?;

    let existing = load_migrations(dir).unwrap_or_default();
    let next = existing.last().map(|m| m.version + 1).unwrap_or(1);

    let up = path.join(format!("{next:04}_{sanitized}.up.sql"));
    let down = path.join(format!("{next:04}_{sanitized}.down.sql"));

    if up.exists() || down.exists() {
        return Err(format!(
            "E-MIG-004: {} or {} already exists",
            up.display(),
            down.display()
        ));
    }

    fs::write(&up, format!("-- {sanitized}: up migration\n"))
        .map_err(|e| format!("E-MIG-001: cannot write {}: {}", up.display(), e))?;
    fs::write(&down, format!("-- {sanitized}: down migration\n"))
        .map_err(|e| format!("E-MIG-001: cannot write {}: {}", down.display(), e))?;

    println!("created {}", up.display());
    println!("created {}", down.display());
    Ok(())
}

// ─── File loading ──────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct Migration {
    pub version: u64,
    pub name: String,
    pub up_sql: String,
    pub down_sql: String,
    pub up_hash: String,
}

pub fn load_migrations(dir: &str) -> Result<Vec<Migration>, String> {
    let path = Path::new(dir);
    if !path.exists() {
        return Err(format!("E-MIG-001: migrations dir {dir:?} does not exist"));
    }
    if !path.is_dir() {
        return Err(format!("E-MIG-001: {dir:?} is not a directory"));
    }

    let entries = fs::read_dir(path).map_err(|e| format!("E-MIG-001: cannot read {dir:?}: {e}"))?;

    let mut up_files: BTreeMap<u64, (String, PathBuf)> = BTreeMap::new();
    let mut down_files: BTreeMap<u64, PathBuf> = BTreeMap::new();

    for entry in entries {
        let entry = entry.map_err(|e| format!("E-MIG-001: {e}"))?;
        let file_path = entry.path();
        let Some(fname) = file_path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };

        let (version, stem, suffix) = match parse_migration_name(fname) {
            Some(p) => p,
            None => continue,
        };

        match suffix {
            "up" => {
                up_files.insert(version, (stem, file_path));
            }
            "down" => {
                down_files.insert(version, file_path);
            }
            _ => {}
        }
    }

    let mut out = Vec::new();
    for (version, (name, up_path)) in up_files {
        let down_path = down_files.remove(&version).ok_or_else(|| {
            format!("E-MIG-001: missing .down.sql for version {version:04} ({name})")
        })?;
        let up_sql = fs::read_to_string(&up_path)
            .map_err(|e| format!("E-MIG-001: cannot read {}: {}", up_path.display(), e))?;
        let down_sql = fs::read_to_string(&down_path)
            .map_err(|e| format!("E-MIG-001: cannot read {}: {}", down_path.display(), e))?;
        let up_hash = sha256_hex(up_sql.as_bytes());
        out.push(Migration {
            version,
            name,
            up_sql,
            down_sql,
            up_hash,
        });
    }

    for (orphan, path) in down_files {
        return Err(format!(
            "E-MIG-001: {} has no matching .up.sql for version {orphan:04}",
            path.display()
        ));
    }

    Ok(out)
}

fn parse_migration_name(fname: &str) -> Option<(u64, String, &str)> {
    let (stem, ext) = fname.rsplit_once('.')?;
    if ext != "sql" {
        return None;
    }
    let (base, suffix) = stem.rsplit_once('.')?;
    if suffix != "up" && suffix != "down" {
        return None;
    }
    let (version_str, name) = base.split_once('_')?;
    let version = version_str.parse::<u64>().ok()?;
    Some((version, name.to_string(), suffix))
}

fn verify_no_divergence(
    on_disk: &[Migration],
    applied: &BTreeMap<u64, String>,
) -> Result<(), String> {
    for m in on_disk {
        if let Some(stored) = applied.get(&m.version)
            && stored != &m.up_hash
        {
            return Err(format!(
                "E-MIG-003: version {:04} ({}) on disk differs from ledger: \
                 file hash = {}, ledger hash = {}. \
                 Editing an already-applied migration is not supported; \
                 create a new migration to correct it.",
                m.version, m.name, m.up_hash, stored
            ));
        }
    }
    Ok(())
}

// ─── Hashing ────────────────────────────────────────────────────────────────

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest.iter() {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

// ─── URL handling ──────────────────────────────────────────────────────────

fn resolve_db_url(cli: Option<&str>) -> Result<String, String> {
    if let Some(u) = cli {
        return Ok(u.to_string());
    }
    std::env::var("DATABASE_URL").map_err(|_| {
        "E-MIG-005: no database URL provided; pass --database-url or set DATABASE_URL".into()
    })
}

// ─── Backend dispatch ──────────────────────────────────────────────────────

fn open(url: &str) -> Result<Box<dyn Backend>, String> {
    if url.starts_with("postgres://") || url.starts_with("postgresql://") {
        Ok(Box::new(PgBackend::new(url.to_string())))
    } else if let Some(rest) = url.strip_prefix("sqlite://") {
        Ok(Box::new(SqliteBackend::new(rest.to_string())))
    } else if !url.contains("://") {
        // Bare path → SQLite file.
        Ok(Box::new(SqliteBackend::new(url.to_string())))
    } else {
        Err(format!(
            "E-MIG-005: unsupported database scheme in URL {url:?} \
             (supported: sqlite://, postgres://)"
        ))
    }
}

trait Backend {
    fn applied(&self) -> Result<BTreeMap<u64, String>, String>;
    fn apply_up(&self, pending: &[&Migration]) -> Result<(), String>;
    fn apply_down(&self, m: &Migration) -> Result<(), String>;
}

// ─── SQLite backend ────────────────────────────────────────────────────────

struct SqliteBackend {
    path: String,
}

impl SqliteBackend {
    fn new(path: String) -> Self {
        Self { path }
    }

    fn open(&self) -> Result<sqlite::Connection, String> {
        sqlite::Connection::open(&self.path).map_err(|e| {
            format!(
                "E-MIG-006: cannot open sqlite database {:?}: {e}",
                self.path
            )
        })
    }
}

impl Backend for SqliteBackend {
    fn applied(&self) -> Result<BTreeMap<u64, String>, String> {
        let conn = self.open()?;
        conn.execute(
            "CREATE TABLE IF NOT EXISTS ryo_schema_migrations (\
               version   INTEGER PRIMARY KEY, \
               name      TEXT NOT NULL, \
               up_hash   TEXT NOT NULL, \
               applied_at TEXT NOT NULL DEFAULT (datetime('now'))\
             )",
        )
        .map_err(|e| format!("E-MIG-006: cannot ensure ledger table: {e}"))?;

        let mut out = BTreeMap::new();
        let mut stmt = conn
            .prepare("SELECT version, up_hash FROM ryo_schema_migrations ORDER BY version")
            .map_err(|e| format!("E-MIG-006: {e}"))?;
        while let Ok(sqlite::State::Row) = stmt.next() {
            let v: i64 = stmt.read(0).map_err(|e| format!("E-MIG-006: {e}"))?;
            let h: String = stmt.read(1).map_err(|e| format!("E-MIG-006: {e}"))?;
            out.insert(v as u64, h);
        }
        Ok(out)
    }

    fn apply_up(&self, pending: &[&Migration]) -> Result<(), String> {
        let conn = self.open()?;
        for m in pending {
            conn.execute("BEGIN")
                .map_err(|e| format!("E-MIG-006: {e}"))?;
            if let Err(e) = conn.execute(&m.up_sql) {
                let _ = conn.execute("ROLLBACK");
                return Err(format!(
                    "E-MIG-007: up migration {:04}_{} failed: {e}",
                    m.version, m.name
                ));
            }
            let insert = format!(
                "INSERT INTO ryo_schema_migrations (version, name, up_hash) \
                 VALUES ({}, '{}', '{}')",
                m.version,
                m.name.replace('\'', "''"),
                m.up_hash
            );
            if let Err(e) = conn.execute(&insert) {
                let _ = conn.execute("ROLLBACK");
                return Err(format!("E-MIG-006: ledger insert failed: {e}"));
            }
            conn.execute("COMMIT")
                .map_err(|e| format!("E-MIG-006: {e}"))?;
        }
        Ok(())
    }

    fn apply_down(&self, m: &Migration) -> Result<(), String> {
        let conn = self.open()?;
        conn.execute("BEGIN")
            .map_err(|e| format!("E-MIG-006: {e}"))?;
        if let Err(e) = conn.execute(&m.down_sql) {
            let _ = conn.execute("ROLLBACK");
            return Err(format!(
                "E-MIG-007: down migration {:04}_{} failed: {e}",
                m.version, m.name
            ));
        }
        let delete = format!(
            "DELETE FROM ryo_schema_migrations WHERE version = {}",
            m.version
        );
        if let Err(e) = conn.execute(&delete) {
            let _ = conn.execute("ROLLBACK");
            return Err(format!("E-MIG-006: ledger delete failed: {e}"));
        }
        conn.execute("COMMIT")
            .map_err(|e| format!("E-MIG-006: {e}"))?;
        Ok(())
    }
}

// ─── Postgres backend ──────────────────────────────────────────────────────

/// Arbitrary 64-bit key for `pg_advisory_lock` — derived from the string
/// `"ryo_schema_migrations"` so it is stable across every ryo install.
const PG_ADVISORY_LOCK_KEY: i64 = 0x52594F_4D494752; // "RYO_MIGR" bytes

struct PgBackend {
    url: String,
}

impl PgBackend {
    fn new(url: String) -> Self {
        Self { url }
    }

    fn run<F, T>(&self, f: F) -> Result<T, String>
    where
        F: for<'a> FnOnce(
                &'a tokio_postgres::Client,
            ) -> std::pin::Pin<
                Box<dyn std::future::Future<Output = Result<T, String>> + 'a>,
            > + Send,
        T: Send,
    {
        // `migrate` can be invoked from both sync CLI paths and async runtime paths
        // (e.g. the migrate() builtin). If we're already inside Tokio, creating
        // another runtime + block_on on the same thread panics. In that case,
        // execute the migration work on a dedicated OS thread.
        if tokio::runtime::Handle::try_current().is_ok() {
            let url = self.url.clone();
            return std::thread::scope(|scope| {
                let join = scope.spawn(move || run_pg_with_runtime(url, f));
                match join.join() {
                    Ok(res) => res,
                    Err(_) => Err("E-MIG-006: postgres migration worker panicked".to_string()),
                }
            });
        }

        run_pg_with_runtime(self.url.clone(), f)
    }
}

fn run_pg_with_runtime<F, T>(url: String, f: F) -> Result<T, String>
where
    F: for<'a> FnOnce(
            &'a tokio_postgres::Client,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<T, String>> + 'a>,
        > + Send,
    T: Send,
{
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("E-MIG-006: cannot build tokio runtime: {e}"))?;
    rt.block_on(async {
        let (client, connection) = tokio_postgres::connect(&url, tokio_postgres::NoTls)
            .await
            .map_err(|e| format!("E-MIG-006: postgres connect failed: {e}"))?;
        let handle = tokio::spawn(async move {
            if let Err(e) = connection.await {
                eprintln!("postgres connection task error: {e}");
            }
        });
        client
            .execute("SELECT pg_advisory_lock($1)", &[&PG_ADVISORY_LOCK_KEY])
            .await
            .map_err(|e| format!("E-MIG-008: advisory lock failed: {e}"))?;
        let result = f(&client).await;
        let _ = client
            .execute("SELECT pg_advisory_unlock($1)", &[&PG_ADVISORY_LOCK_KEY])
            .await;
        drop(client);
        handle.abort();
        result
    })
}

impl Backend for PgBackend {
    fn applied(&self) -> Result<BTreeMap<u64, String>, String> {
        self.run(|client| {
            Box::pin(async move {
                client
                    .batch_execute(
                        "CREATE TABLE IF NOT EXISTS ryo_schema_migrations (\
                           version    BIGINT PRIMARY KEY, \
                           name       TEXT NOT NULL, \
                           up_hash    TEXT NOT NULL, \
                           applied_at TIMESTAMPTZ NOT NULL DEFAULT now()\
                         )",
                    )
                    .await
                    .map_err(|e| format!("E-MIG-006: {e}"))?;
                let rows = client
                    .query(
                        "SELECT version, up_hash FROM ryo_schema_migrations ORDER BY version",
                        &[],
                    )
                    .await
                    .map_err(|e| format!("E-MIG-006: {e}"))?;
                let mut out = BTreeMap::new();
                for row in rows {
                    let v: i64 = row.get(0);
                    let h: String = row.get(1);
                    out.insert(v as u64, h);
                }
                Ok(out)
            })
        })
    }

    fn apply_up(&self, pending: &[&Migration]) -> Result<(), String> {
        let owned: Vec<Migration> = pending.iter().map(|m| (*m).clone()).collect();
        self.run(move |client| {
            Box::pin(async move {
                for m in &owned {
                    client
                        .batch_execute("BEGIN")
                        .await
                        .map_err(|e| format!("E-MIG-006: {e}"))?;
                    if let Err(e) = client.batch_execute(&m.up_sql).await {
                        let _ = client.batch_execute("ROLLBACK").await;
                        return Err(format!(
                            "E-MIG-007: up migration {:04}_{} failed: {e}",
                            m.version, m.name
                        ));
                    }
                    if let Err(e) = client
                        .execute(
                            "INSERT INTO ryo_schema_migrations (version, name, up_hash) \
                             VALUES ($1, $2, $3)",
                            &[&(m.version as i64), &m.name, &m.up_hash],
                        )
                        .await
                    {
                        let _ = client.batch_execute("ROLLBACK").await;
                        return Err(format!("E-MIG-006: ledger insert failed: {e}"));
                    }
                    client
                        .batch_execute("COMMIT")
                        .await
                        .map_err(|e| format!("E-MIG-006: {e}"))?;
                }
                Ok(())
            })
        })
    }

    fn apply_down(&self, m: &Migration) -> Result<(), String> {
        let owned = m.clone();
        self.run(move |client| {
            Box::pin(async move {
                client
                    .batch_execute("BEGIN")
                    .await
                    .map_err(|e| format!("E-MIG-006: {e}"))?;
                if let Err(e) = client.batch_execute(&owned.down_sql).await {
                    let _ = client.batch_execute("ROLLBACK").await;
                    return Err(format!(
                        "E-MIG-007: down migration {:04}_{} failed: {e}",
                        owned.version, owned.name
                    ));
                }
                if let Err(e) = client
                    .execute(
                        "DELETE FROM ryo_schema_migrations WHERE version = $1",
                        &[&(owned.version as i64)],
                    )
                    .await
                {
                    let _ = client.batch_execute("ROLLBACK").await;
                    return Err(format!("E-MIG-006: ledger delete failed: {e}"));
                }
                client
                    .batch_execute("COMMIT")
                    .await
                    .map_err(|e| format!("E-MIG-006: {e}"))?;
                Ok(())
            })
        })
    }
}

// ─── Tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn tmpdir(tag: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let pid = std::process::id();
        let mut p = std::env::temp_dir();
        p.push(format!("ryo-migrate-{tag}-{pid}-{n}"));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn write_pair(dir: &Path, version: u64, name: &str, up: &str, down: &str) {
        fs::write(dir.join(format!("{version:04}_{name}.up.sql")), up).unwrap();
        fs::write(dir.join(format!("{version:04}_{name}.down.sql")), down).unwrap();
    }

    #[test]
    fn load_migrations_pairs_up_and_down() {
        let dir = tmpdir("load");
        write_pair(&dir, 1, "init", "CREATE TABLE t (id INT);", "DROP TABLE t;");
        write_pair(&dir, 2, "more", "CREATE TABLE u (id INT);", "DROP TABLE u;");

        let ms = load_migrations(dir.to_str().unwrap()).unwrap();
        assert_eq!(ms.len(), 2);
        assert_eq!(ms[0].version, 1);
        assert_eq!(ms[0].name, "init");
        assert!(ms[0].up_sql.contains("CREATE TABLE t"));
        assert_eq!(ms[0].up_hash.len(), 64);
    }

    #[test]
    fn load_migrations_rejects_missing_down() {
        let dir = tmpdir("missing_down");
        fs::write(dir.join("0001_orphan.up.sql"), "SELECT 1;").unwrap();
        let err = load_migrations(dir.to_str().unwrap()).unwrap_err();
        assert!(err.contains("missing .down.sql"), "{err}");
    }

    #[test]
    fn sqlite_up_then_status_then_down() {
        let tmp = tmpdir("sqlite_flow");
        let db = tmp.join("app.db");
        let dir = tmp.join("migrations");
        fs::create_dir_all(&dir).unwrap();
        write_pair(
            &dir,
            1,
            "init",
            "CREATE TABLE t (id INTEGER PRIMARY KEY);",
            "DROP TABLE t;",
        );
        write_pair(
            &dir,
            2,
            "add_col",
            "ALTER TABLE t ADD COLUMN name TEXT;",
            "ALTER TABLE t DROP COLUMN name;",
        );

        let url = db.to_str().unwrap().to_string();
        up(dir.to_str().unwrap(), Some(&url), false).unwrap();

        let backend = SqliteBackend::new(url.clone());
        let applied = backend.applied().unwrap();
        assert_eq!(applied.len(), 2);
        assert!(applied.contains_key(&1));
        assert!(applied.contains_key(&2));

        // Rolling back once drops only the top version.
        down(dir.to_str().unwrap(), Some(&url), false).unwrap();
        let applied = backend.applied().unwrap();
        assert_eq!(applied.len(), 1);
        assert!(applied.contains_key(&1));
    }

    #[test]
    fn sqlite_dry_run_does_not_touch_db() {
        let tmp = tmpdir("dry");
        let db = tmp.join("app.db");
        let dir = tmp.join("migrations");
        fs::create_dir_all(&dir).unwrap();
        write_pair(&dir, 1, "init", "CREATE TABLE t (id INT);", "DROP TABLE t;");

        let url = db.to_str().unwrap().to_string();
        up(dir.to_str().unwrap(), Some(&url), true).unwrap();

        // DB file exists (opened) but the `t` table should not.
        let backend = SqliteBackend::new(url);
        let applied = backend.applied().unwrap();
        assert!(applied.is_empty());
    }

    #[test]
    fn divergence_is_detected_on_second_up() {
        let tmp = tmpdir("divergence");
        let db = tmp.join("app.db");
        let dir = tmp.join("migrations");
        fs::create_dir_all(&dir).unwrap();
        write_pair(&dir, 1, "init", "CREATE TABLE t (id INT);", "DROP TABLE t;");

        let url = db.to_str().unwrap().to_string();
        up(dir.to_str().unwrap(), Some(&url), false).unwrap();

        // User edits the applied migration — change its contents.
        write_pair(
            &dir,
            1,
            "init",
            "CREATE TABLE t (id INT, name TEXT);",
            "DROP TABLE t;",
        );
        let err = up(dir.to_str().unwrap(), Some(&url), false).unwrap_err();
        assert!(err.contains("E-MIG-003"), "{err}");
    }

    #[test]
    fn new_pair_creates_sequential_files() {
        let tmp = tmpdir("newpair");
        new_pair(tmp.to_str().unwrap(), "Hello World").unwrap();
        new_pair(tmp.to_str().unwrap(), "Second One").unwrap();
        let mut names: Vec<String> = fs::read_dir(&tmp)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec![
                "0001_hello_world.down.sql",
                "0001_hello_world.up.sql",
                "0002_second_one.down.sql",
                "0002_second_one.up.sql",
            ]
        );
    }

    #[test]
    fn unsupported_scheme_errors_cleanly() {
        match open("mongodb://localhost/db") {
            Ok(_) => panic!("expected E-MIG-005 for mongodb://"),
            Err(err) => assert!(err.contains("E-MIG-005"), "{err}"),
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn pg_run_inside_runtime_does_not_panic() {
        // No server expected on 127.0.0.1:1; we only care that this returns
        // an error instead of panicking with "Cannot start a runtime from
        // within a runtime".
        let backend = PgBackend::new("postgres://127.0.0.1:1/ryo".to_string());
        let err = backend
            .run(|_client| Box::pin(async move { Ok::<(), String>(()) }))
            .unwrap_err();
        assert!(
            err.contains("E-MIG-006") || err.contains("E-MIG-008"),
            "{err}"
        );
    }
}
