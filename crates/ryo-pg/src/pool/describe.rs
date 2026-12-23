//! The description of a statement. Private to the pool until T-PG-04's
//! takes its place.

use std::sync::Arc;

use postgres_protocol::message::frontend;

use crate::api::{Column, DbError, Description, Statement, TypeOid};
use crate::conn::{Conn, Message};

/// Has the server parse `statement`, unnamed, and describe it. If the future
/// is dropped, what is left of the answer is read with [`Conn::message`].
pub(super) async fn describe(
    conn: &mut Conn,
    statement: &Statement,
) -> Result<Description, DbError> {
    let request = conn.request(|out| {
        let types = statement.param_types().iter().map(|ty| ty.0);
        frontend::parse("", statement.text(), types, out)?;
        frontend::describe(b'S', "", out)
    });
    // `Statement` has checked what the encoder checks.
    request.map_err(|error| DbError::cancelled(format!("a statement was not sent: {error}")))?;
    let mut params: Vec<TypeOid> = Vec::new();
    let mut columns: Option<Arc<[Column]>> = None;
    let mut failure = None;
    loop {
        match conn.message().await? {
            Message::ParameterDescription(types) => params = types.iter().collect(),
            Message::RowDescription(description) => {
                columns = Some(description.columns().into());
            }
            Message::Error(fields) => failure = Some(fields.to_error()),
            Message::Ready(_) => break,
            _ => {}
        }
    }
    match failure {
        Some(error) => Err(error),
        None => Ok(Description::new(params, columns)),
    }
}
