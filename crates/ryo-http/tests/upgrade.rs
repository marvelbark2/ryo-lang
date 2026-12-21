//! An upgrade is written only as the acceptance of the exchange's own offer
//! (decision 8 of the design note, driver obligation 8). A handler cannot
//! upgrade a request that did not ask, answer one exchange with another
//! exchange's offer, upgrade from a refusal, or upgrade a `HEAD`: the driver
//! writes nothing, reports `SendFailure::Rejected`, and the handler's wait
//! for the connection ends with `UpgradeError::NotCompleted`.

mod common;

use std::cell::RefCell;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use bytes::Bytes;
use common::block_on;
use ryo_http::api::memory::{MemoryRequest, MemoryTransport};
use ryo_http::api::{
    ConnectionInfo, HeadError, HeadParts, HeaderList, Headers, Method, PendingUpgrade, Refusal,
    RefusalCause, Request, RequestHead, Response, ResponseBody, Scheme, SendFailure, SendOutcome,
    Status, TrustedProxies, Upgrade, UpgradeError, UpgradeProtocol, Version,
};
use ryo_http::api::{Handler, Signals};

const WS: UpgradeProtocol = UpgradeProtocol::WebSocket;

fn rejected() -> SendOutcome {
    SendOutcome::Failed {
        head_sent: false,
        body_bytes: 0,
        cause: SendFailure::Rejected,
    }
}

/// Answers every request, and every refusal, with an acceptance of an offer
/// it made up itself.
#[derive(Default)]
struct Forger {
    pending: RefCell<Vec<PendingUpgrade>>,
    sent: RefCell<Vec<ryo_http::api::Sending>>,
}

impl Forger {
    fn forge(&self) -> Response {
        let (upgrade, _offer) = Upgrade::offer(WS);
        let (mut response, pending) = upgrade.accept(HeaderList::new());
        self.sent.borrow_mut().push(response.watch_send().unwrap());
        self.pending.borrow_mut().push(pending);
        response
    }

    /// Every forged acceptance was dropped unwritten, and reported so.
    fn all_rejected(&self) {
        for pending in self.pending.borrow_mut().drain(..) {
            assert_eq!(block_on(pending).unwrap_err(), UpgradeError::NotCompleted);
        }
        for sent in self.sent.borrow_mut().drain(..) {
            assert_eq!(block_on(sent), rejected());
        }
    }
}

impl Handler for Forger {
    async fn serve<'r>(&'r self, _: Request<'r>) -> Option<Response> {
        Some(self.forge())
    }
    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        Some(self.forge())
    }
}

#[test]
fn a_forged_acceptance_of_a_plain_request_is_not_written() {
    let h = Forger::default();
    let t = MemoryTransport::new();
    let r = block_on(t.exchange(
        &h,
        MemoryRequest::post("/x").header("host", "a").body("data"),
    ));
    assert!(!r.answered);
    assert_eq!(r.status, None);
    assert!(r.upgraded.is_none());
    assert_eq!(r.outcome, rejected());
    h.all_rejected();
}

#[test]
fn a_forged_acceptance_of_an_offered_upgrade_is_not_written() {
    // The request offers an upgrade, but the handler answers with an offer
    // of its own making instead of the one it was given.
    let h = Forger::default();
    let r = block_on(MemoryTransport::new().exchange(
        &h,
        MemoryRequest::get("/ws").header("host", "a").upgrade(WS),
    ));
    assert!(r.upgraded.is_none());
    assert_eq!(r.outcome, rejected());
    h.all_rejected();
}

#[test]
fn an_acceptance_from_a_refusal_is_not_written() {
    let h = Forger::default();
    // No authority: refused at step 1, and `refuse` answers with an upgrade.
    let r = block_on(MemoryTransport::new().exchange(&h, MemoryRequest::get("/ws").upgrade(WS)));
    assert_eq!(r.refused, Some(RefusalCause::Malformed));
    assert_eq!(r.status, None);
    assert!(r.upgraded.is_none());
    assert_eq!(r.outcome, rejected());
    h.all_rejected();
}

