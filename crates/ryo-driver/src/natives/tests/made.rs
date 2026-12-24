//! Tables, lists and entries that are made up, most of them wrong in one way,
//! and what the tests of the real ones say of each. The names in them exist
//! nowhere else.

use super::super::{NoEntry, joined};
use super::check::{
    LASTING, VALUES, Written, forms_of, function, opaque, own_slot, signature, type_params,
    type_text, written,
};
use super::{
    COMPLETE, FIXED, Files, Table, files_wrong, fixed, lasting_missing, places_wrong,
    records_wrong, values_wrong, waits_wrong,
};
use ryo_rt::abi::{
    Args, FormType, Native, NativeCx, NativeFn, NativeSig, OpaqueType, Param, ParamForm, Pass,
    ResultForm, ResultShape, Results, Status, TypeArg, ValueOf,
};
use ryo_rt::desc::{BUILTIN_COUNT, DescBuilder, DescId, OpaqueClass};
use ryo_rt::layout::{Repr, ScalarKind, Slot};
use ryo_sig::{
    Definition, Entry, Function, Implementation, Kind, Library, Module, Type, std_library,
};
use ryo_vm::native::Record;

const REF: Param = Param::new(Slot::REF);
const T: TypeArg = TypeArg::new(0);
const INT: Slot = Slot::scalar(ScalarKind::Int);

const fn or_null(kind: ScalarKind) -> Slot {
    Slot::new(Repr::Scalar(kind), true)
}

/// A native with the signature `SIGS[N]`. Nobody calls it.
#[derive(Debug)]
struct Made<const N: usize>;

const SIGS: [NativeSig<'static>; 3] = [
    // What `ferry` and `moor` ask for.
    NativeSig::new(&[REF], ResultShape::Void),
    // What `load` asks for.
    NativeSig::new(
        &[Param::receiver(), Param::new(INT)],
        ResultShape::ReceiverAnd(ValueOf::Slot(INT)),
    ),
    // `load` with a receiver that is only lent.
    NativeSig::new(
        &[REF, Param::new(INT)],
        ResultShape::ReceiverAnd(ValueOf::Slot(INT)),
    ),
];

impl<const N: usize> Native for Made<N> {
    const SIG: NativeSig<'static> = SIGS[N];

    fn run<'r>(_: &mut NativeCx<'_, 'r>, _: &Args<'_, 'r>, _: &mut Results<'_, 'r>) -> Status {
        unreachable!("a native that is only compared")
    }
}

/// Four functions, one of them for tests only, and a type.
const HARBOUR: &str = r#"prelude harbour

type Buoy
    kind handle
    native harbour_buoy

fn ferry(name: str) -> void
    effects none
    errors none
    marks waits
    native harbour_ferry

fn moor(name: str) -> void
    effects none
    errors none
    marks test
    native harbour_moor

fn load(var crates: [str], n: int) -> int
    effects none
    errors none
    native harbour_load

fn tide(day: date) -> float
    effects none
    errors none
    prelude
"#;

fn harbour() -> Library<'static> {
    Library::parse([("harbour.sig", HARBOUR)]).expect("a library")
}

const QUAY: &str = "crates/quay/src/natives.rs";
const PIER: &str = "crates/pier/src/natives.rs";
const QUAY_LIST: &str = "crates/quay/src/expected-unbound.txt";
const PIER_LIST: &str = "crates/pier/src/expected-unbound.txt";

static FERRY: &[NativeFn] = &[NativeFn::new::<Made<0>>("harbour_ferry")];
static LOAD: &[NativeFn] = &[NativeFn::new::<Made<1>>("harbour_load")];
static LENT: &[NativeFn] = &[NativeFn::new::<Made<2>>("harbour_load")];
static BUOY: &[OpaqueType] = &[OpaqueType::new("harbour_buoy", OpaqueClass::Handle)];

/// All of [`HARBOUR`], right: two functions and the type bound, one function
/// listed.
fn right() -> Table<'static> {
    Table {
        functions: vec![(QUAY, FERRY), (PIER, LOAD)],
        types: vec![(QUAY, BUOY), (PIER, &[])],
        lists: vec![(QUAY_LIST, "harbour_moor\n"), (PIER_LIST, "")],
    }
}

/// `wrong` is one error, with all of `parts` in it.
#[track_caller]
fn says(wrong: Vec<String>, parts: &[&str]) {
    assert_eq!(wrong.len(), 1, "{wrong:#?}");
    for part in parts {
        assert!(wrong[0].contains(part), "{part:?} is not in: {}", wrong[0]);
    }
}

#[test]
fn a_right_table_has_nothing_wrong() {
    let library = harbour();
    assert_eq!(places_wrong(&library, &right()), [""; 0]);
    assert_eq!(records_wrong(&library, &right()), [""; 0]);
}

#[test]
fn an_entry_that_is_neither_bound_nor_listed() {
    let mut table = right();
    table.functions[1].1 = &[];
    says(
        places_wrong(&harbour(), &table),
        &[
            "`harbour_load`",
            "std/sig/harbour.sig:19, `fn load(var crates: [str], n: int) -> int`",
            "is not bound",
            "`FUNCTIONS`",
            "`natives.rs`",
            "`expected-unbound.txt`",
        ],
    );
    let mut table = right();
    table.types[0].1 = &[];
    says(
        places_wrong(&harbour(), &table),
        &["`harbour_buoy`", "`type Buoy`", "is not bound", "`TYPES`"],
    );
}

#[test]
fn an_entry_for_tests_has_to_be_listed_too() {
    let mut table = right();
    table.lists[0].1 = "";
    says(
        places_wrong(&harbour(), &table),
        &["`harbour_moor`", "std/sig/harbour.sig:13", "is not bound"],
    );
}

#[test]
fn a_record_without_an_entry() {
    static MISSPELT: &[NativeFn] = &[NativeFn::new::<Made<0>>("harbour_fery")];
    static UNKNOWN: &[OpaqueType] = &[OpaqueType::new("harbour_boy", OpaqueClass::Handle)];
    let mut table = right();
    table.functions.push((PIER, MISSPELT));
    says(
        places_wrong(&harbour(), &table),
        &["\"harbour_fery\" is bound", PIER, "no entry", "delete"],
    );
    let mut table = right();
    table.types[1].1 = UNKNOWN;
    says(
        places_wrong(&harbour(), &table),
        &["\"harbour_boy\" is bound", PIER, "no entry"],
    );
}

