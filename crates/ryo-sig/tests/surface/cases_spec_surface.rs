//! Case-writer tests (T-SL-01) of the library-surface lint against the real
//! specification's chapter 26, read from the path in `RYO_SPEC`. Like the
//! lint itself, each test is ignored by default and fails loudly when run
//! without `RYO_SPEC`; they sit in a module named `real_specification`,
//! which the gate's long job skips when `RYO_SPEC` is unset (OD-1: CI has no
//! specification).
//!
//! Corrected by the implementer: the tests of names that §26 takes in by
//! reference read the whole specification (`extract_spec`), since those
//! names are not in the chapter's text; the module names are the lint's
//! own, [`SPEC_MODULES`]; the tests are ignored, as above. Corrected again
//! when the lint came to count members and outside rows (D-48): the chapter
//! gives three members, and the keys that need several entries are more.
//!
//! The name lists below are the case writer's own reading of §26, keyed as
//! `std/sig/README.md` section 12 keys manifest entries: types bare,
//! prelude and receiver functions bare, members with a leading dot, module
//! functions with their module, type functions with their type. They are
//! lists of names, not text of the specification.

use crate::lint::{
    Lint, SPEC_MODULES, SPEC_OUTSIDE, SPEC_REFERENCES, chapter, extract, extract_spec,
};
use crate::spec_path::spec_path_from;
use ryo_sig::Library;
use std::collections::BTreeSet;

fn spec() -> String {
    let path = spec_path_from(std::env::var_os("RYO_SPEC"));
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("reading RYO_SPEC ({}): {e}", path.display()))
}

fn names_26(spec: &str) -> BTreeSet<String> {
    let c = chapter(spec, "26").expect("a chapter whose heading starts `## 26.`");
    extract(c, SPEC_MODULES).names()
}

/// The names of §26 with those it takes in from the sections it cites, and
/// those of the outside rows.
fn names_26_with_references(spec: &str) -> BTreeSet<String> {
    extract_spec(spec, SPEC_MODULES, SPEC_REFERENCES, SPEC_OUTSIDE)
        .expect("a chapter whose heading starts `## 26.`")
        .names()
}

/// Types §26 itself names: the §26.1 table, and the errors its rows say
/// are thrown.
const TYPES_26: &[&str] = &[
    // §26.1
    "Error",
    "Fault",
    "FieldError",
    "Request",
    "Response",
    "Path",
    "Url",
    "Raw",
    "Middleware",
    "Cors",
    "Rate",
    "CachePolicy",
    "LinkToken",
    "SameSite",
    "Form",
    "Upload",
    "Socket",
    "Sink",
    "Topic",
    "Broadcast",
    "Page",
    "Sort",
    "Isolation",
    "Sql",
    "Database",
    "Engine",
    "Atom",
    "Regex",
    "Match",
    "Cron",
    "Sh",
    "ShResult",
    "Password",
    "Sessions",
    "HttpResponse",
    "Auth",
    "Rounding",
    "Weekday",
    "Civil",
    // Thrown, by §26.5, .6, .7, .8, .9, .11, .12, .14
    "Invalid",
    "Timeout",
    "Upstream",
    "Unavailable",
    "Forbidden",
    "NotFound",
];

/// Members of values §26 itself names, all in §26.5.
const MEMBERS_26: &[&str] = &[".year", ".month", ".day"];

