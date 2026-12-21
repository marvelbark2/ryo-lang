//! Per-connection limits: every limit on, and within what the protocols
//! allow.

use std::time::Duration;

use ryo_http::api::ConnectionLimits;

#[test]
fn the_defaults_are_valid_and_on() {
    let l = ConnectionLimits::default();
    assert_eq!(l.validate(), Ok(()));
    assert_eq!(l.head_bytes, 16 * 1024);
    assert_eq!(l.headers, 100);
    assert!(l.stream_window <= l.connection_window);
}

type Change = fn(&mut ConnectionLimits);

#[test]
fn no_limit_is_off() {
    let cases: [(&str, Change); 12] = [
        ("head_timeout", |l| l.head_timeout = Duration::ZERO),
        ("idle_timeout", |l| l.idle_timeout = Duration::ZERO),
        ("read_timeout", |l| l.read_timeout = Duration::ZERO),
        ("send_timeout", |l| l.send_timeout = Duration::ZERO),
        ("ping_interval", |l| l.ping_interval = Duration::ZERO),
        ("ping_timeout", |l| l.ping_timeout = Duration::ZERO),
        ("head_bytes", |l| l.head_bytes = 0),
        ("headers", |l| l.headers = 0),
        ("send_buffer", |l| l.send_buffer = 0),
        ("streams", |l| l.streams = 0),
        ("stream_window", |l| l.stream_window = 0),
        ("pending_resets", |l| l.pending_resets = 0),
    ];
    for (field, change) in cases {
        let mut l = ConnectionLimits::default();
        change(&mut l);
        assert_eq!(l.validate().map_err(|e| e.field()), Err(field));
    }
    // Draining nothing is allowed: the connection then closes after any
    // response that left body bytes unread.
    let mut l = ConnectionLimits::default();
    l.unread_drain = 0;
    assert_eq!(l.validate(), Ok(()));
}

#[test]
fn windows_stay_within_http2() {
    let mut l = ConnectionLimits::default();
    l.stream_window = 1 << 31;
    assert_eq!(l.validate().unwrap_err().field(), "stream_window");
    let mut l = ConnectionLimits::default();
    l.connection_window = 65_534;
    assert_eq!(l.validate().unwrap_err().field(), "connection_window");
    l.connection_window = 65_535;
    assert_eq!(l.validate(), Ok(()));
    l.connection_window = 1 << 31;
    assert!(
        l.validate()
            .unwrap_err()
            .to_string()
            .contains("connection_window")
    );
}
