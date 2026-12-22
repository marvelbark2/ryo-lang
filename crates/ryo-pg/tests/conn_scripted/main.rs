//! Connections to a server of the tests' own, on this machine, that follows a
//! script: everything a real server does not do on request.
//! (`tests/conn_live` has what a real server does.)

mod flights;
mod framing;
#[cfg(unix)]
mod idle;
mod loss;
mod opening;
mod secrets;
mod server;
mod tls;

use std::sync::Arc;
use std::time::{Duration, Instant};

use ryo_pg::api::{Deadline, Flight, Params, Statement, TypeOid};
use ryo_pg::conn::{Conn, ConnectError, Connector, Settings};

use server::Server;

pub fn soon() -> Deadline {
    Deadline::after(Instant::now(), Duration::from_secs(20))
}

pub async fn connect(url: &str) -> Result<Conn, ConnectError> {
    Connector::new(url.parse::<Settings>().unwrap())?
        .connect(soon())
        .await
}

/// A connection to `server`, whose script begins with
/// [`log_in`](server::Peer::log_in).
pub async fn open(server: &Server) -> Conn {
    connect(&server.url()).await.unwrap()
}

/// A statement with these `bigint` parameters.
pub fn statement(sql: &str, params: usize) -> Arc<Statement> {
    Arc::new(Statement::new(sql, vec![TypeOid::INT8; params]).unwrap())
}

/// A flight of one statement without parameters.
pub fn one(sql: &str) -> Flight {
    let mut flight = Flight::new();
    flight.execute(&statement(sql, 0), &Params::new()).unwrap();
    flight
}
