//! Constants, copies and counts; equality, order and membership; nulls,
//! checks and jumps.

use ryo_ir::image::ConstValue;
use ryo_ir::lir::id::TypeId;
use ryo_ir::lir::ty::{FieldDecl, Kind, Ret, TyRef};

use super::{Case, Kit, small, small_with};

pub fn cases() -> Vec<Case> {
    let mut all = vec![constants(), lets(), copies(), counts(), nulls()];
    all.extend(equality());
    all.extend(order());
    all.extend(membership());
    all.extend(nullable());
    all.extend(checks());
    all.push(ways());
    all
}

/// A constant of each kind of value, which `const` gives as it is.
fn constants() -> Case {
    let mut kit = Kit::new("constants");
    kit.constant("null", TyRef::nullable(TypeId::INT), ConstValue::Null);
    kit.constant("raw", TypeId::BYTES, ConstValue::Bytes([1, 255].into()));
    kit.list("words", "$strs", "$\"a\", $\"b\"");
    kit.map("ages", "$counts", "$\"b\", $2, $\"a\", $1");
    kit.object("one", "$pair", "$\"a\", $1");
    let all = [
        TypeId::BOOL,
        TypeId::INT,
        TypeId::DECIMAL,
        TypeId::FLOAT,
        TypeId::STR,
    ];
    let one = |t: &TypeId| FieldDecl::new(format!("in{}", t.0), *t);
    let mut fields: Vec<_> = all.iter().map(one).collect();
    fields.push(FieldDecl::new("null", TyRef::nullable(TypeId::INT)));
    fields.push(FieldDecl::new("raw", TypeId::BYTES));
    for ty in ["strs", "counts", "pair"] {
        let ty = kit.ty_ref(&format!("${ty}"));
        fields.push(FieldDecl::new(format!("in{}", ty.ty.0), ty));
    }
    kit.record("each", &fields);
    let values = "$true, $1, $1.5, $2.5f, $\"text\", $null, $raw, $words, $ages, $one";
    kit.object("all", "$each", values);
    kit.code(
        "fn $it function @1:0 direct () -> ($each)
          r0: $bool
          r1: $int
          r2: $decimal
          r3: $float
          r4: ref $str
          r5: $int?
          r6: ref $bytes
          r7: ref $strs
          r8: ref $counts
          r9: ref $pair
          r10: own $each
          r11: own $str
          r12: own $bytes
          r13: own $strs
          r14: own $counts
          r15: own $pair
        b0:
          r0 = const $true
          r1 = const $1
          r2 = const $1.5
          r3 = const $2.5f
          r4 = const $\"text\"
          r5 = const $null
          r6 = const $raw
          r7 = const $words
          r8 = const $ages
          r9 = const $one
          r11 = retain r4
          r12 = retain r6
          r13 = retain r7
          r14 = retain r8
          r15 = retain r9
          r10 = new_object $each, {r0, r1, r2, r3, r11, r5, r12, r13, r14, r15}
          return (r10)",
    );
    kit.run("gives them all", "=> $all");
    kit.finish()
}

/// Two `let`s, of which the second reads the first.
fn lets() -> Case {
    let mut kit = Kit::new("lets");
    kit.code(
        "fn $first let @1:0 direct () -> ($str)
          r0: ref $str
          r1: own $str
        b0:
          r0 = const $\"ab\"
          r1 = text_build [r0, r0] @1:4
          return (r1)",
    );
    kit.top_let("greeting", "$str", "first");
    kit.code(
        "fn $second let @2:0 direct () -> ($int)
          r0: ref $str
          r1: $int
        b0:
          r0 = let_get $greeting
          r1 = len r0
          return (r1)",
    );
    kit.top_let("size", "$int", "second");
    kit.code(
        "fn $it function @3:0 direct () -> ($pair)
          r0: ref $str
          r1: $int
          r2: own $pair
          r3: own $str
        b0:
          r0 = let_get $greeting
          r1 = let_get $size
          r3 = retain r0
          r2 = new_object $pair, {r3, r1}
          return (r2)",
    );
    kit.object("both", "$pair", "$\"abab\", $4");
    kit.run("reads both", "=> $both");
    kit.finish()
}