/// `tide` has a body of Ryo code, so no native can be for it.
#[test]
fn a_listed_line_without_a_native_entry() {
    for line in ["harbour_mor\n", "tide\n", "harbour_tide\n", " \n", "\n"] {
        let mut table = right();
        table.lists[1].1 = line;
        says(
            places_wrong(&harbour(), &table),
            &[
                PIER_LIST,
                &format!("{:?}", line.trim_end_matches('\n')),
                "no entry",
            ],
        );
    }
}

#[test]
fn a_bound_symbol_that_is_listed_still() {
    let mut table = right();
    table.lists[1].1 = "harbour_load\n";
    says(
        places_wrong(&harbour(), &table),
        &[
            "`harbour_load` is bound",
            PIER,
            PIER_LIST,
            "delete its line",
        ],
    );
    // Another module's list counts as well.
    let mut table = right();
    table.lists[0].1 = "harbour_load\nharbour_moor\n";
    says(
        places_wrong(&harbour(), &table),
        &[
            "`harbour_load` is bound",
            PIER,
            QUAY_LIST,
            "delete its line",
        ],
    );
    let mut table = right();
    table.lists[1].1 = "harbour_buoy\n";
    says(
        places_wrong(&harbour(), &table),
        &["`harbour_buoy` is bound", QUAY, PIER_LIST],
    );
}

#[test]
fn a_symbol_that_is_bound_or_listed_twice() {
    let mut table = right();
    table.functions.push((QUAY, LOAD));
    says(
        places_wrong(&harbour(), &table),
        &["`harbour_load` is bound 2 times", PIER, QUAY],
    );
    let mut table = right();
    table.lists[1].1 = "harbour_moor\n";
    says(
        places_wrong(&harbour(), &table),
        &["`harbour_moor` is in 2 lists", PIER_LIST, QUAY_LIST],
    );
}

#[test]
fn a_list_in_disorder() {
    let mut table = right();
    table.functions.remove(0);
    table.lists[0].1 = "harbour_moor\nharbour_ferry\n";
    let library = harbour();
    let order = &[QUAY_LIST, "\"harbour_ferry\"", "order"];
    says(places_wrong(&library, &table), order);
    table.lists[0].1 = "harbour_ferry\nharbour_moor";
    says(places_wrong(&library, &table), &[QUAY_LIST, "line feed"]);
    table.lists[0].1 = "harbour_ferry\nharbour_moor\n";
    assert_eq!(places_wrong(&library, &table), [""; 0]);
    // The same line again is out of order, and a second place.
    table.lists[0].1 = "harbour_ferry\nharbour_moor\nharbour_moor\n";
    let wrong = places_wrong(&library, &table);
    assert_eq!(wrong.len(), 2, "{wrong:#?}");
}

/// The record of a function among the types, and the other way round. The entry
/// is bound, but no program would find its native.
#[test]
fn a_record_in_the_wrong_one_of_the_two_lists() {
    static BUOY_FUNCTION: &[NativeFn] = &[NativeFn::new::<Made<0>>("harbour_buoy")];
    static FERRY_TYPE: &[OpaqueType] = &[OpaqueType::new("harbour_ferry", OpaqueClass::Handle)];
    let mut table = right();
    table.functions.push((PIER, BUOY_FUNCTION));
    table.types.remove(0);
    says(
        places_wrong(&harbour(), &table),
        &["`harbour_buoy` is a type", "`FUNCTIONS`", PIER, "`TYPES`"],
    );
    let mut table = right();
    table.functions.remove(0);
    table.types.push((PIER, FERRY_TYPE));
    says(
        places_wrong(&harbour(), &table),
        &[
            "`harbour_ferry` is a function",
            "`TYPES`",
            PIER,
            "`FUNCTIONS`",
        ],
    );
}

#[test]
fn a_record_that_does_not_fit_names_its_file_and_its_entry() {
    static FUNCTION: &[OpaqueType] = &[OpaqueType::new("harbour_buoy", OpaqueClass::Function)];
    let mut table = right();
    table.functions[1].1 = LENT;
    says(
        records_wrong(&harbour(), &table),
        &[
            "`harbour_load`",
            PIER,
            "std/sig/harbour.sig:19",
            "`var crates: [str]`",
            "not moved",
            "`NativeSig::new(&[Param::receiver(), Param::new(Slot::scalar(ScalarKind::Int))], \
             ResultShape::ReceiverAnd(ValueOf::Slot(Slot::scalar(ScalarKind::Int))))`",
        ],
    );
    // This one can be right as it is, and `Handle` in its place would show only
    // when a program starts.
    let mut table = right();
    table.types[0].1 = FUNCTION;
    let wrong = records_wrong(&harbour(), &table);
    assert!(!wrong.concat().contains("Correct the native"), "{wrong:?}");
    says(
        wrong,
        &[
            "`harbour_buoy`",
            QUAY,
            "Function",
            "`kind handle`",
            "`let` of a module",
            "line of the symbol in `LASTING`",
            "the integrator adds",
        ],
    );
    static CIPHER: &[OpaqueType] = &[OpaqueType::new("harbour_buoy", DATA)];
    table.types[0].1 = CIPHER;
    says(
        records_wrong(&harbour(), &table),
        &["`harbour_buoy`", "`kind handle`", "Correct the native"],
    );
}

/// The workspace of [`right`], beside the files that are always there.
fn files() -> (Files, Vec<&'static str>) {
    let paths = [COMPLETE, QUAY, PIER, QUAY_LIST, PIER_LIST];
    let slices = [COMPLETE, QUAY, PIER].map(str::to_owned).to_vec();
    let files = Files {
        found: paths.iter().map(|p| (*p).to_owned()).collect(),
        functions: slices.clone(),
        types: slices,
    };
    (files, vec![QUAY_LIST, PIER_LIST])
}

#[test]
fn right_files_have_nothing_wrong() {
    let (files, known) = files();
    assert_eq!(files_wrong(&files, &known, [3, 3]), [""; 0]);
}

#[test]
fn a_slice_that_a_fixed_list_leaves_out_or_has_twice() {
    let (mut files, known) = files();
    files.functions.remove(1);
    says(
        files_wrong(&files, &known, [2, 3]),
        &[QUAY, "neither `static FUNCTIONS`", FIXED[1], FIXED[0]],
    );
    files.functions = files.types.clone();
    files.types.remove(2);
    says(
        files_wrong(&files, &known, [3, 2]),
        &[PIER, "neither `static TYPES`"],
    );
    files.types = files.functions.clone();
    files.types.push(QUAY.to_owned());
    says(
        files_wrong(&files, &known, [3, 4]),
        &[QUAY, "2 times", "`static TYPES`"],
    );
    files.types = files.functions.clone();
    files.functions.push(QUAY.to_owned());
    says(
        files_wrong(&files, &known, [4, 3]),
        &[QUAY, "2 times", "`static FUNCTIONS`"],
    );
}

