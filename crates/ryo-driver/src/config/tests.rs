//! Tests of the reader, the resolution at startup and the checks that need
//! the program. Each row of the table of §25.2 has at least one file that is
//! accepted and one that is refused, written from the specification's text.

use super::*;
use ryo_base::{Span, TextRange};
use std::time::Duration;

/// A minimal valid application, to which a test appends sections.
const APP: &str = "[package]\nname = \"lantern\"\nedition = \"1\"\n\n\
                   [app]\norigin = \"https://lantern.example\"\n\
                   secret = \"a test secret, not a real one, 32+ bytes\"\n";

/// A minimal valid library.
const LIB: &str = "[package]\nname = \"shared\"\nkind = \"lib\"\nedition = \"1\"\n";

fn db_with(text: &str) -> (SourceDb, ryo_base::FileId) {
    let mut db = SourceDb::new();
    let file = db.add("ryo.toml", text).unwrap();
    (db, file)
}

fn ok(text: &str) -> Config {
    let (db, file) = db_with(text);
    match read(&db, file) {
        Ok(c) => c,
        Err(ds) => panic!(
            "refused:\n{text}\n{:#?}",
            ds.iter()
                .map(|d| format!("{} {}", d.code().id(), d.message()))
                .collect::<Vec<_>>()
        ),
    }
}

fn refused(text: &str) -> Vec<Diagnostic> {
    let (db, file) = db_with(text);
    match read(&db, file) {
        Ok(_) => panic!("accepted:\n{text}"),
        Err(ds) => ds,
    }
}

/// The codes of the diagnostics for `text`, in report order.
fn codes_of(text: &str) -> Vec<&'static str> {
    refused(text).iter().map(|d| d.code().id()).collect()
}

/// The text a diagnostic's primary span covers.
fn spanned(text: &str, d: &Diagnostic) -> String {
    let r = d.span().range;
    text[r.start() as usize..r.end() as usize].to_owned()
}

fn app(extra: &str) -> String {
    format!("{APP}{extra}")
}

fn lib(extra: &str) -> String {
    format!("{LIB}{extra}")
}

fn setting(config: &Config, key: &str) -> Option<String> {
    config
        .settings()
        .into_iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v)
}

// ── the file as a whole ──────────────────────────────────────────────────

/// An application that writes its name, edition, origin and sender in the
/// file and takes its secret, database and mail transport from variables.
#[test]
fn an_application_with_secret_database_and_mail_from_variables_is_accepted() {
    let text = "[package]\nedition = \"1\"\nname = \"harbour_desk\"\n\n\
                [app]\nsecret = \"env:DESK_SIGNING_KEY\"\norigin = \"https://desk.harbour.test\"\n\n\
                [mail]\nfrom = \"Harbour Desk <help@harbour.test>\"\nurl = \"env:DESK_RELAY\"\n\n\
                [database]\nurl = \"env:DESK_DB\"\n";
    let c = ok(text);
    assert_eq!(c.package().name.value, "harbour_desk");
    assert_eq!(c.package().edition.value, Edition::One);
    assert_eq!(c.package().kind.value, PackageKind::App);
    let app = c.app().unwrap();
    assert_eq!(
        app.origins[0].value.given().unwrap().as_str(),
        "https://desk.harbour.test"
    );
    assert_eq!(
        app.secrets[0].value.env().unwrap().as_str(),
        "DESK_SIGNING_KEY"
    );
    let url = c.database().url.as_ref().unwrap();
    assert_eq!(url.value.env().unwrap().as_str(), "DESK_DB");
    let mail_url = c.mail().url.as_ref().unwrap();
    assert_eq!(mail_url.value.env().unwrap().as_str(), "DESK_RELAY");
    let from = c.mail().from.as_ref().unwrap();
    assert_eq!(from.value.given().unwrap().address, "help@harbour.test");
}

#[test]
fn defaults_of_every_key() {
    let c = ok(APP);
    let settings = c.settings();
    let expected: Vec<(&str, &str)> = vec![
        ("app.debug_errors", "false"),
        ("app.origin", "[\"https://lantern.example\"]"),
        ("app.secret", "[\"(secret)\"]"),
        ("assets.dir", "\"assets\""),
        ("database.engine", "\"postgres\""),
        ("database.pool", "10"),
        ("events.retention", "\"7d\""),
        ("jobs.queues", "{ default = 10 }"),
        ("package.edition", "\"1\""),
        ("package.kind", "\"app\""),
        ("package.name", "\"lantern\""),
        ("server.headers", "{}"),
        ("server.listen", "\"0.0.0.0:8080\""),
        ("server.shutdown_grace", "\"30s\""),
        ("server.trusted_proxies", "[]"),
        ("storage.dir", "\"storage\""),
    ];
    let got: Vec<(&str, &str)> = settings
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    assert_eq!(got, expected);
    assert!(c.database().url.is_none());
    assert!(c.mail().url.is_none() && c.mail().from.is_none());
    assert!(c.dependencies().is_empty());
    assert!(c.package().kind.span.is_none(), "a default has no span");
}

#[test]
fn not_toml() {
    let text = "[package]\nname = \"lantern\n";
    let ds = refused(text);
    assert_eq!(ds.len(), 1);
    assert_eq!(ds[0].code().id(), "CFG0001");
    assert_eq!(ds[0].rule(), "R-25.1-T1-1");
    assert!(!ds[0].message().contains('\n'));
    assert!(ds[0].span().end() as usize <= text.len());
}

#[test]
fn duplicate_keys_are_not_toml() {
    assert_eq!(
        codes_of("[package]\nname = \"a\"\nname = \"b\"\nedition = \"1\"\n"),
        ["CFG0001"]
    );
}

#[test]
fn unknown_keys_are_errors_and_point_at_the_key() {
    let text = app("version = 3\n[server]\nlistn = \"0.0.0.0:80\"\n[package.extra]\n");
    let ds = refused(&text);
    let unknown: Vec<(String, String)> = ds
        .iter()
        .map(|d| {
            assert_eq!(d.code().id(), "CFG0002");
            assert_eq!(d.rule(), "R-25.2-2");
            (spanned(&text, d), d.message().to_owned())
        })
        .collect();
    assert_eq!(unknown.len(), 3, "{unknown:?}");
    assert_eq!(unknown[0].0, "version");
    assert_eq!(unknown[1].0, "listn");
    assert_eq!(unknown[2].0, "extra");
    assert!(unknown[0].1.contains("`app.version`"), "{}", unknown[0].1);
    assert!(unknown[2].1.contains("`package.extra`"), "{}", unknown[2].1);
    let listn = ds.iter().find(|d| spanned(&text, d) == "listn").unwrap();
    assert_eq!(listn.hints(), ["did you mean `server.listen`?"]);
}

#[test]
fn unknown_sections_and_migrations() {
    let text = app("[migrations]\ndir = \"db\"\n[telemetry]\n");
    let ds = refused(&text);
    assert_eq!(
        ds.iter().map(|d| spanned(&text, d)).collect::<Vec<_>>(),
        ["migrations", "telemetry"]
    );
    assert!(ds.iter().all(|d| d.code().id() == "CFG0002"));
}

