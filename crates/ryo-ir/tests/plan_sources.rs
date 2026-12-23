//! The sources beside the hand-written plans are files of the language, as far
//! as a parser can tell. `ryo-plan` has none to ask.

use ryo_base::SourceDb;
use ryo_syntax::parse::decl::parse;

#[test]
fn the_sources_parse() {
    let files = [
        ("api", include_str!("../../ryo-plan/src/examples/api.rs")),
        (
            "model",
            include_str!("../../ryo-plan/src/examples/model.rs"),
        ),
        (
            "office",
            include_str!("../../ryo-plan/src/examples/office.rs"),
        ),
        (
            "reports",
            include_str!("../../ryo-plan/src/examples/reports.rs"),
        ),
        ("shop", include_str!("../../ryo-plan/src/examples/shop.rs")),
        ("work", include_str!("../../ryo-plan/src/examples/work.rs")),
    ];
    let mut db = SourceDb::new();
    for (name, notes) in files {
        let lines = notes.lines().map_while(|l| l.strip_prefix("//!"));
        let lines = lines.map(|l| l.strip_prefix(' ').unwrap_or(l));
        let block = lines.skip_while(|l| *l != "```ryo").skip(1);
        let lines: Vec<_> = block.take_while(|l| *l != "```").collect();
        assert!(lines.len() > 10, "{name} has a source");
        let source = lines.join("\n") + "\n";
        let file = db.add(format!("{name}.ryo"), source.clone()).unwrap();
        let parsed = parse(&source, file);
        let found = &parsed.diagnostics;
        assert!(found.is_empty(), "{name}: {found:#?}");
    }
}
