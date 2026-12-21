//! What both drivers check or add on the way out: the `date` field, and a
//! last check that no header name or value carries a control character
//! onto the wire.

use std::cell::RefCell;
use std::time::{SystemTime, UNIX_EPOCH};

use bytes::Bytes;

/// Why a header field may not be written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FieldError {
    /// The name is empty, or holds an octet that is not a lower-case token
    /// character.
    Name,
    /// The value holds a control octet other than HTAB (CR, LF and NUL
    /// included) or DEL, or begins or ends with SP or HTAB.
    Value,
}

/// The output check of plan T-HT-03: a name is a lower-case token, and a
/// value holds only HTAB, SP, visible ASCII and `obs-text`, with no white
/// space at either end (SFI-9's interim reading: wire-safe values only).
///
/// [`HeaderName`](crate::api::HeaderName) and
/// [`HeaderValue`](crate::api::HeaderValue) already guarantee this for every
/// field a handler sets; the drivers check again as they copy each field
/// into the wire buffer, which covers the fields they add themselves and
/// costs one pass over bytes being copied anyway.
pub(crate) fn check_field(name: &[u8], value: &[u8]) -> Result<(), FieldError> {
    let tchar = |b: u8| {
        matches!(b,
            b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.'
            | b'^' | b'_' | b'`' | b'|' | b'~' | b'0'..=b'9' | b'a'..=b'z')
    };
    if name.is_empty() || !name.iter().all(|&b| tchar(b)) {
        return Err(FieldError::Name);
    }
    if value.iter().any(|&b| (b < 0x20 && b != b'\t') || b == 0x7f) {
        return Err(FieldError::Value);
    }
    if matches!(value.first(), Some(b' ' | b'\t')) || matches!(value.last(), Some(b' ' | b'\t')) {
        return Err(FieldError::Value);
    }
    Ok(())
}

thread_local! {
    /// The `date` value of the current second on this worker: formatted once
    /// a second, shared by every response of that second.
    static DATE: RefCell<(u64, Bytes)> = const { RefCell::new((u64::MAX, Bytes::new())) };
}

/// The `date` field's value for now (RFC 9110 §5.6.7, IMF-fixdate), as
/// shared bytes. Formatted at most once a second per worker thread.
pub(crate) fn date_value() -> Bytes {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    DATE.with(|cell| {
        let mut cached = cell.borrow_mut();
        if cached.0 != secs {
            *cached = (secs, Bytes::copy_from_slice(&imf_fixdate(secs)));
        }
        cached.1.clone()
    })
}

/// Calls `f` with the `date` value for now.
pub(crate) fn with_date<R>(f: impl FnOnce(&[u8]) -> R) -> R {
    f(&date_value())
}

/// `Sun, 06 Nov 1994 08:49:37 GMT` for `secs` seconds after the Unix epoch.
fn imf_fixdate(secs: u64) -> [u8; 29] {
    const DAYS: [&[u8; 3]; 7] = [b"Sun", b"Mon", b"Tue", b"Wed", b"Thu", b"Fri", b"Sat"];
    const MONTHS: [&[u8; 3]; 12] = [
        b"Jan", b"Feb", b"Mar", b"Apr", b"May", b"Jun", b"Jul", b"Aug", b"Sep", b"Oct", b"Nov",
        b"Dec",
    ];
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let (h, m, s) = (rem / 3600, rem % 3600 / 60, rem % 60);
    // 1970-01-01 was a Thursday.
    let weekday = ((days + 4) % 7) as usize;
    let (year, month, day) = civil_from_days(days);
    let mut out = *b"Thu, 01 Jan 1970 00:00:00 GMT";
    out[..3].copy_from_slice(DAYS[weekday]);
    two(&mut out[5..7], day);
    out[8..11].copy_from_slice(MONTHS[(month - 1) as usize]);
    let y = year % 10_000;
    two(&mut out[12..14], y / 100);
    two(&mut out[14..16], y % 100);
    two(&mut out[17..19], h);
    two(&mut out[20..22], m);
    two(&mut out[23..25], s);
    out
}

fn two(dst: &mut [u8], n: u64) {
    dst[0] = b'0' + (n / 10 % 10) as u8;
    dst[1] = b'0' + (n % 10) as u8;
}

/// Year, month (1 to 12) and day (1 to 31) of a day count since 1970-01-01,
/// in the proleptic Gregorian calendar (the days-to-civil algorithm of
/// H. Hinnant, for non-negative counts).
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_imf_fixdate() {
        assert_eq!(&imf_fixdate(0), b"Thu, 01 Jan 1970 00:00:00 GMT");
        // RFC 9110 §5.6.7's example.
        assert_eq!(&imf_fixdate(784_111_777), b"Sun, 06 Nov 1994 08:49:37 GMT");
        // A leap day, and the last second of a century leap year.
        assert_eq!(&imf_fixdate(951_782_400), b"Tue, 29 Feb 2000 00:00:00 GMT");
        assert_eq!(&imf_fixdate(978_307_199), b"Sun, 31 Dec 2000 23:59:59 GMT");
        assert_eq!(
            &imf_fixdate(4_102_444_800),
            b"Fri, 01 Jan 2100 00:00:00 GMT"
        );
    }

    #[test]
    fn the_cached_date_has_the_fixed_length() {
        assert_eq!(date_value().len(), 29);
        assert!(with_date(|d| d.ends_with(b" GMT")));
    }

    #[test]
    fn control_octets_never_pass_the_output_check() {
        assert_eq!(check_field(b"x-a", b"ok\tvalue \x80"), Ok(()));
        assert_eq!(check_field(b"x-a", b""), Ok(()));
        for bad in [
            &b"a\rb"[..],
            b"a\nb",
            b"a\0b",
            b"a\x7fb",
            b"a\x1bb",
            b" a",
            b"a\t",
        ] {
            assert_eq!(check_field(b"x-a", bad), Err(FieldError::Value), "{bad:?}");
        }
        for bad in [&b""[..], b"X-A", b"x a", b"x:a", b"x\na"] {
            assert_eq!(check_field(bad, b"v"), Err(FieldError::Name), "{bad:?}");
        }
    }
}
