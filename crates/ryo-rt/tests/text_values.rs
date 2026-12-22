//! Runtime values made from texts and bytes: `str`, `[str]`, `Match`,
//! `[Match]` (§26.4) and `bytes` (§26.6), in a region of their own
//! (T-RT-05).

#![forbid(unsafe_code)]

use ryo_rt::abi::{FaultKind, Item, NativeCx, Owned, Val};
use ryo_rt::bytes;
use ryo_rt::desc::{DescBuilder, DescId, DescTable, FieldDecl, Kind, TyRef};
use ryo_rt::layout::Scalar;
use ryo_rt::region::{Region, RegionHost};
use ryo_rt::text::value::{MatchType, new_match, new_matches, new_str, new_strs, same_or_new};
use ryo_rt::text::{self, Pattern};

struct Ids {
    strs: DescId,
    a_match: DescId,
    matches: DescId,
    /// Records that are not a `Match`.
    others: [DescId; 2],
}

fn table() -> (DescTable, Ids) {
    let mut b = DescBuilder::new();
    let list = |elem| Kind::List { elem };
    let record = |fields: Vec<FieldDecl>| Kind::Record {
        fields: fields.into(),
        row_of: None,
    };
    let (str, int) = (TyRef::of(DescId::STR), TyRef::of(DescId::INT));
    let strs = b.add("[str]", list(str));
    let groups = b.add("[str?]", list(TyRef::nullable(DescId::STR)));
    // The order is not that of §26.4: fields are found by their names.
    let a_match = b.add(
        "Match",
        record(vec![
            FieldDecl::new("groups", TyRef::of(groups)),
            FieldDecl::new("end", int),
            FieldDecl::new("text", str),
            FieldDecl::new("start", int),
        ]),
    );
    let matches = b.add("[Match]", list(TyRef::of(a_match)));
    let unfinished = b.add("A", record(vec![FieldDecl::new("text", str)]));
    let no_list = b.add(
        "B",
        record(vec![
            FieldDecl::new("text", str),
            FieldDecl::new("start", int),
            FieldDecl::new("end", int),
            FieldDecl::new("groups", str),
        ]),
    );
    let ids = Ids {
        strs,
        a_match,
        matches,
        others: [unfinished, no_list],
    };
    (b.build().unwrap(), ids)
}