#[test]
fn a_section_that_is_not_a_table() {
    assert_eq!(codes_of(&format!("server = 1\n{APP}")), ["CFG0008"]);
    assert_eq!(
        codes_of(&app("[[mail]]\nurl = \"smtp://m.example\"\n")),
        ["CFG0008"]
    );
    assert_eq!(
        codes_of(&format!("dependencies = \"x\"\n{APP}")),
        ["CFG0008"]
    );
    // Inside `[app]`, the same line is an unknown key of that table.
    assert_eq!(codes_of(&app("server = 1\n")), ["CFG0002"]);
    // With `[package]` unreadable the kind is unknown, so the keys an
    // application must have are not asked for.
    assert_eq!(codes_of("package = \"lantern\"\n"), ["CFG0008"]);
}

#[test]
fn every_problem_is_reported_in_one_run() {
    let text = "[package]\nname = \"Lantern\"\nedition = \"2\"\n\
                [server]\nlisten = \"localhost\"\nshutdown_grace = \"soon\"\n\
                [database]\npool = 0\n";
    assert_eq!(
        codes_of(text),
        [
            "CFG0204", "CFG0205", "CFG0101", "CFG0103", "CFG0107", "CFG0003", "CFG0113"
        ]
    );
}

#[test]
fn an_empty_file_lacks_the_required_keys() {
    let ds = refused("");
    assert_eq!(
        ds.iter().map(|d| d.code().id()).collect::<Vec<_>>(),
        ["CFG0201", "CFG0203", "CFG0204", "CFG0205"]
    );
    assert!(ds.iter().all(|d| d.span().range == TextRange::empty(0)));
}

#[test]
fn a_missing_key_points_at_its_table() {
    let text = "# description\n[package]\nname = \"lantern\"\n[app]\norigin = \"https://a.example\"\nsecret = \"s\"\n";
    let ds = refused(text);
    assert_eq!(ds.len(), 1);
    assert_eq!(ds[0].code().id(), "CFG0203");
    assert_eq!(spanned(text, &ds[0]), "package");
}

#[test]
fn a_byte_order_mark_does_not_shift_spans() {
    let text = format!("\u{feff}{}", app("[server]\nlisten = \"nowhere\"\n"));
    let (db, file) = db_with(&text);
    let ds = read(&db, file).unwrap_err();
    assert_eq!(ds[0].code().id(), "CFG0107");
    let stripped = db.file(file).text();
    let r = ds[0].span().range;
    assert_eq!(
        &stripped[r.start() as usize..r.end() as usize],
        "listen = \"nowhere\""
    );
}

#[test]
fn every_code_names_a_rule_of_section_25_or_4_1() {
    for code in ryo_base::Code::all().filter(|c| c.id().starts_with("CFG")) {
        assert_eq!(code.registry_file(), "cfg.toml");
        // That there is a `ryo.toml` at all is what makes a package (§4.1(1)).
        let section = match code.id() {
            "CFG0009" => "R-4.1-",
            _ => "R-25.",
        };
        assert!(
            code.rule().starts_with(section),
            "{} names {}",
            code.id(),
            code.rule()
        );
    }
}

// ── package ──────────────────────────────────────────────────────────────

#[test]
fn row_1_package_name() {
    let c = ok(APP);
    assert_eq!(setting(&c, "package.name").unwrap(), "\"lantern\"");
    assert!(
        ok(&APP.replace("\"lantern\"", "\"_lantern_2\""))
            .package()
            .name
            .value
            == "_lantern_2"
    );
    for bad in ["\"Lantern\"", "\"my-app\"", "\"let\"", "\"_\"", "3"] {
        let text = APP.replace("\"lantern\"", bad);
        assert_eq!(codes_of(&text), ["CFG0101"], "{bad}");
    }
    assert_eq!(
        codes_of(&APP.replace("\"lantern\"", "\"env:NAME\"")),
        ["CFG0005"]
    );
    let missing = APP.replace("name = \"lantern\"\n", "");
    assert_eq!(codes_of(&missing), ["CFG0201"]);
}

#[test]
fn row_2_package_kind() {
    let c = ok(LIB);
    assert_eq!(c.package().kind.value, PackageKind::Lib);
    assert!(c.app().is_none());
    assert_eq!(setting(&c, "app.origin"), None);
    let c = ok(&APP.replace(
        "name = \"lantern\"\n",
        "name = \"lantern\"\nkind = \"app\"\n",
    ));
    assert_eq!(c.package().kind.value, PackageKind::App);
    assert!(c.app().is_some());
    assert_eq!(codes_of(&LIB.replace("\"lib\"", "\"bin\"")), ["CFG0102"]);
    assert_eq!(
        codes_of(&LIB.replace("\"lib\"", "\"env:KIND\"")),
        ["CFG0005"]
    );
}

#[test]
fn row_3_package_edition_and_the_edition_check() {
    assert_eq!(ok(APP).package().edition.value.as_str(), "1");
    assert_eq!(Edition::parse("1"), Some(Edition::One));
    assert_eq!(Edition::parse("2"), None);
    for bad in ["\"2\"", "\"1.0\"", "\"\"", "1", "\"env:EDITION\""] {
        let text = APP.replace("edition = \"1\"", &format!("edition = {bad}"));
        let expected = if bad.contains("env:") {
            "CFG0005"
        } else {
            "CFG0103"
        };
        assert_eq!(codes_of(&text), [expected], "{bad}");
    }
    let ds = refused(&APP.replace("edition = \"1\"", "edition = \"2\""));
    assert_eq!(ds[0].rule(), "R-25.2-T1-3");
    assert!(ds[0].message().contains("\"1\""));
    assert_eq!(codes_of(&APP.replace("edition = \"1\"\n", "")), ["CFG0203"]);
}

// ── app ──────────────────────────────────────────────────────────────────

#[test]
fn row_4_app_origin() {
    let c = ok(&APP.replace(
        "origin = \"https://lantern.example\"",
        "origin = [\"https://lantern.example\", \"http://localhost:3000\", \"env:EXTRA_ORIGIN\"]",
    ));
    let origins = &c.app().unwrap().origins;
    assert_eq!(origins.len(), 3);
    assert!(origins[0].value.given().unwrap().is_https());
    assert_eq!(origins[2].value.env().unwrap().as_str(), "EXTRA_ORIGIN");
    for bad in [
        "\"https://lantern.example/\"",
        "\"lantern.example\"",
        "[]",
        "[\"https://a.example\", \"https://a.example\"]",
        "5",
        "[\"https://a.example\", 5]",
    ] {
        let text = APP.replace("\"https://lantern.example\"", bad);
        assert_eq!(codes_of(&text), ["CFG0104"], "{bad}");
    }
    let missing = APP.replace("origin = \"https://lantern.example\"\n", "");
    assert_eq!(codes_of(&missing), ["CFG0204"]);
}

#[test]
fn app_settings_in_a_library() {
    let text = lib("[app]\norigin = \"https://a.example\"\n");
    let ds = refused(&text);
    assert_eq!(ds.len(), 1);
    assert_eq!(ds[0].code().id(), "CFG0301");
    assert_eq!(spanned(&text, &ds[0]), "app");
    assert_eq!(ds[0].related().len(), 1);
    // Every other section is open to a library.
    let c = ok(&lib(
        "[database]\nurl = \"env:DATABASE_URL\"\n[jobs]\nqueues = { default = 1 }\n",
    ));
    assert!(c.database().url.is_some());
}

