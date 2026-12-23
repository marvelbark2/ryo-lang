//! The names of types, for what a description gives as numbers.

use std::sync::Arc;

use super::{exchange, give_up};
use crate::api::{DbError, Deadline, Failure, Flight, Params, Row, Statement, TypeOid};
use crate::conn::{Conn, Unprepared};
use crate::types::{DecodeError, Int8, Text, push_array, read};

/// One row for each number asked for, in the order they were given. The base
/// of a domain can be a domain; the last one is the type that a column of it
/// is reported with.
const SQL: &str = "\
WITH RECURSIVE asked AS (
    SELECT a.oid, a.place FROM pg_catalog.unnest($1::pg_catalog.oid[]) WITH ORDINALITY AS a (oid, place)
), chain AS (
    SELECT place, oid, 0 AS depth FROM asked
    UNION ALL
    SELECT c.place, t.typbasetype, c.depth + 1
    FROM chain AS c JOIN pg_catalog.pg_type AS t ON t.oid = c.oid AND t.typtype = 'd'
), base AS (
    SELECT DISTINCT ON (place) place, oid, depth FROM chain ORDER BY place, depth DESC
)
SELECT CASE WHEN t.oid IS NOT NULL THEN pg_catalog.format_type(t.oid, NULL) END,
       CASE WHEN b.depth > 0 THEN b.oid::pg_catalog.int8 END
FROM asked AS a
JOIN base AS b ON b.place = a.place
LEFT JOIN pg_catalog.pg_type AS t ON t.oid = a.oid
ORDER BY a.place";

/// What the number of a type stands for in the database that was asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeName {
    name: Box<str>,
    base: Option<TypeOid>,
}

impl TypeName {
    /// The name as SQL writes it (`format_type`): `bigint`, `text[]`, and with
    /// its schema where the name alone would not find the type.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// For a domain, the type below it, which is no domain itself. `None` for
    /// every other type, an array of a domain included.
    pub fn domain_base(&self) -> Option<TypeOid> {
        self.base
    }
}

/// Asks what types are called, all in one query. The answers have the order of
/// `types`; `None` for a number that no type has.
///
/// Only the built-in types have the same number everywhere. That of any other
/// means something in its own database and nothing to a reader.
///
/// The connection is used as [`describe`](super::describe) uses it, with the
/// same rules for the deadline and a dropped future. An error of the server
/// (its `statement_timeout`, say) is the error of the call and leaves the
/// connection open.
pub async fn type_names(
    conn: &mut Conn,
    types: &[TypeOid],
    deadline: Deadline,
) -> Result<Vec<Option<TypeName>>, DbError> {
    exchange(conn, deadline, async |conn| {
        let flight = match question(types) {
            Ok(flight) => flight,
            Err(error) => return Err(give_up(conn, &error)),
        };
        let mut pending = conn.send(flight, &mut Unprepared);
        let results = conn.reply(&mut pending).await.into_result();
        let results = results.map_err(Failure::into_error)?;
        let names: Option<Vec<_>> = results
            .iter()
            .flat_map(|result| result.rows().iter())
            .map(|row| name(&row).ok())
            .collect();
        match names {
            Some(names) if names.len() == types.len() => Ok(names),
            _ => Err(give_up(conn, "the names of types came in another form")),
        }
    })
    .await
}

/// The flight of the one query. It can fail only for more numbers than there
/// can be types.
fn question(types: &[TypeOid]) -> Result<Flight, String> {
    let mut params = Params::new();
    let numbers = types.iter().map(|ty| Some(i64::from(ty.0)));
    push_array::<Int8>(&mut params, numbers).map_err(|error| error.to_string())?;
    let statement =
        Statement::new(SQL, [TypeOid::INT8_ARRAY]).map_err(|error| error.to_string())?;
    let mut flight = Flight::new();
    let added = flight.execute(&Arc::new(statement), &params);
    added.map_err(|error| error.to_string())?;
    Ok(flight)
}

fn name(row: &Row<'_>) -> Result<Option<TypeName>, DecodeError> {
    let base = match read::<Int8>(row, 1)? {
        None => None,
        Some(base) => Some(TypeOid(
            u32::try_from(base).map_err(|_| DecodeError::OutOfRange)?,
        )),
    };
    let name = read::<Text>(row, 0)?;
    Ok(name.map(|name| TypeName {
        name: name.into(),
        base,
    }))
}