#[test]
fn a_slice_in_a_fixed_list_that_is_no_file() {
    let (mut files, known) = files();
    files
        .functions
        .push("crates/mole/src/natives.rs".to_owned());
    says(
        files_wrong(&files, &known, [4, 3]),
        &[
            "crates/mole/src/natives.rs",
            "`static FUNCTIONS`",
            "no such file",
        ],
    );
    files.functions.pop();
    says(
        files_wrong(&files, &known, [4, 3]),
        &[
            "`static FUNCTIONS`",
            "have 4 slices",
            "names 3",
            "full path",
        ],
    );
}

#[test]
fn a_slice_without_its_list_and_a_list_without_its_slice() {
    let (mut files, mut known) = files();
    files.found.remove(PIER_LIST);
    let wrong = files_wrong(&files, &known, [3, 3]);
    assert_eq!(wrong.len(), 2, "{wrong:#?}");
    assert!(wrong[0].contains(PIER_LIST) && wrong[0].contains("put it back"));
    known.pop();
    says(
        files_wrong(&files, &known, [3, 3]),
        &[PIER, "no `expected-unbound.txt`"],
    );
    files.found.insert(PIER_LIST.to_owned());
    says(
        files_wrong(&files, &known, [3, 3]),
        &[PIER_LIST, "`LISTS`", "add its path"],
    );
    known.push(PIER_LIST);
    files.found.remove(PIER);
    let gone = |files: &mut Vec<String>| files.retain(|f| f != PIER);
    gone(&mut files.functions);
    gone(&mut files.types);
    says(
        files_wrong(&files, &known, [2, 2]),
        &[PIER_LIST, "no `natives.rs`"],
    );
}

#[test]
fn the_paths_of_the_slices_come_from_the_source() {
    let text = "//! Its form is `static FUNCTIONS: … ];`, with ryo_no::natives::FUNCTIONS.\n\
                pub static FUNCTIONS: &[&[NativeFn]] = &[\n    \
                ryo_two_words::a::b::natives::FUNCTIONS, // not ryo_no::natives::FUNCTIONS,\n    \
                // ryo_no::natives::FUNCTIONS,\n    \
                crate::c::natives::FUNCTIONS,\n    crate::d::natives::FUNCTIONS\n];\n\
                static TYPES: &[&[OpaqueType]] = &[];\n";
    assert_eq!(
        fixed("crates/own/src/natives/mod.rs", text, "FUNCTIONS"),
        [
            "crates/ryo-two-words/src/a/b/natives.rs",
            "crates/own/src/c/natives.rs",
            "crates/own/src/d/natives.rs",
        ]
    );
    assert_eq!(fixed("crates/own/src/lib.rs", text, "TYPES"), [""; 0]);
}

/// What `records` makes of `waits`, on a library whose marks are not those of
/// the real one.
#[test]
fn a_record_takes_the_mark_of_its_entry() {
    static ALL: &[NativeFn] = &[
        NativeFn::new::<Made<1>>("harbour_load"),
        NativeFn::new::<Made<0>>("harbour_ferry"),
        NativeFn::new::<Made<0>>("harbour_moor"),
    ];
    let library = harbour();
    let records = joined(&library, ALL.iter()).expect("an entry for each");
    let got: Vec<(&str, bool)> = records.iter().map(|r| (r.symbol(), r.waits())).collect();
    assert_eq!(
        got,
        [
            ("harbour_load", false),
            ("harbour_ferry", true),
            ("harbour_moor", false),
        ]
    );
    assert_eq!(waits_wrong(&library, &records), [""; 0]);
    let sig = records[0].native().sig();
    assert_eq!(sig.params[0].pass, Pass::Move);
}

#[test]
fn a_record_that_waits_otherwise_than_its_entry() {
    let library = harbour();
    says(
        waits_wrong(&library, &[Record::new(FERRY[0], false)]),
        &["`harbour_ferry` does not wait by the table and waits by its entry"],
    );
    says(
        waits_wrong(&library, &[Record::new(LOAD[0], true)]),
        &["`harbour_load` waits by the table and does not wait by its entry"],
    );
}

/// All of the missing ones are named, and the entry of a type is none for a
/// function.
#[test]
fn records_without_an_entry_are_all_named() {
    static ALL: &[NativeFn] = &[
        NativeFn::new::<Made<0>>("harbour_wreck"),
        NativeFn::new::<Made<0>>("harbour_ferry"),
        NativeFn::new::<Made<0>>("harbour_buoy"),
        NativeFn::new::<Made<0>>("harbour_tide"),
    ];
    let error = joined(&harbour(), ALL.iter()).expect_err("three without an entry");
    let symbols = vec!["harbour_wreck", "harbour_buoy", "harbour_tide"];
    assert_eq!(error, NoEntry { symbols });
    let text = error.to_string();
    assert!(
        text.contains("harbour_wreck, harbour_buoy, harbour_tide"),
        "{text}"
    );
}

/// Linking refuses it, so it has to get there.
#[test]
fn a_symbol_that_is_there_twice_stays_there_twice() {
    let twice = FERRY.iter().chain(LOAD).chain(FERRY);
    let records = joined(&harbour(), twice).expect("an entry for each");
    let symbols: Vec<&str> = records.iter().map(Record::symbol).collect();
    assert_eq!(symbols, ["harbour_ferry", "harbour_load", "harbour_ferry"]);
}

#[test]
fn a_line_of_values_that_names_no_handle() {
    let library = harbour();
    assert_eq!(values_wrong(&library, "VALUES", &["harbour_buoy"]), [""; 0]);
    for (list, line) in [
        ("VALUES", "harbour_boy"),
        ("LASTING", "harbour_ferry"),
        ("VALUES", "Buoy"),
    ] {
        says(
            values_wrong(&library, list, &["harbour_buoy", line]),
            &[
                &format!("`{list}`"),
                &format!("{line:?}"),
                "check.rs",
                "delete the line",
            ],
        );
    }
    // Of every other kind the class is known.
    let library = Library::parse([("kinds.sig", KINDS)]).expect("a library");
    assert_eq!(values_wrong(&library, "VALUES", &["kinds_rope"]), [""; 0]);
    for line in ["kinds_chart", "kinds_cipher", "kinds_knot"] {
        says(
            values_wrong(&library, "VALUES", &["kinds_rope", line]),
            &[&format!("{line:?}"), "`kind handle`"],
        );
    }
}

