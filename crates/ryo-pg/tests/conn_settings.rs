//! `database.url` (§25.2): what is accepted, what is refused, and that no
//! refusal shows a value.

use std::path::{Path, PathBuf};
use std::time::Duration;

use proptest::prelude::*;
use ryo_pg::conn::{
    Address, ConnectError, Connector, DEFAULT_CONNECT_TIMEOUT, Settings, SettingsError, Tls,
    UrlPart,
};

fn parse(url: &str) -> Settings {
    url.parse().unwrap_or_else(|error| panic!("{url}: {error}"))
}

fn refused(url: &str) -> SettingsError {
    match url.parse::<Settings>() {
        Ok(settings) => panic!("{url} was accepted: {settings:?}"),
        Err(error) => error,
    }
}

fn tcp(host: &str, port: u16) -> Address {
    Address::Tcp {
        host: host.into(),
        port,
    }
}

fn socket(directory: &str, port: u16) -> Address {
    Address::Socket {
        directory: directory.into(),
        port,
    }
}

#[test]
fn every_part_is_read() {
    let settings = parse(
        "postgresql://ada:s%40fe@db.example.com:6432/ledger?sslmode=verify-full&sslrootcert=%2Fetc%2Froots.pem&application_name=back%20office&connect_timeout=3",
    );
    assert_eq!(settings.user(), Some("ada"));
    assert!(settings.has_password());
    assert_eq!(*settings.address(), tcp("db.example.com", 6432));
    assert_eq!(settings.database(), Some("ledger"));
    assert_eq!(settings.tls(), Tls::Verified);
    assert_eq!(settings.root_cert(), Some(Path::new("/etc/roots.pem")));
    assert_eq!(settings.application_name(), Some("back office"));
    assert_eq!(settings.connect_timeout(), Duration::from_secs(3));
}

#[test]
fn what_is_left_out_has_a_default() {
    let settings = parse("postgres://localhost");
    assert_eq!(settings.user(), None);
    assert!(!settings.has_password());
    assert_eq!(*settings.address(), tcp("localhost", 5432));
    assert_eq!(settings.database(), None);
    // Encrypted and verified, loopback included.
    assert_eq!(settings.tls(), Tls::Verified);
    assert_eq!(settings.root_cert(), None);
    assert_eq!(settings.application_name(), None);
    assert_eq!(settings.connect_timeout(), DEFAULT_CONNECT_TIMEOUT);
    for same in [
        "postgresql://localhost/",
        "postgresql://localhost?",
        "postgresql://localhost/?",
        "postgresql://@localhost",
        "postgresql://:@localhost",
        "postgresql://localhost:5432",
    ] {
        assert_eq!(parse(same), settings, "{same}");
    }
}

#[test]
fn the_modes_of_tls() {
    for mode in ["require", "verify-ca", "verify-full"] {
        let url = format!("postgres://localhost?sslmode={mode}");
        assert_eq!(parse(&url).tls(), Tls::Verified, "{mode}");
    }
    assert_eq!(
        parse("postgres://localhost?sslmode=disable").tls(),
        Tls::Disabled
    );
    for mode in ["prefer", "allow"] {
        let error = refused(&format!("postgres://localhost?sslmode={mode}"));
        assert!(matches!(
            error,
            SettingsError::Parameter {
                name: "sslmode",
                ..
            }
        ));
        let text = error.to_string();
        assert!(
            text.contains("sslmode") && text.contains("in silence"),
            "{text}"
        );
    }
    for mode in ["no-such-mode", "DISABLE", "disabled", "disable%20"] {
        let error = refused(&format!("postgres://localhost?sslmode={mode}"));
        assert!(!error.to_string().contains(mode), "{error}");
    }
}

#[test]
fn hosts_and_sockets() {
    for (url, expected) in [
        ("postgres://10.0.0.7:1/x", tcp("10.0.0.7", 1)),
        ("postgres://[::1]/x", tcp("::1", 5432)),
        (
            "postgres://u@[2001:DB8::7]:65535",
            tcp("2001:db8::7", 65535),
        ),
        ("postgres://db_1.internal.", tcp("db_1.internal.", 5432)),
        (
            "postgresql:///app?host=/var/run/postgresql",
            socket("/var/run/postgresql", 5432),
        ),
        (
            "postgresql://ada@/app?host=%2Fvar%2Frun",
            socket("/var/run", 5432),
        ),
        (
            "postgresql://ada@:5433/app?host=/var/run",
            socket("/var/run", 5433),
        ),
        (
            "postgresql://ada@%2Fvar%2Frun:5434/app",
            socket("/var/run", 5434),
        ),
    ] {
        assert_eq!(*parse(url).address(), expected, "{url}");
    }
    let file = socket("/var/run", 5433).socket_file();
    assert_eq!(file, Some(PathBuf::from("/var/run/.s.PGSQL.5433")));
    assert_eq!(tcp("localhost", 5432).socket_file(), None);
    // As it stands in an error.
    assert_eq!(tcp("::1", 5432).to_string(), "[::1]:5432");
}

