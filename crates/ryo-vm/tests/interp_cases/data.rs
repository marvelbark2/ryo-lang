//! Records, enums, errors, lists and maps: making, reading, changing and
//! walking through them.

use ryo_ir::image::ConstValue;
use ryo_ir::lir::id::TypeId;
use ryo_ir::lir::ty::{FieldDecl, Kind, TyRef};

use super::{Case, Kit, small_with};

pub fn cases() -> Vec<Case> {
    let mut all = vec![objects(), lists(), maps(), fields(), null_fields()];
    all.extend(updates());
    all.extend(kept());
    all.extend(exchanges());
    all.extend(elements());
    all.push(append());
    all.push(one_object());
    all.extend(sums());
    all.extend(errors());
    all.extend(walks());
    all
}

/// A kit with `$row`, a record of `pair: pair`, `tags: [str]`,
/// `counts: map<str, int>`, `note?: str`, `spare: pair?` and `shape: shape`;
/// the enum `$shape` with the cases `$shape.dot` without fields and
/// `$shape.box` with `side: int` and `label?: str`; and `$rows`, a list of
/// rows.
fn world(name: &str) -> Kit {
    let mut kit = Kit::new(name);
    let side = FieldDecl::new("side", TypeId::INT);
    let label = FieldDecl::optional("label", TypeId::STR);
    let shape = kit.sum("shape", &[("dot", &[]), ("box", &[side, label])]);
    let [pair, strs, counts] = ["$pair", "$strs", "$counts"].map(|t| kit.ty_ref(t));
    let row = kit.record(
        "row",
        &[
            FieldDecl::new("pair", pair),
            FieldDecl::new("tags", strs),
            FieldDecl::new("counts", counts),
            FieldDecl::optional("note", TypeId::STR),
            FieldDecl::new("spare", pair.or_null()),
            FieldDecl::new("shape", shape),
        ],
    );
    let elem = TyRef::of(row);
    kit.ty("rows", Kind::List { elem });
    kit.constant("null", TyRef::nullable(TypeId::STR), ConstValue::Null);
    kit.constant("no_pair", pair.or_null(), ConstValue::Null);
    kit.object("ann", "$pair", "$\"ann\", $1");
    kit.object("bob", "$pair", "$\"bob\", $2");
    kit.object("some_ann", "$pair?", "$\"ann\", $1");
    kit.list("none", "$strs", "");
    kit.list("ab", "$strs", "$\"a\", $\"b\"");
    kit.map("empty", "$counts", "");
    kit.map("ages", "$counts", "$\"a\", $1, $\"b\", $2");
    kit.object("dot", "$shape.dot", "");
    kit.object("box3", "$shape.box", "$3, -");
    kit.object("box4", "$shape.box", "$4, $\"four\"");
    kit.object("plain", "$row", "$ann, $ab, $ages, -, $no_pair, $dot");
    kit.object(
        "full",
        "$row",
        "$bob, $none, $empty, $\"n\", $some_ann, $box4",
    );
    kit.list("rows2", "$rows", "$plain, $full");
    kit
}

/// `new_object` with fields that are there, are absent, and are those of
/// another object.
fn objects() -> Case {
    let mut kit = world("new_object");
    kit.code(
        "fn $it function @1:0 direct ($row borrow, $str borrow) -> ($row)
          r0: ref $row
          r1: ref $str
          r2: own $strs
          r3: own $row
          r4: own $str
        b0:
          r4 = retain r1
          r2 = new_list (r4)
          r3 = new_object $row, {r0.0, r2, r0.2, r0.3, r0.4, r0.5}
          return (r3)",
    );
    kit.list("z", "$strs", "$\"z\"");
    kit.object("plain2", "$row", "$ann, $z, $ages, -, $no_pair, $dot");
    kit.object(
        "full2",
        "$row",
        "$bob, $z, $empty, $\"n\", $some_ann, $box4",
    );
    kit.run("an absent field stays absent", "$plain, $\"z\" => $plain2");
    kit.run("every field is there", "$full, $\"z\" => $full2");
    kit.code(
        "fn $absent function @2:0 direct () -> ($shape.box)
          r0: $int
          r1: own $shape.box
        b0:
          r0 = const $3
          r1 = new_object $shape.box, {r0, absent}
          return (r1)",
    );
    kit.finish()
}