/// Two functions with the mark `toplevel`, of which one gives a handle, and one
/// without it that gives another.
const KILN: &str = r#"prelude kiln

type Urn<T>
    kind handle
    native kiln_urn

type Plate
    kind handle
    native kiln_plate

type Glaze
    kind function
    native kiln_glaze

fn urn<T>(t: type<T>) -> Urn<T>
    effects none
    errors none
    marks toplevel
    native kiln_make_urn

fn glaze() -> Glaze
    effects none
    errors none
    marks toplevel waits
    native kiln_make_glaze

fn plate(u: Urn<int>) -> Plate
    effects none
    errors none
    native kiln_make_plate
"#;

#[test]
fn a_handle_of_a_toplevel_function_that_lasting_leaves_out() {
    let library = Library::parse([("kiln.sig", KILN)]).expect("a library");
    assert_eq!(lasting_missing(&library, &["kiln_urn"]), [""; 0]);
    for lasting in [&[][..], &["kiln_plate", "kiln_glaze"]] {
        says(
            lasting_missing(&library, lasting),
            &[
                "`kiln_urn`",
                "std/sig/kiln.sig:15, `fn urn<T>(t: type<T>) -> Urn<T>`",
                "class `Function`",
                "`LASTING`",
            ],
        );
    }
}

/// A type of each kind.
const KINDS: &str = r#"prelude kinds

type Rope
    kind handle
    native kinds_rope

type Chart
    kind data
    native kinds_chart

type Cipher
    kind data noencode
    native kinds_cipher

type Knot
    kind function
    native kinds_knot

type Sign
    kind data
    builtin
"#;

fn entry_of<'l>(library: &'l Library<'l>, name: &str) -> &'l Type<'l> {
    let mut types = library.modules().iter().flat_map(Module::types);
    types.find(|ty| ty.name() == name).expect("a type")
}

const DATA: OpaqueClass = OpaqueClass::Data {
    encodable: true,
    constant_time: false,
};

#[test]
fn a_class_is_that_of_the_kind() {
    let library = Library::parse([("kinds.sig", KINDS)]).expect("a library");
    let hidden = OpaqueClass::Data {
        encodable: false,
        constant_time: false,
    };
    // No entry says whether data is compared in constant time.
    let digest = OpaqueClass::Data {
        encodable: false,
        constant_time: true,
    };
    let classes = [
        OpaqueClass::Handle,
        OpaqueClass::Function,
        DATA,
        hidden,
        digest,
    ];
    for (name, symbol, fits) in [
        ("Rope", "kinds_rope", [true, false, false, false, false]),
        ("Chart", "kinds_chart", [false, false, true, false, false]),
        ("Cipher", "kinds_cipher", [false, false, false, true, true]),
        ("Knot", "kinds_knot", [false, true, false, false, false]),
    ] {
        for (class, fits) in classes.into_iter().zip(fits) {
            let got = opaque(entry_of(&library, name), &OpaqueType::new(symbol, class));
            assert_eq!(got.is_ok(), fits, "{name} {class:?}: {got:?}");
        }
    }
    let error = opaque(
        entry_of(&library, "Cipher"),
        &OpaqueType::new("kinds_cipher", DATA),
    );
    let error = error.expect_err("a class that differs");
    assert!(error.contains("`kind data noencode`"), "{error}");
    assert!(
        error.contains("OpaqueClass::Data { encodable: false, .. }"),
        "{error}"
    );
    for (name, symbol) in [("Rope", "kinds_chart"), ("Sign", "kinds_sign")] {
        let got = opaque(entry_of(&library, name), &OpaqueType::new(symbol, DATA));
        assert!(got.is_err(), "{name}");
    }
}

/// The classes that a type of the library can have that it calls a handle: only
/// `Function` for those of [`LASTING`], either for those of [`VALUES`], only
/// `Handle` for every other one (D-86(2), D-88, D-124(7)).
#[test]
fn the_classes_that_a_handle_of_the_library_can_have() {
    let library = std_library().expect("the library");
    let (mut lasting, mut either, mut handles) = (Vec::new(), Vec::new(), 0);
    for ty in library.modules().iter().flat_map(Module::types) {
        let Some(Implementation::Native { symbol }) = ty.implementation() else {
            continue;
        };
        if ty.definition() != Definition::Opaque(Kind::Handle) {
            continue;
        }
        let fits = |class| opaque(ty, &OpaqueType::new(symbol, class)).is_ok();
        match [OpaqueClass::Handle, OpaqueClass::Function].map(fits) {
            [false, true] => lasting.push(symbol),
            [true, true] => either.push(symbol),
            [true, false] => handles += 1,
            [false, false] => panic!("`{symbol}` can have no class"),
        }
        assert!(!fits(DATA), "{symbol}");
    }
    lasting.sort_unstable();
    either.sort_unstable();
    assert_eq!(lasting, LASTING);
    assert_eq!(either, VALUES);
    assert!(handles > 0);
}

/// Nothing but the start of a program would show it otherwise.
#[test]
fn a_type_whose_values_last_is_bound_as_a_handle() {
    static BOTH: &[OpaqueType] = &[
        OpaqueType::new("std_topic_types_topic", OpaqueClass::Function),
        OpaqueType::new("std_topic_types_broadcast", OpaqueClass::Handle),
    ];
    let library = std_library().expect("the library");
    let table = Table {
        types: vec![(QUAY, BOTH)],
        ..Table::default()
    };
    says(
        records_wrong(library, &table),
        &[
            "`std_topic_types_broadcast`",
            QUAY,
            "std/sig/core/topic_types.sig",
            "its class is Handle",
            "asks for OpaqueClass::Function",
            "`let` of a module",
            "`LASTING`",
            "Correct the native",
        ],
    );
}

