//! Texts and `bytes`: joining, building, reading, measuring and cutting.

use ryo_ir::image::ConstValue;
use ryo_ir::lir::id::TypeId;
use ryo_ir::lir::ty::{IdKey, Kind, TyRef};

use super::{Case, Kit, small, small_with};

pub fn cases() -> Vec<Case> {
    let mut all = vec![build(), build_from_elsewhere()];
    all.extend(concats());
    all.extend(parses());
    all.extend(lengths());
    all.extend(cuts());
    all
}

fn concats() -> Vec<Case> {
    let kit = |name| {
        let mut kit = Kit::new(name);
        kit.list("a", "$strs", "$\"a\"");
        kit.list("bc", "$strs", "$\"b\", $\"c\"");
        kit.list("abc", "$strs", "$\"a\", $\"b\", $\"c\"");
        kit.list("none", "$strs", "");
        for (name, bytes) in [("x", &[1, 2][..]), ("y", &[3]), ("xy", &[1, 2, 3])] {
            kit.constant(name, TypeId::BYTES, ConstValue::Bytes(bytes.into()));
        }
        kit
    };
    let moved = |name, ty: &str, runs: &[(&'static str, &str)]| {
        let mut kit = kit(name);
        kit.code(&format!(
            "fn $it function @1:0 direct ({ty} move, {ty} borrow) -> ({ty})
              r0: own {ty}
              r1: ref {ty}
            b0:
              r0 = concat move r0, r1 @2:3
              return (r0)"
        ));
        for (about, what) in runs {
            kit.run(about, what);
        }
        kit.finish()
    };
    let lists = [
        ("two", "$a, $bc => $abc"),
        ("nothing on the left", "$none, $a => $a"),
        ("nothing on the right", "$a, $none => $a"),
    ];
    let texts = [
        ("two", "$\"añ\", $\"b\" => $\"añb\""),
        ("nothing on the left", "$\"\", $\"b\" => $\"b\""),
        ("nothing on the right", "$\"a\", $\"\" => $\"a\""),
    ];
    let line = "r9 = concat r0, r1 @2:3";
    vec![
        small_with(kit("concat str"), "$str, $str", "$str", line, &texts),
        small_with(kit("concat list"), "$strs, $strs", "$strs", line, &lists),
        small_with(
            kit("concat bytes"),
            "$bytes, $bytes",
            "$bytes",
            line,
            &[("two", "$x, $y => $xy")],
        ),
        moved("concat str moved", "$str", &texts),
        moved("concat list moved", "$strs", &lists),
        moved("concat bytes moved", "$bytes", &[("two", "$x, $y => $xy")]),
    ]
}

/// A record whose fields have every type with a text form.
fn build() -> Case {
    let mut kit = Kit::new("text_build");
    let cases = ["draft".into(), "sent".into()].into();
    let state = kit.ty("state", Kind::PlainEnum { cases });
    kit.constant("sent", state, ConstValue::Case(1));
    let post = kit.id("post", "blog.BlogPost", IdKey::Generated);
    kit.constant("p1", post, ConstValue::Uuid(1));
    let code = kit.id("code", "Country", IdKey::Declared(TypeId::STR));
    kit.constant("fr", code, ConstValue::Str("fr".into()));
    kit.constant("day", TypeId::DATE, ConstValue::Date(1));
    kit.constant("time_", TypeId::TIME, ConstValue::Time(1_500_000));
    kit.constant("wait_", TypeId::DURATION, ConstValue::Duration(90_000_000));
    kit.code(
        "fn $it function @1:0 direct ($bool borrow, $int borrow, $decimal borrow, \
             $float borrow, $str borrow, $state borrow, $post borrow, $code borrow, \
             $date borrow, $time borrow, $duration borrow) -> ($str)
          r0: $bool
          r1: $int
          r2: $decimal
          r3: $float
          r4: ref $str
          r5: $state
          r6: $post
          r7: ref $code
          r8: $date
          r9: $time
          r10: $duration
          r11: own $str
        b0:
          r11 = text_build [r0, $\" \", r1, $\" \", r2, $\" \", r3, $\" \", r4, $\" \", r5, \
             $\" \", r6, $\" \", r7, $\" \", r8, $\" \", r9, $\" \", r10] @2:3
          return (r11)",
    );
    kit.run(
        "one of each type",
        "$true, $-7, $1.50, $1.0f, $\"é\", $sent, $p1, $fr, $day, $time_, $wait_ => \
         $\"true -7 1.5 1 é sent blog_post_00000000000000000000000001 fr \
         1970-01-02 1970-01-01T00:00:01.500000Z PT1M30S\"",
    );
    kit.finish()
}

/// Ids of two tables of a dependency, one of them in a module.
fn build_from_elsewhere() -> Case {
    let mut kit = Kit::new("text_build of a dependency");
    let note = kit.id("note", "tidy:Note", IdKey::Generated);
    let list = kit.id("list", "tidy:lists.ToDoList", IdKey::Generated);
    kit.constant("n1", note, ConstValue::Uuid(1));
    kit.constant("l2", list, ConstValue::Uuid(2));
    kit.code(
        "fn $it function @1:0 direct ($note borrow, $list borrow) -> ($str)
          r0: $note
          r1: $list
          r2: own $str
        b0:
          r2 = text_build [r0, $\" \", r1] @2:3
          return (r2)",
    );
    kit.run(
        "one of each table",
        "$n1, $l2 => $\"note_00000000000000000000000001 to_do_list_00000000000000000000000002\"",
    );
    kit.finish()
}

fn parses() -> Vec<Case> {
    let read = |name: &str, ty: &str, runs: &[(&'static str, &str)]| {
        let mut kit = Kit::new(name);
        let cases = ["draft".into(), "sent".into()].into();
        let state = kit.ty("state", Kind::PlainEnum { cases });
        kit.constant("draft", state, ConstValue::Case(0));
        let post = kit.id("post", "BlogPost", IdKey::Generated);
        kit.constant("p33", post, ConstValue::Uuid(33));
        let note = kit.id("note", "tidy:Note", IdKey::Generated);
        kit.constant("n33", note, ConstValue::Uuid(33));
        let code = kit.id("code", "Country", IdKey::Declared(TypeId::STR));
        kit.constant("fr", code, ConstValue::Str("fr".into()));
        kit.constant("day", TypeId::DATE, ConstValue::Date(1));
        kit.constant("d90", TypeId::DURATION, ConstValue::Duration(90_000_000));
        kit.constant("nan", TypeId::FLOAT, ConstValue::Float(f64::NAN.to_bits()));
        let of = kit.ty_ref(ty).ty;
        kit.constant("null", TyRef::nullable(of), ConstValue::Null);
        small_with(kit, "$str", &format!("{ty}?"), "r9 = parse r0", runs)
    };
    vec![
        read(
            "parse bool",
            "$bool",
            &[
                ("true", "$\"true\" => $true"),
                ("another word", "$\"True\" => $null"),
            ],
        ),
        read(
            "parse int",
            "$int",
            &[
                (
                    "the least",
                    "$\"-9223372036854775808\" => $-9223372036854775808",
                ),
                ("too large", "$\"9223372036854775808\" => $null"),
                ("a zero in front", "$\"07\" => $null"),
                ("a sign in front", "$\"+7\" => $null"),
                ("minus zero", "$\"-0\" => $null"),
                ("nothing", "$\"\" => $null"),
            ],
        ),
        read(
            "parse float",
            "$float",
            &[
                ("an exponent", "$\"-1.5e2\" => $-150.0f"),
                ("no number", "$\"NaN\" => $nan"),
                ("a point in front", "$\".5\" => $null"),
                ("too large", "$\"1e999\" => $null"),
            ],
        ),
        read(
            "parse decimal",
            "$decimal",
            &[
                ("a fraction", "$\"-0.25\" => $-0.25"),
                ("an exponent", "$\"1e2\" => $null"),
            ],
        ),
        read(
            "parse enum",
            "$state",
            &[
                ("a case", "$\"draft\" => $draft"),
                ("no case", "$\"Draft\" => $null"),
            ],
        ),
        read(
            "parse id",
            "$post",
            &[
                ("an id", "$\"blog_post_00000000000000000000000011\" => $p33"),
                (
                    "upper case",
                    "$\"blog_post_0000000000000000000000001A\" => $null",
                ),
                (
                    "of another table",
                    "$\"post_00000000000000000000000011\" => $null",
                ),
            ],
        ),
        read(
            "parse id of a dependency",
            "$note",
            &[
                ("an id", "$\"note_00000000000000000000000011\" => $n33"),
                (
                    "with the package",
                    "$\"tidy:_note_00000000000000000000000011\" => $null",
                ),
            ],
        ),
        read(
            "parse declared id",
            "$code",
            &[("any text", "$\"fr\" => $fr")],
        ),
        read(
            "parse date",
            "$date",
            &[
                ("a day", "$\"1970-01-02\" => $day"),
                ("no day", "$\"1970-02-30\" => $null"),
            ],
        ),
        read(
            "parse duration",
            "$duration",
            &[
                ("two parts", "$\"PT1M30S\" => $d90"),
                ("no unit", "$\"PT90\" => $null"),
            ],
        ),
    ]
}

fn lengths() -> Vec<Case> {
    let mut lists = Kit::new("len list");
    lists.list("two", "$ints", "$7, $7");
    let mut maps = Kit::new("len map");
    maps.map("ages", "$counts", "$\"b\", $2, $\"a\", $1");
    let mut bytes = Kit::new("len bytes");
    bytes.constant("raw", TypeId::BYTES, ConstValue::Bytes([0, 1, 2].into()));
    let line = "r9 = len r0";
    vec![
        small(
            "len str",
            "$str",
            "$int",
            line,
            &[
                ("counts characters", "$\"héé\" => $3"),
                ("nothing", "$\"\" => $0"),
            ],
        ),
        small_with(lists, "$ints", "$int", line, &[("of a list", "$two => $2")]),
        small_with(
            maps,
            "$counts",
            "$int",
            line,
            &[("of a map", "$ages => $2")],
        ),
        small_with(bytes, "$bytes", "$int", line, &[("of bytes", "$raw => $3")]),
    ]
}

fn cuts() -> Vec<Case> {
    let kit = |name| {
        let mut kit = Kit::new(name);
        for (name, bytes) in [
            ("raw", &[7, 8, 255][..]),
            ("none", &[]),
            ("last", &[8, 255]),
        ] {
            kit.constant(name, TypeId::BYTES, ConstValue::Bytes(bytes.into()));
        }
        kit
    };
    let get = [
        ("the last", "$raw, $2 => $255"),
        ("the first", "$raw, $0 => $7"),
    ];
    vec![
        small_with(
            kit("bytes_get"),
            "$bytes, $int",
            "$int",
            "r9 = bytes_get r0, r1, proved=false @2:3",
            &[
                get[0],
                get[1],
                ("behind the end", "$raw, $3 => fault index 2:3"),
                ("before the start", "$raw, $-1 => fault index 2:3"),
            ],
        ),
        small_with(
            kit("bytes_get proved"),
            "$bytes, $int",
            "$int",
            "r9 = bytes_get r0, r1, proved=true @2:3",
            &[get[0], ("wrongly", "$raw, $3 => fault internal 2:3")],
        ),
        small_with(
            kit("bytes_slice"),
            "$bytes, $int, $int",
            "$bytes",
            "r9 = bytes_slice r0, r1, r2, inclusive=true @2:3",
            &[
                ("the last two", "$raw, $1, $2 => $last"),
                ("behind the end", "$raw, $1, $3 => fault index 2:3"),
            ],
        ),
        small_with(
            kit("bytes_slice without the end"),
            "$bytes, $int, $int",
            "$bytes",
            "r9 = bytes_slice r0, r1, r2, inclusive=false @2:3",
            &[
                ("the last two", "$raw, $1, $3 => $last"),
                ("nothing", "$raw, $3, $3 => $none"),
                ("behind the end", "$raw, $1, $4 => fault index 2:3"),
            ],
        ),
    ]
}