/// Functions §26 itself names, section by section.
const FUNCTIONS_26: &[&str] = &[
    // §26.2
    "len",
    "is_empty",
    "first",
    "last",
    "contains",
    "index_of",
    "map",
    "flat_map",
    "filter",
    "find",
    "any",
    "every",
    "count",
    "fold",
    "sum",
    "min",
    "max",
    "sum_of",
    "min_by",
    "max_by",
    "sorted",
    "sorted_by",
    "reversed",
    "unique",
    "take",
    "skip",
    "chunks",
    "group_by",
    "index_by",
    "zip",
    "join",
    "parallel_map",
    "has",
    "keys",
    "values",
    "entries",
    "get",
    "with",
    "without",
    "merged",
    "map_values",
    // §26.3
    "abs",
    "clamp",
    "div",
    "pow",
    "round",
    "floor",
    "ceil",
    "trunc",
    "fixed",
    "is_nan",
    "is_finite",
    "sqrt",
    "math.exp",
    "math.ln",
    "math.log10",
    "math.sin",
    "math.cos",
    "math.pow",
    "random.int",
    "random.float",
    "random.bytes",
    "random.token",
    // §26.4
    "trim",
    "trim_start",
    "trim_end",
    "lower",
    "upper",
    "starts_with",
    "ends_with",
    "slice",
    "split",
    "lines",
    "chars",
    "replace",
    "repeat",
    "pad_start",
    "pad_end",
    "slug",
    "bytes",
    "matches",
    "find_all",
    "replace_all",
    // §26.5
    "now",
    "today",
    "sleep",
    "date",
    "civil",
    "at",
    "make_date",
    "weekday",
    "add_days",
    "add_months",
    "days_until",
    "seconds",
    "minutes",
    "hours",
    "format",
    // §26.6
    "text",
    "hex",
    "base64",
    "from_hex",
    "from_base64",
    "crypto.sha256",
    "crypto.sha512",
    "crypto.hmac_sha256",
    "crypto.equal",
    "secret",
    "reveal",
    // §26.7
    "parse_json",
    "to_json",
    "decode",
    "as_str",
    "as_int",
    "as_decimal",
    "as_bool",
    "as_list",
    "as_map",
    // §26.8
    "transaction",
    "sudo",
    "with_context",
    "after_commit",
    "after_response",
    "once",
    "retry",
    "trace",
    "stream",
    // §26.9 (its table)
    "rate",
    "cors.allow",
    "cors.any",
    "signed_link",
    "absolute",
    "invalid",
    "bearer",
    // §26.10
    "Password.hash",
    "verify",
    "auth.sessions",
    "current",
    "login",
    "logout",
    "logout_all",
    // §26.11
    "http.get",
    "http.send",
    "merge",
    "collect",
    // §26.12
    "storage.save",
    "save",
    "storage.read",
    "storage.open",
    "storage.exists",
    "storage.delete",
    "fs.read",
    "fs.read_text",
    "fs.write",
    // §26.13
    "mail.send",
    "mail.queue",
    "log.debug",
    "log.info",
    "log.warn",
    "log.error",
    "metrics.count",
    "metrics.observe",
    // §26.14
    "run",
    // §26.15 (`request` is a module for its verbs, not a function)
    "expect",
    "expect_eq",
    "expect_throws",
    "stub",
    "jobs.waiting",
    "jobs.run_all",
    "mail.sent",
    "freeze_time",
    "advance_time",
    // §26.16
    "emit",
    "enqueue",
    "enqueue_in",
    "enqueue_at",
    "topic",
    "broadcast",
    "publish",
    "subscribe",
    "each",
    "wait",
    "close",
    "send",
    "forward",
];

/// §26.1's first row takes in every error that §9.2(4) declares: fourteen.
const ERRORS_9_2: &[&str] = &[
    "BadRequest",
    "Unauthorized",
    "Forbidden",
    "NotFound",
    "MethodNotAllowed",
    "Conflict",
    "PayloadTooLarge",
    "UnsupportedMediaType",
    "Invalid",
    "TooManyRequests",
    "Upstream",
    "Unavailable",
    "Overflow",
    "Timeout",
];

/// §26.2 refers to the updating methods of Annex B.1.
const UPDATING_B_1: &[&str] = &[
    "push",
    "extend",
    "insert",
    "remove_at",
    "pop",
    "clear",
    "sort",
    "sort_by",
    "reverse",
    "remove",
];

/// Functions in the sections §26.9 refers to: §13.2, §13.3, §13.5, §13.7,
/// §14.3, §14.7, §14.9, §15.2.
const WEB_REFERENCES_26_9: &[&str] = &[
    // §13.2
    "respond",
    "created",
    "no_content",
    "redirect",
    "text",
    "binary",
    "download",
    "with_status",
    "with_header",
    // §13.3
    "cookies.get",
    "cookies.set",
    "cookies.clear",
    // §13.7
    "cache.public",
    "cache.private",
    // §13.5
    "Path.parse",
    "Url.parse",
    "with_query",
    "absolute",
    // §14.3, §14.7, §14.9
    "raw",
    "render",
    "asset",
    // §15.2
    "Form.empty",
    "Form.of",
    "value",
    "errors",
    "has_errors",
    "field_errors",
];