/// `copy` of a value and of a reference, `move`, and what stays.
fn copies() -> Case {
    let mut kit = Kit::new("copies");
    kit.code(
        "fn $it function @1:0 direct ($str borrow, $int borrow, $str? move) -> ($pair)
          r0: ref $str
          r1: $int
          r2: own $str?
          r3: ref $str
          r4: $int
          r5: own $str?
          r6: own $pair
          r7: ref(r5) $str?
          r8: $bool
          r9: ref(r5) $str
          r10: own $str
        b0:
          r3 = copy r0
          r4 = copy r1
          r5 = move r2
          r7 = copy r5
          r8 = is_null r7
          branch r8, b1, b2
        b1:
          release r5
          r10 = retain r3
          r6 = new_object $pair, {r10, r4}
          return (r6)
        b2:
          r9 = from_nullable r7 @3:1
          r10 = retain r9
          r6 = new_object $pair, {r10, r1}
          release r5
          return (r6)",
    );
    kit.object("ann", "$pair", "$\"ann\", $7");
    kit.object("bob", "$pair", "$\"bob\", $7");
    let null = TyRef::nullable(TypeId::STR);
    kit.constant("null", null, ConstValue::Null);
    kit.run("with nothing to move", "$\"ann\", $7, $null => $ann");
    kit.run("with an object to move", "$\"ann\", $7, $\"bob\" => $bob");
    kit.finish()
}

/// `retain` and `release`: the object lives as long as somebody counts it.
fn counts() -> Case {
    let mut kit = Kit::new("counts_");
    kit.code(
        "fn $it function @1:0 direct ($strs move) -> ($strs)
          r0: own $strs
          r1: own $strs
          r2: own $strs
        b0:
          r1 = retain r0
          r2 = retain r1
          release r0
          release r1
          return (r2)",
    );
    kit.list("words", "$strs", "$\"a\", $\"b\"");
    kit.run("gives back what it got", "$words => $words");
    kit.finish()
}

/// The `null` of a counted type, retained, moved and released.
fn nulls() -> Case {
    let mut kit = Kit::new("nulls");
    kit.code(
        "fn $it function @1:0 direct ($str? move) -> ($str?)
          r0: own $str?
          r1: own $str?
          r2: own $str?
        b0:
          r1 = retain r0
          release r0
          r2 = move r1
          return (r2)",
    );
    kit.constant("null", TyRef::nullable(TypeId::STR), ConstValue::Null);
    kit.run("of null", "$null => $null");
    kit.run("of a text", "$\"a\" => $\"a\"");
    kit.finish()
}

fn equality() -> Vec<Case> {
    let mut kit = Kit::new("eq");
    kit.object("ann", "$pair", "$\"ann\", $1");
    kit.object("ann2", "$pair", "$\"ann\", $2");
    let deep = small_with(
        kit,
        "$pair, $pair",
        "$bool",
        "r9 = eq r0, r1",
        &[
            ("the same twice", "$ann, $ann => $true"),
            ("another in one field", "$ann, $ann2 => $false"),
        ],
    );
    let mut kit = Kit::new("eq null");
    kit.constant("null", TyRef::nullable(TypeId::INT), ConstValue::Null);
    let nullable = small_with(
        kit,
        "$int?, $int?",
        "$bool",
        "r9 = eq r0, r1",
        &[
            ("null and null", "$null, $null => $true"),
            ("null and zero", "$null, $0 => $false"),
            ("two numbers", "$0, $0 => $true"),
        ],
    );
    let mut kit = Kit::new("eq float");
    kit.constant("nan", TypeId::FLOAT, ConstValue::Float(f64::NAN.to_bits()));
    let float = small_with(
        kit,
        "$float, $float",
        "$bool",
        "r9 = eq r0, r1",
        &[
            ("both zeros", "$0.0f, $-0.0f => $true"),
            ("no number and itself", "$nan, $nan => $true"),
        ],
    );
    let any = small_with(
        with_errors("eq_any"),
        "$any_error, $any_error",
        "$bool",
        "r9 = eq_any r0, r1 @2:3",
        &[
            ("equal errors", "$bad, $bad => $true"),
            ("other fields", "$bad, $worse => $false"),
            ("other types", "$bad, $strange => $false"),
            (
                "a field that is no data",
                "$odd, $odd => fault internal 2:3",
            ),
        ],
    );
    vec![deep, nullable, float, any]
}