/// Runs `test` with a call's context, and checks that everything it made
/// was given back.
fn with(test: impl for<'c, 'r> Fn(&mut NativeCx<'c, 'r>, &'r DescTable, &Ids)) {
    let (descs, ids) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    test(&mut host.cx(), &descs, &ids);
    assert_eq!(region.stats().live(), 0, "every count was given back");
}

/// The elements of a list of texts, some of them `null`.
fn texts(list: Val<'_>) -> Vec<Option<String>> {
    (0..list.list_len().unwrap())
        .map(|i| match list.list_get(i).unwrap() {
            Item::Null => None,
            Item::Obj(s) => Some(s.str().unwrap().to_owned()),
            item => panic!("not a str?: {item:?}"),
        })
        .collect()
}

/// The fields of a `Match`, in the order of §26.4.
fn read(m: Val<'_>) -> (String, i64, i64, Vec<Option<String>>) {
    let int = |i| match m.field(i).unwrap() {
        Item::Scalar(Scalar::Int(n)) => n,
        item => panic!("not an int: {item:?}"),
    };
    let object = |i| match m.field(i).unwrap() {
        Item::Obj(v) => v,
        item => panic!("not an object: {item:?}"),
    };
    (
        object(2).str().unwrap().to_owned(),
        int(3),
        int(1),
        texts(object(0)),
    )
}

fn some(s: &str) -> Option<String> {
    Some(s.to_owned())
}

#[test]
fn a_new_str_holds_the_text_6_7_1() {
    with(|cx, _, _| {
        for s in ["", "a", "é€😀\0", &"x".repeat(10_000)] {
            let v = new_str(cx, s).unwrap();
            assert_eq!(v.val().str(), Some(s));
            assert_eq!(v.val().desc().id(), DescId::STR);
        }
    });
}

#[test]
fn new_bytes_hold_the_bytes_6_9_1() {
    with(|cx, _, _| {
        for b in [&b""[..], b"\0\xFF", &[7; 5000]] {
            let v = bytes::value::new_bytes(cx, b).unwrap();
            assert_eq!(v.val().bytes(), Some(b));
            assert_eq!(v.val().desc().id(), DescId::BYTES);
        }
    });
}

#[test]
fn a_result_that_is_the_whole_text_is_shared_26_4() {
    with(|cx, _, _| {
        let whole = new_str(cx, "abc").unwrap();
        let s = whole.val().str().unwrap();
        let same = same_or_new(cx, &whole, text::trim(s)).unwrap();
        assert!(same.val().ptr_eq(whole.val()));
        let same = same_or_new(cx, &whole, &text::lower(s).unwrap()).unwrap();
        assert!(same.val().ptr_eq(whole.val()));
        // A part, or an equal text from elsewhere, is a new one.
        for other in [text::take(s, 2).unwrap(), text::skip(s, 1).unwrap(), "abc"] {
            let v = same_or_new(cx, &whole, other).unwrap();
            assert!(!v.val().ptr_eq(whole.val()));
            assert_eq!(v.val().str(), Some(other));
        }
    });
}

#[test]
fn a_range_of_all_bytes_is_shared_7_6_6() {
    with(|cx, _, _| {
        let whole = bytes::value::new_bytes(cx, b"abc").unwrap();
        let b = whole.val().bytes().unwrap();
        let all = bytes::range(b, 0, 2).unwrap();
        let v = bytes::value::same_or_new(cx, &whole, all).unwrap();
        assert!(v.val().ptr_eq(whole.val()));
        let some = bytes::range_before(b, 0, 2).unwrap();
        let v = bytes::value::same_or_new(cx, &whole, some).unwrap();
        assert_eq!(v.val().bytes(), Some(&b"ab"[..]));
    });
}

#[test]
fn a_list_of_texts_26_4() {
    with(|cx, descs, ids| {
        let strs = &descs[ids.strs];
        let split = new_strs(cx, strs, text::split("a,,é", ",").unwrap()).unwrap();
        assert_eq!(texts(split.val()), [some("a"), some(""), some("é")]);
        let lines = new_strs(cx, strs, text::lines("a\nb\n")).unwrap();
        assert_eq!(texts(lines.val()), [some("a"), some("b")]);
        let chars = new_strs(cx, strs, text::chars("é😀")).unwrap();
        assert_eq!(texts(chars.val()), [some("é"), some("😀")]);
        let none = new_strs(cx, strs, text::lines("")).unwrap();
        assert_eq!(none.val().list_len(), Some(0));
    });
}

#[test]
fn a_match_has_the_four_fields_26_4() {
    let p = Pattern::new("(é+)(x)?").unwrap();
    with(|cx, descs, ids| {
        let ty = MatchType::new(descs, &descs[ids.a_match]).unwrap();
        let m = new_match(cx, &ty, &p.find("aéé-").unwrap()).unwrap();
        assert_eq!(
            read(m.val()),
            ("éé".to_owned(), 1, 3, vec![some("éé"), None])
        );
    });
}

#[test]
fn a_list_of_matches_26_4() {
    let p = Pattern::new(r"(\d)|-").unwrap();
    with(|cx, descs, ids| {
        let ty = MatchType::new(descs, &descs[ids.a_match]).unwrap();
        let list = &descs[ids.matches];
        let found = new_matches(cx, list, &ty, p.find_all("€1-2")).unwrap();
        let found = found.val();
        let read: Vec<_> = (0..found.list_len().unwrap())
            .map(|i| match found.list_get(i).unwrap() {
                Item::Obj(m) => read(m),
                item => panic!("not a Match: {item:?}"),
            })
            .collect();
        let expected = [
            ("1".to_owned(), 1, 2, vec![some("1")]),
            ("-".to_owned(), 2, 3, vec![None]),
            ("2".to_owned(), 3, 4, vec![some("2")]),
        ];
        assert_eq!(read, expected);
        let none = new_matches(cx, list, &ty, p.find_all("abc")).unwrap();
        assert_eq!(none.val().list_len(), Some(0));
    });
}

#[test]
fn a_descriptor_that_is_no_match_is_refused_26_4() {
    with(|_, descs, ids| {
        for id in ids.others.iter().chain([&ids.strs, &DescId::STR]) {
            assert!(MatchType::new(descs, &descs[*id]).is_none());
        }
    });
}

#[test]
#[cfg_attr(miri, ignore = "takes gigabytes there")]
fn a_value_past_the_limit_is_refused_1_4() {
    with(|cx, _, _| {
        // One byte too long: zeros that are never read cost little.
        let long = vec![0; 1 << 31];
        let made = bytes::value::new_bytes(cx, &long);
        assert_eq!(made.err().map(|f| f.kind), Some(FaultKind::Overflow));
    });
}

#[test]
fn a_wrong_type_is_internal_and_leaves_nothing_9_3() {
    with(|cx, descs, ids| {
        let kind = |r: Result<Owned<'_>, ryo_rt::abi::Fault>| r.err().map(|f| f.kind);
        let internal = Some(FaultKind::Internal);
        let texts = || text::chars("abc");
        // Not a list, and a list of something else.
        assert_eq!(kind(new_strs(cx, &descs[ids.a_match], texts())), internal);
        assert_eq!(kind(new_strs(cx, &descs[ids.matches], texts())), internal);
        let ty = MatchType::new(descs, &descs[ids.a_match]).unwrap();
        let p = Pattern::new("(b)").unwrap();
        let found = new_matches(cx, &descs[ids.strs], &ty, p.find_all("abab"));
        assert_eq!(kind(found), internal);
    });
}