/// `new_list` of nothing, of values and of objects.
fn lists() -> Case {
    let mut kit = Kit::new("new_list");
    let ints = kit.ty_ref("$int");
    kit.ty(
        "maybe",
        Kind::List {
            elem: ints.or_null(),
        },
    );
    kit.constant("null", ints.or_null(), ConstValue::Null);
    kit.constant("one", ints.or_null(), ConstValue::Int(1));
    kit.code(
        "fn $it function @1:0 direct ($int? borrow, $int? borrow) -> ($maybe)
          r0: $int?
          r1: $int?
          r2: own $maybe
          r3: own $strs
          r4: ref $str
          r5: own $str
          r6: own $str
        b0:
          r3 = new_list ()
          release r3
          r4 = const $\"x\"
          r5 = retain r4
          r6 = retain r4
          r3 = new_list (r5, r6)
          release r3
          r2 = new_list (r0, r1, r0)
          return (r2)",
    );
    kit.list("ones", "$maybe", "$one, $null, $one");
    kit.run("with a null in it", "$1, $null => $ones");
    kit.finish()
}

/// `new_map`: of two entries with one key the later stays, and the order is
/// that of the keys.
fn maps() -> Case {
    let mut kit = Kit::new("new_map");
    kit.code(
        "fn $it function @1:0 direct ($str move, $str move) -> ($counts)
          r0: own $str
          r1: own $str
          r2: own $counts
          r3: own $str
          r4: $int
          r5: $int
          r6: $int
        b0:
          r2 = new_map {}
          release r2
          r3 = retain r0
          r4 = const $1
          r5 = const $2
          r6 = const $3
          r2 = new_map {r0: r4, r1: r5, r3: r6}
          return (r2)",
    );
    kit.map("two", "$counts", "$\"a\", $2, $\"b\", $3");
    kit.map("one", "$counts", "$\"a\", $3");
    kit.run("two keys", "$\"b\", $\"a\" => $two");
    kit.run("one key", "$\"a\", $\"a\" => $one");
    kit.finish()
}

