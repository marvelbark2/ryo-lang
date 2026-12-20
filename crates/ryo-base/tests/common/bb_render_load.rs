//! The workload of the T-G-06 bound ("rendering 10,000 diagnostics takes at
//! most 50 ms"), shared by the timing test `tests/bb_render_budget.rs` and the
//! criterion bench `benches/bb_render_10k.rs` so that both measure the same
//! thing.
//!
//! Two files of 8,000 lines in all (one with CRLF line ends), mostly ASCII,
//! with tabs, accented letters, CJK and astral characters on one line in five;
//! 10,000 diagnostics spread over them by a fixed pseudo-random sequence:
//! one in eight over several lines, one in four with a related range in the
//! other file, one in three with a hint, one in ten with a fix of two edits.
//! The diagnostics are sorted as tools report them.

use ryo_base::{Diagnostic, Edit, FileId, Fix, SourceDb, Span, TextRange, codes, sort_diagnostics};

/// How many diagnostics the workload holds.
pub const DIAGNOSTICS: usize = 10_000;

/// A fixed pseudo-random sequence (a 64-bit LCG), so the workload is the
/// same on every run.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self, below: u32) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % u64::from(below)) as u32
    }
}

fn text(lines: u32, terminator: &str) -> String {
    let mut text = String::new();
    for k in 0..lines {
        let line = match k % 5 {
            0 => format!("    let café_{k} = \"naïve €{k} 😀\" // ünïcode"),
            1 => format!("\tif total_{k} > limit {{ return Err(TooBig({k})) }}"),
            2 => format!("    let 名前_{k} = compute(value_{k}, {k}) + 1"),
            _ => format!("    let value_{k} = compute(value_{}, {k}) + 1", k / 2),
        };
        text.push_str(&line);
        text.push_str(terminator);
    }
    text
}

/// A span of `file` starting on `line`, `len` bytes long at most, ending
/// `extra_lines` lines further down, on character boundaries.
fn span(db: &SourceDb, file: FileId, line: u32, len: u32, extra_lines: u32, rng: &mut Lcg) -> Span {
    let source = db.file(file);
    let index = source.line_index();
    let first = index.line_range(line).expect("line exists");
    let start = index.floor_char_boundary(first.start() + rng.next(first.len().max(1)));
    let last_line = (line + extra_lines).min(source.line_count() - 1);
    let last = index.line_range(last_line).expect("line exists");
    let end = if extra_lines == 0 {
        index.floor_char_boundary((start + len).min(first.end()))
    } else {
        index.floor_char_boundary(last.start() + rng.next(last.len().max(1)))
    };
    Span::new(file, TextRange::new(start, end.max(start)))
}

/// The database and the sorted diagnostics of the workload.
pub fn workload() -> (SourceDb, Vec<Diagnostic>) {
    let mut db = SourceDb::new();
    let main = db.add("src/main.ryo", text(6_000, "\n")).expect("main");
    let lib = db.add("src/lib.ryo", text(2_000, "\r\n")).expect("lib");
    let mut rng = Lcg(0x5EED_0000_2026_1220);
    let mut diagnostics = Vec::with_capacity(DIAGNOSTICS);
    for i in 0..DIAGNOSTICS {
        let (file, other) = if rng.next(4) == 0 {
            (lib, main)
        } else {
            (main, lib)
        };
        let lines = db.file(file).line_count() - 1;
        let line = rng.next(lines);
        let extra = if rng.next(8) == 0 { 1 + rng.next(5) } else { 0 };
        let len = 1 + rng.next(20);
        let primary = span(&db, file, line, len, extra, &mut rng);
        let code = if i % 2 == 0 {
            codes::SRC0001
        } else {
            codes::SRC0002
        };
        let mut d = Diagnostic::new(
            code,
            primary,
            format!("value {i} is not what this place needs"),
        );
        if rng.next(4) == 0 {
            let other_lines = db.file(other).line_count() - 1;
            let at = rng.next(other_lines);
            let len = 3 + rng.next(6);
            d = d.with_related(span(&db, other, at, len, 0, &mut rng), "declared here");
        }
        if rng.next(3) == 0 {
            d = d.with_hint("write the value with its unit, such as `5s`");
        }
        if rng.next(10) == 0 {
            let edits = vec![
                Edit::insert(file, primary.start(), "("),
                Edit::replace(Span::new(file, TextRange::empty(primary.end())), ")"),
            ];
            d = d.with_fix(if i % 2 == 0 {
                Fix::automatic("wrap in parentheses", edits)
            } else {
                Fix::manual("wrap in parentheses", edits)
            });
        }
        diagnostics.push(d);
    }
    sort_diagnostics(&mut diagnostics, &db);
    (db, diagnostics)
}
