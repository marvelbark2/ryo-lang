//! The `ryo` command-line tool. It parses arguments and calls `ryo-driver`;
//! it contains no logic of its own (plan ch. 4.11).

#![forbid(unsafe_code)]

use std::process::ExitCode;

fn main() -> ExitCode {
    eprintln!(
        "ryo 0.2.0-dev: no commands are implemented yet in the 1.0 tree; Ryo 0.1 lives in legacy/"
    );
    ExitCode::from(2)
}

mod cmd;
