//! Which coding a request gets (RFC 9110 §12.5.3), which responses are left
//! alone, and the fields of those that are not (§13.4; RFC 9110 §8.8.3,
//! §12.5.5, §15.4.5).

#[path = "compress_codings.rs"]
mod codings;
mod common;

use std::cell::RefCell;
use std::rc::Rc;

use bytes::Bytes;
use codings::{field, fields, json, noise, page, response};
use common::{ListStream, block_on};
use proptest::prelude::*;
use ryo_http::api::memory::{MemoryRequest, MemoryTransport};
use ryo_http::api::{
    BodyStream, FileRange, Handler, HeaderField, Headers, Method, Refusal, Request, Response,
    ResponseBody, SendOutcome, Sending, Upgrade, UpgradeProtocol, Vectored,
};
use ryo_http::compress::{AcceptEncoding, Coding, MIN_LENGTH, compress};

fn accept(field: &str) -> AcceptEncoding {
    AcceptEncoding::from_fields([field.as_bytes()])
}

fn all() -> AcceptEncoding {
    accept("gzip, deflate, br, zstd")
}

// The choice

#[test]
fn the_coding_chosen() {
    use Coding::{Brotli, Gzip, Zstd};
    for (field, expected) in [
        // One name, in any case.
        ("gzip", Some(Gzip)),
        ("GZip", Some(Gzip)),
        ("x-gzip", Some(Gzip)),
        ("br", Some(Brotli)),
        ("zstd", Some(Zstd)),
        // Equal weights: the server's order.
        ("gzip, deflate, br, zstd", Some(Zstd)),
        ("br, gzip", Some(Gzip)),
        ("zstd;q=0.5, gzip;q=0.5, br;q=0.5", Some(Zstd)),
        // Weights.
        ("gzip;q=0.5, br;q=0.8", Some(Brotli)),
        ("zstd;q=0.001, br;q=0.002", Some(Brotli)),
        ("zstd;q=0, gzip;q=0.1", Some(Gzip)),
        ("gzip;q=0", None),
        ("gzip;q=0.000", None),
        // The examples of RFC 9110 §12.5.3.
        ("compress, gzip", Some(Gzip)),
        ("", None),
        ("*", Some(Zstd)),
        ("compress;q=0.5, gzip;q=1.0", Some(Gzip)),
        ("gzip;q=1.0, identity; q=0.5, *;q=0", Some(Gzip)),
        // `identity`.
        ("identity", None),
        ("identity, gzip;q=0.5", None),
        ("identity;q=0.5, gzip;q=0.5", Some(Gzip)),
        ("identity;q=0.5, gzip;q=0.8", Some(Gzip)),
        ("identity;q=0, gzip;q=0.1", Some(Gzip)),
        ("gzip;q=0.1", Some(Gzip)),
        // `*` stands for what is not named.
        ("*;q=0", None),
        ("*;q=0.5", Some(Zstd)),
        ("gzip;q=0, *", Some(Zstd)),
        ("zstd;q=0, *;q=0.5", Some(Gzip)),
        ("gzip, *;q=0.1", Some(Gzip)),
        ("gzip;q=0.1, *;q=0.5", Some(Zstd)),
        ("br, *", Some(Brotli)),
        ("zstd;q=0, br;q=0, gzip;q=0.3, *;q=0.5", None),
        // Nothing acceptable, `identity` included: still no coding.
        ("identity;q=0", None),
        ("gzip;q=0, identity;q=0", None),
        ("deflate, identity;q=0", None),
        // Codings not known here.
        ("deflate", None),
        ("compress, exi, pack200-gzip", None),
        // Named twice: the lower weight.
        ("gzip, gzip;q=0", None),
        ("gzip;q=0, gzip", None),
        ("x-gzip;q=0, gzip", None),
        ("br;q=0.2, gzip;q=0.5, br;q=0.9", Some(Gzip)),
        // White space and empty members.
        (" gzip ;\tq=0.5 , br ; q=0.9", Some(Brotli)),
        (", ,gzip,,", Some(Gzip)),
        (",", None),
    ] {
        assert_eq!(accept(field).choose(), expected, "{field:?}");
    }
}