#[test]
fn type_parameters_in_the_order_of_their_declaration() {
    let params = |text| type_params(text).expect("a list that can be read");
    assert_eq!(params("(s: str) -> str"), [""; 0]);
    assert_eq!(params("<T>(xs: [T]) -> T"), ["T"]);
    assert_eq!(params("<K: ordered, V>(v: V, k: K) -> void"), ["K", "V"]);
    assert_eq!(
        params("<In, Out, S>(f: (S, In) -> S) -> S"),
        ["In", "Out", "S"]
    );
    assert_eq!(params("(m: map<K, V>) -> void"), [""; 0]);
    for text in ["<T", "<>()", "<T,>()", "<T U>()", "<T: a b>()", "<1>()"] {
        assert!(type_params(text).is_err(), "{text}");
    }
}

#[test]
fn the_type_of_a_parameter_is_what_stands_before_its_default() {
    for (param, ty) in [
        ("s: str", "str"),
        ("fill: str = \" \"", "str"),
        ("m: { a: int, b: str } = x", "{ a: int, b: str }"),
        ("key: (() -> str)? = null", "(() -> str)?"),
        ("sep: str = \"a = b: \\\" = c\"", "str"),
        (
            "xs: [{ name: str = \"=\", n: int }] = []",
            "[{ name: str = \"=\", n: int }]",
        ),
        ("n: int(0..<10) = 5", "int(0..<10)"),
        ("headers: map<str, str> = [:]", "map<str, str>"),
        ("f: (A) -> B", "(A) -> B"),
    ] {
        assert_eq!(type_text(param).as_deref(), Ok(ty), "{param}");
    }
    for param in [
        "", "s", "s:", "s: = 1", ": str", "s str", "s: [str", "s: \"", "s: str)",
    ] {
        assert!(type_text(param).is_err(), "{param}");
    }
}

#[test]
fn what_a_type_says() {
    use FormType::{Arg, Open, Slot as Fixed};
    use Written::{Choice, Function, Type};
    let nullable = |n| Type(Arg(TypeArg::nullable(n)));
    for (text, expected) in [
        ("T", Type(Arg(T))),
        ("Out", Type(Arg(TypeArg::new(1)))),
        ("T?", nullable(0)),
        ("Out?", nullable(1)),
        ("(T)", Type(Arg(T))),
        ("(T)?", nullable(0)),
        ("(T?)", nullable(0)),
        // Built from a type parameter, and no longer one.
        ("[T]", Type(Fixed(Slot::REF))),
        ("[T]?", Type(Fixed(Slot::NULLABLE_REF))),
        ("[T?]", Type(Fixed(Slot::REF))),
        ("map<T, Out>", Type(Fixed(Slot::REF))),
        ("map<T, [Out]>?", Type(Fixed(Slot::NULLABLE_REF))),
        ("stream<T>", Type(Fixed(Slot::REF))),
        ("stream<{ a: int }>?", Type(Fixed(Slot::NULLABLE_REF))),
        ("query<Row>", Type(Fixed(Slot::REF))),
        ("{ key: T }", Type(Fixed(Slot::REF))),
        ("[(T) -> Out]", Type(Fixed(Slot::REF))),
        ("map<str, (T) -> Out>", Type(Fixed(Slot::REF))),
        ("Box<T>", Type(Open)),
        ("Box<(T) -> Out>?", Type(Open)),
        // Names that only begin like a type parameter.
        ("Tab", Type(Open)),
        ("Outer?", Type(Open)),
        ("int", Type(Fixed(INT))),
        ("int?", Type(Fixed(or_null(ScalarKind::Int)))),
        ("(int)?", Type(Fixed(or_null(ScalarKind::Int)))),
        ("duration", Type(Fixed(Slot::scalar(ScalarKind::Duration)))),
        ("str", Type(Fixed(Slot::REF))),
        ("str?", Type(Fixed(Slot::NULLABLE_REF))),
        ("integer", Type(Open)),
        ("id", Type(Open)),
        ("id<Row>", Type(Open)),
        ("streams<T>", Type(Open)),
        ("Path?", Type(Open)),
        ("web.Request", Type(Open)),
        ("Row.{ a, b }", Type(Open)),
        ("int(0..<10)", Type(Open)),
        ("str(1..)?", Type(Open)),
        ("() -> void", Function),
        ("(T) -> Out", Function),
        ("(T, (T) -> Out) -> [Out]?", Function),
        ("(T) -> (Out) -> T", Function),
        ("((T) -> Out)", Function),
        ("(str) -> bytes | str", Function),
        // Null is one of its values, so it is no block.
        ("((T) -> Out)?", Type(Fixed(Slot::NULLABLE_REF))),
        ("(((T) -> Out)?)", Type(Fixed(Slot::NULLABLE_REF))),
        ("bytes | str", Choice),
        ("Path | [str] | json", Choice),
        ("[bytes | str]", Type(Fixed(Slot::REF))),
    ] {
        assert_eq!(written(text, &["T", "Out"]), Ok(expected), "{text}");
    }
    for text in [
        "",
        "?",
        "|",
        "T |",
        "| T",
        "T Out",
        "T??",
        "[T",
        "T]",
        "(T, Out)",
        "()",
        "() ->",
        "-> T",
        "T<int>",
        "T(1)",
        "bytes | (T) -> Out",
        "((T) -> Out) | str",
        "(bytes | str)",
        "(bytes | str)?",
        "(bytes | str) | json",
        "a.",
        ".a",
        "a..b",
        "a b",
        "\"a\"",
        "1",
        "= 1",
        "a: b",
        "*T",
        "&T",
        "T!",
    ] {
        let got = written(text, &["T", "Out"]);
        assert!(got.is_err(), "{text:?}: {got:?}");
    }
}

/// The words of `own_slot` against the descriptors that every table has.
#[test]
fn the_slots_of_the_languages_own_types() {
    let table = DescBuilder::new().build().expect("a table");
    for id in 0..BUILTIN_COUNT {
        let desc = table.get(DescId(id)).expect("a type of the language");
        assert_eq!(
            own_slot(desc.name()),
            Some(desc.slot(false)),
            "{}",
            desc.name()
        );
    }
    for name in [
        "id", "Str", "map", "void", "never", "stream", "job", "null", "",
    ] {
        assert_eq!(own_slot(name), None, "{name}");
    }
}

/// One entry for each form that a parameter can have, and for each sort of
/// result.
const FORMS: &str = r#"prelude shapes

type Box<T>
    kind handle
    native shapes_box

type Size = int

fn plain<K: ordered, V>(n: int, s: str, b: Box<K>, z: Size, v: V, k: K?, vs: [V]) -> V?
    effects none
    errors none
    native shapes_plain

fn blocks<T, K>(first: (T) -> K, times: int = 3, body: () -> T) -> [{ key: K }]
    effects none
    errors none
    native shapes_blocks