#[test]
fn row_5_app_secret() {
    let c = ok(&APP.replace(
        "secret = \"a test secret, not a real one, 32+ bytes\"",
        "secret = [\"env:APP_SECRET\", \"an older secret\"]",
    ));
    let secrets = &c.app().unwrap().secrets;
    assert_eq!(secrets.len(), 2);
    assert_eq!(
        secrets[1].value.given().unwrap().expose(),
        "an older secret"
    );
    assert!(
        !format!("{c:?}").contains("an older secret"),
        "Debug prints a secret"
    );
    for bad in ["5", "\"\"", "[]", "true"] {
        let text = APP.replace("\"a test secret, not a real one, 32+ bytes\"", bad);
        assert_eq!(codes_of(&text), ["CFG0105"], "{bad}");
    }
    let missing = APP.replace(
        "secret = \"a test secret, not a real one, 32+ bytes\"\n",
        "",
    );
    assert_eq!(codes_of(&missing), ["CFG0205"]);
}

#[test]
fn row_6_app_debug_errors() {
    assert!(!ok(APP).app().unwrap().debug_errors.value);
    let c = ok(&app("debug_errors = true\n"));
    assert!(c.app().unwrap().debug_errors.value);
    assert_eq!(codes_of(&app("debug_errors = \"yes\"\n")), ["CFG0106"]);
    // `env:` reads string settings; in a boolean key it is a string where
    // the key takes none, the row's own fault, with a hint about `env:`.
    let ds = refused(&app("debug_errors = \"env:DEBUG\"\n"));
    assert_eq!(ds.len(), 1);
    assert_eq!(ds[0].code().id(), "CFG0106");
    assert!(ds[0].hints()[0].contains("env:"), "{:?}", ds[0].hints());
}

// ── server ───────────────────────────────────────────────────────────────

#[test]
fn row_7_server_listen() {
    let c = ok(&app("[server]\nlisten = \"127.0.0.1:3000\"\n"));
    assert_eq!(setting(&c, "server.listen").unwrap(), "\"127.0.0.1:3000\"");
    let c = ok(&app("[server]\nlisten = \"env:LISTEN\"\n"));
    assert_eq!(setting(&c, "server.listen").unwrap(), "\"env:LISTEN\"");
    for bad in ["\"localhost:8080\"", "\"8080\"", "8080", "\"0.0.0.0:0\""] {
        let text = app(&format!("[server]\nlisten = {bad}\n"));
        assert_eq!(codes_of(&text), ["CFG0107"], "{bad}");
    }
}

#[test]
fn row_8_server_trusted_proxies() {
    let c = ok(&app(
        "[server]\ntrusted_proxies = [\"10.0.0.0/8\", \"::1\"]\n",
    ));
    let ranges = &c.server().trusted_proxies;
    assert_eq!(ranges.len(), 2);
    assert!(ranges[0].value.contains("10.9.8.7".parse().unwrap()));
    for bad in [
        "\"10.0.0.0/8\"",
        "[\"10.0.0.1/8\"]",
        "[\"proxy.example\"]",
        "[\"10.0.0.0/8\", \"10.0.0.0/8\"]",
        // The key is a list, not a string: `env:` does not apply.
        "[\"10.0.0.0/8\", \"env:LB\"]",
    ] {
        let text = app(&format!("[server]\ntrusted_proxies = {bad}\n"));
        assert_eq!(codes_of(&text), ["CFG0108"], "{bad}");
    }
}

#[test]
fn row_9_server_shutdown_grace() {
    let c = ok(&app("[server]\nshutdown_grace = \"10s\"\n"));
    assert_eq!(c.server().shutdown_grace.value, Duration::from_secs(10));
    let c = ok(&app("[server]\nshutdown_grace = \"1_500ms\"\n"));
    assert_eq!(setting(&c, "server.shutdown_grace").unwrap(), "\"1500ms\"");
    for bad in [
        "\"10 seconds\"",
        "10",
        "\"10\"",
        "\"-5s\"",
        "\"5sec\"",
        "\"PT10S\"",
        "\"1.5s\"",
        // The key is a duration, not a string: `env:` does not apply.
        "\"env:GRACE\"",
    ] {
        let text = app(&format!("[server]\nshutdown_grace = {bad}\n"));
        let ds = refused(&text);
        assert_eq!(ds.len(), 1, "{bad}");
        assert_eq!(ds[0].code().id(), "CFG0003", "{bad}");
        assert_eq!(ds[0].rule(), "R-25.2-2");
    }
}

/// Row 10 under SFI-32: only the names of §13.4's table, compared without
/// case.
#[test]
fn row_10_server_headers() {
    let c = ok(&app(
        "[server.headers]\n\"Referrer-Policy\" = \"no-referrer\"\n\
         x-frame-options = \"SAMEORIGIN\"\ncache-control = \"no-store\"\n",
    ));
    let names: Vec<&str> = c
        .server()
        .headers
        .iter()
        .map(|h| h.name.value.as_str())
        .collect();
    assert_eq!(
        names,
        ["cache-control", "referrer-policy", "x-frame-options"]
    );
    for bad in [
        "\"Content-Length\" = \"12\"",
        "\"bad name\" = \"x\"",
        "x-frame-options = \"\"",
        "x-frame-options = 5",
        "x-frame-options = \"line\\nbreak\"",
        "X-Frame-Options = \"DENY\"\nx-frame-options = \"SAMEORIGIN\"",
        // The key is a table, not a string: `env:` does not apply.
        "cache-control = \"env:CACHE_POLICY\"",
        // Names outside §13.4's table (SFI-32).
        "Set-Cookie = \"a=b\"",
        "content-security-policy = \"default-src 'self'\"",
        "x-build = \"2026.12\"",
    ] {
        let text = app(&format!("[server.headers]\n{bad}\n"));
        assert_eq!(codes_of(&text), ["CFG0110"], "{bad}");
    }
    for (name, hint) in [
        ("Set-Cookie", "cookies.set"),
        ("content-security-policy", "r.with_header"),
    ] {
        let text = app(&format!("[server.headers]\n{name} = \"x\"\n"));
        let ds = refused(&text);
        assert_eq!(ds.len(), 1, "{name}");
        assert_eq!(ds[0].rule(), "R-25.2-T1-10", "{name}");
        assert_eq!(spanned(&text, &ds[0]), name, "the key is marked");
        assert!(
            ds[0].hints().iter().any(|h| h.contains(hint)),
            "{name}: {:?}",
            ds[0].hints()
        );
    }
    assert_eq!(codes_of(&app("[server]\nheaders = [\"x\"]\n")), ["CFG0110"]);
}

// ── database ─────────────────────────────────────────────────────────────

#[test]
fn row_11_database_engine() {
    let c = ok(&app("[database]\nengine = \"postgres\"\n"));
    assert_eq!(c.database().engine.value, Engine::Postgres);
    assert_eq!(
        codes_of(&app("[database]\nengine = \"sqlite\"\n")),
        ["CFG0111"]
    );
    assert_eq!(
        codes_of(&app("[database]\nengine = \"env:ENGINE\"\n")),
        ["CFG0005"]
    );
}

