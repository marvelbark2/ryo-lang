//! The bench line of plan T-HT-03 as a test: an idle keep-alive HTTP/1.1
//! connection holds at most 8 KiB. HTTP/2 is held to a regression ceiling
//! instead (D-37(2)): most of what it holds is the h2 crate's fixed buffers
//! (see the module `h2`, section Memory). Also the memory bound of an
//! HTTP/1.1 refusal that discards what its client keeps sending (obligation
//! 6 of the module `h1`). The method is in `measure`.

mod measure;

#[global_allocator]
static ALLOCATOR: measure::Counting = measure::Counting;

/// The plan's bound for an idle keep-alive HTTP/1.1 connection.
const HTTP1_BOUND: isize = 8 * 1024;

/// A regression ceiling, not a target: what an idle HTTP/2 connection held
/// when D-37 was applied (38,964 bytes in a debug build and 38,980 in a
/// release build, on macOS), with some room for platform variance.
/// Of it, 28 KiB are buffers the h2 crate and tokio-util allocate at fixed
/// sizes that no setting reaches; reaching 8 KiB is a T-PF follow-up.
const HTTP2_CEILING: isize = 40 * 1024;

#[test]
fn an_idle_keep_alive_connection_holds_at_most_8_kib() {
    let h1 = measure::idle(measure::Proto::H1, 100);
    let h2 = measure::idle(measure::Proto::H2, 100);
    println!("idle keep-alive connection, HTTP/1.1: {h1}");
    println!("idle keep-alive connection, HTTP/2: {h2}");
    assert!(h1.bytes > 0, "nothing measured");
    assert!(h1.bytes <= HTTP1_BOUND, "HTTP/1.1 holds {h1}");
    assert!(h2.bytes > 0, "nothing measured");
    assert!(
        h2.bytes <= HTTP2_CEILING,
        "HTTP/2 holds {h2}, over its regression ceiling of {HTTP2_CEILING}"
    );
}

/// The path production uses, under the same two bounds: there the
/// connection's task also owns what the listener handed over.
#[test]
fn an_idle_connection_on_a_workers_drain_stays_within_the_same_bounds() {
    let h1 = measure::idle_on_a_drain(measure::Proto::H1, 100);
    let h2 = measure::idle_on_a_drain(measure::Proto::H2, 100);
    println!("idle connection on a drain, HTTP/1.1: {h1}");
    println!("idle connection on a drain, HTTP/2: {h2}");
    assert!(h1.bytes > 0, "nothing measured");
    assert!(h1.bytes <= HTTP1_BOUND, "HTTP/1.1 holds {h1}");
    assert!(h2.bytes > 0, "nothing measured");
    assert!(
        h2.bytes <= HTTP2_CEILING,
        "HTTP/2 holds {h2}, over its regression ceiling of {HTTP2_CEILING}"
    );
}

/// The read buffer of an HTTP/1.1 connection (module `h1`, section Memory),
/// which a refusal reads into and discards.
const READ_BUFFER: isize = 8 * 1024;

/// Room beside the read buffer for the small blocks of a poll (timers,
/// wakers) and for platform variance.
const SLACK: isize = 4 * 1024;

#[test]
fn a_suspended_refusal_holds_no_more_than_the_read_buffer_however_much_its_client_sends() {
    const SENT: usize = 32 << 20;
    let flood = measure::flooded_refusal(SENT);
    println!(
        "a suspended refusal, its client sending {} bytes: {} more held at most",
        flood.sent, flood.grown
    );
    assert!(flood.sent >= SENT);
    assert!(
        flood.grown <= READ_BUFFER + SLACK,
        "the refusal held {} bytes more while its client sent {}, over the read buffer ({READ_BUFFER}) and {SLACK} of slack",
        flood.grown,
        flood.sent
    );
}