fn no_block(key: (() -> str)? = null) -> Box<int>
    effects none
    errors none
    native shapes_no_block

fn by_parameter<F>(f: F, body: F) -> void
    effects none
    errors none
    native shapes_by_parameter

fn change<T>(var xs: [T], f: (T) -> bool) -> void
    effects none
    errors none
    native shapes_change

fn take<K, V>(var m: map<K, V>, k: K) -> V?
    effects none
    errors none
    native shapes_take

fn read<T>(t: type<T>, raw: str) -> T
    effects none
    errors none
    native shapes_read

fn later(j: job, delay: duration, ...job) -> void
    effects emit
    errors none
    native shapes_later

fn within<T>(...context, body: () -> T) -> T
    effects none
    errors none
    native shapes_within

fn either(name: str, body: bytes | str = "a | b") -> date
    effects none
    errors none
    native shapes_either

fn stop(code: int) -> never
    effects none
    errors none
    native shapes_stop

fn makes<T>(n: int) -> (T) -> bool
    effects none
    errors none
    native shapes_makes

fn finds<T>(s: stream<T>) -> ((T) -> bool)?
    effects none
    errors none
    native shapes_finds

fn guess(raw: str?, base: int?) -> int?
    effects none
    errors none
    native shapes_guess
"#;

/// The text and the entry of the function `name`.
fn found<'l>(library: &'l Library<'l>, name: &str) -> (&'l str, &'l Function<'l>) {
    let functions = library.modules().iter();
    functions
        .flat_map(|m| m.functions().map(move |f| (m.text(), f)))
        .find(|(_, f)| f.implementation() == Implementation::Native { symbol: name })
        .unwrap_or_else(|| panic!("no function {name}"))
}

#[test]
fn an_entry_of_each_form() {
    use FormType::{Arg, Open, Slot as Fixed};
    use ParamForm::{Block, Choice, Contexts, Job, JobArgs, Ordinary, Receiver, TypeArg as Bound};
    use ResultForm::{Never, Value, Void};
    let arg = |n| Arg(TypeArg::new(n));
    let maybe = |n| Arg(TypeArg::nullable(n));
    let scalar = |kind| Ordinary(Fixed(Slot::scalar(kind)));
    let reference = Ordinary(Fixed(Slot::REF));
    let library = Library::parse([("shapes.sig", FORMS)]).expect("a library");
    for (name, params, result) in [
        (
            "shapes_plain",
            vec![
                scalar(ScalarKind::Int),
                reference,
                Ordinary(Open),
                Ordinary(Open),
                Ordinary(arg(1)),
                Ordinary(maybe(0)),
                reference,
            ],
            Value(maybe(1)),
        ),
        (
            "shapes_blocks",
            vec![reference, scalar(ScalarKind::Int), Block],
            Value(Fixed(Slot::REF)),
        ),
        (
            "shapes_no_block",
            vec![Ordinary(Fixed(Slot::NULLABLE_REF))],
            Value(Open),
        ),
        (
            "shapes_by_parameter",
            vec![Ordinary(arg(0)), Ordinary(arg(0))],
            Void,
        ),
        ("shapes_change", vec![Receiver, Block], Void),
        (
            "shapes_take",
            vec![Receiver, Ordinary(arg(0))],
            Value(maybe(1)),
        ),
        ("shapes_read", vec![Bound, reference], Value(arg(0))),
        (
            "shapes_later",
            vec![Job, scalar(ScalarKind::Duration), JobArgs],
            Void,
        ),
        ("shapes_within", vec![Contexts, Block], Value(arg(0))),
        (
            "shapes_either",
            vec![reference, Choice],
            Value(Fixed(Slot::scalar(ScalarKind::Date))),
        ),
        ("shapes_stop", vec![scalar(ScalarKind::Int)], Never),
        // What the function gives may be null or not; the function is not.
        (
            "shapes_makes",
            vec![scalar(ScalarKind::Int)],
            Value(Fixed(Slot::REF)),
        ),
        (
            "shapes_finds",
            vec![reference],
            Value(Fixed(Slot::NULLABLE_REF)),
        ),
        (
            "shapes_guess",
            vec![
                Ordinary(Fixed(Slot::NULLABLE_REF)),
                Ordinary(Fixed(or_null(ScalarKind::Int))),
            ],
            Value(Fixed(or_null(ScalarKind::Int))),
        ),
    ] {
        let (text, entry) = found(&library, name);
        assert_eq!(forms_of(text, entry), Ok((params, result)), "{name}");
    }
}

/// Entries of the library whose form is easily read wrongly.
#[test]
fn entries_of_the_library_that_are_easily_read_wrongly() {
    let library = std_library().expect("the library");
    let int = Param::new(INT);
    let key = Param::of(T);
    let changed = ResultShape::Receiver;
    let gives = |of| ResultShape::ReceiverAnd(ValueOf::Arg(of));
    let list = ResultShape::Value(Slot::REF);
    let duration = Param::new(Slot::scalar(ScalarKind::Duration));
    // The slot of a plain enum with two cases, such as `Sort`.
    let sort = Param::new(Slot::scalar(ScalarKind::Enum { cases: 2 }));
    for (symbol, params, result) in [
        // The function is last, and may be null: no block.
        (
            "std_web_limits_rate",
            vec![int, duration, Param::new(Slot::NULLABLE_REF)],
            list,
        ),
        // The function is not last: no block.
        ("std_coll_sorted_by", vec![REF, REF, sort], list),
        (
            "std_coll_sort_by",
            vec![Param::receiver(), REF, sort],
            changed,
        ),
        // A type parameter stands for a function: no block.
        ("std_test_doubles_stub", vec![key, key], ResultShape::Void),
        ("std_coll_push", vec![Param::receiver(), key], changed),
        ("std_coll_remove_at", vec![Param::receiver(), int], gives(T)),
        (
            "std_coll_pop",
            vec![Param::receiver()],
            gives(TypeArg::nullable(0)),
        ),
        // `V?` is the second type parameter.
        (
            "std_coll_remove",
            vec![Param::receiver(), key],
            gives(TypeArg::nullable(1)),
        ),
        (
            "std_coll_parallel_map",
            vec![REF, int, Param::block()],
            list,
        ),
        // Two types, and nothing else.
        ("std_topics_topic", vec![], list),
        (
            "std_jobs_app_enqueue_in",
            vec![Param::job(), duration, Param::job_args()],
            ResultShape::Void,
        ),
        (
            "std_context_with_context",
            vec![Param::contexts(), Param::block()],
            ResultShape::Arg(T),
        ),
        ("std_crypto_hmac_sha256", vec![REF, Param::choice()], list),
        (
            "std_sockets_fold",
            vec![REF, Param::of(TypeArg::new(2)), Param::block()],
            ResultShape::Arg(TypeArg::new(2)),
        ),
    ] {
        let (text, entry) = found(library, symbol);
        let sig = NativeSig::new(&params, result);
        assert_eq!(signature(text, entry, &sig), Ok(()), "{symbol}");
    }
    // And `rate` as a block would read a null pointer.
    let (text, entry) = found(library, "std_web_limits_rate");
    let params = [int, duration, Param::block()];
    let error = signature(text, entry, &NativeSig::new(&params, list));
    let error = error.expect_err("a slot without null");
    assert!(error.contains("`key: (() -> str)? = null`"), "{error}");
    assert!(error.contains("Param::new(Slot::NULLABLE_REF)"), "{error}");
    // A stream is a reference in every program.
    let (text, entry) = found(library, "std_streams_take");
    let error = signature(text, entry, &NativeSig::new(&[int, int], list));
    let error = error.expect_err("a number for a stream");
    assert!(error.contains("`s: stream<T>`"), "{error}");
    assert!(error.contains("Param::new(Slot::REF), "), "{error}");
}