/// `field_get` and `field_present`.
fn fields() -> Case {
    let mut kit = world("field_get");
    kit.code(
        "fn $it function @1:0 direct ($row borrow) -> ($str)
          r0: ref $row
          r1: ref $pair
          r2: $int
          r3: ref $str?
          r4: ref $pair?
          r5: $bool
          r6: $bool
          r7: own $str
          r8: $bool
        b0:
          r1 = field_get r0, .0
          r2 = field_get r1, .1
          r3 = field_get r0, .3
          r5 = is_null r3
          r8 = field_present r0, .3
          r4 = field_get r0, .4
          r6 = is_null r4
          r7 = text_build [r2, $\" \", r5, $\" \", r8, $\" \", r6] @2:3
          return (r7)",
    );
    kit.run(
        "an absent field reads as null",
        "$plain => $\"1 true false true\"",
    );
    kit.run("every field is there", "$full => $\"2 false true false\"");
    kit.finish()
}

/// An optional field of a nullable type can be there and be null, which is not
/// the same as absent: it stays what it is where an object is copied, and is
/// there after `store` and `exchange` put a null into it.
fn null_fields() -> Case {
    let mut kit = Kit::new("null fields");
    let [int, str] = ["$int?", "$str?"].map(|t| kit.ty_ref(t));
    kit.record(
        "opt",
        &[FieldDecl::optional("n", int), FieldDecl::optional("s", str)],
    );
    kit.constant("no_n", int, ConstValue::Null);
    kit.constant("no_s", str, ConstValue::Null);
    kit.code(
        "fn $it function @1:0 direct ($opt borrow) -> ($str)
          r0: ref $opt
          r1: own $opt
          r2: $bool
          r3: $bool
          r4: $int?
          r5: $bool
          r6: ref(r1) $str?
          r7: $bool
          r8: own $str
          r9: own $str
          r10: $int?
          r11: ref $str?
          r12: own $str?
          r13: own $str?
          r14: $int?
        b0:
          r1 = new_object $opt, {r0.0, r0.1}
          r2 = field_present r1, .0
          r3 = field_present r1, .1
          r4 = field_get r1, .0
          r5 = is_null r4
          r6 = field_get r1, .1
          r7 = is_null r6
          r8 = text_build [r2, $\" \", r5, $\" / \", r3, $\" \", r7] @2:1
          set_absent r1, .0 @2:2
          set_absent r1, .1 @2:3
          r2 = field_present r1, .0
          r3 = field_present r1, .1
          r9 = text_build [r8, $\" - \", r2, $\" \", r3] @2:4
          release r8
          r10 = const $no_n
          store r1, .0, r10 @2:5
          r11 = const $no_s
          r12 = retain r11
          r13 = exchange r1, .1, r12 @2:6
          release r13
          r2 = field_present r1, .0
          r3 = field_present r1, .1
          r14 = field_get r1, .0
          r5 = is_null r14
          r8 = text_build [r9, $\" - \", r2, $\" \", r5, $\" / \", r3] @2:7
          release r9
          release r1
          return (r8)",
    );
    kit.object("absent", "$opt", "-, -");
    kit.object("nulls", "$opt", "$no_n, $no_s");
    kit.constant("some_n", int, ConstValue::Int(1));
    kit.constant("some_s", str, ConstValue::Str("x".into()));
    kit.object("both", "$opt", "$some_n, $some_s");
    for (about, of, copied) in [
        ("absent", "$absent", "false true / false true"),
        ("there and null", "$nulls", "true true / true true"),
        ("there", "$both", "true false / true false"),
    ] {
        let run = format!("{of} => $\"{copied} - false false - true true / true\"");
        kit.run(about, &run);
    }
    kit.finish()
}

/// `store` and `set_absent` at the end of paths of each kind of step. The
/// root is the parameter, so an object that nobody else holds is changed in
/// place, and a frozen one is copied.
fn updates() -> Vec<Case> {
    let mut all = Vec::new();
    let mut case = |name: &str, params: &str, line: &str, make: &dyn Fn(&mut Kit)| {
        let mut kit = world(name);
        let mut heads = vec!["$rows move".to_string()];
        let mut regs = String::from("r0: own $rows\n");
        for (i, ty) in params.split(',').map(str::trim).enumerate() {
            // `&` is a key, which is only read.
            let (ty, pass, hold) = match ty.strip_prefix('&') {
                Some(ty) => (ty, "borrow", "ref "),
                None => match kit.hold(ty, "own ") {
                    "" => (ty, "borrow", ""),
                    hold => (ty, "move", hold),
                },
            };
            heads.push(format!("{ty} {pass}"));
            regs.push_str(&format!("r{}: {hold}{ty}\n", i + 1));
        }
        kit.code(&format!(
            "fn $it function @1:0 direct ({}) -> ($rows)\n{regs}b0:\n{line} @2:3\nreturn (r0)",
            heads.join(", ")
        ));
        make(&mut kit);
        all.push(kit.finish());
    };
    let plain = |kit: &mut Kit, fields: &str| {
        kit.object("changed", "$row", fields);
        kit.list("after", "$rows", "$changed, $full");
    };

    case(
        "store field",
        "$int, $int",
        "store r0, [r1].0.1, r2",
        &|kit| {
            kit.object("ann9", "$pair", "$\"ann\", $9");
            plain(kit, "$ann9, $ab, $ages, -, $no_pair, $dot");
            kit.run("a field of a field", "$rows2, $0, $9 => $after");
            kit.run("no such element", "$rows2, $2, $9 => fault index 2:3");
            kit.run("before the first", "$rows2, $-1, $9 => fault index 2:3");
        },
    );
    case(
        "store proved",
        "$int, $int",
        "store r0, [proved r1].0.1, r2",
        &|kit| {
            kit.object("ann9", "$pair", "$\"ann\", $9");
            plain(kit, "$ann9, $ab, $ages, -, $no_pair, $dot");
            kit.run("rightly", "$rows2, $0, $9 => $after");
            kit.run("wrongly", "$rows2, $2, $9 => fault internal 2:3");
        },
    );
    case(
        "store element",
        "$int, $int, $str",
        "store r0, [r1].1[r2], r3",
        &|kit| {
            kit.list("ax", "$strs", "$\"a\", $\"x\"");
            plain(kit, "$ann, $ax, $ages, -, $no_pair, $dot");
            kit.run("an object", "$rows2, $0, $1, $\"x\" => $after");
            kit.run(
                "no such element",
                "$rows2, $0, $2, $\"x\" => fault index 2:3",
            );
            kit.run(
                "in an empty list",
                "$rows2, $1, $0, $\"x\" => fault index 2:3",
            );
        },
    );
    case(
        "store entry",
        "$int, &$str, $int",
        "store r0, [r1].2[key r2], r3",
        &|kit| {
            kit.map("ages3", "$counts", "$\"a\", $3, $\"b\", $2");
            plain(kit, "$ann, $ab, $ages3, -, $no_pair, $dot");
            kit.map("ages4", "$counts", "$\"a\", $1, $\"b\", $2, $\"c\", $3");
            kit.object("more", "$row", "$ann, $ab, $ages4, -, $no_pair, $dot");
            kit.list("after2", "$rows", "$more, $full");
            kit.run("one that is there", "$rows2, $0, $\"a\", $3 => $after");
            kit.run("a new one", "$rows2, $0, $\"c\", $3 => $after2");
            kit.run(
                "no such element",
                "$rows2, $5, $\"c\", $3 => fault index 2:3",
            );
        },
    );
    case(
        "store optional",
        "$int, $str",
        "store r0, [r1].3, r2",
        &|kit| {
            plain(kit, "$ann, $ab, $ages, $\"m\", $no_pair, $dot");
            kit.run("one that is absent", "$rows2, $0, $\"m\" => $after");
            kit.object(
                "plain_n",
                "$row",
                "$bob, $none, $empty, $\"m\", $some_ann, $box4",
            );
            kit.list("after2", "$rows", "$plain, $plain_n");
            kit.run("one that is there", "$rows2, $1, $\"m\" => $after2");
        },
    );
    case(
        "store through null",
        "$int, $int",
        "store r0, [r1].4.1, r2",
        &|kit| {
            kit.object("ann9", "$pair?", "$\"ann\", $9");
            kit.object("full9", "$row", "$bob, $none, $empty, $\"n\", $ann9, $box4");
            kit.list("after", "$rows", "$plain, $full9");
            kit.run("there is an object", "$rows2, $1, $9 => $after");
            kit.run("there is null", "$rows2, $0, $9 => fault internal 2:3");
        },
    );
    case(
        "store in case",
        "$int, $int",
        "store r0, [r1].5 as $shape.box.0, r2",
        &|kit| {
            kit.object("box9", "$shape.box", "$9, $\"four\"");
            kit.object(
                "full9",
                "$row",
                "$bob, $none, $empty, $\"n\", $some_ann, $box9",
            );
            kit.list("after", "$rows", "$plain, $full9");
            kit.run("the case", "$rows2, $1, $9 => $after");
            kit.run("another case", "$rows2, $0, $9 => fault internal 2:3");
        },
    );
    case("set_absent", "$int", "set_absent r0, [r1].3", &|kit| {
        kit.object("bare", "$row", "$bob, $none, $empty, -, $some_ann, $box4");
        kit.list("after", "$rows", "$plain, $bare");
        kit.run("one that is there", "$rows2, $1 => $after");
        kit.run("one that is absent", "$rows2, $0 => $rows2");
        kit.run("no such element", "$rows2, $2 => fault index 2:3");
    });
    case(
        "set_absent in case",
        "$int",
        "set_absent r0, [r1].5 as $shape.box.1",
        &|kit| {
            kit.object("box_", "$shape.box", "$4, -");
            kit.object(
                "bare",
                "$row",
                "$bob, $none, $empty, $\"n\", $some_ann, $box_",
            );
            kit.list("after", "$rows", "$plain, $bare");
            kit.run("the case", "$rows2, $1 => $after");
            kit.run("another case", "$rows2, $0 => fault internal 2:3");
        },
    );
    all
}

/// An update that fails leaves what it was to change as it was: the handler
/// reads what was borrowed from it before.
fn kept() -> Vec<Case> {
    let case = |name: &str, before: &str, line: &str, after: &str| {
        let mut kit = world(name);
        kit.code(&format!(
            "fn $it function @1:0 direct ($rows move, $int borrow, $str move) -> ($pair)
              r0: own $rows
              r1: $int
              r2: own $str
              r3: $int
              r4: ref(r0) $row
              r5: ref(r0) $strs
              r6: ref(r0) $str
              r7: own $pair
              r8: own failure
              r9: own $str
              r10: ref $str
              r11: own $str
              h0: catch faults b1 r8
            b0:
              r3 = const $0
              r4 = list_get r0, r3, proved=false @2:1
              r5 = field_get r4, .1
              r6 = list_get r5, r3, proved=false @2:2
              {before}
              {line} @2:3 h0
              {after}
              release r0
              r10 = const $\"done\"
              r9 = retain r10
              r7 = new_object $pair, {{r9, r1}}
              return (r7)
            b1:
              release r8
              r9 = retain r6
              release r0
              r7 = new_object $pair, {{r9, r1}}
              return (r7)"
        ));
        kit.object("done", "$pair", "$\"done\", $0");
        kit.object("failed", "$pair", "$\"a\", $7");
        kit.run("done", "$rows2, $0, $\"new\" => $done");
        kit.run("failed", "$rows2, $7, $\"new\" => $failed");
        kit.finish()
    };
    vec![
        case("store fails", "", "store r0, [r1].1[r1], r2", ""),
        case(
            "set_absent fails",
            "release r2",
            "set_absent r0, [r1].3",
            "",
        ),
        case(
            "exchange fails",
            "",
            "r11 = exchange r0, [r1].1[r1], r2",
            "release r11",
        ),
    ]
}

/// `exchange` gives what was there, and `null` for a field that was absent.
fn exchanges() -> Vec<Case> {
    let mut kit = world("exchange");
    kit.code(
        "fn $it function @1:0 direct ($rows move, $int borrow, $str move) -> ($str)
          r0: own $rows
          r1: $int
          r2: own $str
          r3: own $str?
          r4: ref(r0) $row
          r5: ref(r0) $str?
          r6: $int
          r7: $bool
          r8: $bool
          r9: own $str
        b0:
          r3 = exchange r0, [r1].3, r2 @2:3
          r4 = list_get r0, r1, proved=true @3:3
          r5 = field_get r4, .3
          r7 = is_null r3
          release r3
          r8 = is_null r5
          r9 = text_build [r7, $\" \", r8] @4:3
          release r0
          return (r9)",
    );
    kit.run("an absent field", "$rows2, $0, $\"x\" => $\"true false\"");
    kit.run(
        "one that is there",
        "$rows2, $1, $\"x\" => $\"false false\"",
    );
    kit.run("no such element", "$rows2, $2, $\"x\" => fault index 2:3");

    let mut inner = world("exchange in case");
    inner.code(
        "fn $it function @1:0 direct ($rows move, $int borrow, $int borrow) -> ($int)
          r0: own $rows
          r1: $int
          r2: $int
          r3: $int
        b0:
          r3 = exchange r0, [r1].5 as $shape.box.0, r2 @2:3
          release r0
          return (r3)",
    );
    inner.run("the case", "$rows2, $1, $9 => $4");
    inner.run("another case", "$rows2, $0, $9 => fault internal 2:3");
    vec![kit.finish(), inner.finish()]
}

fn elements() -> Vec<Case> {
    let lists = |name| {
        let mut kit = Kit::new(name);
        kit.list("abc", "$strs", "$\"a\", $\"b\", $\"c\"");
        kit.list("bc", "$strs", "$\"b\", $\"c\"");
        kit.list("none", "$strs", "");
        kit.map("ages", "$counts", "$\"a\", $1, $\"b\", $0");
        kit.constant("null", TyRef::nullable(TypeId::INT), ConstValue::Null);
        kit
    };
    let get = |name, proved: bool, runs: &[(&'static str, &str)]| {
        let mut kit = lists(name);
        kit.code(&format!(
            "fn $it function @1:0 direct ($strs borrow, $int borrow) -> ($str)
              r0: ref $strs
              r1: $int
              r2: ref $str
              r3: own $str
            b0:
              r2 = list_get r0, r1, proved={proved} @2:3
              r3 = retain r2
              return (r3)"
        ));
        for (about, what) in runs {
            kit.run(about, what);
        }
        kit.finish()
    };
    let slice = |name, inclusive: bool, runs: &[(&'static str, &str)]| {
        let line = format!("r9 = list_slice r0, r1, r2, inclusive={inclusive} @2:3");
        small_with(lists(name), "$strs, $int, $int", "$strs", &line, runs)
    };
    vec![
        get(
            "list_get",
            false,
            &[
                ("the last", "$abc, $2 => $\"c\""),
                ("behind the end", "$abc, $3 => fault index 2:3"),
                ("before the start", "$abc, $-1 => fault index 2:3"),
            ],
        ),
        get(
            "list_get proved",
            true,
            &[
                ("rightly", "$abc, $0 => $\"a\""),
                ("wrongly", "$abc, $3 => fault internal 2:3"),
            ],
        ),
        slice(
            "list_slice",
            true,
            &[
                ("the last two", "$abc, $1, $2 => $bc"),
                ("all", "$abc, $0, $2 => $abc"),
                ("behind the end", "$abc, $1, $3 => fault index 2:3"),
            ],
        ),
        slice(
            "list_slice without the end",
            false,
            &[
                ("the last two", "$abc, $1, $3 => $bc"),
                ("nothing", "$abc, $1, $1 => $none"),
                ("backwards", "$abc, $2, $1 => fault index 2:3"),
            ],
        ),
        small_with(
            lists("map_get"),
            "$counts, $str",
            "$int?",
            "r9 = map_get r0, r1",
            &[
                ("a zero that is there", "$ages, $\"b\" => $0"),
                ("no such key", "$ages, $\"c\" => $null"),
            ],
        ),
    ]
}

/// `list_append` to a list that somebody else holds too, and to one that
/// nobody does.
fn append() -> Case {
    let mut kit = Kit::new("list_append");
    kit.code(
        "fn $it function @1:0 direct ($strs move, $str move) -> ($int)
          r0: own $strs
          r1: own $str
          r2: own $strs
          r3: own $str
          r4: $int
          r5: $int
          r6: $int
        b0:
          r2 = retain r0
          r3 = retain r1
          list_append r0, r1 @2:3
          list_append r0, r3 @3:3
          r4 = len r0
          r5 = len r2
          release r0
          release r2
          r6 = const $100
          r4 = int_mul r4, r6 @4:3
          r4 = int_add r4, r5 @4:9
          return (r4)",
    );
    kit.list("none", "$strs", "");
    kit.list("ab", "$strs", "$\"a\", $\"b\"");
    kit.run("to none", "$none, $\"x\" => $200");
    kit.run("to two", "$ab, $\"x\" => $402");
    kit.finish()
}

/// One object in several places of one instruction: an element is put back
/// where it is, goes to another place of its list and to the end of it, and a
/// list is joined with itself. Then a change through one place does not show
/// in the others.
fn one_object() -> Case {
    let mut kit = world("one object");
    kit.code(
        "fn $it function @1:0 direct ($rows move) -> ($rows)
          r0: own $rows
          r1: $int
          r2: $int
          r3: ref(r0) $row
          r4: own $row
          r5: own $row
          r6: $int
          r7: own $rows
          r8: $bool
        b0:
          r1 = const $0
          r2 = const $1
          r3 = list_get r0, r1, proved=true @2:1
          r4 = retain r3
          store r0, [r1], r4 @3:1
          r3 = list_get r0, r1, proved=true @4:1
          r4 = retain r3
          r5 = exchange r0, [r1], r4 @5:1
          store r0, [r2], r5 @6:1
          r3 = list_get r0, r1, proved=true @7:1
          r4 = retain r3
          list_append r0, r4 @8:1
          r8 = eq r0, r0
          check r8, $\"the same\" @9:1
          r6 = const $9
          store r0, [r1].0.1, r6 @10:1
          r7 = concat r0, r0 @11:1
          release r0
          store r7, [r2].0.1, r6 @12:1
          return (r7)",
    );
    kit.object("nine", "$pair", "$\"ann\", $9");
    kit.object("plain9", "$row", "$nine, $ab, $ages, -, $no_pair, $dot");
    let six = "$plain9, $plain9, $plain, $plain9, $plain, $plain";
    kit.list("six", "$rows", six);
    kit.run("two rows", "$rows2 => $six");
    kit.finish()
}

/// `case_index`, `is_type` and `as_type`.
fn sums() -> Vec<Case> {
    let case = |name: &str, params: &str, value: &str, end: &str| {
        let mut kit = world(name);
        kit.object("bad", "$oops", "$\"bad\"");
        kit.object("strange", "$other", "");
        kit.code(&format!(
            "fn $it function @1:0 direct ({params}) -> ($str)
              {value}
              r2: $bool
              r3: own $str
              r4: own $str
            {end}"
        ));
        kit
    };
    let mut enums = case(
        "case_index",
        "$shape borrow",
        "r0: ref $shape\nr1: $int",
        "b0:
          r1 = case_index r0
          r2 = is_type r0, $shape.box
          r3 = text_build [r1, $\" \", r2] @2:3
          return (r3)",
    );
    enums.run("the first case", "$dot => $\"0 false\"");
    enums.run("the second case", "$box3 => $\"1 true\"");

    let mut errors = case(
        "is_type of error",
        "$any_error borrow",
        "r0: ref $any_error\nr1: ref $oops",
        "b0:
          r2 = is_type r0, $oops
          r1 = as_type r0, $oops @2:3
          r3 = text_build [r2] @3:3
          return (r3)",
    );
    errors.run("of the type", "$bad => $\"true\"");
    errors.run("of another", "$strange => fault internal 2:3");

    let mut moved = case(
        "as_type moved",
        "$shape move",
        "r0: own $shape\nr1: own $shape.box",
        "b0:
          r1 = as_type move r0, $shape.box @2:3
          r2 = field_present r1, .1
          release r1
          r3 = text_build [r2] @3:3
          return (r3)",
    );
    moved.run("of the type", "$box4 => $\"true\"");
    moved.run("of another", "$dot => fault internal 2:3");
    vec![enums.finish(), errors.finish(), moved.finish()]
}

/// `error_status`, `error_name` and `error_message`.
fn errors() -> Vec<Case> {
    let mut kit = Kit::new("error parts");
    let message = [FieldDecl::new("message", TypeId::STR)];
    kit.error("own", &message, Some("not this one"));
    kit.code(
        "fn $it function @1:0 direct ($any_error borrow) -> ($str)
          r0: ref $any_error
          r1: $int
          r2: own $str
          r3: own $str
          r4: own $str
        b0:
          r1 = error_status r0
          r2 = error_name r0
          r3 = error_message r0
          r4 = text_build [r1, $\" \", r2, $\" \", r3] @2:3
          release r2
          release r3
          return (r4)",
    );
    kit.object("e1", "$other", "");
    kit.object("e2", "$own", "$\"mine\"");
    kit.run("of the type", "$e1 => $\"400 other something else\"");
    kit.run("of a field", "$e2 => $\"400 own mine\"");
    vec![kit.finish()]
}

/// `list_next`, `map_start` and `map_next`, `range_next`.
fn walks() -> Vec<Case> {
    let mut list = Kit::new("list_next");
    list.code(
        "fn $it function @1:0 direct ($strs borrow) -> ($str)
          r0: ref $strs
          r1: $int
          r2: ref $str
          r3: own $str
          r4: ref $str
        b0:
          r4 = const $\"\"
          r3 = retain r4
          r1 = const $-1
          jump b1
        b1:
          r2 = list_next r0, r1, b2, b3
        b2:
          signal_check deliver @2:3
          r3 = concat move r3, r2 @3:3
          jump b1
        b3:
          return (r3)",
    );
    list.list("none", "$strs", "");
    list.list("abc", "$strs", "$\"a\", $\"b\", $\"c\"");
    list.run("nothing", "$none => $\"\"");
    list.run("each in order", "$abc => $\"abc\"");

    let mut map = Kit::new("map_next");
    map.code(
        "fn $it function @1:0 direct ($counts borrow) -> ($str)
          r0: ref $counts
          r1: cursor
          r2: ref $str
          r3: $int
          r4: own $str
          r5: ref $str
          r6: own $str
        b0:
          r5 = const $\"\"
          r4 = retain r5
          r1 = map_start r0
          jump b1
        b1:
          r2, r3 = map_next r0, r1, b2, b3
        b2:
          signal_check deliver @2:3
          r6 = text_build [r4, r2, r3] @3:3
          release r4
          r4 = move r6
          jump b1
        b3:
          return (r4)",
    );
    map.map("none", "$counts", "");
    map.map("ages", "$counts", "$\"b\", $2, $\"c\", $3, $\"a\", $1");
    map.run("nothing", "$none => $\"\"");
    map.run("in the order of the keys", "$ages => $\"a1b2c3\"");

    let range = |name: &str, inclusive: bool| {
        let mut kit = Kit::new(name);
        kit.code(&format!(
            "fn $it function @1:0 direct ($int borrow, $int borrow) -> ($int)
              r0: $int
              r1: $int
              r2: $int
              r3: $int
              r4: $int
              r5: $bool
            b0:
              r2 = copy r0
              r3 = const $0
              r4 = const $1
              r5 = lt r1, r0
              branch r5, b2, b1
            b1:
              signal_check deliver @2:3
              r3 = int_add r3, r4 @3:3
              range_next r2, r1, inclusive={inclusive}, b1, b2
            b2:
              return (r3)"
        ));
        kit
    };
    let mut to = range("range_next", true);
    to.run("three numbers", "$2, $4 => $3");
    to.run("one number", "$2, $2 => $1");
    to.run(
        "up to the largest",
        "$9223372036854775806, $9223372036854775807 => $2",
    );
    let mut below = range("range_next without the end", false);
    below.run("two numbers", "$2, $4 => $2");
    vec![list.finish(), map.finish(), to.finish(), below.finish()]
}