#[test]
fn row_12_database_url() {
    let c = ok(&app(
        "[database]\nurl = \"postgres://app:pw@db.internal:5432/app\"\n",
    ));
    let url = c.database().url.as_ref().unwrap();
    assert_eq!(
        url.value.given().unwrap().expose(),
        "postgres://app:pw@db.internal:5432/app"
    );
    assert!(!format!("{c:?}").contains("pw@"), "Debug prints a password");
    assert_eq!(setting(&c, "database.url").unwrap(), "\"(secret)\"");
    for bad in [
        "\"mysql://db/app\"",
        "\"host=db dbname=app\"",
        "5",
        "\"env:database_url\"",
    ] {
        let text = app(&format!("[database]\nurl = {bad}\n"));
        let expected = if bad.contains("env:") {
            "CFG0004"
        } else {
            "CFG0112"
        };
        assert_eq!(codes_of(&text), [expected], "{bad}");
    }
}

#[test]
fn row_13_database_pool() {
    assert_eq!(
        ok(&app("[database]\npool = 20\n")).database().pool.value,
        20
    );
    for bad in ["0", "-1", "1099511627776", "\"10\"", "\"env:POOL\"", "2.5"] {
        let text = app(&format!("[database]\npool = {bad}\n"));
        assert_eq!(codes_of(&text), ["CFG0113"], "{bad}");
    }
}

// ── assets, jobs, events, storage ────────────────────────────────────────

#[test]
fn row_14_assets_dir() {
    assert_eq!(
        ok(&app("[assets]\ndir = \"web/public\"\n"))
            .assets()
            .dir
            .value,
        "web/public"
    );
    for bad in [
        "\"../shared\"",
        "\"/srv/assets\"",
        "\"\"",
        "\"assets/\"",
        "1",
    ] {
        let text = app(&format!("[assets]\ndir = {bad}\n"));
        assert_eq!(codes_of(&text), ["CFG0114"], "{bad}");
    }
    assert_eq!(
        codes_of(&app("[assets]\ndir = \"env:ASSETS\"\n")),
        ["CFG0005"]
    );
}

#[test]
fn row_15_jobs_queues() {
    let c = ok(&app("[jobs]\nqueues = { default = 4, mail = 2 }\n"));
    assert_eq!(c.jobs().concurrency("default"), Some(4));
    assert_eq!(c.jobs().concurrency("mail"), Some(2));
    assert_eq!(c.jobs().concurrency("other"), None);
    assert_eq!(
        setting(&c, "jobs.queues").unwrap(),
        "{ default = 4, mail = 2 }"
    );
    // A table written in the file replaces the default.
    let c = ok(&app("[jobs.queues]\nmail = 2\n"));
    assert_eq!(c.jobs().concurrency("default"), None);
    assert_eq!(ok(APP).jobs().concurrency("default"), Some(10));
    for bad in [
        "queues = { mail = 0 }",
        "queues = { mail = \"2\" }",
        "queues = { \"two words\" = 1 }",
        "queues = { \"\" = 1 }",
        "queues = \"default\"",
        "queues = { mail = \"env:MAIL_QUEUE\" }",
    ] {
        let text = app(&format!("[jobs]\n{bad}\n"));
        assert_eq!(codes_of(&text), ["CFG0115"], "{bad}");
    }
}

#[test]
fn row_16_events_retention() {
    let c = ok(&app("[events]\nretention = \"30d\"\n"));
    assert_eq!(c.events().retention.value, Duration::from_secs(30 * 86_400));
    for bad in [
        "\"1w\"",
        "\"30 days\"",
        "30",
        "\"106751992d\"",
        "\"env:RETENTION\"",
    ] {
        let text = app(&format!("[events]\nretention = {bad}\n"));
        assert_eq!(codes_of(&text), ["CFG0003"], "{bad}");
    }
}

#[test]
fn row_17_storage_dir() {
    let c = ok(&app("[storage]\ndir = \"/var/lib/lantern\"\n"));
    assert_eq!(c.storage().dir.value.given().unwrap(), "/var/lib/lantern");
    assert!(
        ok(&app("[storage]\ndir = \"env:STORAGE_DIR\"\n"))
            .storage()
            .dir
            .value
            .env()
            .is_some()
    );
    for bad in ["\"\"", "[\"a\"]"] {
        let text = app(&format!("[storage]\ndir = {bad}\n"));
        assert_eq!(codes_of(&text), ["CFG0117"], "{bad}");
    }
}

// ── mail ─────────────────────────────────────────────────────────────────

#[test]
fn row_18_mail_url() {
    let c = ok(&app("[mail]\nurl = \"smtps://user:pw@mail.example:465\"\n"));
    assert!(c.mail().url.is_some());
    assert!(!format!("{c:?}").contains("user:pw"));
    for bad in ["\"mail.example\"", "\"https://mail.example\"", "25"] {
        let text = app(&format!("[mail]\nurl = {bad}\n"));
        assert_eq!(codes_of(&text), ["CFG0118"], "{bad}");
    }
}

#[test]
fn row_19_mail_from() {
    let c = ok(&app("[mail]\nfrom = \"Lantern <desk@lantern.example>\"\n"));
    let from = c.mail().from.as_ref().unwrap().value.given().unwrap();
    assert_eq!(from.display_name.as_deref(), Some("Lantern"));
    assert_eq!(from.address, "desk@lantern.example");
    for bad in ["\"lantern\"", "\"Lantern <desk>\"", "false"] {
        let text = app(&format!("[mail]\nfrom = {bad}\n"));
        assert_eq!(codes_of(&text), ["CFG0119"], "{bad}");
    }
}

// ── dependencies ─────────────────────────────────────────────────────────

#[test]
fn row_20_dependencies() {
    let c = ok(&app("[dependencies]\n\
         ui = { git = \"https://example.com/ui.git\", tag = \"v1.2.0\" }\n\
         billing = { git = \"https://example.com/billing.git\", rev = \"3f9a0c1e\" }\n\
         shared = { path = \"../shared\" }\n"));
    let deps = c.dependencies();
    let names: Vec<&str> = deps.iter().map(|d| d.name.value.as_str()).collect();
    assert_eq!(names, ["billing", "shared", "ui"]);
    assert!(matches!(
        &deps[0].source,
        DependencySource::Git { pin: GitPin::Rev(r), .. } if r.value == "3f9a0c1e"
    ));
    assert!(matches!(
        &deps[0].source,
        DependencySource::Git { url, .. } if url.value == "https://example.com/billing.git"
    ));
    assert!(matches!(&deps[1].source, DependencySource::Path(p) if p.value == "../shared"));
    assert!(matches!(
        &deps[2].source,
        DependencySource::Git { url, pin: GitPin::Tag(t) }
            if url.value == "https://example.com/ui.git" && t.value == "v1.2.0"
    ));
    assert_eq!(
        setting(&c, "dependencies.ui").unwrap(),
        "{ git = \"https://example.com/ui.git\", tag = \"v1.2.0\" }"
    );

    let cases: &[(&str, &str)] = &[
        ("ui = \"1.0\"", "CFG0120"),
        ("ui = { git = \"g\" }", "CFG0121"),
        ("ui = { git = \"g\", tag = \"t\", rev = \"r\" }", "CFG0121"),
        ("ui = { git = \"g\", path = \"p\", tag = \"t\" }", "CFG0121"),
        ("ui = { path = \"p\", tag = \"t\" }", "CFG0121"),
        ("ui = { tag = \"t\" }", "CFG0121"),
        ("ui = {}", "CFG0121"),
        ("ui = { git = 5, tag = \"t\" }", "CFG0121"),
        ("ui = { git = \"\", tag = \"t\" }", "CFG0121"),
        ("ui = { git = \"env:UI_GIT\", tag = \"t\" }", "CFG0005"),
        ("ui = { git = \"g\", branch = \"main\" }", "CFG0002"),
        ("My-Lib = { path = \"p\" }", "CFG0122"),
        ("let = { path = \"p\" }", "CFG0122"),
    ];
    for (entry, expected) in cases {
        let text = app(&format!("[dependencies]\n{entry}\n"));
        let got = codes_of(&text);
        assert!(got.contains(expected), "{entry}: {got:?}");
    }
}