/// The signatures of the first natives to be bound after this table, those of
/// streams and of `json`.
#[test]
fn the_natives_that_come_next_fit() {
    let library = std_library().expect("the library");
    let int = Param::new(INT);
    let stream = ResultShape::Value(Slot::REF);
    let maybe = ResultShape::Value(Slot::NULLABLE_REF);
    for (symbol, params, result) in [
        ("std_stream_stream", vec![Param::block()], stream),
        ("std_streams_map", vec![REF, Param::block()], stream),
        ("std_streams_filter", vec![REF, Param::block()], stream),
        ("std_streams_take", vec![REF, int], stream),
        ("std_streams_merge", vec![REF, REF], stream),
        ("std_streams_collect", vec![REF], stream),
        (
            "std_streams_send",
            vec![REF, Param::of(T)],
            ResultShape::Void,
        ),
        ("std_json_parse_json", vec![REF], stream),
        ("std_json_to_json", vec![Param::of(T)], stream),
        ("std_json_decode", vec![REF], ResultShape::Arg(T)),
        ("std_json_text", vec![REF], stream),
        ("std_json_get", vec![REF, REF], maybe),
        ("std_json_at", vec![REF, int], maybe),
        ("std_json_as_str", vec![REF], maybe),
        ("std_json_as_list", vec![REF], maybe),
        ("std_json_as_map", vec![REF], maybe),
        (
            "std_json_as_int",
            vec![REF],
            ResultShape::Value(or_null(ScalarKind::Int)),
        ),
        (
            "std_json_as_decimal",
            vec![REF],
            ResultShape::Value(or_null(ScalarKind::Decimal)),
        ),
        (
            "std_json_as_bool",
            vec![REF],
            ResultShape::Value(or_null(ScalarKind::Bool)),
        ),
    ] {
        let (text, entry) = found(library, symbol);
        let sig = NativeSig::new(&params, result);
        assert_eq!(signature(text, entry, &sig), Ok(()), "{symbol}");
    }
}

/// Each native function of the library can be read. A native made to its forms
/// fits, and one that differs in one place does not.
#[test]
fn every_entry_of_the_library_is_read_and_held() {
    let library = std_library().expect("the library");
    let other = |arg: TypeArg| match arg.is_nullable() {
        true => TypeArg::new(arg.index() as u8),
        false => TypeArg::nullable(arg.index() as u8),
    };
    let mut count = 0;
    for (module, entry) in (library.modules().iter())
        .flat_map(|m| m.entries().iter().map(move |e| (m, e)))
        .filter(|(_, e)| matches!(e.implementation(), Some(Implementation::Native { .. })))
    {
        let Entry::Function(entry) = entry else {
            continue;
        };
        count += 1;
        let name = entry.full_name();
        let (forms, result) = forms_of(module.text(), entry)
            .unwrap_or_else(|e| panic!("{}: `{name}`: {e}", module.file()));
        let taken: Vec<_> = (forms.iter())
            .filter(|f| **f != ParamForm::TypeArg)
            .collect();
        let params = taken.iter().map(|f| f.param().unwrap_or(REF));
        let params: Vec<Param> = params.collect();
        let updating = forms.first() == Some(&ParamForm::Receiver);
        let shape = result.shape(updating).unwrap_or(match updating {
            true => ResultShape::ReceiverAnd(ValueOf::Slot(Slot::REF)),
            false => ResultShape::Value(Slot::REF),
        });
        let fits = |params: &[Param], shape| {
            let sig = NativeSig::new(params, shape);
            signature(module.text(), entry, &sig).is_ok()
        };
        assert!(fits(&params, shape), "{name}");

        let more = [&params[..], &[REF]].concat();
        assert!(!fits(&more, shape), "{name}: one parameter more");
        if let Some((_, fewer)) = params.split_last() {
            assert!(!fits(fewer, shape), "{name}: one parameter less");
        }
        for i in 0..params.len() {
            let with = |param| {
                let mut params = params.clone();
                params[i] = param;
                fits(&params, shape)
            };
            let param = params[i];
            let passed_otherwise = match (param.pass, param.type_arg()) {
                (Pass::Borrow, None) => Param::moved(param.slot),
                (Pass::Borrow, Some(arg)) => Param::moved_of(arg),
                (Pass::Move, None) => Param::new(param.slot),
                (Pass::Move, Some(arg)) => Param::of(arg),
            };
            assert!(!with(passed_otherwise), "{name}: the pass of parameter {i}");
            if let ParamForm::Ordinary(FormType::Slot(slot)) = taken[i] {
                let null = Slot::new(slot.repr, !slot.nullable);
                assert!(!with(Param::new(null)), "{name}: parameter {i}, null");
                let of_two = Slot::scalar(ScalarKind::Enum { cases: 2 });
                assert!(!with(Param::new(of_two)), "{name}: the slot of {i}");
            }
            match param.type_arg() {
                None => assert!(!with(Param::of(T)), "{name}: parameter {i} of `T`"),
                Some(arg) => {
                    let next = TypeArg::new(arg.index() as u8 + 1);
                    assert!(!with(REF), "{name}: parameter {i} of a fixed type");
                    assert!(!with(Param::of(other(arg))), "{name}: parameter {i}, null");
                    assert!(!with(Param::of(next)), "{name}: parameter {i}, the next");
                }
            }
        }
        for wrong in [
            ResultShape::Void,
            ResultShape::Never,
            ResultShape::Receiver,
            ResultShape::Value(Slot::REF),
            ResultShape::ReceiverAnd(ValueOf::Slot(Slot::REF)),
            ResultShape::Arg(TypeArg::new(7)),
            ResultShape::ReceiverAnd(ValueOf::Arg(TypeArg::new(7))),
        ] {
            assert!(wrong == shape || !fits(&params, wrong), "{name}: {wrong:?}");
        }
    }
    // As many as there are when this is written, or more: none was passed over.
    assert!(count >= 250, "{count} native functions");
}