/// A kit with errors, one with a field that is a function.
fn with_errors(name: &str) -> Kit {
    let mut kit = Kit::new(name);
    kit.object("bad", "$oops", "$\"bad\"");
    kit.object("worse", "$oops", "$\"worse\"");
    kit.object("strange", "$other", "");
    let call = kit.function("call", Ret::Void);
    kit.error("callable", &[FieldDecl::new("f", call)], None);
    kit.code("fn $nothing lambda @9:0 direct ($call.env borrow) -> ()\nr0: ref $call.env\nb0:\nreturn ()");
    let f = kit.func("nothing");
    let env = kit.ty_ref("$call.env");
    kit.constant("f", env, ConstValue::Function(f));
    kit.object("odd", "$callable", "$f");
    kit
}

fn order() -> Vec<Case> {
    let nan = |name| {
        let mut kit = Kit::new(name);
        kit.constant("nan", TypeId::FLOAT, ConstValue::Float(f64::NAN.to_bits()));
        kit
    };
    let texts = [
        ("a smaller one", "$\"ab\", $\"b\" => $true"),
        ("a beginning", "$\"b\", $\"ba\" => $true"),
        ("a greater one", "$\"b\", $\"ab\" => $false"),
    ];
    let same = |v| ("the same", v);
    vec![
        small(
            "lt int",
            "$int, $int",
            "$bool",
            "r9 = lt r0, r1",
            &[
                ("a smaller one", "$-1, $1 => $true"),
                same("$1, $1 => $false"),
            ],
        ),
        small(
            "lt str",
            "$str, $str",
            "$bool",
            "r9 = lt r0, r1",
            &[
                texts[0],
                texts[1],
                texts[2],
                same("$\"a\", $\"a\" => $false"),
            ],
        ),
        small(
            "le str",
            "$str, $str",
            "$bool",
            "r9 = le r0, r1",
            &[
                texts[0],
                texts[1],
                texts[2],
                same("$\"a\", $\"a\" => $true"),
            ],
        ),
        small_with(
            nan("lt float"),
            "$float, $float",
            "$bool",
            "r9 = lt r0, r1",
            &[
                ("a smaller one", "$1.0f, $1.5f => $true"),
                same("$1.5f, $1.5f => $false"),
            ],
        ),
        small_with(
            nan("le decimal"),
            "$decimal, $decimal",
            "$bool",
            "r9 = le r0, r1",
            &[
                ("a greater one", "$1.5, $1.0 => $false"),
                same("$1.5, $1.5 => $true"),
            ],
        ),
    ]
}

fn membership() -> Vec<Case> {
    let words = |name| {
        let mut kit = Kit::new(name);
        kit.list("words", "$strs", "$\"a\", $\"b\"");
        kit.list("none", "$strs", "");
        kit.map("ages", "$counts", "$\"b\", $2, $\"a\", $1");
        kit
    };
    let mut errors = with_errors("list_contains_any");
    let any = errors.ty_ref("$any_error");
    errors.ty("errors", Kind::List { elem: any });
    errors.list("some", "$errors", "$strange, $bad");
    errors.list("odd_ones", "$errors", "$odd");
    vec![
        small_with(
            words("list_contains"),
            "$strs, $str",
            "$bool",
            "r9 = list_contains r0, r1",
            &[
                ("the last", "$words, $\"b\" => $true"),
                ("not there", "$words, $\"c\" => $false"),
                ("in nothing", "$none, $\"a\" => $false"),
            ],
        ),
        small_with(
            errors,
            "$errors, $any_error",
            "$bool",
            "r9 = list_contains_any r0, r1 @2:3",
            &[
                ("the last", "$some, $bad => $true"),
                ("not there", "$some, $worse => $false"),
                (
                    "a field that is no data",
                    "$odd_ones, $odd => fault internal 2:3",
                ),
            ],
        ),
        small_with(
            words("map_has"),
            "$counts, $str",
            "$bool",
            "r9 = map_has r0, r1",
            &[
                ("a key", "$ages, $\"b\" => $true"),
                ("not there", "$ages, $\"c\" => $false"),
            ],
        ),
    ]
}

