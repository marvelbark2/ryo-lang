//! The code of each program, as it is written down.

use crate::programs::{self, Case};
use ryo_ir::text;
use std::path::PathBuf;

/// Holds a text against the file with this name. `RYO_GOLDEN=1` writes the file
/// anew.
pub fn holds(name: &str, code: &str) -> bool {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/lower");
    let path = dir.join(name).with_extension("lir");
    if std::env::var_os("RYO_GOLDEN").is_some() {
        std::fs::write(&path, code).expect("a file");
        return true;
    }
    std::fs::read_to_string(&path).is_ok_and(|known| known == code)
}

/// The code of a program, in which a fault stands for what is missing. The
/// verifier has passed it.
fn code_of(case: &Case) -> String {
    let (mut image, missing) = programs::lower(&case.program()).expect("an image");
    let missing: Vec<&str> = missing.iter().map(|one| one.what).collect();
    assert_eq!(missing, case.missing, "{}", case.name);
    programs::fill(&mut image);
    let image = image.finish().expect("an image");
    if let Err(refusal) = ryo_ir::verify::verify(&image) {
        panic!("{}: {refusal:?}", case.name);
    }
    let mut code = String::new();
    text::print(&mut code, &image).expect("a text");
    code
}

#[test]
fn golden_files_say_what_comes_out() {
    let all = programs::all();
    let wrong = all.iter().filter(|case| !holds(case.name, &code_of(case)));
    let wrong: Vec<&str> = wrong.map(|case| case.name).collect();
    assert!(wrong.is_empty(), "these differ: {wrong:?}");
}