#[test]
fn a_malformed_url_is_an_error_of_its_part() {
    let part = |part| move |error: &SettingsError| matches!(error, SettingsError::Part { part: p, .. } if *p == part);
    type Check = Box<dyn Fn(&SettingsError) -> bool>;
    let cases: Vec<(&str, Check)> = vec![
        ("", Box::new(|e| *e == SettingsError::Scheme)),
        ("localhost", Box::new(|e| *e == SettingsError::Scheme)),
        (
            "mysql://localhost",
            Box::new(|e| *e == SettingsError::Scheme),
        ),
        (
            "postgres:/localhost",
            Box::new(|e| *e == SettingsError::Scheme),
        ),
        (
            "env:DATABASE_URL",
            Box::new(|e| *e == SettingsError::Scheme),
        ),
        ("postgres://", Box::new(|e| *e == SettingsError::NoHost)),
        ("postgres:///app", Box::new(|e| *e == SettingsError::NoHost)),
        (
            "postgres://ada@/app",
            Box::new(|e| *e == SettingsError::NoHost),
        ),
        (
            "postgres://a,b/app",
            Box::new(|e| *e == SettingsError::SecondHost),
        ),
        (
            "postgres://a:1,b:2/app",
            Box::new(|e| *e == SettingsError::SecondHost),
        ),
        (
            "postgres://a/app?host=/run",
            Box::new(|e| *e == SettingsError::SecondHost),
        ),
        (
            "postgres:///app?host=/a,/b",
            Box::new(|e| *e == SettingsError::SecondHost),
        ),
        ("postgres://%zz@a", Box::new(part(UrlPart::User))),
        ("postgres://%ff@a", Box::new(part(UrlPart::User))),
        ("postgres://u:%4@a", Box::new(part(UrlPart::Password))),
        ("postgres://u:%00@a", Box::new(part(UrlPart::Password))),
        ("postgres://a:0/x", Box::new(part(UrlPart::Port))),
        ("postgres://a:65536/x", Box::new(part(UrlPart::Port))),
        ("postgres://a:/x", Box::new(part(UrlPart::Port))),
        ("postgres://a:+5/x", Box::new(part(UrlPart::Port))),
        ("postgres://[::1/x", Box::new(part(UrlPart::Host))),
        ("postgres://[::1]x/x", Box::new(part(UrlPart::Host))),
        ("postgres://[a]/x", Box::new(part(UrlPart::Host))),
        ("postgres://::1/x", Box::new(part(UrlPart::Host))),
        ("postgres://a%20b/x", Box::new(part(UrlPart::Host))),
        ("postgres://b%C3%BCro/x", Box::new(part(UrlPart::Host))),
        ("postgres://a/b/c", Box::new(part(UrlPart::Database))),
        ("postgres://a/%00", Box::new(part(UrlPart::Database))),
        (
            "postgres://a?sslmode=disable&",
            Box::new(part(UrlPart::Parameters)),
        ),
        ("postgres://a?=x", Box::new(part(UrlPart::Parameters))),
        (
            "postgres://a b/x",
            Box::new(|e| matches!(e, SettingsError::Unencoded { .. })),
        ),
        (
            "postgres://a/x\n",
            Box::new(|e| matches!(e, SettingsError::Unencoded { .. })),
        ),
        (
            "postgres://u:p#x@a",
            Box::new(|e| matches!(e, SettingsError::Unencoded { .. })),
        ),
    ];
    for (url, check) in cases {
        let error = refused(url);
        assert!(check(&error), "{url}: {error:?}");
    }
}

#[test]
fn a_parameter_that_cannot_be_used_is_named() {
    for (query, name) in [
        ("sslmode=", "sslmode"),
        ("sslmode", "sslmode"),
        ("sslrootcert=", "sslrootcert"),
        ("connect_timeout=0", "connect_timeout"),
        ("connect_timeout=-1", "connect_timeout"),
        ("connect_timeout=3601", "connect_timeout"),
        ("connect_timeout=1.5", "connect_timeout"),
        ("connect_timeout=99999999999", "connect_timeout"),
        ("application_name=%f0", "application_name"),
        ("application_name=a%00b", "application_name"),
        ("application_name=a=b", "application_name"),
    ] {
        let error = refused(&format!("postgres://localhost?{query}"));
        assert!(
            matches!(&error, SettingsError::Parameter { name: n, .. } if *n == name),
            "{query}: {error:?}"
        );
        assert!(error.to_string().contains(name));
    }
    let relative = refused("postgres:///app?host=run");
    assert!(matches!(
        relative,
        SettingsError::Parameter { name: "host", .. }
    ));
    let twice = refused("postgres://localhost?sslmode=disable&sslmode=require");
    assert_eq!(twice, SettingsError::RepeatedParameter { name: "sslmode" });
}