#[test]
fn an_acceptance_for_head_is_not_written() {
    // A `HEAD` carries no offer (only a `GET` in HTTP/1.1 can), and the
    // forged acceptance is refused before the `HEAD` rule drops bodies.
    let h = Forger::default();
    let r = block_on(
        MemoryTransport::new().exchange(&h, MemoryRequest::new("HEAD", "/ws").header("host", "a")),
    );
    assert_eq!(r.status, None);
    assert!(r.upgraded.is_none());
    assert_eq!(r.outcome, rejected());
    h.all_rejected();
    // A `HEAD` that claims to offer one is refused at step 1.
    let r = block_on(
        MemoryTransport::new().exchange(
            &Forger::default(),
            MemoryRequest::new("HEAD", "/ws")
                .header("host", "a")
                .upgrade(WS),
        ),
    );
    assert_eq!(r.refused, Some(RefusalCause::Malformed));
}

/// Keeps the first exchange's offer, then answers the second exchange (which
/// offers an upgrade of its own) with the first one's acceptance.
#[derive(Default)]
struct Swapper {
    kept: RefCell<Option<Upgrade>>,
    own: RefCell<Option<Upgrade>>,
    pending: RefCell<Option<PendingUpgrade>>,
}

impl Handler for Swapper {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        let offer = request.upgrade.expect("an offer");
        if self.kept.borrow().is_none() {
            *self.kept.borrow_mut() = Some(offer);
            return Some(
                Response::full(Status::NO_CONTENT, HeaderList::new(), Bytes::new()).unwrap(),
            );
        }
        *self.own.borrow_mut() = Some(offer);
        let other = self.kept.borrow_mut().take().unwrap();
        let (response, pending) = other.accept(HeaderList::new());
        *self.pending.borrow_mut() = Some(pending);
        Some(response)
    }
    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        None
    }
}

#[test]
fn another_exchanges_offer_is_not_written() {
    let h = Swapper::default();
    let t = MemoryTransport::new();
    let ws = || MemoryRequest::get("/ws").header("host", "a").upgrade(WS);
    let first = block_on(t.exchange(&h, ws()));
    assert_eq!(first.status, Some(Status::NO_CONTENT));
    let second = block_on(t.exchange(&h, ws()));
    assert!(second.upgraded.is_none());
    assert_eq!(second.outcome, rejected());
    let pending = h.pending.borrow_mut().take().unwrap();
    assert_eq!(block_on(pending).unwrap_err(), UpgradeError::NotCompleted);
}

#[test]
fn an_offer_answers_its_own_acceptance_only() {
    let (mine, offer) = Upgrade::offer(WS);
    let (theirs, _their_offer) = Upgrade::offer(WS);
    assert_eq!(offer.protocol(), WS);
    let (response, _pending) = mine.accept(HeaderList::new());
    let (other, _other_pending) = theirs.accept(HeaderList::new());
    let accepted = |r: Response| match r.into_parts().1 {
        ResponseBody::Upgrade(a) => a,
        _ => panic!("an upgrade body"),
    };
    assert!(offer.answers(&accepted(response)));
    assert!(!offer.answers(&accepted(other)));
}

#[test]
fn only_a_get_in_http1_or_a_connect_in_http2_and_http3_offers_an_upgrade() {
    let conn = ConnectionInfo::new(
        1,
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 1),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 2),
        Scheme::Https,
    );
    let head = |method, version| {
        RequestHead::new(
            HeadParts::new(method, "/ws", None, version, "a", Headers::EMPTY).with_upgrade(WS),
            &conn,
            &TrustedProxies::none(),
        )
        .map(|h| h.upgrade())
    };
    assert_eq!(head("GET", Version::Http11), Ok(Some(WS)));
    assert_eq!(head("CONNECT", Version::Http2), Ok(Some(WS)));
    assert_eq!(head("CONNECT", Version::Http3), Ok(Some(WS)));
    for (method, version) in [
        ("POST", Version::Http11),
        ("HEAD", Version::Http11),
        ("CONNECT", Version::Http11),
        ("GET", Version::Http10),
        ("GET", Version::Http2),
        ("GET", Version::Http3),
    ] {
        assert_eq!(
            head(method, version),
            Err(HeadError::Upgrade),
            "{method} {version:?}"
        );
    }
}

