//! What a WebSocket connection costs while nothing happens on it: over
//! HTTP/1.1 no more than [`BOUND`], whatever it has carried before. Also what
//! a client can make the socket's own part hold (module `ws`, section Limits
//! and memory). The method is in `measure`.

mod measure;

#[global_allocator]
static ALLOCATOR: measure::Counting = measure::Counting;

/// The bound for an idle socket over HTTP/1.1.
const BOUND: isize = 16 * 1024;

#[test]
fn a_socket_at_rest_stays_within_the_bound_over_http1() {
    for proto in [measure::Proto::H1, measure::Proto::H2] {
        let idle = measure::idle(proto, 100);
        println!(
            "idle socket, {proto:?}: {} bytes after the handshake, {} after 64 KiB of small \
             messages, {} at most after larger ones",
            idle.opened, idle.used, idle.stretched
        );
        assert!(idle.opened > 0, "nothing measured");
        // Over HTTP/2 most of it is the connection's, which carries many
        // sockets and is measured by `idle_memory`; the socket's own part is
        // measured below.
        if proto == measure::Proto::H1 {
            for held in [idle.opened, idle.used, idle.stretched] {
                assert!(held <= BOUND, "it holds {held} bytes");
            }
        }
    }
}

#[test]
fn an_idle_socket_holds_no_more_after_its_handler_was_busy() {
    let held = measure::after_a_stall(20);
    println!("idle socket after a stall: {held} bytes");
    assert!(held > 0, "nothing measured");
    assert!(held <= BOUND, "it holds {held} bytes");
}

#[test]
fn a_small_message_takes_no_block_of_memory_but_its_own() {
    // The buffer it is read into is there from the last one, though nothing
    // large is kept.
    for len in [0, 32, 125, 1000] {
        let n = 1000;
        let blocks = measure::blocks_for_each_message(measure::Proto::H1, len, n);
        println!("{n} messages of {len} bytes: {blocks} blocks taken");
        assert!(blocks <= n + n / 100, "{blocks} blocks for {n} messages");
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
