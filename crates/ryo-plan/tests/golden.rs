//! The text form of the example against the files in `golden`, one for each
//! kind of entry.

use std::path::PathBuf;

use ryo_plan::check::Entry;
use ryo_plan::examples::nursery;
use ryo_plan::id::{SqlId, TableId};
use ryo_plan::{PlanKind, Plans};

/// Set it to write the files anew.
const UPDATE: &str = "RYO_UPDATE_GOLDEN";

fn compare(name: &str, printed: &str) {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.extend(["tests", "golden", &format!("{name}.txt")]);
    if std::env::var_os(UPDATE).is_some() {
        std::fs::write(&path, printed).unwrap();
    }
    let kept = std::fs::read_to_string(&path).unwrap_or_default();
    let mut pairs = printed.lines().zip(kept.lines()).enumerate();
    if let Some((n, (new, old))) = pairs.find(|(_, (new, old))| new != old) {
        panic!(
            "{name}, line {}: `{new}`, not `{old}`; {UPDATE}=1 writes the file",
            n + 1
        );
    }
    assert_eq!(printed.lines().count(), kept.lines().count(), "{name}");
}

fn print(plans: &Plans, entries: impl IntoIterator<Item = Entry>) -> String {
    let texts = entries.into_iter().map(|e| plans.entry(e).to_string());
    texts.collect()
}

fn of_kind(plans: &Plans, kind: PlanKind) -> impl Iterator<Item = Entry> {
    let all = plans.iter().filter(move |(_, p)| p.kind() == kind);
    all.map(|(id, _)| Entry::Plan(id))
}

#[test]
fn plans_print_as_kept() {
    let plans = nursery().plans;
    for kind in PlanKind::ALL {
        let printed = print(&plans, of_kind(&plans, *kind));
        assert!(!printed.is_empty(), "the example has no {kind}");
        compare(&kind.name().replace(' ', "_"), &printed);
    }
}

#[test]
fn tables_and_literals_print_as_kept() {
    let plans = nursery().plans;
    let tables = (0..plans.tables().len() as u32).map(|n| Entry::Table(TableId(n)));
    compare("table", &print(&plans, tables));
    let literals = (0..plans.literals().len() as u32).map(|n| Entry::Literal(SqlId(n)));
    compare("literal", &print(&plans, literals));
}

/// The files together are the whole: it is its entries, one after the other.
#[test]
fn the_whole_is_its_entries() {
    let plans = nursery().plans;
    assert_eq!(plans.to_string(), print(&plans, plans.entries()));
    let count = plans.len() + plans.tables().len() + plans.literals().len();
    assert_eq!(plans.entries().count(), count);
}

/// Each line is of one item, so none has a break or a blank at its end.
#[test]
fn a_text_stays_in_its_line() {
    let mut plans = nursery().plans;
    let mut table = plans.tables()[0].clone();
    table.columns[1].shape = "a\nb\t\"c\"\\".into();
    let id = plans.add_table(table);
    let printed = plans.entry(Entry::Table(id)).to_string();
    assert!(printed.contains(r#"type "a\nb\t\"c\"\\""#), "{printed}");
    for line in plans.to_string().lines() {
        assert_eq!(line, line.trim_end());
        assert!(!line.is_empty());
    }
}