/// `CONNECT` reaches a handler only as an extended `CONNECT` upgrade: the
/// constructor refuses a tunnel (a `CONNECT` with no offer) in every
/// version, as the safety net behind the driver's own refusal.
#[test]
fn the_constructor_refuses_a_connect_tunnel() {
    let conn = ConnectionInfo::new(
        1,
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 1),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 2),
        Scheme::Https,
    );
    let head = |version, offer: Option<UpgradeProtocol>| {
        let mut parts = HeadParts::new("CONNECT", "/", None, version, "a:443", Headers::EMPTY);
        if let Some(p) = offer {
            parts = parts.with_upgrade(p);
        }
        RequestHead::new(parts, &conn, &TrustedProxies::none()).map(|h| (h.method(), h.upgrade()))
    };
    for version in [
        Version::Http10,
        Version::Http11,
        Version::Http2,
        Version::Http3,
    ] {
        assert_eq!(head(version, None), Err(HeadError::Upgrade), "{version:?}");
    }
    // The extended `CONNECT` of RFC 8441 and RFC 9220 is still built.
    for version in [Version::Http2, Version::Http3] {
        assert_eq!(
            head(version, Some(WS)),
            Ok((Method::Connect, Some(WS))),
            "{version:?}"
        );
    }
}

/// Through the in-memory transport: an extended `CONNECT` over HTTP/2 is
/// served and upgraded, while a tunnel is refused as unsupported before any
/// handler runs (the driver's refusal, which comes before the constructor's).
#[test]
fn an_extended_connect_is_served_and_a_tunnel_is_not() {
    struct Accept {
        pending: RefCell<Option<PendingUpgrade>>,
        refused: RefCell<Vec<RefusalCause>>,
    }
    impl Handler for Accept {
        async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
            assert_eq!(request.head.method(), Method::Connect);
            let (response, pending) = request.upgrade?.accept(HeaderList::new());
            *self.pending.borrow_mut() = Some(pending);
            Some(response)
        }
        async fn refuse<'r>(&'r self, refusal: Refusal<'r>) -> Option<Response> {
            self.refused.borrow_mut().push(refusal.cause);
            None
        }
    }
    let h = Accept {
        pending: RefCell::new(None),
        refused: RefCell::new(Vec::new()),
    };
    let t = MemoryTransport::new();
    let r = block_on(
        t.exchange(
            &h,
            MemoryRequest::new("CONNECT", "/chat")
                .version(Version::Http2)
                .authority("a")
                .upgrade(WS),
        ),
    );
    assert!(r.upgraded.is_some());
    assert_eq!(r.refused, None);
    // HTTP/2 has no 101: an accepted extended CONNECT is answered with 200
    // (RFC 8441 §5), while the handler's response still carries 101.
    assert_eq!(r.status, Some(Status::OK));
    assert_eq!(r.outcome, SendOutcome::Complete { body_bytes: 0 });
    assert!(block_on(h.pending.borrow_mut().take().unwrap()).is_ok());
    let r = block_on(
        t.exchange(
            &h,
            MemoryRequest::new("CONNECT", "/chat")
                .version(Version::Http2)
                .authority("a"),
        ),
    );
    assert_eq!(r.refused, Some(RefusalCause::Unsupported));
    assert!(h.pending.borrow().is_none());
    assert_eq!(*h.refused.borrow(), vec![RefusalCause::Unsupported]);
}

#[test]
fn the_requests_own_offer_is_written() {
    // The control case: the handler accepts the offer it was given.
    struct Accept(RefCell<Option<PendingUpgrade>>);
    impl Handler for Accept {
        async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
            let (response, pending) = request.upgrade?.accept(HeaderList::new());
            *self.0.borrow_mut() = Some(pending);
            Some(response)
        }
        async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
            None
        }
    }
    let h = Accept(RefCell::new(None));
    let r = block_on(MemoryTransport::new().exchange(
        &h,
        MemoryRequest::get("/ws").header("host", "a").upgrade(WS),
    ));
    assert_eq!(r.status, Some(Status::SWITCHING_PROTOCOLS));
    assert!(r.upgraded.is_some());
    assert_eq!(r.outcome, SendOutcome::Complete { body_bytes: 0 });
    assert!(block_on(h.0.borrow_mut().take().unwrap()).is_ok());
    // A request is built with an offer only when its head offers one.
    let (_signals, events) = Signals::new();
    let conn = ConnectionInfo::new(
        1,
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 1),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 2),
        Scheme::Http,
    );
    let head = RequestHead::new(
        HeadParts::new("GET", "/", None, Version::Http11, "a", Headers::EMPTY),
        &conn,
        &TrustedProxies::none(),
    )
    .unwrap();
    let (upgrade, _offer) = Upgrade::offer(WS);
    assert_eq!(
        Request::new(head, ryo_http::api::Body::empty(), events, Some(upgrade)).unwrap_err(),
        HeadError::Upgrade
    );
}