// ── env: values ──────────────────────────────────────────────────────────

#[test]
fn malformed_env_names() {
    for bad in ["env:", "env:lower", "env:1ST", "env:A-B", "env: A"] {
        let text = app(&format!("[database]\nurl = \"{bad}\"\n"));
        let ds = refused(&text);
        assert_eq!(ds.len(), 1, "{bad}");
        assert_eq!(ds[0].code().id(), "CFG0004", "{bad}");
        assert_eq!(ds[0].rule(), "R-25.2-1");
    }
    assert_eq!(EnvName::new("_PRIVATE_1").unwrap().as_str(), "_PRIVATE_1");
}

/// `env:` is read in the keys whose type is a string and which only the
/// running application uses; refused (`CFG0005`) in the string keys
/// `ryo check` needs; and in a key whose type is not a string it is the
/// key's own fault, with a hint about `env:`.
#[test]
fn env_applies_only_to_the_keys_whose_type_is_a_string() {
    let read = [
        "[server]\nlisten = \"env:LISTEN\"\n",
        "[database]\nurl = \"env:DATABASE_URL\"\n",
        "[storage]\ndir = \"env:STORAGE_DIR\"\n",
        "[mail]\nurl = \"env:MAIL_RELAY_URL\"\nfrom = \"env:MAIL_FROM\"\n",
    ];
    for extra in read {
        ok(&app(extra));
    }
    // The items of `app.origin` and `app.secret`, lists of that key's
    // strings (§25.4(2)).
    let c = ok(&APP
        .replace(
            "origin = \"https://lantern.example\"",
            "origin = [\"https://lantern.example\", \"env:ORIGIN\"]",
        )
        .replace(
            "secret = \"a test secret, not a real one, 32+ bytes\"",
            "secret = [\"env:NEW_SECRET\", \"env:OLD_SECRET\"]",
        ));
    let app_settings = c.app().unwrap();
    assert!(app_settings.origins[1].value.env().is_some());
    assert!(app_settings.secrets.iter().all(|s| s.value.env().is_some()));

    let not_string: [(&str, &str, &str); 7] = [
        ("debug_errors = \"env:DEBUG\"\n", "CFG0106", "R-25.2-T1-6"),
        (
            "[server]\ntrusted_proxies = [\"env:LB\"]\n",
            "CFG0108",
            "R-25.2-T1-8",
        ),
        (
            "[server]\nshutdown_grace = \"env:GRACE\"\n",
            "CFG0003",
            "R-25.2-2",
        ),
        (
            "[server.headers]\ncache-control = \"env:CACHE_POLICY\"\n",
            "CFG0110",
            "R-25.2-T1-10",
        ),
        (
            "[database]\npool = \"env:POOL\"\n",
            "CFG0113",
            "R-25.2-T1-13",
        ),
        (
            "[jobs]\nqueues = { mail = \"env:MAIL\" }\n",
            "CFG0115",
            "R-25.2-T1-15",
        ),
        (
            "[events]\nretention = \"env:RETENTION\"\n",
            "CFG0003",
            "R-25.2-2",
        ),
    ];
    for (extra, code, rule) in not_string {
        let ds = refused(&app(extra));
        assert_eq!(ds.len(), 1, "{extra}");
        assert_eq!((ds[0].code().id(), ds[0].rule()), (code, rule), "{extra}");
        assert!(
            ds[0]
                .hints()
                .iter()
                .any(|h| h.contains("`env:` applies only")),
            "{extra}: {:?}",
            ds[0].hints()
        );
    }

    let needed_by_check = [
        APP.replace("\"lantern\"", "\"env:NAME\""),
        app("[database]\nengine = \"env:ENGINE\"\n"),
        app("[assets]\ndir = \"env:ASSETS\"\n"),
        app("[dependencies]\nui = { path = \"env:UI_PATH\" }\n"),
    ];
    for text in &needed_by_check {
        assert_eq!(codes_of(text), ["CFG0005"], "{text}");
    }
}

/// An application that takes from variables every setting allowed to be
/// `env:` (one origin of two), and writes its other run-time settings in
/// the file.
const ALL_FROM_ENV: &str = "[package]\nname = \"lantern\"\nedition = \"1\"\n\
        [app]\norigin = [\"https://lantern.example\", \"env:ORIGIN\"]\nsecret = \"env:APP_SECRET\"\n\
        [server]\nlisten = \"env:LISTEN\"\ntrusted_proxies = [\"10.0.0.0/8\"]\n\
        shutdown_grace = \"5s\"\nheaders = { cache-control = \"no-store\" }\n\
        [database]\nurl = \"env:DATABASE_URL\"\n\
        [events]\nretention = \"14d\"\n\
        [storage]\ndir = \"env:STORAGE_DIR\"\n\
        [mail]\nurl = \"env:MAIL_RELAY_URL\"\nfrom = \"env:MAIL_FROM\"\n";

fn all_from_env() -> Config {
    ok(ALL_FROM_ENV)
}

fn full_env() -> MapEnvironment {
    MapEnvironment::new()
        .with("ORIGIN", "http://localhost:3000")
        .with("APP_SECRET", "a test secret, not a real one, 32+ bytes")
        .with("LISTEN", "127.0.0.1:9000")
        .with("DATABASE_URL", "postgres://app:hunter2@db/app")
        .with("STORAGE_DIR", "/data")
        .with("MAIL_RELAY_URL", "smtp://mail.example")
        .with("MAIL_FROM", "Lantern <desk@lantern.example>")
}

#[test]
fn resolve_reads_every_env_value() {
    let r = all_from_env().resolve(&full_env()).unwrap();
    assert_eq!(
        r.origins.iter().map(Origin::as_str).collect::<Vec<_>>(),
        ["https://lantern.example", "http://localhost:3000"]
    );
    assert_eq!(
        r.secrets[0].expose(),
        "a test secret, not a real one, 32+ bytes"
    );
    assert_eq!(r.listen, "127.0.0.1:9000".parse().unwrap());
    assert_eq!(r.trusted_proxies[0].to_string(), "10.0.0.0/8");
    assert_eq!(r.shutdown_grace, Duration::from_secs(5));
    assert_eq!(
        r.headers,
        [("cache-control".to_owned(), "no-store".to_owned())]
    );
    assert_eq!(
        r.database_url.as_ref().unwrap().expose(),
        "postgres://app:hunter2@db/app"
    );
    assert_eq!(r.events_retention, Duration::from_secs(14 * 86_400));
    assert_eq!(r.storage_dir, "/data");
    assert_eq!(r.mail_url.as_ref().unwrap().expose(), "smtp://mail.example");
    assert_eq!(
        r.mail_from.as_ref().unwrap().address,
        "desk@lantern.example"
    );
    let debug = format!("{r:?}");
    assert!(!debug.contains("hunter2") && !debug.contains("not a real one"));
}

