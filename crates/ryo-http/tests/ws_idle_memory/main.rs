//! The bench line of T-HT-06 as a test: an idle WebSocket connection holds
//! at most 16 KiB over HTTP/1.1. Also what a client can make the socket's
//! own part hold (module `ws`, section Limits and memory). The method is in
//! `measure`.

mod measure;

#[global_allocator]
static ALLOCATOR: measure::Counting = measure::Counting;

/// The bound for an idle socket over HTTP/1.1.
const BOUND: isize = 16 * 1024;

#[test]
fn an_idle_socket_holds_at_most_16_kib_over_http1() {
    for proto in [measure::Proto::H1, measure::Proto::H2] {
        let idle = measure::idle(proto, 100);
        println!(
            "idle socket, {proto:?}: {} bytes after the handshake, {} after 64 KiB of small messages",
            idle.opened, idle.used
        );
        assert!(idle.opened > 0, "nothing measured");
        if proto == measure::Proto::H1 {
            assert!(idle.opened <= BOUND, "it holds {} bytes", idle.opened);
        }
        // After use both drivers hold more: buffers of theirs (see `h1`,
        // section Memory), which this test does not judge.
    }
}

/// A client's binary frame with a mask of zero.
fn frame(first: u8, payload: &[u8]) -> Vec<u8> {
    let mut f = vec![first];
    match payload.len() {
        n if n < 126 => f.push(0x80 | n as u8),
        n if n < 65536 => {
            f.push(0x80 | 126);
            f.extend((n as u16).to_be_bytes());
        }
        n => {
            f.push(0x80 | 127);
            f.extend((n as u64).to_be_bytes());
        }
    }
    f.extend([0; 4]);
    f.extend(payload);
    f
}

#[test]
fn the_sockets_own_part_is_small_and_is_so_again_after_use() {
    // 64 KiB of small messages; then large ones, up to the limit; then pings
    // in bursts that are answered in full, that overflow the room for pongs,
    // and that do so and leave a single pong.
    let ping = frame(0x89, &[b'p'; 125]);
    for (chunk, times) in [
        (frame(0x81, &[b'm'; 32]).repeat(10), 173),
        (frame(0x82, &vec![0; 1 << 20]), 3),
        (ping.repeat(8), 100),
        (ping.repeat(500), 10),
        (ping.repeat(34), 1),
    ] {
        let alone = measure::alone(chunk, times, true);
        println!("a socket's own part: {alone:?}");
        assert!(alone.held > 0 && alone.held <= 2048, "{alone:?}");
    }
}

#[test]
fn a_client_can_make_it_hold_only_what_the_module_states() {
    let limit = 1 << 20;
    // The state of a socket at rest, which the test above bounds.
    let rest = 2048;
    // Empty messages, of which a great many fit in little, take no more than
    // the 64 KiB they are counted for.
    let empty = measure::alone(frame(0x82, b"").repeat(1000), 100, false);
    println!("empty messages, none taken: {empty:?}");
    assert!(empty.peak <= 64 * 1024 + rest, "{empty:?}");
    // One-byte messages have an allocation each, and cost no more.
    let tiny = measure::alone(frame(0x82, b"x").repeat(1000), 100, false);
    println!("one-byte messages, none taken: {tiny:?}");
    assert!(tiny.peak <= 64 * 1024 + rest, "{tiny:?}");
    // Large ones: those that wait, and the one that passes the bound.
    let large = measure::alone(frame(0x82, &vec![0; 60_000]), 100, false);
    println!("messages of 60,000 bytes, none taken: {large:?}");
    assert!(large.peak <= 64 * 1024 + 60_000 + rest, "{large:?}");
    // A message in fragments of one byte that never ends: at most twice
    // what has arrived, and never more than the limit, which arrives here.
    let mut endless = frame(0x02, b"");
    endless.extend(frame(0x00, b"x").repeat(limit));
    let endless = measure::alone(endless, 1, true);
    println!("a message of one-byte fragments: {endless:?}");
    assert!(endless.peak <= limit as isize + rest, "{endless:?}");
    // Pings in one piece, as many as a poll reads: 4 KiB of pongs and the one
    // that passes them, in a buffer that doubles as it grows.
    let pings = measure::alone(frame(0x89, &[b'p'; 125]).repeat(500), 100, true);
    println!("pings of 125 bytes: {pings:?}");
    assert!(pings.peak <= 8 * 1024 + rest, "{pings:?}");
}
