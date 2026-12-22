//! What the server reports about the session, and the check of the server
//! itself.

use std::fmt;
use std::sync::Arc;

use super::Conn;
use super::error::SettingMismatch;
use crate::api::{DbError, Flight, Params, Rows, Statement, TypeOid};

/// The oldest version of the reference engine (§17.9(2)), as
/// `server_version_num` counts.
pub const MIN_SERVER_VERSION: u32 = 150_000;

/// What the startup message asks for, each with the rule that relies on it.
/// Nothing else is sent, so that a pooler that knows only the common
/// settings accepts the connection.
pub(super) const STARTUP: [(&str, &str); 2] = [
    // §17.8(6): text crosses as UTF-8. The codecs check it and encode it so.
    ("client_encoding", "UTF8"),
    // §17.8(6). The binary form of `timestamptz` does not depend on it;
    // what a statement computes from one does (`x::date`, `date_trunc`).
    ("TimeZone", "UTC"),
];

/// What the server must report once the session is open, and after anything
/// that may have changed the session.
const REQUIRED: [(&str, &str); 5] = [
    ("client_encoding", "UTF8"),
    // §17.8(2), §17.8(6): in a database of another encoding a `str` may have
    // no form at all, or be stored unchecked (`SQL_ASCII`).
    ("server_encoding", "UTF8"),
    ("TimeZone", "UTC"),
    // The codecs read times and dates as 64-bit and 32-bit integers.
    ("integer_datetimes", "on"),
    // A backslash in a literal of hand-written SQL is a backslash.
    ("standard_conforming_strings", "on"),
];

/// The settings the server reports by itself that this client keeps.
const KEPT: usize = REQUIRED.len() + 1;

/// The last reported value of each kept setting. Others are dropped, so a
/// server cannot make this grow.
#[derive(Clone, Debug, Default)]
pub(super) struct Reported {
    values: [Option<Box<str>>; KEPT],
}

impl Reported {
    fn index(name: &str) -> Option<usize> {
        REQUIRED
            .iter()
            .map(|(name, _)| *name)
            .chain(["server_version"])
            .position(|kept| kept == name)
    }

    pub(super) fn set(&mut self, name: &str, value: &str) {
        if let Some(slot) = Reported::index(name).and_then(|i| self.values.get_mut(i)) {
            *slot = Some(value.into());
        }
    }

    pub(super) fn get(&self, name: &str) -> Option<&str> {
        self.values.get(Reported::index(name)?)?.as_deref()
    }

    /// Compares what was reported with what the rules need.
    pub(super) fn check(&self) -> Result<(), SettingMismatch> {
        for (name, expected) in REQUIRED {
            let found = self.get(name);
            if found != Some(expected) {
                return Err(SettingMismatch {
                    name,
                    expected,
                    found: found.map(Box::from),
                });
            }
        }
        Ok(())
    }
}

/// What [`Conn::inspect_server`] found out about the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerInfo {
    version: u32,
    icu: Option<Box<str>>,
}

impl ServerInfo {
    /// The version as `server_version_num` gives it: 170004 for 17.4.
    pub fn version(&self) -> u32 {
        self.version
    }

    /// The version of the ICU collation data the server uses; `None` if the
    /// server was built without ICU.
    pub fn icu(&self) -> Option<&str> {
        self.icu.as_deref()
    }

    /// What §17.9(2) asks for and the server lacks, in a fixed order; empty
    /// for a server that can be used.
    pub fn missing(&self) -> Vec<Missing> {
        let version = (self.version < MIN_SERVER_VERSION).then_some(Missing::Version {
            found: self.version,
        });
        let icu = self.icu.is_none().then_some(Missing::Icu);
        version.into_iter().chain(icu).collect()
    }
}

/// Something the reference engine has and a server lacks (§17.9(2)).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Missing {
    /// The server is older than [`MIN_SERVER_VERSION`].
    Version {
        /// Its `server_version_num`.
        found: u32,
    },
    /// The server was built without ICU.
    Icu,
}