#[test]
fn resolve_keeps_values_written_in_the_file() {
    let r = ok(APP).resolve(&MapEnvironment::new()).unwrap();
    assert_eq!(r.listen, "0.0.0.0:8080".parse().unwrap());
    assert_eq!(r.shutdown_grace, Duration::from_secs(30));
    assert_eq!(r.events_retention, Duration::from_secs(7 * 86_400));
    assert_eq!(r.storage_dir, "storage");
    assert!(r.database_url.is_none() && r.mail_url.is_none() && r.mail_from.is_none());
    let r = ok(LIB).resolve(&MapEnvironment::new()).unwrap();
    assert!(r.origins.is_empty() && r.secrets.is_empty());
}

#[test]
fn resolve_reports_every_missing_variable_together() {
    let config = all_from_env();
    let ds = config.resolve(&MapEnvironment::new()).unwrap_err();
    // origin (one item), secret, listen, database.url, storage.dir,
    // mail.url, mail.from.
    assert_eq!(ds.len(), 7);
    assert!(ds.iter().all(|d| d.code().id() == "CFG0006"));
    assert!(ds.iter().all(|d| d.rule() == "R-25.2-1"));
    let starts: Vec<u32> = ds.iter().map(|d| d.span().start()).collect();
    let mut sorted = starts.clone();
    sorted.sort_unstable();
    assert_eq!(starts, sorted, "reported in order of position");
    assert!(config.resolve(&full_env()).is_ok());
}

#[test]
fn resolve_checks_what_a_variable_holds_without_quoting_it() {
    let env = full_env()
        .with("ORIGIN", "https://lantern.example") // repeats the first origin
        .with("LISTEN", "hunter2-listen")
        .with("DATABASE_URL", "hunter2://db")
        .with("MAIL_FROM", "hunter2");
    let ds = all_from_env().resolve(&env).unwrap_err();
    let codes: Vec<&str> = ds.iter().map(|d| d.code().id()).collect();
    assert_eq!(codes, ["CFG0104", "CFG0107", "CFG0112", "CFG0119"]);
    for d in &ds {
        assert!(!d.message().contains("hunter2"), "{}", d.message());
        assert!(d.hints().iter().all(|h| !h.contains("hunter2")));
    }
}

#[cfg(unix)]
#[test]
fn resolve_refuses_a_variable_that_is_not_unicode() {
    use std::os::unix::ffi::OsStringExt;
    let env = full_env().with(
        "STORAGE_DIR",
        std::ffi::OsString::from_vec(vec![0x2f, 0xff]),
    );
    let ds = all_from_env().resolve(&env).unwrap_err();
    assert_eq!(ds.len(), 1);
    assert_eq!(ds[0].code().id(), "CFG0007");
}

#[test]
fn a_borrowed_environment_is_an_environment() {
    let env = full_env();
    let by_ref: &dyn Environment = &env;
    assert!(all_from_env().resolve(&by_ref).is_ok());
}

#[test]
fn the_process_environment_has_no_variable_with_an_impossible_name() {
    // Names no variable can have are not set, rather than a panic of the
    // standard library; the `env` calls of a program may name anything.
    for name in ["", "A=B", "A\0B", "="] {
        assert_eq!(ProcessEnvironment.var_os(name), None, "{name:?}");
    }
}

// ── checks that need the program ─────────────────────────────────────────

fn with_source(text: &str) -> (SourceDb, Config, Span, Span) {
    let mut db = SourceDb::new();
    let toml = db.add("ryo.toml", text).unwrap();
    let src = db
        .add(
            "model.ryo",
            "table Org { name: str }\njob send_digest() {}\n",
        )
        .unwrap();
    let config = read(&db, toml).unwrap();
    let table = db.file(src).span(TextRange::new(6, 9));
    let job = db.file(src).span(TextRange::new(27, 38));
    (db, config, table, job)
}

#[test]
fn database_url_is_required_when_a_declaration_needs_the_database() {
    let (_db, config, table, job) = with_source(APP);
    let uses = [
        Need {
            kind: DatabaseUse::Table,
            name: "Org".to_owned(),
            span: table,
        },
        Need {
            kind: DatabaseUse::Job,
            name: "send_digest".to_owned(),
            span: job,
        },
    ];
    let d = config.outline().check_database(&uses).unwrap();
    assert_eq!(d.code().id(), "CFG0212");
    assert_eq!(d.rule(), "R-25.2-T1-12");
    assert!(d.message().contains("table `Org`"), "{}", d.message());
    assert_eq!(d.span().file, config.file());
    assert_eq!(d.related().len(), 2);
    assert_eq!(d.related()[0].span, table);
    assert!(
        d.hints()
            .iter()
            .any(|h| h.contains(POSTGRES_CONTAINER_COMMAND))
    );
    assert!(config.outline().check_database(&[]).is_none());

    let text = app("[database]\npool = 4\n");
    let (_db, config, table, _) = with_source(&text);
    let use_ = [Need {
        kind: DatabaseUse::Once,
        name: "webhook".to_owned(),
        span: table,
    }];
    let d = config.outline().check_database(&use_).unwrap();
    assert_eq!(spanned(&text, &d), "database");

    let (_db, config, table, _) = with_source(&app("[database]\nurl = \"env:DATABASE_URL\"\n"));
    let use_ = [Need {
        kind: DatabaseUse::Session,
        name: "sessions".to_owned(),
        span: table,
    }];
    assert!(config.outline().check_database(&use_).is_none());
}

#[test]
fn mail_url_is_required_when_the_application_sends_mail() {
    let (_db, config, call, _) = with_source(APP);
    let d = config.outline().check_mail(&[call]).unwrap();
    assert_eq!(d.code().id(), "CFG0218");
    assert_eq!(d.rule(), "R-25.2-T1-18");
    assert_eq!(d.related()[0].span, call);
    assert!(config.outline().check_mail(&[]).is_none());
    let (_db, config, call, _) = with_source(&app("[mail]\nurl = \"env:MAIL_RELAY_URL\"\n"));
    assert!(config.outline().check_mail(&[call]).is_none());
}

#[test]
fn a_job_queue_must_be_listed() {
    let (_db, config, _, job) = with_source(APP);
    assert!(
        config
            .outline()
            .check_job_queue("send_digest", "default", job)
            .is_none()
    );
    let d = config
        .outline()
        .check_job_queue("send_digest", "mail", job)
        .unwrap();
    assert_eq!(d.code().id(), "CFG0215");
    assert_eq!(d.rule(), "R-25.2-T1-15");
    assert_eq!(d.span(), job);
    assert!(d.message().contains("`send_digest`") && d.message().contains("`mail`"));
    assert!(d.related().is_empty());

    let text = app("[jobs]\nqueues = { mail = 2 }\n");
    let (_db, config, _, job) = with_source(&text);
    assert!(
        config
            .outline()
            .check_job_queue("send_digest", "mail", job)
            .is_none()
    );
    let d = config
        .outline()
        .check_job_queue("send_digest", "default", job)
        .unwrap();
    let related = d.related()[0].span.range;
    assert_eq!(
        &text[related.start() as usize..related.end() as usize],
        "queues"
    );
    let d = config
        .outline()
        .check_job_queue("j", "two words", job)
        .unwrap();
    assert!(d.hints().iter().any(|h| h.contains("\"two words\" = 1")));
}

