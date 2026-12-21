//! The drivers of T-HT-03 against real sockets on loopback, over HTTP/1.1
//! and HTTP/2: exchanges and bodies, the refusals of step 1 of §12.5, every
//! limit of `ConnectionLimits` with the connection's survival where the
//! protocol allows it, events (disconnect and shutdown), and upgrades.

mod events;
mod exchanges;
mod limits;
mod step1;
mod support;
mod upgrades;