/// The error of each way in which a record can miss its entry: it names the
/// parameter as the entry writes it, and the signature that is asked for.
#[test]
fn the_error_of_a_misfit_says_what_to_write() {
    let library = Library::parse([("shapes.sig", FORMS)]).expect("a library");
    let says = |symbol, params: &[Param], result, parts: &[&str]| {
        let (text, entry) = found(&library, symbol);
        let error = signature(text, entry, &NativeSig::new(params, result));
        let error = error.expect_err(symbol);
        for part in parts {
            assert!(error.contains(part), "{part:?} is not in: {error}");
        }
    };
    let value = ResultShape::Value(Slot::REF);
    // A type argument is not among the native's parameters: they are numbered
    // without it.
    let int = Param::new(INT);
    says(
        "shapes_read",
        &[int],
        ResultShape::Arg(T),
        &[
            "parameter 0 ",
            "`raw: str`",
            "`NativeSig::new(&[Param::new(Slot::REF)], ResultShape::Arg(TypeArg::new(0)))`",
        ],
    );
    says(
        "shapes_read",
        &[REF, REF],
        ResultShape::Arg(T),
        &["2 native parameters for 1"],
    );
    says(
        "shapes_take",
        &[REF, Param::of(T)],
        ResultShape::ReceiverAnd(ValueOf::Arg(TypeArg::nullable(1))),
        &["`var m: map<K, V>`", "not moved", "Param::receiver()"],
    );
    says(
        "shapes_take",
        &[Param::receiver(), Param::of(T)],
        ResultShape::Arg(TypeArg::nullable(1)),
        &[
            "result",
            "ResultShape::ReceiverAnd(ValueOf::Arg(TypeArg::nullable(1)))",
        ],
    );
    says(
        "shapes_change",
        &[Param::receiver(), Param::block()],
        ResultShape::Void,
        &["result", "ResultShape::Receiver)`"],
    );
    says(
        "shapes_blocks",
        &[REF, int, Param::of(T)],
        value,
        &["`body: () -> T`", "Param::block()"],
    );
    says(
        "shapes_plain",
        &[
            int,
            REF,
            REF,
            int,
            Param::of(T),
            Param::of(TypeArg::nullable(0)),
            REF,
        ],
        ResultShape::Arg(TypeArg::nullable(1)),
        &[
            "`v: V`",
            "Param::new(/* the slot of `Box<K>` */)",
            "Param::new(/* the slot of `Size` */)",
            "Param::of(TypeArg::new(1))",
            "Param::of(TypeArg::nullable(0))",
        ],
    );
    says(
        "shapes_later",
        &[REF],
        ResultShape::Void,
        &[
            "1 native parameters for 3",
            "&[Param::job(), ",
            ", Param::job_args()]",
        ],
    );
    says(
        "shapes_within",
        &[Param::moved(Slot::REF), REF],
        ResultShape::Arg(T),
        &["`...context`", "not borrowed", "Param::contexts()"],
    );
    says(
        "shapes_either",
        &[REF, Param::new(Slot::NULLABLE_REF)],
        ResultShape::Value(Slot::scalar(ScalarKind::Date)),
        &["`body: bytes | str = \"a | b\"`", "Param::choice()"],
    );
    says(
        "shapes_stop",
        &[int],
        ResultShape::Void,
        &["ResultShape::Never"],
    );
    says(
        "shapes_no_block",
        &[Param::new(Slot::NULLABLE_REF)],
        ResultShape::Void,
        &["ResultShape::Value(/* the slot of `Box<int>` */)"],
    );
    // A slot with null and one without are written in two ways.
    let null_int = "Slot::new(Repr::Scalar(ScalarKind::Int), true)";
    let guess = [
        Param::new(Slot::NULLABLE_REF),
        Param::new(or_null(ScalarKind::Int)),
    ];
    let asked = format!(
        "`NativeSig::new(&[Param::new(Slot::NULLABLE_REF), Param::new({null_int})], \
         ResultShape::Value({null_int}))`"
    );
    says("shapes_guess", &guess, ResultShape::Value(INT), &[&asked]);
    says(
        "shapes_guess",
        &[guess[0], int],
        ResultShape::Value(or_null(ScalarKind::Int)),
        &["`base: int?`", &asked],
    );
    says(
        "shapes_makes",
        &[int],
        ResultShape::Value(Slot::NULLABLE_REF),
        &["&[Param::new(Slot::scalar(ScalarKind::Int))], ResultShape::Value(Slot::REF))`"],
    );
}

/// A symbol is compared before anything else.
#[test]
fn a_record_is_held_against_its_own_entry() {
    let library = harbour();
    let (text, ferry) = found(&library, "harbour_ferry");
    assert_eq!(function(text, ferry, &FERRY[0]), Ok(()));
    let error = function(text, ferry, &LOAD[0]).expect_err("the native of another");
    assert!(
        error.contains("`ferry`") && error.contains("`harbour_load`"),
        "{error}"
    );
}

/// An entry whose text gives forms in an order that no native can have is an
/// error of the entry, whatever the native.
#[test]
fn an_entry_with_a_form_out_of_its_place() {
    let text = "prelude odd\n\nfn first(x: bytes | str) -> void\n    effects none\n    \
                errors none\n    native odd_first\n";
    let module = ryo_sig::parse("odd.sig", text).expect("a file whose order nobody has checked");
    let entry = module.functions().next().expect("a function");
    let error = signature(text, entry, &NativeSig::new(&[REF], ResultShape::Void));
    let error = error.expect_err("a choice in the first place");
    assert!(error.contains("`x: bytes | str`"), "{error}");
}