// ── where a diagnostic points ────────────────────────────────────────────

/// The text a diagnostic's related range covers.
fn related_text(text: &str, d: &Diagnostic, i: usize) -> String {
    let r = d.related()[i].span.range;
    text[r.start() as usize..r.end() as usize].to_owned()
}

#[test]
fn a_bad_value_is_reported_from_its_key_through_the_value() {
    // A scalar under a section's header: its own key, not the section's.
    let text = app("[server]\nlisten = \"nowhere\"\n");
    let ds = refused(&text);
    assert_eq!(ds.len(), 1);
    assert_eq!(spanned(&text, &ds[0]), "listen = \"nowhere\"");
    assert!(ds[0].related().is_empty());

    // A dotted key: from its last segment.
    let text = format!("server.shutdown_grace = \"soon\"\n{APP}");
    let ds = refused(&text);
    assert_eq!(ds[0].code().id(), "CFG0003");
    assert_eq!(spanned(&text, &ds[0]), "shutdown_grace = \"soon\"");

    // A key of an inline table.
    let text = app("[server]\nheaders = { x-frame-options = 7 }\n");
    let ds = refused(&text);
    assert_eq!(ds[0].code().id(), "CFG0110");
    assert_eq!(spanned(&text, &ds[0]), "x-frame-options = 7");

    // A wrong type, and a dependency that is malformed as a whole.
    let text = app("debug_errors = \"env:DEBUG\"\n");
    assert_eq!(
        spanned(&text, &refused(&text)[0]),
        "debug_errors = \"env:DEBUG\""
    );
    let text = app("[dependencies]\nui = { git = \"g\" }\n");
    assert_eq!(spanned(&text, &refused(&text)[0]), "ui = { git = \"g\" }");
}

#[test]
fn a_bad_item_is_reported_from_the_key_with_the_item_marked() {
    let list = "trusted_proxies = [\"10.0.0.0/8\", \"nowhere\", \"10.1.2.3/8\"]";
    let text = app(&format!("[server]\n{list}\n"));
    let ds = refused(&text);
    assert_eq!(ds.len(), 2);
    let mut items = Vec::new();
    for d in &ds {
        assert_eq!(d.code().id(), "CFG0108");
        assert_eq!(spanned(&text, d), list);
        assert_eq!(d.related().len(), 1);
        items.push(related_text(&text, d, 0));
    }
    items.sort();
    assert_eq!(items, ["\"10.1.2.3/8\"", "\"nowhere\""]);

    // A repeated item: the key through the list, with both items marked.
    let list = "origin = [\"https://a.example\", \"https://b.example\", \"https://a.example\"]";
    let text = APP.replace("origin = \"https://lantern.example\"", list);
    let ds = refused(&text);
    assert_eq!(ds.len(), 1);
    assert_eq!(ds[0].code().id(), "CFG0104");
    assert_eq!(spanned(&text, &ds[0]), list);
    let again = ds[0].related()[0].span.start();
    let first = ds[0].related()[1].span.start();
    assert!(first < again);
    assert_eq!(related_text(&text, &ds[0], 1), "\"https://a.example\"");
}

#[test]
fn a_startup_diagnostic_is_reported_from_its_key_through_the_value() {
    // A scalar.
    let text = app("[server]\nlisten = \"env:LISTEN\"\n");
    let ds = ok(&text).resolve(&MapEnvironment::new()).unwrap_err();
    assert_eq!(ds.len(), 1);
    assert_eq!(ds[0].code().id(), "CFG0006");
    assert_eq!(spanned(&text, &ds[0]), "listen = \"env:LISTEN\"");
    assert!(ds[0].related().is_empty());
    // The single-string form of a key that may be a list marks no item.
    let text = APP.replace(
        "secret = \"a test secret, not a real one, 32+ bytes\"",
        "secret = \"env:APP_SECRET\"",
    );
    let ds = ok(&text).resolve(&MapEnvironment::new()).unwrap_err();
    assert_eq!(spanned(&text, &ds[0]), "secret = \"env:APP_SECRET\"");
    assert!(ds[0].related().is_empty());

    // An item of a list: from the key through the whole list, the item
    // marked, as the reader reports a bad item.
    let list = "origin = [\"https://lantern.example\", \"env:ORIGIN\"]";
    let text = APP.replace("origin = \"https://lantern.example\"", list);
    let env = MapEnvironment::new().with("ORIGIN", "not an origin");
    let ds = ok(&text).resolve(&env).unwrap_err();
    assert_eq!(ds.len(), 1);
    assert_eq!(ds[0].code().id(), "CFG0104");
    assert_eq!(spanned(&text, &ds[0]), list);
    assert_eq!(related_text(&text, &ds[0], 0), "\"env:ORIGIN\"");

    // The value's own range and its key stay available apart.
    let c = ok(&app("[server]\nlisten = \"env:LISTEN\"\n"));
    let listen = &c.server().listen;
    let full = app("[server]\nlisten = \"env:LISTEN\"\n");
    let text_of = |s: Option<Span>| {
        let r = s.unwrap().range;
        full[r.start() as usize..r.end() as usize].to_owned()
    };
    assert_eq!(text_of(listen.span), "\"env:LISTEN\"");
    assert_eq!(text_of(listen.key), "listen");
    assert_eq!(text_of(listen.report_span()), "listen = \"env:LISTEN\"");
}

// ── the outline: what survives a bad key ─────────────────────────────────

fn reading_of(text: &str) -> Reading {
    let (db, file) = db_with(text);
    read_for_check(&db, file)
}

fn use_of_a_table(at: Span) -> [Need<DatabaseUse>; 1] {
    [Need {
        kind: DatabaseUse::Table,
        name: "Org".to_owned(),
        span: at,
    }]
}

#[test]
fn a_bad_setting_does_not_hide_the_checks_that_need_the_program() {
    // §29.1(3): a bad `mail.from` and a table with no `database.url` are
    // both reported in one run.
    let mut db = SourceDb::new();
    let toml = db.add("ryo.toml", app("[mail]\nfrom = 5\n")).unwrap();
    let src = db.add("model.ryo", "table Org { name: str }\n").unwrap();
    let reading = read_for_check(&db, toml);
    assert!(reading.config.is_none());
    let found: Vec<&str> = reading.diagnostics.iter().map(|d| d.code().id()).collect();
    assert_eq!(found, ["CFG0119"]);
    assert_eq!(read(&db, toml).unwrap_err(), reading.diagnostics);

    let o = &reading.outline;
    assert_eq!(o.name.as_ref().unwrap().value, "lantern");
    assert_eq!(o.kind.as_ref().unwrap().value, PackageKind::App);
    assert_eq!(o.edition.as_ref().unwrap().value, Edition::One);
    assert_eq!(o.engine.as_ref().unwrap().value, Engine::Postgres);
    assert_eq!(o.assets_dir.as_ref().unwrap().value, "assets");
    assert!(o.dependencies.is_empty() && o.dependencies_complete);
    assert_eq!(o.jobs.as_ref().unwrap().concurrency("default"), Some(10));
    assert_eq!(o.database_url, Written::No);
    assert_eq!(o.mail_url, Written::No);
    let table = db.file(src).span(TextRange::new(6, 9));
    let d = o.check_database(&use_of_a_table(table)).unwrap();
    assert_eq!(d.code().id(), "CFG0212");
}