/// A misspelt or unsupported parameter must not be passed over: `ssl_mode`
/// would leave the program with another meaning than its author's.
#[test]
fn any_other_parameter_is_an_error_that_names_it() {
    for name in [
        "ssl_mode",
        "SSLMODE",
        "options",
        "user",
        "password",
        "port",
        "dbname",
        "sslcert",
        "sslkey",
        "sslpassword",
        "channel_binding",
        "target_session_attrs",
        "pool",
    ] {
        let error = refused(&format!("postgres://localhost?{name}=the-value"));
        assert_eq!(
            error,
            SettingsError::UnknownParameter {
                name: Some(name.into())
            }
        );
        let text = error.to_string();
        assert!(text.contains(name) && !text.contains("the-value"), "{text}");
    }
    // A name that is no word may be anything.
    let error = refused("postgres://localhost?what%20is%20this=1");
    assert_eq!(error, SettingsError::UnknownParameter { name: None });
}

#[test]
fn nothing_shows_the_password() {
    let url = "postgresql://ada:hunter2@localhost:1/app?sslmode=disable&application_name=x";
    let settings = parse(url);
    let connector = Connector::new(settings.clone()).unwrap();
    let shown = format!("{settings:?} {settings:#?} {connector:?} {connector:#?}");
    assert!(
        !shown.contains("hunter2") && !shown.contains("ada:"),
        "{shown}"
    );
    assert!(shown.contains("(set)"));
}

/// A password written without percent-encoding cuts the URL in the wrong
/// place, and a piece of it can then pass for a port, a database or the name
/// of a parameter. No such piece is shown.
#[test]
fn a_piece_of_an_unencoded_password_is_not_taken_for_something_else() {
    for password in [
        "12?SECRET=x",
        "12?SECRET",
        "12?a=b&SECRET=1",
        "12/SECRET",
        "SECRET@",
        "12/SECRET?x",
    ] {
        let error = refused(&format!("postgres://ada:{password}@localhost/app"));
        assert!(
            matches!(error, SettingsError::Unencoded { .. }),
            "{password}: {error:?}"
        );
        assert!(
            !format!("{error} {error:?}").contains("SECRET"),
            "{password}"
        );
    }
}

#[test]
fn a_url_without_a_user_means_the_systems() {
    let connector = Connector::new(parse("postgres:///app?host=/run")).unwrap();
    let id = std::process::Command::new("id")
        .arg("-un")
        .output()
        .unwrap();
    assert_eq!(
        connector.user(),
        String::from_utf8(id.stdout).unwrap().trim()
    );
    let connector = Connector::new(parse("postgres://ada@/app?host=/run")).unwrap();
    assert_eq!(connector.user(), "ada");
}

/// A host that no certificate can name is found out before a connection.
#[test]
fn a_host_that_no_certificate_can_name_is_refused_with_tls() {
    let url = "postgres://-a-/x";
    let refused = Connector::new(parse(url)).unwrap_err();
    assert!(
        matches!(refused, ConnectError::TlsSettings(_)),
        "{refused:?}"
    );
    Connector::new(parse(&format!("{url}?sslmode=disable"))).unwrap();
}

proptest! {
    /// Whatever the password is, encoded or not, and whatever is wrong with
    /// the rest: no output holds it.
    #[test]
    fn no_error_shows_a_piece_of_the_url(
        password in "[a-z0-9@/?&=:#%,\\[\\]]{0,6}SECRET[a-z0-9@/?&=:#%,\\[\\]]{0,6}",
        user in "[a-z]{0,3}",
        rest in "(localhost|\\[::1\\]|)(:5432|:x|)(/app|)(\\?sslmode=(disable|prefer|x)|\\?nope=1|)",
    ) {
        let url = format!("postgres://{user}:{password}@{rest}");
        let shown = match url.parse::<Settings>() {
            Ok(settings) => format!("{settings:?}"),
            Err(error) => format!("{error} {error:?}"),
        };
        prop_assert!(!shown.contains("SECRET"), "{}", shown);
    }

    /// Any password arrives, once it is percent-encoded.
    #[test]
    fn an_encoded_password_is_accepted(password in proptest::collection::vec(1_u8..=255, 1..20)) {
        let encoded: String = password.iter().map(|byte| format!("%{byte:02X}")).collect();
        let settings = parse(&format!("postgres://ada:{encoded}@localhost/app"));
        prop_assert!(settings.has_password());
        prop_assert_eq!(settings.user(), Some("ada"));
        prop_assert_eq!(settings.address(), &tcp("localhost", 5432));
    }

    #[test]
    fn no_text_makes_the_parser_panic(text in "\\PC{0,40}") {
        let _ = text.parse::<Settings>();
        let _ = format!("postgres://{text}").parse::<Settings>();
        let _ = format!("postgres://localhost?{text}").parse::<Settings>();
    }
}
