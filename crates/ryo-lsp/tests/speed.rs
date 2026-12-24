//! How long an editor waits for diagnostics: a package of 5,000 lines in 25
//! files, three of which have errors, and somebody who types in one of them
//! (T-LS-01, "Bench"). The time contains the pause for which the server waits
//! before it checks.
//!
//! Timing means nothing in a debug build, so the tests are ignored there:
//!
//! ```text
//! cargo test --release -p ryo-lsp --test speed -- --nocapture --test-threads 1
//! ```

mod client;

use client::{Client, Files};
use serde_json::json;
use std::fmt::Write;
use std::time::{Duration, Instant};

const BUDGET: Duration = Duration::from_millis(300);
const FILES: usize = 25;
const LINES: usize = 200;

/// A file of [`LINES`] lines that uses the one before it. If it is a wrong one,
/// there is an error at its beginning.
fn source(file: usize, wrong: bool) -> String {
    let mut text = String::new();
    let before = (file + FILES - 1) % FILES;
    let head = if wrong { "Boat" } else { "int" };
    writeln!(text, "// The ships of pier {file}.").unwrap();
    writeln!(text, "fn pier{file}() -> {head} {{ {file} }}").unwrap();
    for part in 0.. {
        let name = format!("{file}x{part}");
        let block = format!(
            r#"
/// A ship that lies at a berth.
type Ship{name} {{
  name: str
  length: int
  berth: int?
}}

fn berth{name}(ship: Ship{name}, free: [int]) -> int {{
  let wide = free
    .filter(one => one > ship.length + {part})
    .map(one => one * 2)
  let first = wide.first() ?? pier{before}()
  match ship.berth {{
    null => first + (ship.length - {part}) * 3
    berth => {{
      let name = "${{ship.name}} at ${{berth}}"
      name.len() + berth
    }}
  }}
}}
"#
        );
        if text.lines().count() + block.lines().count() > LINES {
            break;
        }
        text.push_str(&block);
    }
    while text.lines().count() < LINES {
        text.push_str("// The end.\n");
    }
    text
}

/// The package, and a server that has published its errors.
fn harbour() -> (Files, Client) {
    let manifest = "[package]\nname = \"harbour\"\nedition = \"1\"\nkind = \"lib\"\n";
    let files = Files::new(&[("ryo.toml", manifest)]);
    for file in 0..FILES {
        let text = source(file, file % 10 == 3);
        assert_eq!(text.lines().count(), LINES);
        files.write(&format!("pier{file}.ryo"), &text);
    }
    let mut client = Client::with(ryo_lsp::serve);
    client.initialize(json!({"capabilities": {}, "rootUri": files.uri("")}));
    client.until("the errors", |client| {
        (client.problems().len() == 3).then_some(())
    });
    let wrong: Vec<Vec<String>> = client.problems().into_values().collect();
    let error = |line: &str| vec![format!("NAM0006 1:{line}")];
    let expected = [error("15-1:19"), error("15-1:19"), error("14-1:18")];
    assert_eq!(wrong, expected, "{}", client.transcript());
    (files, client)
}

/// Prints what was measured, and compares its median with the budget.
fn judge(what: &str, mut times: Vec<Duration>) {
    times.sort();
    let (least, median, most) = (times[0], times[times.len() / 2], times[times.len() - 1]);
    println!(
        "{what}, {} times: least {least:?}, median {median:?}, most {most:?}",
        times.len()
    );
    // Whoever runs the ignored tests too runs these in a debug build: there
    // they only ask that the diagnostics come.
    assert!(
        cfg!(debug_assertions) || median <= BUDGET,
        "{what}: median {median:?}, at most {BUDGET:?}"
    );
}

/// The text of the open file after a key was pressed in it.
fn typed(text: &str, key: usize) -> String {
    text.replacen("The ships", &format!("The {key} ships"), 1)
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "timing is meaningful only in release: cargo test --release -p ryo-lsp --test speed"
)]
fn diagnostics_are_there_within_300_ms_of_a_change() {
    let (files, mut client) = harbour();
    let (uri, text) = (files.uri("pier3.ryo"), source(3, true));
    client.open(&uri, 0, &text);
    let until = |client: &mut Client, version: i64| {
        client.until("the version", |client| {
            let new = client.published.get(&uri)?.version == Some(version);
            new.then(|| client.all.last().expect("it came").at)
        })
    };
    until(&mut client, 0);
    let mut times = Vec::new();
    for version in 1..=20 {
        let change = typed(&text, version as usize);
        let sent = Instant::now();
        client.change(&uri, version, &change);
        times.push(until(&mut client, version) - sent);
    }
    judge("from a change to its diagnostics", times);
    client.shut_down();
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "timing is meaningful only in release: cargo test --release -p ryo-lsp --test speed"
)]
fn diagnostics_come_every_300_ms_while_somebody_types() {
    let (files, mut client) = harbour();
    let (uri, text) = (files.uri("pier3.ryo"), source(3, true));
    client.open(&uri, 0, &text);
    let mut next = Instant::now();
    for version in 1..=40 {
        // What comes meanwhile is taken in, with the time when it came.
        while client.step(next) {}
        client.change(&uri, version, &typed(&text, version as usize));
        next += Duration::from_millis(25);
    }
    client.until("the last version", |client| {
        (client.published.get(&uri)?.version == Some(40)).then_some(())
    });
    let is_it = |one: &&client::Received| one.message["params"]["uri"] == uri;
    let came: Vec<Instant> = client.all.iter().filter(is_it).map(|one| one.at).collect();
    let between = came.windows(2).map(|two| two[1] - two[0]);
    judge("between two publications", between.collect());
    client.shut_down();
}