fn nullable() -> Vec<Case> {
    let null = |name, ty| {
        let mut kit = Kit::new(name);
        kit.constant("null", TyRef::nullable(ty), ConstValue::Null);
        kit
    };
    // `from_nullable` has taken its operand when it fails.
    let mut moved = null("from_nullable moved", TypeId::STR);
    moved.code(
        "fn $it function @1:0 direct ($str? move) -> ($str)
          r0: own $str?
          r1: own $str
        b0:
          r1 = from_nullable move r0 @2:3
          return (r1)",
    );
    moved.run("a text", "$\"a\" => $\"a\"");
    moved.run("null", "$null => fault internal 2:3");
    // `to_nullable` takes, and copies.
    let mut to = Kit::new("to_nullable moved");
    to.code(
        "fn $it function @1:0 direct ($str move) -> ($str?)
          r0: own $str
          r1: own $str?
        b0:
          r1 = to_nullable move r0
          return (r1)",
    );
    to.run("a text", "$\"a\" => $\"a\"");
    vec![
        small(
            "to_nullable",
            "$int",
            "$int?",
            "r9 = to_nullable r0",
            &[("zero", "$0 => $0"), ("another", "$-7 => $-7")],
        ),
        to.finish(),
        small_with(
            null("copy of three words", TypeId::DECIMAL),
            "$decimal?",
            "$decimal?",
            "r9 = copy r0",
            &[("null", "$null => $null"), ("a value", "$1.5 => $1.5")],
        ),
        small_with(
            null("is_null", TypeId::DECIMAL),
            "$decimal?",
            "$bool",
            "r9 = is_null r0",
            &[("null", "$null => $true"), ("zero", "$0.0 => $false")],
        ),
        small_with(
            null("from_nullable", TypeId::DECIMAL),
            "$decimal?",
            "$decimal",
            "r9 = from_nullable r0 @2:3",
            &[
                ("zero", "$0.0 => $0.0"),
                ("null", "$null => fault internal 2:3"),
            ],
        ),
        moved.finish(),
    ]
}

fn checks() -> Vec<Case> {
    let mut kit = Kit::new("matches");
    kit.pattern("word", "[a-z]+");
    kit.pattern("digits", "[0-9]{2}");
    vec![
        small_with(
            kit,
            "$str",
            "$bool",
            "r9 = matches r0, $digits",
            &[
                ("the whole", "$\"42\" => $true"),
                ("a part", "$\"421\" => $false"),
            ],
        ),
        small(
            "check",
            "$bool",
            "$int",
            "check r0, $\"is too small\" @2:3\nr9 = const $1",
            &[
                ("goes on", "$true => $1"),
                ("stops", "$false => fault refinement 2:3"),
            ],
        ),
    ]
}

/// `jump`, `branch` and `switch`.
fn ways() -> Case {
    let mut kit = Kit::new("ways");
    kit.code(
        "fn $it function @1:0 direct ($int borrow, $bool borrow) -> ($str)
          r0: $int
          r1: $bool
          r2: ref $str
          r3: own $str
        b0:
          branch r1, b1, b5
        b1:
          switch r0, [b2, b3], b4
        b2:
          r2 = const $\"zero\"
          jump b6
        b3:
          r2 = const $\"one\"
          jump b6
        b4:
          r2 = const $\"many\"
          jump b6
        b5:
          r2 = const $\"none\"
          jump b6
        b6:
          r3 = retain r2
          return (r3)",
    );
    kit.run("the first target", "$0, $true => $\"zero\"");
    kit.run("the last target", "$1, $true => $\"one\"");
    kit.run("the first number behind", "$2, $true => $\"many\"");
    kit.run("a negative number", "$-1, $true => $\"many\"");
    kit.run("a large number", "$4294967296, $true => $\"many\"");
    kit.run("the other way", "$0, $false => $\"none\"");
    kit.finish()
}