/// §26.15 refers to `request` together with its verb functions (§29.6(4)).
const REQUEST_VERBS_29_6: &[&str] = &[
    "request.get",
    "request.post",
    "request.put",
    "request.patch",
    "request.delete",
];

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|s| (*s).to_owned()).collect()
}

fn missing(from: &BTreeSet<String>, wanted: &[&str]) -> Vec<String> {
    wanted
        .iter()
        .filter(|n| !from.contains(**n))
        .map(|n| (*n).to_owned())
        .collect()
}

/// Every test reads the specification: ignored without `--ignored`, and
/// skipped by name in the gate's long job when `RYO_SPEC` is unset.
mod real_specification {
    use super::*;

    #[test]
    #[ignore = "needs RYO_SPEC=<path to the specification>; run with --ignored"]
    fn the_lint_reads_exactly_the_names_section_26_writes() {
        let spec = spec();
        let got = names_26(&spec);
        let mut want = set(TYPES_26);
        want.extend(set(FUNCTIONS_26));
        want.extend(set(MEMBERS_26));
        assert_eq!(TYPES_26.len(), 45);
        assert_eq!(FUNCTIONS_26.len(), 185);
        assert_eq!(MEMBERS_26.len(), 3);
        assert_eq!(want.len(), 233, "no repeats in the lists");
        let not_read: Vec<&String> = want.difference(&got).collect();
        let wrongly_read: Vec<&String> = got.difference(&want).collect();
        assert!(
            not_read.is_empty() && wrongly_read.is_empty(),
            "names §26 writes that the lint does not read: {not_read:?}; \
             names the lint reads that §26 does not give as a function, member or type: {wrongly_read:?}"
        );
    }

    #[test]
    #[ignore = "needs RYO_SPEC=<path to the specification>; run with --ignored"]
    fn the_lint_reads_the_errors_of_section_9_2_that_section_26_1_includes() {
        let got = names_26_with_references(&spec());
        let lost = missing(&got, ERRORS_9_2);
        assert!(
            lost.is_empty(),
            "§9.2 errors the lint does not read: {lost:?}"
        );
    }

    #[test]
    #[ignore = "needs RYO_SPEC=<path to the specification>; run with --ignored"]
    fn the_lint_reads_the_updating_methods_of_annex_b_1() {
        let got = names_26_with_references(&spec());
        let lost = missing(&got, UPDATING_B_1);
        assert!(
            lost.is_empty(),
            "Annex B.1 methods the lint does not read: {lost:?}"
        );
    }

    #[test]
    #[ignore = "needs RYO_SPEC=<path to the specification>; run with --ignored"]
    fn the_lint_reads_the_web_functions_section_26_9_refers_to() {
        let got = names_26_with_references(&spec());
        let lost = missing(&got, WEB_REFERENCES_26_9);
        assert!(
            lost.is_empty(),
            "functions §26.9 places elsewhere that the lint does not read: {lost:?}"
        );
    }

    #[test]
    #[ignore = "needs RYO_SPEC=<path to the specification>; run with --ignored"]
    fn the_lint_reads_the_request_verbs_section_26_15_refers_to() {
        let got = names_26_with_references(&spec());
        let lost = missing(&got, REQUEST_VERBS_29_6);
        assert!(lost.is_empty(), "request verbs not read: {lost:?}");
        assert!(
            !got.contains("request"),
            "`request` is read as a prelude function; no manifest entry can be it"
        );
    }

    /// The lint rejects every manifest entry whose name §26 lacks, and no gap
    /// file can excuse one. An entry for a library name that §26 incorporates by
    /// reference must therefore be read as one of §26's names, or the tasks that
    /// write `std/sig/` (T-SL-02 onward) cannot add it.
    #[test]
    #[ignore = "needs RYO_SPEC=<path to the specification>; run with --ignored"]
    fn a_manifest_entry_for_a_name_section_26_incorporates_is_not_extra() {
        let spec = spec();
        let prelude = "prelude cases
type Conflict
    kind data
    native cases_conflict
fn push() -> void
    effects none
    errors none
    native cases_push
fn respond() -> void
    effects none
    errors none
    native cases_respond
";
        let cookies = "module std.cookies
fn get() -> void
    effects none
    errors none
    native cases_cookies_get
";
        let lib = Library::parse([("cases.sig", prelude), ("cookies.sig", cookies)])
            .unwrap_or_else(|e| panic!("{e}"));
        let surface = extract_spec(&spec, SPEC_MODULES, SPEC_REFERENCES, SPEC_OUTSIDE).unwrap();
        let lint = Lint::new(surface, &lib, &BTreeSet::new());
        assert!(
            lint.ratchet.extra.is_empty(),
            "rejected as not in §26: {:?}",
            lint.ratchet.extra
        );
    }

