//! The `ryo` command-line tool. It parses arguments and calls `ryo-driver`, and
//! `ryo-lsp` for the editor server; it contains no logic of its own (plan
//! ch. 4.11).
//!
//! The exit code is the driver's ([`ryo_driver::command::Exit`]); what clap
//! refuses ends with 2, as whatever could not be done. Only `main` ends the
//! process, by returning.

#![forbid(unsafe_code)]

mod cmd;

use clap::{Parser, Subcommand};
use ryo_driver::command::{Color, Console, Exit, elsewhere};
use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;

/// The Ryo language: checks and formats the package in the current directory.
#[derive(Debug, Parser)]
#[command(name = "ryo", version, disable_help_subcommand = true)]
struct Arguments {
    /// When to write in colour: auto, always or never.
    #[arg(long, global = true, value_name = "WHEN", value_parser = color, default_value = "auto")]
    color: Color,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    Check(cmd::check::Arguments),
    Deps(cmd::deps::Arguments),
    Fmt(cmd::fmt::Arguments),
    Lsp(cmd::lsp::Arguments),
}

fn color(name: &str) -> Result<Color, String> {
    Color::parse(name).ok_or_else(|| "it is auto, always or never".to_owned())
}

fn main() -> ExitCode {
    let arguments = std::env::args_os().skip(1);
    let arguments: Vec<String> = arguments
        .map(|one| one.to_string_lossy().into_owned())
        .collect();
    let exit = match elsewhere(&arguments) {
        Some(sentence) => writeln!(io::stderr(), "{sentence}").map(|()| Exit::Failed.code()),
        None => run(),
    };
    match exit {
        Ok(code) => ExitCode::from(code),
        // Whoever read the output has gone, as `head` does. Nobody is left to
        // tell.
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {
            ExitCode::from(Exit::Failed.code())
        }
        Err(error) => {
            // If this cannot be written either, the exit code has to do.
            let _ = writeln!(io::stderr(), "ryo: writing failed: {error}");
            ExitCode::from(Exit::Failed.code())
        }
    }
}

fn run() -> io::Result<u8> {
    let arguments = match Arguments::try_parse() {
        Ok(arguments) => arguments,
        Err(error) => {
            error.print()?;
            return Ok(u8::try_from(error.exit_code()).unwrap_or(Exit::Failed.code()));
        }
    };
    let (mut out, mut err) = (io::stdout().lock(), io::stderr().lock());
    let no_color = std::env::var_os("NO_COLOR");
    let color = arguments
        .color
        .decide(err.is_terminal(), no_color.as_deref());
    let mut console = Console {
        out: &mut out,
        err: &mut err,
        color,
    };
    let exit = match arguments.command {
        Command::Check(arguments) => cmd::check::run(arguments, &mut console),
        Command::Deps(arguments) => cmd::deps::run(arguments, &mut console),
        Command::Fmt(arguments) => cmd::fmt::run(arguments, &mut console),
        Command::Lsp(arguments) => cmd::lsp::run(arguments, &mut console),
    }?;
    console.out.flush()?;
    Ok(exit.code())
}