#[test]
fn the_outline_holds_no_default_in_place_of_a_bad_value() {
    // A bad key gives nothing; its neighbours survive.
    let r = reading_of(&app(
        "[database]\nengine = \"mysql\"\nurl = \"mysql://db\"\npool = 4\n[assets]\ndir = \"/srv\"\n",
    ));
    let at = Span::empty(r.outline.file, 0);
    assert!(r.outline.engine.is_none());
    assert!(r.outline.assets_dir.is_none());
    assert!(r.outline.name.is_some());
    // A written `database.url`, even a bad one, is not reported missing too.
    assert_eq!(r.outline.database_url, Written::Yes);
    assert!(r.outline.check_database(&use_of_a_table(at)).is_none());

    // Bad queues: no job is checked against any table of queues.
    let r = reading_of(&app("[jobs]\nqueues = { mail = 0 }\n"));
    assert!(r.outline.jobs.is_none());
    assert!(r.outline.check_job_queue("j", "default", at).is_none());
    assert!(r.outline.check_job_queue("j", "mail", at).is_none());

    // A section that is not a table: whether its key is written is unknown.
    let r = reading_of(&format!("database = 1\nmail = 2\njobs = 3\n{APP}"));
    assert_eq!(r.outline.database_url, Written::Unknown);
    assert_eq!(r.outline.mail_url, Written::Unknown);
    assert!(r.outline.engine.is_none() && r.outline.jobs.is_none());
    assert!(r.outline.check_database(&use_of_a_table(at)).is_none());
    assert!(r.outline.check_mail(&[at]).is_none());
    assert!(r.outline.check_job_queue("j", "default", at).is_none());

    // An unreadable kind: nothing that depends on it is checked.
    let r = reading_of(&APP.replace("edition", "kind = \"service\"\nedition"));
    assert!(r.outline.kind.is_none());
    assert!(r.outline.name.is_some() && r.outline.edition.is_some());
    assert!(r.outline.check_database(&use_of_a_table(at)).is_none());
    assert!(r.outline.check_mail(&[at]).is_none());
    assert!(r.outline.check_job_queue("j", "mail", at).is_none());
    // `[package]` not a table: nothing of it is known.
    let r = reading_of("package = \"lantern\"\n");
    assert!(r.outline.name.is_none() && r.outline.kind.is_none() && r.outline.edition.is_none());

    // A bad dependency: the valid ones are kept and the list is incomplete.
    let r = reading_of(&app(
        "[dependencies]\nui = { path = \"ui\" }\nbilling = { git = \"g\" }\n",
    ));
    let names: Vec<&str> = r
        .outline
        .dependencies
        .iter()
        .map(|d| d.name.value.as_str())
        .collect();
    assert_eq!(names, ["ui"]);
    assert!(!r.outline.dependencies_complete);
    let r = reading_of(&format!("dependencies = \"ui\"\n{APP}"));
    assert!(r.outline.dependencies.is_empty() && !r.outline.dependencies_complete);
    // An unknown key beside a readable source: reported, and the entry left
    // out, as an unreadable one is.
    let r = reading_of(&app(
        "[dependencies]\nui = { path = \"ui\", branch = \"main\" }\n",
    ));
    let found: Vec<&str> = r.diagnostics.iter().map(|d| d.code().id()).collect();
    assert_eq!(found, ["CFG0002"]);
    assert!(r.outline.dependencies.is_empty());
    assert!(!r.outline.dependencies_complete);
}

#[test]
fn a_dependency_with_an_unknown_key_is_left_out_of_the_outline() {
    // The source is valid; the unknown key leaves what the entry means
    // unknown, so nothing that consumes the outline sees it.
    let r = reading_of(&app(
        "[dependencies]\nui = { git = \"https://git.example/ui.git\", tag = \"v1.2.0\", \
         branch = \"main\" }\ncore = { path = \"vendor/core\" }\n",
    ));
    let codes: Vec<&str> = r.diagnostics.iter().map(|d| d.code().id()).collect();
    assert_eq!(codes, ["CFG0002"]);
    let names: Vec<&str> = r
        .outline
        .dependencies
        .iter()
        .map(|d| d.name.value.as_str())
        .collect();
    assert_eq!(names, ["core"]);
    assert!(!r.outline.dependencies_complete);
    assert!(r.config.is_none());
}

#[test]
fn the_outline_of_a_clean_file_is_the_configurations() {
    let texts = [
        APP.to_owned(),
        LIB.to_owned(),
        app(
            "[database]\nurl = \"env:DATABASE_URL\"\nengine = \"postgres\"\n\
             [assets]\ndir = \"web/public\"\n[jobs]\nqueues = { mail = 2 }\n\
             [mail]\nurl = \"env:MAIL_RELAY_URL\"\n\
             [dependencies]\nui = { path = \"vendor/ui\" }\n",
        ),
    ];
    for text in &texts {
        let r = reading_of(text);
        assert!(r.diagnostics.is_empty(), "{text}");
        let config = r.config.as_ref().unwrap();
        assert_eq!(config.outline(), r.outline);
        assert_eq!(&ok(text), config);
    }
}

#[test]
fn the_checks_that_need_the_program_are_the_applications() {
    // A library may declare tables, jobs and mail (§25.5(4)); the
    // application that uses it is checked with them, not the library alone.
    let o = ok(LIB).outline();
    let at = Span::empty(o.file, 0);
    assert!(o.check_database(&use_of_a_table(at)).is_none());
    assert!(o.check_mail(&[at]).is_none());
    assert!(o.check_job_queue("j", "mail", at).is_none());
    // The same declarations make an application's settings required.
    let o = ok(APP).outline();
    assert!(o.check_database(&use_of_a_table(at)).is_some());
    assert!(o.check_mail(&[at]).is_some());
    assert!(o.check_job_queue("j", "mail", at).is_some());
}

// ── values that may be secrets ───────────────────────────────────────────

#[test]
fn a_map_environment_prints_names_only() {
    let env = MapEnvironment::new()
        .with("APP_SECRET", "a value that must not be shown")
        .with("PORT", "8080");
    let shown = format!("{env:?}");
    assert!(
        shown.contains("APP_SECRET") && shown.contains("PORT"),
        "{shown}"
    );
    assert!(
        !shown.contains("must not") && !shown.contains("8080"),
        "{shown}"
    );
}

#[test]
fn a_reason_never_quotes_the_text() {
    let reasons = [
        forms::origin("http://[0:0:0:0:0:0:0:1]").unwrap_err(),
        forms::origin("https://shop.example:443").unwrap_err(),
        forms::header_name("x frame").unwrap_err().reason.to_owned(),
        forms::queue_name("two words").unwrap_err(),
    ];
    for (reason, text) in reasons.iter().zip(["0:0:0", "443", "x frame", "two words"]) {
        assert!(!reason.contains(text), "{reason}");
    }
}