#[test]
fn a_malformed_field_gets_no_coding() {
    for field in [
        "gzip;q=2",
        "gzip;q=1.001",
        "gzip;q=0.1234",
        "gzip;q=-0",
        "gzip;q",
        "gzip;q=",
        "gzip;",
        "gzip;level=9",
        "gzip;q=1;q=1",
        "gzip;q = 1",
        "gz ip",
        ";q=1",
        "gzip, @",
        "br/11, gzip",
        "\"gzip\"",
        "gzip deflate",
        "zstd, gzip;q=high",
    ] {
        assert_eq!(accept(field).choose(), None, "{field:?}");
        assert_eq!(accept(field), AcceptEncoding::NONE, "{field:?}");
    }
    let octets = AcceptEncoding::from_fields([&b"gzip, \xff"[..]]);
    assert_eq!(octets.choose(), None);
}

#[test]
fn repeated_fields_are_one_list() {
    let choose =
        |fields: &[&str]| AcceptEncoding::from_fields(fields.iter().map(|f| f.as_bytes())).choose();
    assert_eq!(choose(&[]), None);
    assert_eq!(choose(&["gzip;q=0.1", "br"]), Some(Coding::Brotli));
    assert_eq!(choose(&["gzip", "", "zstd;q=0.5"]), Some(Coding::Gzip));
    assert_eq!(choose(&["gzip", "*;q=0"]), Some(Coding::Gzip));
    assert_eq!(choose(&["gzip", "gzip;q=0"]), None);
    assert_eq!(choose(&["gzip", "br;q=x"]), None, "one is malformed");
}

#[test]
fn the_fields_of_a_request_are_found_by_name() {
    let list = [
        HeaderField::new("accept", b"*/*").unwrap(),
        HeaderField::new("Accept-Encoding", b"gzip;q=0.5").unwrap(),
        HeaderField::new("accept-encoding", b"br").unwrap(),
    ];
    let headers = Headers::from_fields(&list);
    assert_eq!(
        AcceptEncoding::from_headers(&headers).choose(),
        Some(Coding::Brotli)
    );
}

proptest! {
    #[test]
    fn any_octets_are_read_without_a_panic(
        fields in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..40), 0..4)
    ) {
        AcceptEncoding::from_fields(fields.iter().map(|f| &f[..])).choose();
    }

    /// The order of the members says nothing (only weights do).
    #[test]
    fn the_order_of_members_does_not_matter(
        members in proptest::collection::vec(
            (
                prop_oneof![
                    Just("gzip"), Just("br"), Just("zstd"), Just("*"), Just("identity"), Just("deflate")
                ],
                0u32..=10,
            ),
            0..6,
        ).prop_shuffle(),
        turn in 0usize..6,
    ) {
        let text = |m: &[(&str, u32)]| -> String {
            m.iter()
                .map(|(n, w)| format!("{n};q={}.{}", w / 10, w % 10))
                .collect::<Vec<_>>()
                .join(",")
        };
        let mut turned = members.clone();
        if !turned.is_empty() {
            let by = turn % turned.len();
            turned.rotate_left(by);
        }
        prop_assert_eq!(accept(&text(&members)), accept(&text(&turned)));
    }
}

// Responses left alone

/// `compress` must change nothing.
fn left_alone(what: &str, response: Response) {
    left_alone_for(Method::Get, what, response);
}

fn left_alone_for(method: Method, what: &str, response: Response) {
    let before = (
        response.status(),
        fields(&response),
        format!("{:?}", response.body()),
    );
    let body = match response.body() {
        ResponseBody::Full(b) => Some(b.as_ptr()),
        _ => None,
    };
    let after = compress(response, method, all());
    let body_after = match after.body() {
        ResponseBody::Full(b) => Some(b.as_ptr()),
        _ => None,
    };
    assert_eq!(
        before,
        (
            after.status(),
            fields(&after),
            format!("{:?}", after.body())
        ),
        "{what}"
    );
    assert_eq!(body, body_after, "{what}");
}

fn text_body() -> ResponseBody {
    ResponseBody::Full(Bytes::from(json(4096)))
}

