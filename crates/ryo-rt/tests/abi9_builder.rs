//! A byte string built in place: it is the value that its bytes make, its
//! block is the one its length needs, and one dropped unfinished leaves
//! nothing.

#![forbid(unsafe_code)]

use ryo_rt::abi::{NativeCx, NewObj, StrBuilder, WriteError};
use ryo_rt::desc::{DescBuilder, DescId, DescTable, Kind, TyRef};
use ryo_rt::layout::{MAX_LEN, bytes_size};
use ryo_rt::region::{Region, RegionHost};

fn table() -> (DescTable, DescId) {
    let mut b = DescBuilder::new();
    let list = b.add(
        "[int]",
        Kind::List {
            elem: TyRef::of(DescId::INT),
        },
    );
    (b.build().unwrap(), list)
}

/// The text of `pieces`, built with room for `capacity` bytes at first.
fn build(cx: &mut NativeCx<'_, '_>, capacity: usize, pieces: &[&str]) -> String {
    let descs = cx.descs();
    let mut b = StrBuilder::new(cx, &descs[DescId::STR], capacity).unwrap();
    assert!(b.is_empty());
    for p in pieces {
        b.push_str(cx, p).unwrap();
    }
    assert_eq!(b.len(), pieces.iter().map(|p| p.len()).sum::<usize>());
    let v = b.finish(cx);
    assert_eq!(v.val().count(), 1);
    v.val().str().unwrap().to_owned()
}

#[test]
fn a_text_built_of_pieces_is_their_text() {
    let (descs, _) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    assert_eq!(build(&mut cx, 0, &[]), "");
    assert_eq!(build(&mut cx, 100, &["", ""]), "");
    assert_eq!(build(&mut cx, 0, &["a", "", "ä€", "🦀"]), "aä€🦀");
    let long = "0123456789".repeat(1_000);
    assert_eq!(
        build(&mut cx, 3, &[&long, "x", &long]),
        format!("{long}x{long}")
    );
    assert_eq!(region.stats().live(), 0);
}

#[test]
fn a_block_goes_back_under_the_size_it_was_allocated_with() {
    let (descs, _) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    let desc = &descs[DescId::STR];
    let last = if cfg!(miri) { 60 } else { 600 };
    for len in (0..last).chain([4_000, 40_000]) {
        let text = "x".repeat(len);
        for capacity in [0, 1, len, len + 1, 2 * len + 40] {
            let mut b = StrBuilder::new(&mut cx, desc, capacity).unwrap();
            for piece in text.as_bytes().chunks(97) {
                b.push_str(&mut cx, core::str::from_utf8(piece).unwrap())
                    .unwrap();
            }
            let v = b.finish(&mut cx);
            assert_eq!(v.val().str(), Some(&*text));
            assert_eq!(v.val().size(), bytes_size(len));
            // Beside the same value made at once, of the same bytes.
            let same = NewObj::byte_string(&mut cx, desc, text.as_bytes()).unwrap();
            assert_eq!(
                v.val().copy_bytes().unwrap()[8..],
                same.val().copy_bytes().unwrap()[8..],
                "the header after the count, the text, and zeros to the end"
            );
            drop((v, same));
            assert_eq!(region.stats().live(), 0);
        }
    }
    // What was freed is used again: under a wrong size it would come back
    // too small, and be written past its end.
    let a = NewObj::byte_string(&mut cx, desc, &[b'a'; 40]).unwrap();
    let b = NewObj::byte_string(&mut cx, desc, &[b'b'; 40]).unwrap();
    assert_eq!(a.val().bytes().unwrap(), [b'a'; 40]);
    assert_eq!(b.val().bytes().unwrap(), [b'b'; 40]);
}

