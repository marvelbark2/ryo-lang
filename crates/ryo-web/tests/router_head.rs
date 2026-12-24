//! From the head of a request to the answer of the route table: which host
//! counts when a proxy stands in front, and what a handshake finds in either
//! version of HTTP. What the table says of a target is checked in the other
//! tests; here it is what [`Target::of`] takes from a head.

use std::net::SocketAddr;

use ryo_http::api::{
    ConnectionInfo, HeadParts, HeaderField, Headers, RequestHead, Scheme, TrustedProxies,
    UpgradeProtocol, Version,
};
use ryo_plan::Plans;
use ryo_plan::common::{Place, Setting, Verb};
use ryo_plan::examples::nursery;
use ryo_plan::route::Segment;
use ryo_web::router::{Found, Table, Target};

/// The table of these routes: `None` is a socket route. Each path is one name.
fn table(routes: &[(Option<Verb>, Option<&str>, &str)]) -> Table {
    let nursery = nursery();
    let route = nursery.plans.route(nursery.trees).unwrap();
    let socket = nursery.plans.socket(nursery.live).unwrap();
    let mut plans = Plans::new();
    for ((verb, host, name), n) in routes.iter().zip(0..) {
        let path = [Segment::Literal((*name).into())].into();
        let host = host.map(|h| Setting::Known(h.into()));
        let place = Place::new("src/main.ryo", n, 0);
        match verb {
            Some(verb) => {
                let mut plan = route.clone();
                plan.verb = *verb;
                plan.endpoint.path = path;
                plan.endpoint.host = host;
                plan.place = place;
                plans.add(plan);
            }
            None => {
                let mut plan = socket.clone();
                plan.endpoint.path = path;
                plan.endpoint.host = host;
                plan.place = place;
                plans.add(plan);
            }
        }
    }
    Table::build(&plans, |_| None).unwrap()
}

/// The answer as text, a route by its place in the list.
fn text(found: &Found<'_, '_>) -> String {
    match found {
        Found::Route(id, _) => format!("r{}", id.0),
        Found::Socket(id, _) => format!("s{}", id.0),
        Found::Redirect(location) => format!("308 {location}"),
        Found::MethodNotAllowed(allow) => format!("405 {allow}"),
        other => format!("{other:?}"),
    }
}

fn connection(peer: &str) -> ConnectionInfo {
    let peer = SocketAddr::new(peer.parse().unwrap(), 9999);
    let local = "192.0.2.2:80".parse().unwrap();
    ConnectionInfo::new(1, peer, local, Scheme::Http)
}

/// The host is the one after the rules for proxies (§25.2), and not always
/// that of the request.
#[test]
fn a_host_behind_a_proxy() {
    let get = Some(Verb::Get);
    let table = table(&[(get, Some("x.test"), "a"), (get, None, "a")]);
    let proxies = TrustedProxies::parse(["10.0.0.0/8"]).unwrap();
    let (proxy, other) = ("10.0.0.1", "192.0.2.1");
    for (peer, host, field, expected) in [
        (proxy, "in.test", "", "r1"),
        (proxy, "in.test", "x-forwarded-host: x.test", "r0"),
        (proxy, "in.test", "x-forwarded-host: X.Test:8443", "r0"),
        (proxy, "in.test", "forwarded: host=x.test", "r0"),
        (proxy, "x.test", "x-forwarded-host: y.test", "r1"),
        // Whoever is no proxy of ours is not believed.
        (other, "x.test:80", "", "r0"),
        (other, "in.test", "x-forwarded-host: x.test", "r1"),
        (other, "x.test", "x-forwarded-host: y.test", "r0"),
    ] {
        let field = field.split_once(": ");
        let field = field.map(|(name, value)| HeaderField::new(name, value.as_bytes()).unwrap());
        let fields: Vec<HeaderField<'_>> = field.into_iter().collect();
        let headers = Headers::from_fields(&fields);
        let parts = HeadParts::new("GET", "/a", None, Version::Http11, host, headers);
        let conn = connection(peer);
        let head = RequestHead::new(parts, &conn, &proxies).unwrap();
        let found = text(&table.find(&Target::of(&head)));
        assert_eq!(found, expected, "{peer} {host} {field:?}");
    }
}

/// A handshake is a `GET` in HTTP/1.1 and a `CONNECT` in HTTP/2.
#[test]
fn a_handshake_in_either_version() {
    let table = table(&[(None, None, "live"), (Some(Verb::Get), None, "page")]);
    let proxies = TrustedProxies::none();
    let conn = connection("192.0.2.1");
    for (version, method, path, expected) in [
        (Version::Http11, "GET", "/live", "s0"),
        (Version::Http2, "CONNECT", "/live", "s0"),
        (Version::Http11, "GET", "/live/", "308 /live"),
        (Version::Http2, "CONNECT", "/live/", "308 /live"),
        // *Interim:* without a socket route the method decides.
        (Version::Http11, "GET", "/page", "r1"),
        (Version::Http2, "CONNECT", "/page", "405 GET, HEAD, OPTIONS"),
    ] {
        let parts = HeadParts::new(method, path, None, version, "x.test", Headers::EMPTY)
            .with_upgrade(UpgradeProtocol::WebSocket);
        let head = RequestHead::new(parts, &conn, &proxies).unwrap();
        let found = text(&table.find(&Target::of(&head)));
        assert_eq!(found, expected, "{version:?} {path}");
    }
}