#[test]
fn a_small_body_is_left_alone() {
    assert_eq!(MIN_LENGTH, 1024);
    left_alone("1023 bytes", page(1023));
    let html = &[("content-type", "text/html"), ("etag", "\"v1\"")];
    left_alone("no body", response(200, html, ResponseBody::Empty));
    let slices = [&b"<p>"[..], b"x", b"</p>"]
        .into_iter()
        .map(Bytes::from_static)
        .collect();
    left_alone(
        "slices",
        response(200, html, ResponseBody::Vectored(slices)),
    );
    let stream = BodyStream::with_length(ListStream::new(vec![]), 1023);
    left_alone(
        "a short stream",
        response(200, html, ResponseBody::Stream(stream)),
    );

    let coded = compress(page(1024), Method::Get, all());
    assert_eq!(field(&coded, "content-encoding").as_deref(), Some("zstd"));
}

#[test]
fn media_types_that_are_compressed_or_unknown_are_left_alone() {
    for media in [
        "image/png",
        "image/jpeg",
        "video/mp4",
        "application/zip",
        "application/gzip",
        "application/pdf",
        "application/octet-stream",
        "font/woff2",
        "application/x-something-new",
        "not a media type",
    ] {
        left_alone(
            media,
            response(
                200,
                &[("content-type", media), ("etag", "\"v1\"")],
                text_body(),
            ),
        );
    }
    left_alone("none", response(200, &[("etag", "\"v1\"")], text_body()));
}

#[test]
fn an_event_stream_is_left_alone() {
    for media in ["text/event-stream", "text/event-stream; charset=utf-8"] {
        let stream = BodyStream::new(ListStream::new(vec![Ok(Bytes::from_static(
            b"data: 1\n\n",
        ))]));
        let events = compress(
            response(
                200,
                &[("content-type", media)],
                ResponseBody::Stream(stream),
            ),
            Method::Get,
            all(),
        );
        assert_eq!(fields(&events), [("content-type".into(), media.into())]);
    }
}

#[test]
fn a_status_without_a_whole_body_is_left_alone() {
    let html = &[("content-type", "text/html"), ("etag", "\"v1\"")];
    left_alone("204", response(204, html, ResponseBody::Empty));
    left_alone("205", response(205, html, ResponseBody::Empty));
    left_alone(
        "206",
        response(
            206,
            &[
                ("content-type", "text/html"),
                ("etag", "\"v1\""),
                ("content-range", "bytes 0-4095/9000"),
            ],
            text_body(),
        ),
    );
}

#[test]
fn fields_that_forbid_a_coding_leave_a_response_alone() {
    for (name, value) in [
        ("content-encoding", "gzip"),
        ("content-encoding", "identity"),
        ("cache-control", "no-transform"),
        ("cache-control", "public, max-age=60, No-Transform"),
        ("content-digest", "sha-256=:AAAA:"),
        ("repr-digest", "sha-256=:AAAA:"),
        ("digest", "sha-256=AAAA"),
        ("content-md5", "AAAA"),
    ] {
        for status in [200, 304] {
            let body = if status == 200 {
                text_body()
            } else {
                ResponseBody::Empty
            };
            left_alone(
                name,
                response(
                    status,
                    &[
                        ("content-type", "text/html"),
                        ("etag", "\"v1\""),
                        (name, value),
                    ],
                    body,
                ),
            );
        }
    }
    // A second field of the name counts as the first does.
    left_alone(
        "two fields",
        response(
            200,
            &[
                ("content-type", "text/html"),
                ("cache-control", "public"),
                ("cache-control", "no-transform"),
            ],
            text_body(),
        ),
    );
}

#[test]
fn a_file_range_is_left_alone() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let file = FileRange::whole(std::fs::File::open(path).unwrap()).unwrap();
    assert!(file.len() > MIN_LENGTH);
    left_alone(
        "a file",
        response(
            200,
            &[("content-type", "text/plain"), ("etag", "\"v1\"")],
            ResponseBody::File(file),
        ),
    );
}

#[test]
fn an_accepted_upgrade_is_left_alone() {
    let (upgrade, offer) = Upgrade::offer(UpgradeProtocol::WebSocket);
    let given = [("content-type", "text/html"), ("etag", "\"v1\"")];
    let (response, _pending) = upgrade.accept(codings::headers(&given));
    let response = compress(response, Method::Get, all());
    assert_eq!(response.status().code(), 101);
    assert_eq!(fields(&response).len(), 2);
    assert_eq!(field(&response, "etag").as_deref(), Some("\"v1\""));
    let ResponseBody::Upgrade(accepted) = response.body() else {
        panic!("still an upgrade")
    };
    assert!(offer.answers(accepted));
}