#[test]
fn a_short_text_does_not_keep_a_block_made_for_a_long_one() {
    let (descs, _) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    let desc = &descs[DescId::STR];
    // A block of its own from the system: gone once the text is finished.
    let mut b = StrBuilder::new(&mut cx, desc, 1 << 20).unwrap();
    b.push_str(&mut cx, "short").unwrap();
    assert_eq!(region.stats().large, 1);
    let v = b.finish(&mut cx);
    assert_eq!(region.stats().large, 0);
    assert_eq!(v.val().str(), Some("short"));
    drop(v);

    // Blocks that the region keeps for the next object of their size: were
    // one freed as the short text it holds, each turn would take another.
    let mut turn = || {
        let mut b = StrBuilder::new(&mut cx, desc, 20_000).unwrap();
        b.push_str(&mut cx, "short").unwrap();
        drop(b.finish(&mut cx));
    };
    turn();
    let taken = region.stats().chunk_bytes;
    for _ in 0..if cfg!(miri) { 20 } else { 1_000 } {
        turn();
    }
    let more = region.stats().chunk_bytes - taken;
    assert!(more <= 1 << 20, "{more} bytes more");
}

#[test]
fn a_known_length_takes_one_allocation() {
    let (descs, _) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    let mut b = StrBuilder::new(&mut cx, &descs[DescId::STR], 1_000).unwrap();
    for _ in 0..100 {
        b.push_str(&mut cx, "0123456789").unwrap();
    }
    let v = b.finish(&mut cx);
    assert_eq!(v.val().bytes().unwrap().len(), 1_000);
    assert_eq!(region.stats().allocated, 1);
}

#[test]
fn a_text_past_the_longest_is_refused_before_it_takes_memory() {
    let (descs, _) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    for capacity in [MAX_LEN as usize + 1, usize::MAX] {
        assert_eq!(
            StrBuilder::new(&mut cx, &descs[DescId::STR], capacity).unwrap_err(),
            WriteError::TooLong
        );
    }
    assert_eq!(region.stats().allocated, 0);
}

#[test]
fn bytes_that_may_be_no_text_go_only_into_bytes() {
    let (descs, list) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    let mut b = StrBuilder::new(&mut cx, &descs[DescId::BYTES], 0).unwrap();
    b.push_bytes(&mut cx, &[0xff, 0x00]).unwrap();
    b.push_str(&mut cx, "é").unwrap();
    let v = b.finish(&mut cx);
    assert_eq!(v.val().bytes().unwrap(), [0xff, 0x00, 0xc3, 0xa9]);
    for id in [DescId::STR, DescId::SECRET] {
        let mut b = StrBuilder::new(&mut cx, &descs[id], 4).unwrap();
        // Not even bytes that are text: the check would cost a scan, and a
        // piece can end inside a character.
        assert_eq!(b.push_bytes(&mut cx, b"a"), Err(WriteError::NotUtf8));
        b.push_str(&mut cx, "shown").unwrap();
        let v = b.finish(&mut cx);
        match id {
            DescId::STR => assert_eq!(v.val().str(), Some("shown")),
            _ => assert_eq!(v.val().reveal(), Some("shown")),
        }
    }
    for id in [DescId::INT, DescId::HTML, list] {
        assert_eq!(
            StrBuilder::new(&mut cx, &descs[id], 0).unwrap_err(),
            WriteError::WrongBody
        );
    }
}

#[test]
fn one_dropped_unfinished_gives_its_block_back() {
    let (descs, _) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    let desc = &descs[DescId::STR];
    for capacity in [0, 5, 24, 100, 5_000] {
        for text in ["", "ab", "a text longer than the smallest blocks are"] {
            let mut b = StrBuilder::new(&mut cx, desc, capacity).unwrap();
            b.push_str(&mut cx, text).unwrap();
            assert_eq!(region.stats().live(), 1);
            drop(b);
            assert_eq!(region.stats().live(), 0);
            let v = NewObj::byte_string(&mut cx, desc, b"after").unwrap();
            assert_eq!(v.val().str(), Some("after"));
        }
    }
}
