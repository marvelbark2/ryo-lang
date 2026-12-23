//! Damaged images: one that is read is verified and printed without a panic,
//! whatever is in it, and its text is read again.

#[path = "image_small.rs"]
mod small;
#[path = "text/world.rs"]
mod world;

use ryo_ir::image::Image;
use ryo_ir::lir::examples;
use ryo_ir::verify::verify;

/// Reads a damaged file, whose hash is made right, and says whether it is an
/// image, and whether a right one.
fn try_one(mut file: Vec<u8>) -> (usize, usize) {
    small::correct(&mut file);
    let Ok(image) = Image::read(&file) else {
        return (0, 0);
    };
    world::there_and_back(&image);
    let verified = verify(&image);
    assert_eq!(verify(&image), verified);
    let refused = verified.is_err_and(|r| !r.to_string().is_empty());
    (1, usize::from(refused))
}

/// Tries each of these changes: a byte and what is turned in it. They are
/// shared among four threads.
fn try_all(bytes: &[u8], changes: &[(usize, u8)]) -> (usize, usize) {
    let run = |first: usize| {
        let mine = changes.iter().skip(first).step_by(4);
        mine.fold((0, 0), |(read, refused), (at, change)| {
            let mut file = bytes.to_vec();
            file[*at] ^= change;
            let (r, n) = try_one(file);
            (read + r, refused + n)
        })
    };
    std::thread::scope(|s| {
        let run = &run;
        let parts: Vec<_> = (0..4).map(|i| s.spawn(move || run(i))).collect();
        let parts = parts.into_iter().map(|p| p.join().unwrap());
        parts.fold((0, 0), |(a, b), (c, d)| (a + c, b + d))
    })
}

/// Every byte of the small image, with each of its bits turned and with a few
/// other values.
#[test]
fn the_small_image_with_a_wrong_byte() {
    let bytes = small::small().to_bytes();
    let changes: Vec<_> = (0..bytes.len())
        .flat_map(|at| {
            let bits = (0..8).map(move |b| (at, 1 << b));
            let more = [0x03, 0x05, 0x11, 0x7f, 0xff];
            bits.chain(more.map(|change| (at, change)))
        })
        .collect();
    let (read, refused) = try_all(&bytes, &changes);
    assert!(read > 1000 && refused > 50, "{read} {refused}");
}

/// The images of the examples have more code. In each, bytes that are spread
/// over the whole file.
#[test]
fn an_example_with_a_wrong_byte() {
    for e in examples::all() {
        let bytes = e.image.to_bytes();
        let n = 1500;
        // Two steps that have no factor in common with a length.
        let changes: Vec<_> = (0..n)
            .map(|i| ((i * 7919) % bytes.len(), 1 << (i * 5 % 8)))
            .collect();
        let (read, refused) = try_all(&bytes, &changes);
        assert!(read > 100 && refused > 10, "{}: {read} {refused}", e.name);
    }
}

/// Texts of functions with handlers, waits and maps, in an image that is
/// damaged.
#[test]
fn a_function_with_handlers_with_a_wrong_byte() {
    let image = world::image(
        r#"
fn f5 "it" function src0:9:0 suspending (t4 borrow, t4 move) -> (t1)
  r0: ref t4
  r1: own t4
  r2: ref(r1) t4
  r3: t1
  r4: own failure
  r5: own failure
  i0: f0 @ src0:8:1
  h0: cleanup b3 r4 keeps (r1)
  h1: catch faults b4 r5 outer h0 keeps (r1)
b0:
  r3 = const k1
  jump b1
b1:
  signal_check deliver @ src0:9:1 h0 owned (r1) live (r1)
  r2 = copy r1
  r3 = call f0, (r2) @ src0:9:2@i0 h1 owned (r1)
  call_wait f3, () @ src0:9:3 h1 owned (r1) live (r1, r3)
  switch r3, [b1, b2], b2
b2:
  release r1
  return (r3)
b3:
  release r1
  rethrow r4 @ src0:9:4
b4:
  release r5
  jump b1
"#,
    );
    verify(&image).unwrap_or_else(|r| panic!("{r}"));
    let bytes = image.to_bytes();
    let changes: Vec<_> = (0..bytes.len())
        .flat_map(|at| (0..8).map(move |b| (at, 1 << b)))
        .collect();
    let (read, refused) = try_all(&bytes, &changes);
    assert!(read > 1000 && refused > 100, "{read} {refused}");
}