/// What a condition changes in a response: its status, its fields, its body.
type Given = (u16, Vec<(&'static str, &'static str)>, fn() -> ResponseBody);
type Reason = (&'static str, fn(&mut Given));

#[test]
fn every_two_reasons_leave_it_alone_too_and_head_as_get() {
    fn media(given: &mut Given, value: &'static str) {
        given.1.retain(|(name, _)| *name != "content-type");
        given.1.push(("content-type", value));
    }
    let reasons: [Reason; 14] = [
        ("small", |g| {
            g.2 = || ResponseBody::Full(Bytes::from(json(MIN_LENGTH as usize - 1)));
        }),
        ("empty", |g| g.2 = || ResponseBody::Empty),
        ("image", |g| media(g, "image/png")),
        ("unknown type", |g| media(g, "application/x-unheard-of")),
        ("event stream", |g| {
            media(g, "Text/Event-Stream; charset=utf-8")
        }),
        ("no type", |g| {
            g.1.retain(|(name, _)| *name != "content-type")
        }),
        ("two types", |g| {
            g.1.extend([("content-type", "text/html"); 2])
        }),
        ("coded", |g| g.1.push(("content-encoding", "br"))),
        ("no-transform", |g| {
            g.1.push(("cache-control", "public, No-Transform"))
        }),
        ("content-digest", |g| {
            g.1.push(("content-digest", "sha-256=:AA==:"))
        }),
        ("repr-digest", |g| {
            g.1.push(("repr-digest", "sha-256=:AA==:"))
        }),
        ("digest", |g| g.1.push(("digest", "sha-256=AA=="))),
        ("content-md5", |g| g.1.push(("content-md5", "AA=="))),
        ("partial", |g| g.0 = 206),
    ];
    // Without a reason it is coded, or the rest would prove nothing.
    let given = || -> Given { (200, vec![("content-type", "text/html")], text_body) };
    let plain = given();
    let coded = compress(response(plain.0, &plain.1, plain.2()), Method::Get, all());
    assert!(field(&coded, "content-encoding").is_some());

    for (i, (first, apply_first)) in reasons.iter().enumerate() {
        for (second, apply_second) in &reasons[i..] {
            for method in [Method::Get, Method::Head] {
                let mut given = given();
                given.1.push(("etag", "\"v1\""));
                apply_first(&mut given);
                apply_second(&mut given);
                left_alone_for(
                    method,
                    &format!("{first} and {second}, {method:?}"),
                    response(given.0, &given.1, given.2()),
                );
            }
        }
    }
}

// The fields of the others

/// A page of 4 KiB with these fields besides its media type.
fn with(fields: &[(&str, &str)]) -> Response {
    let mut list = vec![("content-type", "text/html; charset=utf-8")];
    list.extend(fields);
    response(200, &list, text_body())
}

#[test]
fn a_coded_response_names_its_coding_and_varies() {
    for coding in Coding::ALL {
        let r = compress(with(&[]), Method::Get, accept(coding.token()));
        assert_eq!(
            field(&r, "content-encoding").as_deref(),
            Some(coding.token())
        );
        assert_eq!(field(&r, "vary").as_deref(), Some("Accept-Encoding"));
        assert_eq!(r.status().code(), 200);
        assert_eq!(
            field(&r, "content-type").as_deref(),
            Some("text/html; charset=utf-8")
        );
    }
}

#[test]
fn an_uncoded_answer_to_a_negotiated_response_varies_too() {
    for accept in [
        AcceptEncoding::NONE,
        accept(""),
        accept("identity"),
        accept("gzip;q=0"),
        accept("gzip;q=broken"),
        accept("deflate, identity;q=0"),
    ] {
        let page = with(&[("etag", "\"v1\"")]);
        let ResponseBody::Full(bytes) = page.body() else {
            panic!("bytes")
        };
        let at = bytes.as_ptr();
        let r = compress(page, Method::Get, accept);
        assert_eq!(field(&r, "content-encoding"), None);
        assert_eq!(field(&r, "vary").as_deref(), Some("Accept-Encoding"));
        assert_eq!(field(&r, "etag").as_deref(), Some("W/\"v1\""));
        let ResponseBody::Full(bytes) = r.body() else {
            panic!("bytes")
        };
        assert_eq!(bytes.as_ptr(), at, "the body is the same allocation");
    }
}

#[test]
fn vary_keeps_what_it_held() {
    for (before, after) in [
        (&["Cookie"][..], "Cookie, Accept-Encoding"),
        (&["Accept, Cookie"], "Accept, Cookie, Accept-Encoding"),
        (&["Accept", "Cookie"], "Accept, Cookie, Accept-Encoding"),
        (&["accept-encoding"], "accept-encoding"),
        (&["Cookie, Accept-Encoding"], "Cookie, Accept-Encoding"),
        (&["*"], "*"),
    ] {
        let given: Vec<_> = before.iter().map(|v| ("vary", *v)).collect();
        for accept in [all(), AcceptEncoding::NONE] {
            let r = compress(with(&given), Method::Get, accept);
            assert_eq!(field(&r, "vary").as_deref(), Some(after), "{before:?}");
        }
    }
}

#[test]
fn a_strong_tag_becomes_the_same_weak_tag_whatever_the_coding() {
    for (before, after) in [
        ("\"v1\"", "W/\"v1\""),
        ("\"\"", "W/\"\""),
        ("W/\"v1\"", "W/\"v1\""),
        ("not-a-tag", "not-a-tag"),
    ] {
        for accept in [
            AcceptEncoding::NONE,
            accept("gzip"),
            accept("br"),
            accept("zstd"),
        ] {
            let r = compress(with(&[("etag", before)]), Method::Get, accept);
            assert_eq!(field(&r, "etag").as_deref(), Some(after));
        }
    }
}

#[test]
fn a_304_has_the_vary_and_the_tag_of_its_200() {
    for accept in [all(), AcceptEncoding::NONE] {
        for given in [
            &[("etag", "\"v1\""), ("vary", "Cookie")][..],
            &[
                ("etag", "\"v1\""),
                ("vary", "Cookie"),
                ("content-type", "text/html"),
            ],
        ] {
            let not_modified = compress(
                response(304, given, ResponseBody::Empty),
                Method::Get,
                accept,
            );
            let ok = compress(with(given.split_at(2).0), Method::Get, accept);
            for name in ["etag", "vary"] {
                assert_eq!(field(&not_modified, name), field(&ok, name));
            }
            assert_eq!(field(&not_modified, "etag").as_deref(), Some("W/\"v1\""));
            assert_eq!(field(&not_modified, "content-encoding"), None);
            assert!(matches!(not_modified.body(), ResponseBody::Empty));
        }
    }
    // Whatever form its empty body has.
    for body in [
        ResponseBody::Full(Bytes::new()),
        ResponseBody::Vectored(Vectored::new()),
        ResponseBody::Stream(BodyStream::with_length(ListStream::new(vec![]), 0)),
    ] {
        let what = format!("{body:?}");
        let r = compress(
            response(304, &[("etag", "\"v1\"")], body),
            Method::Get,
            all(),
        );
        assert_eq!(field(&r, "etag").as_deref(), Some("W/\"v1\""), "{what}");
        assert_eq!(field(&r, "vary").as_deref(), Some("Accept-Encoding"));
        assert_eq!(field(&r, "content-encoding"), None);
        assert_eq!(r.body().len(), Some(0));
    }
    // A file is left alone, and so is the 304 that holds an empty range of it.
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let nothing = FileRange::new(std::fs::File::open(path).unwrap(), 0, 0).unwrap();
    left_alone(
        "304 of a file",
        response(304, &[("etag", "\"v1\"")], ResponseBody::File(nothing)),
    );
    // The 200 of an image is left alone, and so is its 304.
    left_alone(
        "304 of an image",
        response(
            304,
            &[("etag", "\"v1\""), ("content-type", "image/png")],
            ResponseBody::Empty,
        ),
    );
}

#[test]
fn errors_are_compressed_like_any_page() {
    for status in [400, 404, 500] {
        let r = response(
            status,
            &[("content-type", "application/problem+json")],
            text_body(),
        );
        let r = compress(r, Method::Post, all());
        assert_eq!(r.status().code(), status);
        assert_eq!(field(&r, "content-encoding").as_deref(), Some("zstd"));
    }
}

#[test]
fn a_coded_response_offers_no_ranges() {
    let given = &[("accept-ranges", "bytes"), ("x-other", "1")];
    let coded = compress(with(given), Method::Get, all());
    assert_eq!(field(&coded, "accept-ranges"), None);
    assert_eq!(field(&coded, "x-other").as_deref(), Some("1"));
    let plain = compress(with(given), Method::Get, AcceptEncoding::NONE);
    assert_eq!(field(&plain, "accept-ranges").as_deref(), Some("bytes"));
}

#[test]
fn a_body_that_does_not_shrink_is_sent_as_it_is() {
    for coding in Coding::ALL {
        let body = Bytes::from(noise(4096));
        let r = response(
            200,
            &[("content-type", "text/plain"), ("etag", "\"v1\"")],
            ResponseBody::Full(body.clone()),
        );
        let r = compress(r, Method::Get, accept(coding.token()));
        assert_eq!(field(&r, "content-encoding"), None);
        assert_eq!(field(&r, "vary").as_deref(), Some("Accept-Encoding"));
        assert_eq!(field(&r, "etag").as_deref(), Some("W/\"v1\""));
        assert!(matches!(r.body(), ResponseBody::Full(b) if *b == body));
    }
}

#[test]
fn head_has_the_fields_of_get() {
    type Make = fn() -> Response;
    let make: [(&str, Make); 4] = [
        ("short", || page(4096)),
        ("long", || page(200_000)),
        ("noise", || {
            response(
                200,
                &[("content-type", "text/plain")],
                ResponseBody::Full(Bytes::from(noise(5000))),
            )
        }),
        ("stream", || {
            response(
                200,
                &[("content-type", "application/x-ndjson")],
                ResponseBody::Stream(BodyStream::new(ListStream::new(vec![]))),
            )
        }),
    ];
    for (what, make) in make {
        for accept in [all(), accept("gzip"), accept("br"), AcceptEncoding::NONE] {
            let get = compress(make(), Method::Get, accept);
            let head = compress(make(), Method::Head, accept);
            assert_eq!(fields(&get), fields(&head), "{what}");
            assert_eq!(get.body().len(), head.body().len(), "{what}");
        }
    }
}

// The notice of `watch_send`

type Later = Rc<RefCell<Option<Sending>>>;

struct Watches {
    body: fn() -> ResponseBody,
    /// Ask for the notice before the call, not after it.
    early: bool,
    sending: Later,
}

impl Handler for Watches {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        let accept = AcceptEncoding::from_headers(&request.head.headers());
        let mut response = response(200, &[("content-type", "text/html")], (self.body)());
        if self.early {
            self.sending.replace(response.watch_send());
        }
        response = compress(response, Method::Get, accept);
        if !self.early {
            self.sending.replace(response.watch_send());
        }
        Some(response)
    }

    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        None
    }
}

