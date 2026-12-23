//! `Path` and `Url` (§13.5): what they accept, and their objects.

#![forbid(unsafe_code)]

mod form_support;

use std::hash::{BuildHasher, RandomState};

use form_support::*;
use ryo_codec::text::location::{CLASS, Location, PATH_HOOKS, URL_HOOKS, text_of};
use ryo_rt::abi::{Item, Output, Owned, WriteStep};
use ryo_rt::cmp::eq;
use ryo_rt::desc::{Format, OwnerBodies};
use ryo_rt::region::{Region, RegionHost};

fn accepts(l: Location, text: &str) -> bool {
    let checked = l.check(text);
    if let Ok(c) = checked {
        assert_eq!((c.text(), c.location()), (text, l));
    }
    checked.is_ok()
}

#[test]
fn a_path_begins_with_one_slash_13_5() {
    for text in [
        "/",
        "/a",
        "/a/b?c=d",
        "/a//b",
        "/?x",
        "/a%2Fb",
        "/~!$&'()*+,;=:@[]{}|^`\"<>",
    ] {
        assert!(accepts(Location::Path, text), "{text}");
    }
    for text in [
        "",
        "a",
        "a/b",
        "//",
        "//example.org",
        "?x",
        "http://example.org/",
        " /a",
    ] {
        assert!(!accepts(Location::Path, text), "{text}");
    }
}

#[test]
fn a_path_has_no_backslash_and_no_fragment_13_5() {
    for text in ["/\\", "/\\example.org", "/a\\b", "/a?b=\\", "/a#b", "/#"] {
        assert!(!accepts(Location::Path, text), "{text}");
    }
}

#[test]
fn a_location_is_visible_ascii_13_5() {
    for c in (0..=0x20u8)
        .chain([0x7f])
        .map(char::from)
        .chain(['é', '\u{a0}', '\u{202e}'])
    {
        for l in [Location::Path, Location::Url] {
            for text in [
                format!("/a{c}b"),
                format!("http://a/{c}b"),
                format!("tel:{c}1"),
            ] {
                assert!(!accepts(l, &text), "{text:?}");
            }
        }
    }
}

#[test]
fn a_url_has_one_of_four_schemes_13_5() {
    for text in [
        "http://a",
        "https://example.org/a?b#c",
        "mailto:a@example.org",
        "mailto:?subject=x",
        "tel:+33123456789",
    ] {
        assert!(accepts(Location::Url, text), "{text}");
    }
    for text in [
        "",
        "/a",
        "//example.org",
        "example.org",
        "ftp://example.org",
        "javascript:alert(1)",
        "data:text/html,x",
        "HTTP://example.org",
        "Mailto:a@b",
        "http:example.org",
        "http:/example.org",
        "mailto:",
        "tel:",
        "http",
        ":",
        "https://",
        "xhttp://a",
    ] {
        assert!(!accepts(Location::Url, text), "{text}");
    }
}

#[test]
fn a_url_has_a_host_13_5() {
    for host in [
        "a",
        "example.org",
        "EXAMPLE.org",
        "127.0.0.1",
        "999.0.0.1",
        "a_b~c",
        "a%2Fb",
        "[::1]",
        "[2001:db8::ff00:42:8329]",
        "[::ffff:192.0.2.1]",
        "[v1.a:b]",
        "a!$&'()*+,;=b",
    ] {
        for rest in ["", "/", "?x", "#x", ":80/", ":80"] {
            assert!(
                accepts(Location::Url, &format!("http://{host}{rest}")),
                "{host}{rest}"
            );
        }
    }
    for host in [
        "",
        "a@b",
        "user:pw@b",
        "a%2",
        "a%zz",
        "[::1",
        "::1]",
        "[]",
        "[1.2.3.4]",
        "[::g]",
        "[v.a]",
        "[v1.]",
        "[v1]",
        "[vz.a]",
        "[::1]x",
        "a[b]",
        "<a>",
        "a\"b",
        "a|b",
        "[::1%25eth0]",
    ] {
        for rest in ["", "/", ":80/"] {
            assert!(
                !accepts(Location::Url, &format!("http://{host}{rest}")),
                "{host}{rest}"
            );
        }
    }
    // What follows the authority may hold an `@`.
    assert!(accepts(Location::Url, "http://a/@b"));
    assert!(accepts(Location::Url, "http://a?b@c"));
}