    /// Added by the implementer (the reviewer's key-collision finding): the
    /// keys that stand for more than one function or member, each with the
    /// number of entries it needs, one for each receiver in each subsection,
    /// one for the uses without a receiver, and those of the outside rows.
    #[test]
    #[ignore = "needs RYO_SPEC=<path to the specification>; run with --ignored"]
    fn keys_that_stand_for_several_functions_need_that_many_entries() {
        let surface = extract_spec(&spec(), SPEC_MODULES, SPEC_REFERENCES, SPEC_OUTSIDE).unwrap();
        let several: Vec<(String, usize)> = surface
            .required()
            .into_iter()
            .filter(|(_, n)| *n > 1)
            .collect();
        let want: Vec<(String, usize)> = [
            // Of a test response (§26.15) and of a test socket (§29.6(4)).
            (".status", 2),
            ("at", 2),
            // `req.bearer()` (§26.9) and the builder of §23.2.
            ("bearer", 2),
            // `s.bytes()` (§26.4) and `u.bytes()` (§15.5(2)).
            ("bytes", 2),
            ("clear", 2),
            // A socket's (§26.16) and a test socket's (§29.6(4)).
            ("close", 2),
            ("contains", 2),
            ("filter", 3),
            ("find", 2),
            ("fold", 2),
            ("format", 2),
            // `m.get` (§26.2), `j.get` (§26.7) and `a.get` (§11.7).
            ("get", 3),
            ("index_of", 2),
            ("is_empty", 3),
            ("len", 4),
            ("map", 2),
            ("max", 2),
            ("min", 2),
            ("publish", 2),
            // Two rows of the response builders' table (§13.2, through
            // §26.9): to a `Path` and to a `Url`.
            ("redirect", 2),
            // `conn.send`, `out.send` (§26.16) and a test socket's
            // (§29.6(4)).
            ("send", 3),
            ("skip", 2),
            // The function of §26.8 and `u.stream()` (§15.5(2)).
            ("stream", 2),
            ("subscribe", 2),
            ("take", 3),
            // `b.text()` (§26.6), `j.text()` (§26.7), `r.text()` of a test
            // response (§29.6(4), through §26.15), and two rows of the §13.2
            // table (a `str` body and a stream of `str`).
            ("text", 5),
        ]
        .iter()
        .map(|(k, n)| ((*k).to_owned(), *n))
        .collect();
        assert_eq!(several, want);
        // Within §26.1 to §26.8, the stream's `s.take`, `s.map`, `s.filter`
        // (§26.11), the socket's `conn.fold` (§26.16), the response builder
        // `text` (§13.2, through §26.9) and `text` of a test response do not
        // count, nor does `u.stream()` of an outside row.
        let kernel = surface.required_within(&[
            "26.1", "26.2", "26.3", "26.4", "26.5", "26.6", "26.7", "26.8",
        ]);
        for (key, n) in [
            ("take", 2),
            ("map", 1),
            ("filter", 2),
            ("fold", 1),
            ("text", 2),
            ("len", 4),
            ("stream", 1),
        ] {
            assert_eq!(kernel.get(key), Some(&n), "`{key}` within §26.1 to §26.8");
        }
    }

    #[test]
    #[ignore = "needs RYO_SPEC=<path to the specification>; run with --ignored"]
    fn the_lint_reports_the_full_gap_list_of_the_real_chapter() {
        let spec = spec();
        let c = chapter(&spec, "26").unwrap();
        let empty = Library::parse(std::iter::empty()).unwrap();
        let lint = Lint::run(c, SPEC_MODULES, &empty, &BTreeSet::new());
        let all: Vec<String> = lint.surface.names().into_iter().collect();
        assert!(all.len() >= 200, "{} names", all.len());
        assert_eq!(
            lint.gaps.missing, all,
            "every name is a gap of an empty manifest"
        );
        assert_eq!(lint.ratchet.new_gaps, all);
        let report = lint.report();
        for n in &all {
            assert!(report.lines().any(|l| l.trim() == n), "`{n}` not reported");
        }
    }
}
