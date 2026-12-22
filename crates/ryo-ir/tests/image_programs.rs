//! Whole programs through the file and back: the examples, and programs
//! made at random.

#[path = "lir_gen.rs"]
mod programs;

use ryo_ir::image::Image;
use ryo_ir::lir::examples;

fn round_trip(image: &Image, name: &str) {
    let bytes = image.to_bytes();
    assert!(image.to_bytes() == bytes, "{name}: two writes differ");
    let read = Image::read(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
    assert!(read == *image, "{name}: read as something else");
    assert!(
        read.to_bytes() == bytes,
        "{name}: a write after a read differs"
    );
}

#[test]
fn the_examples_come_back() {
    let all = examples::all();
    assert_eq!(all.len(), 10);
    for e in &all {
        round_trip(&e.image, e.name);
        assert_eq!(e.image.library(), &[0; 32]);
    }
    // Made twice, they have the same file.
    for (a, b) in all.iter().zip(examples::all()) {
        assert!(a.image.to_bytes() == b.image.to_bytes(), "{}", a.name);
    }
}

#[test]
fn any_program_comes_back() {
    programs::for_each_program(|p, image| {
        round_trip(image, "a program");
        assert!(programs::image(p).to_bytes() == image.to_bytes());
    });
}