fn slices(n: usize) -> Vectored {
    (0..n).map(|_| Bytes::from(json(4096))).collect()
}

#[test]
fn a_notice_asked_for_before_the_call_or_after_it_is_reported() {
    // Coded inside the call, coded as they are sent, and a stream.
    let bodies: [(u64, fn() -> ResponseBody); 4] = [
        (4096, || ResponseBody::Full(json(4096).into())),
        (8192, || ResponseBody::Vectored(slices(2))),
        (102_400, || ResponseBody::Vectored(slices(25))),
        (8192, || {
            let chunks = slices(2).into_slices().into_iter().map(Ok).collect();
            ResponseBody::Stream(BodyStream::new(ListStream::new(chunks)))
        }),
    ];
    for (kind, (len, body)) in bodies.into_iter().enumerate() {
        for early in [false, true] {
            for field in ["gzip", "br", "zstd", "identity"] {
                let what = format!("body {kind}, asked early: {early}, {field}");
                let sending = Later::default();
                let handler = Watches {
                    body,
                    early,
                    sending: sending.clone(),
                };
                let request = MemoryRequest::get("/")
                    .header("host", "example.com")
                    .header("accept-encoding", field);
                let sent = block_on(MemoryTransport::new().exchange(&handler, request));
                let bytes = sent.body_bytes().len() as u64;
                assert_eq!(bytes < len, field != "identity", "{what}: {bytes} bytes");
                let complete = SendOutcome::Complete { body_bytes: bytes };
                assert_eq!(sent.outcome, complete, "{what}");
                assert_eq!(block_on(sending.take().unwrap()), complete, "{what}");
            }
        }
    }
}