#[test]
fn a_port_is_a_number_below_65536_13_5() {
    for port in ["0", "1", "80", "65535", "00080", "0000065535"] {
        assert!(
            accepts(Location::Url, &format!("http://a:{port}")),
            "{port}"
        );
        assert!(
            accepts(Location::Url, &format!("http://[::1]:{port}/x")),
            "{port}"
        );
    }
    for port in [
        "",
        "65536",
        "99999",
        "100000",
        "4294967376",
        "+80",
        "-1",
        "8a",
        "80:80",
    ] {
        assert!(
            !accepts(Location::Url, &format!("http://a:{port}")),
            "{port}"
        );
        assert!(
            !accepts(Location::Url, &format!("http://[::1]:{port}/x")),
            "{port}"
        );
    }
}

#[test]
fn the_type_is_known_by_its_hooks() {
    let world = World::new(vec![], &[T::Path, T::Url, T::File, T::Str], vec![]);
    let of = |t| Location::of(&world.descs[world.desc(&t)]);
    assert_eq!(of(T::Path), Some(Location::Path));
    assert_eq!(of(T::Url), Some(Location::Url));
    assert_eq!((of(T::File), of(T::Str)), (None, None));
    assert!(std::ptr::eq(Location::Path.hooks(), &PATH_HOOKS));
    assert!(std::ptr::eq(Location::Url.hooks(), &URL_HOOKS));
    // The class of a value that may be written and compared.
    let path = &world.descs[world.desc(&T::Path)];
    assert!(path.is_data());
    assert!(matches!(path.kind(), ryo_rt::desc::Kind::Opaque { class } if *class == CLASS));
}

#[test]
fn an_object_gives_its_text() {
    let world = World::new(vec![], &[T::Path, T::Url], vec![]);
    let region = Region::new();
    let mut host = RegionHost::new(&region, &world.descs);
    let mut cx = host.cx();
    let desc = |t| &world.descs[world.desc(&t)];
    let path = Location::Path.check("/a?b").unwrap();
    let made = path.make(&mut cx, desc(T::Path)).unwrap();
    assert_eq!(text_of(made.val()), Some("/a?b"));
    assert!(path.make(&mut cx, desc(T::Url)).is_err(), "another type");
    let text = ryo_rt::text::value::new_str(&mut cx, "/a").unwrap();
    assert_eq!(text_of(text.val()), None);
}

#[test]
fn checked_text_does_not_reach_a_log() {
    let link = Location::Url.check("https://a.example/k3y").unwrap();
    assert_eq!(format!("{link:?}"), "Checked(Url, 21 bytes)");
}

#[test]
fn objects_are_equal_by_their_text() {
    let world = World::new(vec![], &[T::Path, T::Url], vec![]);
    let region = Region::new();
    let mut host = RegionHost::new(&region, &world.descs);
    let mut cx = host.cx();
    let desc = &world.descs[world.desc(&T::Path)];
    let mut path = |text: &str| {
        Location::Path
            .check(text)
            .unwrap()
            .make(&mut cx, desc)
            .unwrap()
    };
    let (a, b, c) = (path("/a"), path("/a"), path("/a/"));
    let equal = |v: &Owned<'_>| eq(&OwnerBodies, Item::Obj(a.val()), Item::Obj(v.val())).unwrap();
    assert!(equal(&b));
    assert!(!equal(&c));
    let state = RandomState::new();
    let hash_all = |values: &[&Owned<'_>]| {
        let mut h = state.build_hasher();
        for v in values {
            ryo_rt::cmp::hash(&OwnerBodies, Item::Obj(v.val()), &mut h).unwrap();
        }
        std::hash::Hasher::finish(&h)
    };
    let hash = |v: &Owned<'_>| hash_all(&[v]);
    assert_eq!(hash(&a), hash(&b));
    assert_ne!(hash(&a), hash(&c));
    // Not by their length alone, and two in a row not by their letters alone.
    let (d, e) = (path("/b"), path("/b/a"));
    assert_ne!(hash(&a), hash(&d));
    assert_ne!(hash_all(&[&d, &c]), hash_all(&[&e, &path("/")]));
}

#[test]
fn the_write_hook_knows_the_text_form_only() {
    let world = World::new(vec![], &[T::Url], vec![]);
    let region = Region::new();
    let mut host = RegionHost::new(&region, &world.descs);
    let mut cx = host.cx();
    let desc = &world.descs[world.desc(&T::Url)];
    let url = Location::Url
        .check("tel:1")
        .unwrap()
        .make(&mut cx, desc)
        .unwrap();
    let mut out = Output::new();
    out.push_str("see ");
    match cx.write_owned(url.clone(), Format::Text, out) {
        WriteStep::Done(out) => assert_eq!(out.as_bytes(), b"see tel:1"),
        step => panic!("{step:?}"),
    }
    for format in [Format::Json, Format::Column] {
        let step = cx.write_owned(url.clone(), format, Output::new());
        assert!(matches!(step, WriteStep::NoForm(out) if out.is_empty()));
    }
}
