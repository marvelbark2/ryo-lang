//! Prints what an idle WebSocket connection holds on the server, over
//! HTTP/1.1 and HTTP/2: after its handshake, and after 64 KiB of small
//! messages. The method is in `tests/ws_idle_memory/measure.rs`. Run with
//! `cargo bench -p ryo-http --bench ws_idle`.
//!
//! The bound is 16 KiB over HTTP/1.1. After use the driver holds more: its
//! read buffer (see the module `h1`, section Memory).

#[path = "../tests/ws_idle_memory/measure.rs"]
mod measure;

#[global_allocator]
static ALLOCATOR: measure::Counting = measure::Counting;

fn main() {
    // `cargo test --benches` runs this binary too; it measures either way.
    for (proto, bound) in [
        (measure::Proto::H1, "the bound: 16384"),
        (measure::Proto::H2, "no bound"),
    ] {
        let idle = measure::idle(proto, 200);
        println!(
            "idle socket, {proto:?}: {} bytes after the handshake ({bound}), {} after 64 KiB of small messages",
            idle.opened, idle.used
        );
    }
    let mut message = vec![0x81, 0x80 | 32, 0, 0, 0, 0];
    message.extend([b'm'; 32]);
    let alone = measure::alone(message.repeat(10), 173, true);
    println!(
        "of it, the socket's own part: {} bytes after 64 KiB of small messages, {} at most meanwhile",
        alone.held, alone.peak
    );
}