impl fmt::Display for Missing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Missing::Version { found } => {
                f.write_str("the database server is PostgreSQL ")?;
                // Before version 10 a major version had two parts.
                let (major, minor) = (found / 10_000, found % 10_000);
                if *found >= 100_000 {
                    write!(f, "{major}.{minor}")?;
                } else {
                    write!(f, "{major}.{}.{}", minor / 100, minor % 100)?;
                }
                write!(
                    f,
                    "; version {} or later is needed",
                    MIN_SERVER_VERSION / 10_000
                )
            }
            Missing::Icu => {
                f.write_str("the database server was built without ICU; a build with ICU is needed")
            }
        }
    }
}

/// The first version with `pg_collation_actual_version`, and with ICU.
const FIRST_WITH_ICU: u32 = 100_000;

const VERSION_SQL: &str = "SELECT pg_catalog.current_setting('server_version_num')";

/// `pg_collation_actual_version` asks the ICU library that the server runs
/// for the version of a collation, and returns null in a build without one.
/// The rows of `pg_collation` alone prove nothing: since version 16 the
/// server's own catalog lists `unicode`, a collation of ICU, in every build.
/// One collation is asked about, not the eight hundred there are.
const ICU_SQL: &str = "SELECT pg_catalog.pg_collation_actual_version(first.oid) FROM (SELECT \
     pg_catalog.min(oid) AS oid FROM pg_catalog.pg_collation WHERE collprovider = 'i') AS first";

/// See [`Conn::inspect_server`].
pub(super) async fn inspect(conn: &mut Conn) -> Result<ServerInfo, DbError> {
    let version = one_text(conn, VERSION_SQL).await?;
    let version = version
        .and_then(|digits| digits.parse().ok())
        .ok_or_else(|| {
            DbError::connection_lost("protocol violation: a server_version_num that is no number")
        })?;
    let icu = if version < FIRST_WITH_ICU {
        None
    } else {
        one_text(conn, ICU_SQL).await?
    };
    Ok(ServerInfo { version, icu })
}

/// The one value of a statement that returns one row of one `text` column.
async fn one_text(conn: &mut Conn, sql: &str) -> Result<Option<Box<str>>, DbError> {
    let refused = |error: &dyn fmt::Display| DbError::connection_lost(error.to_string());
    let no_types: [TypeOid; 0] = [];
    let statement = Statement::new(sql, no_types).map_err(|e| refused(&e))?;
    let mut flight = Flight::new();
    flight
        .execute(&Arc::new(statement), &Params::new())
        .map_err(|e| refused(&e))?;
    let results = conn
        .run(&flight)
        .await
        .into_result()
        .map_err(|failure| failure.into_error())?;
    let rows = results.first().map(|result| result.rows());
    let value = rows
        .and_then(|rows: &Rows| rows.row(0))
        .filter(|row| row.len() == 1)
        .and_then(|row| row.get(0));
    Ok(value.map(|bytes| String::from_utf8_lossy(bytes).into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn missing(version: u32, icu: Option<&str>) -> Vec<Missing> {
        let icu = icu.map(Box::from);
        ServerInfo { version, icu }.missing()
    }

    #[test]
    fn what_is_missing_is_named() {
        assert_eq!(missing(150_000, Some("153.120")), []);
        let old = Missing::Version { found: 140_019 };
        assert_eq!(missing(140_019, Some("153.120")), [old]);
        assert_eq!(missing(170_004, None), [Missing::Icu]);
        assert_eq!(missing(140_019, None), [old, Missing::Icu]);
        assert!(old.to_string().contains("PostgreSQL 14.19"));
        assert!(old.to_string().contains("version 15 or later"));
        let ancient = Missing::Version { found: 90_624 }.to_string();
        assert!(ancient.contains("PostgreSQL 9.6.24"), "{ancient}");
        assert!(Missing::Icu.to_string().contains("ICU"));
    }

    #[test]
    fn every_required_setting_is_checked() {
        let mut reported = Reported::default();
        for (name, value) in REQUIRED {
            assert_eq!(reported.check().map_err(|m| m.name()), Err(name));
            reported.set(name, value);
        }
        reported.set("application_name", "dropped");
        assert_eq!(reported.get("application_name"), None);
        assert_eq!(reported.check(), Ok(()));
        for (name, value) in REQUIRED {
            reported.set(name, "something else");
            let mismatch = reported.check().unwrap_err();
            assert_eq!(mismatch.name(), name);
            assert_eq!(mismatch.found(), Some("something else"));
            assert_eq!(mismatch.expected(), value);
            reported.set(name, value);
        }
    }
}
