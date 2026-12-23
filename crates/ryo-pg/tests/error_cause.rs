//! [`Cause`]: that it agrees with [`ErrorKind`] for every code and severity. (`error_live` has each cause from a real server.)

use ryo_pg::api::{DbError, ErrorKind, Severity, SqlState};
use ryo_pg::error::Cause;

fn error(code: &str, severity: Severity) -> DbError {
    DbError::server(
        SqlState::parse(code).unwrap(),
        severity,
        "text of the server",
    )
}

/// An error with every name.
fn named(code: &str) -> DbError {
    error(code, Severity::Error)
        .with_schema("s")
        .with_table("t")
        .with_column("c")
        .with_data_type("d")
        .with_constraint("k")
}

const NAMELESS: [(&str, Cause<'static>); 17] = [
    ("40001", Cause::Serialization),
    ("40P01", Cause::Deadlock),
    ("22003", Cause::OutOfRange),
    ("22008", Cause::OutOfRange),
    ("22012", Cause::DivisionByZero),
    ("25006", Cause::ReadOnly),
    ("57014", Cause::Cancelled),
    ("23P01", Cause::Other),
    ("21000", Cause::Other),
    ("22P02", Cause::Other),
    ("22007", Cause::Other),
    ("25P02", Cause::Other),
    ("42P01", Cause::Other),
    ("55P03", Cause::Other),
    ("P0001", Cause::Other),
    ("0A000", Cause::Other),
    ("26000", Cause::Other),
];

#[test]
fn each_code_has_its_cause() {
    for (code, cause) in NAMELESS {
        // Names that the server gave are no reason to think otherwise.
        assert_eq!(Cause::of(&named(code)), cause, "{code}");
        assert_eq!(Cause::of(&error(code, Severity::Error)), cause, "{code}");
    }
}

#[test]
fn each_constraint_has_its_names() {
    let (schema, table) = (Some("s"), Some("t"));
    let (data_type, constraint) = (Some("d"), Some("k"));
    let unique = Cause::Unique {
        schema,
        table,
        constraint,
    };
    let foreign_key = Cause::ForeignKey {
        schema,
        table,
        constraint,
    };
    let check = Cause::Check {
        schema,
        table,
        data_type,
        constraint,
    };
    let not_null = Cause::NotNull {
        schema,
        table,
        column: Some("c"),
        data_type,
    };
    for (code, cause) in [
        ("23505", unique),
        ("23503", foreign_key),
        ("23001", foreign_key),
        ("23514", check),
        ("23502", not_null),
    ] {
        assert_eq!(Cause::of(&named(code)), cause, "{code}");
    }
}

/// `RAISE` can use every code and name nothing.
#[test]
fn names_can_be_missing() {
    let (schema, table, column) = (None, None, None);
    let (data_type, constraint) = (None, None);
    let foreign_key = Cause::ForeignKey {
        schema,
        table,
        constraint,
    };
    for (code, cause) in [
        (
            "23505",
            Cause::Unique {
                schema,
                table,
                constraint,
            },
        ),
        ("23503", foreign_key),
        ("23001", foreign_key),
        (
            "23514",
            Cause::Check {
                schema,
                table,
                data_type,
                constraint,
            },
        ),
        (
            "23502",
            Cause::NotNull {
                schema,
                table,
                column,
                data_type,
            },
        ),
    ] {
        assert_eq!(Cause::of(&error(code, Severity::Error)), cause, "{code}");
    }
}

/// The session is over, whatever the code says.
#[test]
fn the_end_of_the_session_wins_over_every_code() {
    let codes = NAMELESS.map(|(code, _)| code);
    for code in codes
        .iter()
        .chain(&["57P01", "23505", "23503", "23514", "23502"])
    {
        for severity in [Severity::Fatal, Severity::Panic] {
            assert_eq!(Cause::of(&error(code, severity)), Cause::ConnectionLost);
        }
    }
    // An administrator's command that ended a statement and not the session.
    assert_eq!(Cause::of(&error("57P01", Severity::Error)), Cause::Other);
}

#[test]
fn what_the_client_says_has_no_code() {
    let cancelled = DbError::cancelled("the deadline passed");
    assert_eq!(
        (cancelled.code(), Cause::of(&cancelled)),
        (None, Cause::Cancelled)
    );
    let lost = DbError::connection_lost("reset by the peer");
    assert_eq!(
        (lost.code(), Cause::of(&lost)),
        (None, Cause::ConnectionLost)
    );
}

/// The kind a cause belongs to, by the table in the documentation.
fn kind_of(cause: Cause<'_>) -> ErrorKind {
    match cause {
        Cause::Serialization => ErrorKind::SerializationFailure,
        Cause::Deadlock => ErrorKind::Deadlock,
        Cause::Unique { .. } => ErrorKind::UniqueViolation,
        Cause::ForeignKey { .. } => ErrorKind::ForeignKeyViolation,
        Cause::Check { .. } => ErrorKind::CheckViolation,
        Cause::NotNull { .. } => ErrorKind::NotNullViolation,
        Cause::Cancelled => ErrorKind::Cancelled,
        Cause::ConnectionLost => ErrorKind::ConnectionLost,
        Cause::OutOfRange | Cause::DivisionByZero | Cause::ReadOnly | Cause::Other => {
            ErrorKind::Other
        }
    }
}

/// Every code there can be of the classes that matter, and what is retried is
/// the first two causes.
#[test]
fn no_cause_contradicts_the_kind() {
    let characters = || ('0'..='9').chain('A'..='Z');
    let severities = [Severity::Error, Severity::Fatal, Severity::Panic];
    let mut seen = 0;
    for class in [
        "08", "0A", "21", "22", "23", "25", "26", "40", "42", "55", "57", "P0",
    ] {
        for (a, b) in characters().flat_map(|a| ['0', '1', 'P'].map(|b| (a, b))) {
            for c in characters() {
                let code = format!("{class}{b}{a}{c}");
                for severity in severities {
                    let error = error(&code, severity);
                    let cause = Cause::of(&error);
                    let same = kind_of(cause) == error.kind() || code == "23001";
                    assert!(
                        same,
                        "{code} at {severity:?}: {cause:?} is no {:?}",
                        error.kind()
                    );
                    let retried = matches!(cause, Cause::Serialization | Cause::Deadlock);
                    assert_eq!(
                        error.kind().is_retryable(),
                        retried,
                        "{code} at {severity:?}"
                    );
                    seen += 1;
                }
            }
        }
    }
    assert_eq!(seen, 12 * 36 * 3 * 36 * 3);
}

/// The detail of the server quotes values of the row.
#[test]
fn debug_output_withholds_the_detail() {
    let bare = format!("{:?}", named("23505"));
    let error = named("23505")
        .with_detail("Key (email)=(ada@example.com) already exists.")
        .with_hint("a hint");
    let shown = format!("{error:?}");
    assert!(!shown.contains("ada@example.com"), "{shown}");
    assert!(!shown.contains("Key ("), "{shown}");
    assert!(shown.contains("detail: Some(withheld)"), "{shown}");
    assert!(bare.contains("detail: None"), "{bare}");
    for name in [
        r#"hint: Some("a hint")"#,
        r#"schema: Some("s")"#,
        r#"table: Some("t")"#,
        r#"column: Some("c")"#,
        r#"data_type: Some("d")"#,
        r#"constraint: Some("k")"#,
    ] {
        assert!(shown.contains(name), "{name} in {shown}");
    }
    assert_eq!(
        error.detail(),
        Some("Key (email)=(ada@example.com) already exists.")
    );
}
