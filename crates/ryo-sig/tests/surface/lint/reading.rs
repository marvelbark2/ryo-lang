//! How the lint reads the real specification: the module names of the
//! library, the references through which §26 takes names from other
//! sections, the outside rows, and the constants of the checks. These are
//! inputs of the lint, written down here so that every test reads the
//! specification alike; the lint checks them against the specification each
//! time it runs (see the parent module).

use super::{Outside, OutsideKey, Reading, Reference};

/// The qualifiers that are modules of the library (SFI-77).
///
/// §26 writes a module's function and a method on a value alike (`q.f(a)`)
/// and lists no modules, so this list is the lint's reading. `cache`,
/// `cookies` and `request` qualify functions only in the sections §26.9
/// and §26.15 cite (§13.7, §13.3, §29.6); `request` also stands alone in
/// §26.15, where it names the module, not a function. `db` qualifies a
/// function only in an outside row (§20.6). A name here that neither the
/// chapter, nor a section it cites, nor an outside row uses as a module
/// fails the lint.
pub const SPEC_MODULES: &[&str] = &[
    "auth", "cache", "cookies", "cors", "crypto", "db", "fs", "http", "jobs", "log", "mail",
    "math", "metrics", "random", "request", "storage",
];

/// The sections §26 takes names from by citing them, and where in each the
/// names stand.
///
/// - §26.1 takes in the errors of §9.2 (its `Error` table).
/// - §26.2 takes in the updating methods of Annex B.1 (its `Call` table).
/// - §26.9 takes in the response builders of §13.2, the cookie functions of
///   §13.3, the functions of `Path` and `Url` in §13.5, `cache` of §13.7,
///   `raw` of §14.3, `render` of §14.7, `asset` of §14.9, the functions of
///   `Form` in §15.2 and the functions and members of `req` in §12.7.
/// - §26.15 takes in every row of the table of test functions of §29.6(4),
///   besides the test functions it names itself: the functions of the test
///   client `request`, and the functions and members of a test response
///   (SFI-75).
///
/// The other citations of §26 point at the definition of a name the chapter
/// already writes (the columns that name a defining section, the notation
/// of the preamble); the lint reports them for review and does not follow
/// them.
pub const SPEC_REFERENCES: &[Reference] = &[
    Reference::new("26.1", "9.2", Reading::Table("Error")),
    Reference::new("26.2", SPEC_UPDATING, Reading::Table("Call")),
    Reference::new("26.9", "12.7", Reading::Table("Member")),
    Reference::new("26.9", "13.2", Reading::Table("Function")),
    Reference::new("26.9", "13.3", Reading::Prose),
    Reference::new("26.9", "13.5", Reading::Prose),
    Reference::new("26.9", "13.7", Reading::Prose),
    Reference::new("26.9", "14.3", Reading::Prose),
    Reference::new("26.9", "14.7", Reading::Prose),
    Reference::new("26.9", "14.9", Reading::Prose),
    Reference::new("26.9", "15.2", Reading::Table("Member")),
    Reference::new(SPEC_TEST_LIST, "29.6", Reading::Table("Function")),
];

/// The library names that §26 gives neither itself nor by a citation, by
/// the place that defines them (SFI-69).
///
/// A key made with [`OutsideKey::same_as`] is the function or member that
/// the named subsection of §26 gives already; every other key needs an
/// entry of its own, also where §26 has its name: `bearer` builds a
/// client's `auth` option in §23.2 and reads a request's header in §26.9.
///
/// Names that come from constructs of the language have no row, because
/// they are never entries: `T.parse` of §5.13(4) and `E.cases` of an enum,
/// constructors, the members of tables and queries, `Deferred` (§14.6), and
/// the terminals of `sql` with their `on:` (§20.2, §20.6(2)). `Path.parse`
/// and `Url.parse` (§13.5) are functions of library types, and entries.
pub const SPEC_OUTSIDE: &[Outside] = &[
    Outside::new(
        "11.7",
        &[
            OutsideKey::call("atom"),
            OutsideKey::call("a.get"),
            OutsideKey::call("a.set"),
            OutsideKey::call("a.update"),
        ],
    ),
    Outside::new(
        "14.6",
        &[
            OutsideKey::component("Json"),
            OutsideKey::component("Field"),
        ],
    ),
    Outside::new(
        "15.5(2)",
        &[
            OutsideKey::field("filename"),
            OutsideKey::field("media"),
            OutsideKey::field("size"),
            OutsideKey::call("u.bytes"),
            OutsideKey::call("u.stream"),
            OutsideKey::call("u.save").same_as("26.12"),
        ],
    ),
    Outside::new("20.6", &[OutsideKey::call("db.open")]),
    Outside::new(
        "23.2",
        &[
            OutsideKey::call("bearer"),
            OutsideKey::call("basic"),
            OutsideKey::call("api_key"),
        ],
    ),
    Outside::new("25.3", &[OutsideKey::call("env")]),
    Outside::new(
        "29.6(3)",
        &[OutsideKey::name("mail.sent").same_as(SPEC_TEST_LIST)],
    ),
    Outside::new(
        "29.6(4)",
        &[
            OutsideKey::name("TestResponse"),
            OutsideKey::name("TestSocket"),
            OutsideKey::name("s.status"),
            OutsideKey::call("s.send"),
            OutsideKey::call("s.received"),
            OutsideKey::call("s.close"),
        ],
    ),
];

/// The section whose `Call` table lists the functions that update their
/// receiver. The reference that reads it gives the `var` entries the
/// library needs.
pub const SPEC_UPDATING: &str = "B.1";

/// The subsection that lists the functions of `test` bodies.
pub const SPEC_TEST_LIST: &str = "26.15";

/// The subsection and the outside labels whose functions and members are
/// marked `test`.
pub const SPEC_TEST_PLACES: &[&str] = &[SPEC_TEST_LIST, "29.6(3)", "29.6(4)"];

/// The one function of [`SPEC_TEST_LIST`] that is not marked `test`,
/// because it may be called outside a test (§26.15, §29.6(5)).
pub const SPEC_NOT_TEST_ONLY: &str = "expect";

/// The names with a fixed meaning (§4.7), none of which can name an entry
/// (SFI-78).
pub const SPEC_FIXED_NAMES: &[&str] = &["children", "req", "std", "_"];
