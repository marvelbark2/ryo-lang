//! What a real server says of statements that are not run.
//!
//! The tests live under `needs_database::` and are ignored unless they are
//! asked for; `tests/conn_live/main.rs` says how they find the server.

#[path = "../error_live/support.rs"]
#[allow(dead_code)]
mod support;

mod needs_database {
    mod checker;
    mod descriptions;
}

use ryo_pg::api::{Description, Statement, TypeOid};
use ryo_pg::conn::Conn;
use ryo_pg::describe::{Refusal, type_names};

use support::soon;

/// A statement in which `@` stands for the schema; the types of its
/// parameters are for the server to find.
pub fn statement(schema: &str, sql: &str) -> Statement {
    Statement::new(sql.replace('@', schema), []).unwrap()
}

pub fn code(refusal: &Refusal) -> String {
    refusal.error().code().unwrap().as_str().to_owned()
}

/// The names of types, the schema of the test left out.
pub async fn names(conn: &mut Conn, schema: &str, types: &[TypeOid]) -> Vec<String> {
    let names = type_names(conn, types, soon()).await.unwrap();
    let name = |name: Option<ryo_pg::describe::TypeName>| {
        name.map_or("?".into(), |name| {
            name.name().replace(&format!("{schema}."), "")
        })
    };
    names.into_iter().map(name).collect()
}

/// The names and types of the columns.
pub fn column_types(description: &Description) -> Vec<(&str, TypeOid)> {
    let columns = description.columns().unwrap();
    columns
        .iter()
        .map(|column| (column.name(), column.ty()))
        .collect()
}
