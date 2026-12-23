//! Every place in the example is where the source says it is.

use std::collections::BTreeMap;

use ryo_plan::Plan;
use ryo_plan::common::Place;
use ryo_plan::examples::nursery;

/// The source of each file of the example, from the notes that have it.
fn sources() -> BTreeMap<&'static str, Vec<String>> {
    let notes = [
        ("api.ryo", include_str!("../src/examples/api.rs")),
        ("model.ryo", include_str!("../src/examples/model.rs")),
        ("office.ryo", include_str!("../src/examples/office.rs")),
        ("orders/work.ryo", include_str!("../src/examples/work.rs")),
        ("reports.ryo", include_str!("../src/examples/reports.rs")),
        ("shop.ryo", include_str!("../src/examples/shop.rs")),
    ];
    let source = |text: &str| {
        let notes = text.lines().map_while(|l| l.strip_prefix("//!"));
        let lines = notes.map(|l| l.strip_prefix(' ').unwrap_or(l));
        let block = lines.skip_while(|l| *l != "```ryo").skip(1);
        block
            .take_while(|l| *l != "```")
            .map(str::to_string)
            .collect()
    };
    notes.map(|(name, text)| (name, source(text))).into()
}

/// What stands at the place, to the end of the line.
fn at(sources: &BTreeMap<&str, Vec<String>>, place: &Place) -> String {
    let lines = &sources[&*place.file];
    let line = &lines[place.at.line as usize];
    let (before, rest) = line.split_at(place.at.column as usize);
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let cuts = before.ends_with(is_word) && rest.starts_with(is_word);
    assert!(
        !cuts && !rest.starts_with(' '),
        "{place:?} is inside of a word: {line}"
    );
    assert!(!rest.is_empty(), "{place:?} is after the end of {line}");
    rest.to_string()
}

#[test]
fn places_are_those_of_the_source() {
    let sources = sources();
    let plans = nursery().plans;
    for (id, plan) in plans.iter() {
        let there = at(&sources, plan.place());
        let last = |name: &str| name.rsplit('.').next().unwrap().to_string();
        let begins = match plan {
            Plan::Route(p) => format!("{:?} \"/", p.verb).to_lowercase(),
            Plan::Socket(_) => "ws \"/".into(),
            Plan::Env(p) => format!("env(\"{}\"", p.name),
            Plan::Client(p) => format!("{}(", p.function),
            Plan::Job(p) => format!("{}(", last(&p.name)),
            Plan::Handler(_) => "Measured".into(),
            Plan::Schedule(_) => "every: ".into(),
            Plan::Event(p) => last(&p.name),
            Plan::Topic(p) => format!("{} = ", p.name),
            Plan::ErrorPage(_) => "error_page: ".into(),
            Plan::Markup(_) => "<".into(),
            Plan::Statement(p) if p.literal.is_some() => "sql\"".into(),
            // A type, or an expression.
            Plan::Codec(_) | Plan::Result(_) | Plan::Statement(_) | Plan::Part(_) => continue,
        };
        assert!(there.starts_with(&begins), "{id}: {there}, not {begins}");
    }
    for table in plans.tables() {
        let there = at(&sources, &table.place);
        assert!(there.starts_with(&*table.name), "{there}");
    }
    for literal in plans.literals() {
        let there = at(&sources, &literal.place);
        assert!(there.starts_with("sql\""), "{there}");
    }
}
