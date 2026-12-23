//! Generated programs: each is written in three ways that differ only in what
//! formatting may change, and [`check`](super::check) looks at each result.

use proptest::prelude::*;
use ryo_syntax::parse::decl;

use super::arbitrary::{Program, choices};
use super::check::{try_format, try_format_loose};
use super::dense::Dense;
use super::grammar;
use super::swept::{Swept, widths};

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 256,
        max_shrink_iters: 2000,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn generated_programs(choices in choices(200)) {
        let written = Program::new(choices).write();
        let plain = try_format_loose(&written.plain).map_err(TestCaseError::fail)?;
        let loose = try_format_loose(&written.loose).map_err(TestCaseError::fail)?;
        // What the author's line ends, blanks and separators are does not
        // matter but where the rules say so.
        prop_assert!(
            plain == loose,
            "FROM\n{}\nTO\n{loose}\nPLAIN\n{plain}",
            written.loose
        );
        // With comments, blank lines and line ends after braces.
        try_format(&written.varied).map_err(TestCaseError::fail)?;
    }

    /// The crate's own grammar reads each of them without an error, and builds
    /// the same trees.
    #[test]
    fn generated_trees(choices in choices(60)) {
        let text = Program::new(choices).write().plain;
        let own = decl::parse(&text, grammar::file(&text));
        prop_assert_eq!(&own.diagnostics, &[], "{}", text);
        prop_assert_eq!(own.syntax().debug_dump(), grammar::parse(&text).debug_dump());
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 4096,
        max_shrink_iters: 4000,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn literals_of_several_lines(choices in choices(60)) {
        try_format(&Dense::program(choices.0)).map_err(TestCaseError::fail)?;
    }

    #[test]
    fn calls_that_end_with_a_pair(choices in choices(40)) {
        try_format(&Dense::calls(choices.0)).map_err(TestCaseError::fail)?;
    }
}

/// Formats a program with every width of its name.
fn sweep(text: &str) -> Result<(), TestCaseError> {
    for text in widths(text) {
        try_format(&text).map_err(TestCaseError::fail)?;
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 128,
        // Each is formatted some two hundred times.
        max_shrink_iters: 100,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn a_name_behind_literals_and_braces(choices in choices(40)) {
        sweep(&Swept::behind_literals(choices.0))?;
    }

    #[test]
    fn a_name_in_the_header_of_a_function(choices in choices(40)) {
        sweep(&Swept::headers(choices.0))?;
    }

    #[test]
    fn a_name_in_an_arm(choices in choices(60)) {
        sweep(&Swept::arms(choices.0))?;
    }
}
