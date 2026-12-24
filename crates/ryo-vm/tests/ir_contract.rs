//! What LIR and the runtime both say, they say alike.
//!
//! `ryo-ir` does not depend on `ryo-rt`: it declares again what the two have
//! to agree on. This is the one place that sees both. Each pair of twins is
//! mapped both ways by a `match` without a wildcard, so that a case more on
//! either side does not compile here. Then the numbers, the words and the
//! rules that follow from them are compared.

use ryo_ir::image::Image;
use ryo_ir::lir::{
    abi as ir_abi, budget as ir_budget, examples, id as ir_id, operand as ir_operand, ty as ir,
};
use ryo_rt::{abi as rt_abi, desc as rt, layout as rt_layout, signal as rt_signal};

/// Two functions that map the cases of two enums to each other.
macro_rules! twins {
    ($to:ident, $back:ident: $a:ty = $b:ty { $($case:ident),+ $(,)? }) => {
        fn $to(x: $a) -> $b {
            match x { $(<$a>::$case => <$b>::$case),+ }
        }
        fn $back(x: $b) -> $a {
            match x { $(<$b>::$case => <$a>::$case),+ }
        }
        impl Twin for $a {
            const ALL: &'static [$a] = &[$(<$a>::$case),+];
        }
    };
}

/// An enum without payloads, all of whose cases are listed by [`twins`].
trait Twin: Sized + 'static {
    const ALL: &'static [Self];
}

twins!(status, status_back: ir_abi::Status = rt_abi::Status { Done, Failed, Waiting });
twins!(signal, signal_back: ir_abi::SignalKind = rt_abi::SignalKind { Cancel, Deadline, Retry });
twins!(fault, fault_back: ir_abi::FaultKind = rt_abi::FaultKind {
    Overflow, DivisionByZero, Index, Refinement, Conversion, Encoding, StoredData, NotUnique,
    StackOverflow, Expectation, Internal,
});
twins!(pass, pass_back: ir_abi::Pass = rt_abi::Pass { Borrow, Move });
twins!(format, format_back: ir::Format = rt::Format { Text, Json, Column });
twins!(direction, direction_back: ir::Direction = rt::Direction { Encode, Decode });
twins!(mode, mode_back: ir_operand::CheckMode = rt_signal::CheckMode { Deliver, Hold });
twins!(pending, pending_back: ir_budget::Pending = rt_signal::Pending { None, Held, Due });
twins!(slow, slow_back: ir_budget::Slow = rt_signal::Slow { Deliver, Yield, GoOn });

/// Both ways, and back to where it began.
fn there_and_back<A, B>(to: fn(A) -> B, back: fn(B) -> A)
where
    A: Twin + Copy + PartialEq + std::fmt::Debug,
{
    for x in A::ALL {
        assert_eq!(back(to(*x)), *x);
    }
}

#[test]
fn the_plain_twins_have_the_same_cases() {
    there_and_back(status, status_back);
    there_and_back(signal, signal_back);
    there_and_back(fault, fault_back);
    there_and_back(pass, pass_back);
    there_and_back(format, format_back);
    there_and_back(direction, direction_back);
    there_and_back(mode, mode_back);
    there_and_back(pending, pending_back);
    there_and_back(slow, slow_back);
}

#[test]
fn a_status_has_the_same_number() {
    for s in <ir_abi::Status as Twin>::ALL.iter().copied() {
        assert_eq!(s as u32, status(s) as u32);
        assert_eq!(ir_abi::Status::from_word(status(s) as u32), Some(s));
    }
    assert_eq!(ir_abi::Status::from_word(3), None);
}

#[test]
fn a_fault_has_the_same_name_and_place() {
    assert_eq!(ir_abi::FaultKind::ALL.map(fault), rt_abi::FaultKind::ALL);
    for k in ir_abi::FaultKind::ALL {
        assert_eq!(k.name(), fault(k).name());
    }
}

// ---- the budget ----

/// Each function of the word gives the same bits and the same answer, for the
/// words at the edges of both halves and for budgets from none to the most.
#[test]
fn a_budget_is_the_same_word() {
    let few = [0, 1, 2, 3, 1_000, u64::from(u32::MAX)];
    let most = (1 << 63) - 1;
    let halves = few.into_iter().chain([most - 1, most]);
    for word in halves.flat_map(|n| [n, 1 << 63 | n]) {
        let (a, b) = (ir_budget::Budget(word), rt_signal::Budget(word));
        assert_eq!(
            (a.left(), a.is_owed()),
            (b.left(), b.is_owed()),
            "{word:#x}"
        );
        assert_eq!(a.spend().0, b.spend().0, "{word:#x}");
        for suspending in [false, true] {
            let ((a, slow), (b, too)) = (a.step(suspending), b.step(suspending));
            assert_eq!((a.0, slow), (b.0, too), "{word:#x} {suspending}");
        }
    }
    for steps in [0, 1, 2, 1_000, u32::MAX] {
        let full = rt_signal::Budget::full(steps);
        assert_eq!(ir_budget::Budget::full(steps).0, full.0);
        for &p in ir_budget::Pending::ALL {
            let after = ir_budget::Budget::after_wait(steps, p);
            assert_eq!(after.0, rt_signal::Budget::after_wait(steps, pending(p)).0);
            for &m in ir_operand::CheckMode::ALL {
                for suspending in [false, true] {
                    let (a, does) = ir_budget::Budget::slow(steps, suspending, m, p);
                    let (b, too) = rt_signal::Budget::slow(steps, suspending, mode(m), pending(p));
                    let what = format!("{steps} {suspending} {m:?} {p:?}");
                    assert_eq!((a.0, slow(does)), (b.0, too), "{what}");
                }
            }
        }
    }
    for &m in ir_operand::CheckMode::ALL {
        assert_eq!(m.to_string(), mode(m).to_string());
    }
}

// ---- types ----

fn desc(t: ir_id::TypeId) -> rt::DescId {
    rt::DescId(t.0)
}

fn type_id(d: rt::DescId) -> ir_id::TypeId {
    ir_id::TypeId(d.0)
}

fn ty_ref(t: ir::TyRef) -> rt::TyRef {
    let ir::TyRef { ty, nullable } = t;
    rt::TyRef {
        desc: desc(ty),
        nullable,
    }
}

fn ty_ref_back(t: rt::TyRef) -> ir::TyRef {
    let rt::TyRef { desc, nullable } = t;
    ir::TyRef {
        ty: type_id(desc),
        nullable,
    }
}

fn ret(r: ir::Ret) -> rt::Ret {
    match r {
        ir::Ret::Void => rt::Ret::Void,
        ir::Ret::Never => rt::Ret::Never,
        ir::Ret::Value(t) => rt::Ret::Value(ty_ref(t)),
    }
}

fn ret_back(r: rt::Ret) -> ir::Ret {
    match r {
        rt::Ret::Void => ir::Ret::Void,
        rt::Ret::Never => ir::Ret::Never,
        rt::Ret::Value(t) => ir::Ret::Value(ty_ref_back(t)),
    }
}

fn id_key(k: ir::IdKey) -> rt::IdKey {
    match k {
        ir::IdKey::Generated => rt::IdKey::Generated,
        ir::IdKey::Declared(t) => rt::IdKey::Declared(desc(t)),
    }
}

fn id_key_back(k: rt::IdKey) -> ir::IdKey {
    match k {
        rt::IdKey::Generated => ir::IdKey::Generated,
        rt::IdKey::Declared(d) => ir::IdKey::Declared(type_id(d)),
    }
}

fn class(c: ir::OpaqueClass) -> rt::OpaqueClass {
    match c {
        ir::OpaqueClass::Data {
            encodable,
            constant_time,
        } => rt::OpaqueClass::Data {
            encodable,
            constant_time,
        },
        ir::OpaqueClass::Function => rt::OpaqueClass::Function,
        ir::OpaqueClass::Handle => rt::OpaqueClass::Handle,
    }
}

fn class_back(c: rt::OpaqueClass) -> ir::OpaqueClass {
    match c {
        rt::OpaqueClass::Data {
            encodable,
            constant_time,
        } => ir::OpaqueClass::Data {
            encodable,
            constant_time,
        },
        rt::OpaqueClass::Function => ir::OpaqueClass::Function,
        rt::OpaqueClass::Handle => ir::OpaqueClass::Handle,
    }
}

fn fields(fields: &[ir::FieldDecl]) -> Box<[rt::FieldDecl]> {
    let one = |f: &ir::FieldDecl| {
        let ir::FieldDecl { name, ty, optional } = f;
        rt::FieldDecl {
            name: name.clone(),
            ty: ty_ref(*ty),
            optional: *optional,
        }
    };
    fields.iter().map(one).collect()
}

fn fields_back(fields: &[rt::FieldDecl]) -> Box<[ir::FieldDecl]> {
    let one = |f: &rt::FieldDecl| ir::FieldDecl {
        name: f.name.clone(),
        ty: ty_ref_back(f.ty),
        optional: f.optional,
    };
    fields.iter().map(one).collect()
}

/// What the load does with a type.
fn kind(k: &ir::Kind) -> rt::Kind {
    match k {
        ir::Kind::Bool => rt::Kind::Bool,
        ir::Kind::Int => rt::Kind::Int,
        ir::Kind::Decimal => rt::Kind::Decimal,
        ir::Kind::Float => rt::Kind::Float,
        ir::Kind::Str => rt::Kind::Str,
        ir::Kind::Bytes => rt::Kind::Bytes,
        ir::Kind::Time => rt::Kind::Time,
        ir::Kind::Date => rt::Kind::Date,
        ir::Kind::Duration => rt::Kind::Duration,
        ir::Kind::Json => rt::Kind::Json,
        ir::Kind::Html => rt::Kind::Html,
        ir::Kind::Secret => rt::Kind::Secret,
        ir::Kind::Id { table, key } => rt::Kind::Id {
            table: table.clone(),
            key: id_key(*key),
        },
        ir::Kind::PlainEnum { cases } => rt::Kind::PlainEnum {
            cases: cases.clone(),
        },
        ir::Kind::List { elem } => rt::Kind::List {
            elem: ty_ref(*elem),
        },
        ir::Kind::Map { key, value } => rt::Kind::Map {
            key: ty_ref(*key),
            value: ty_ref(*value),
        },
        ir::Kind::Record { fields: f, row_of } => rt::Kind::Record {
            fields: fields(f),
            row_of: row_of.clone(),
        },
        ir::Kind::Enum { cases } => rt::Kind::Enum {
            cases: cases.iter().map(|c| desc(*c)).collect(),
        },
        ir::Kind::Case {
            parent,
            index,
            fields: f,
        } => rt::Kind::Case {
            parent: desc(*parent),
            index: *index,
            fields: fields(f),
        },
        ir::Kind::Error {
            status,
            fields: f,
            default_message,
        } => rt::Kind::Error {
            status: *status,
            fields: fields(f),
            default_message: default_message.clone(),
        },
        ir::Kind::Function { params, result } => rt::Kind::Function {
            params: params.iter().map(|p| ty_ref(*p)).collect(),
            result: ret(*result),
        },
        ir::Kind::Closure { function, captures } => rt::Kind::Closure {
            function: desc(*function),
            captures: fields(captures),
        },
        ir::Kind::Query { row } => rt::Kind::Query { row: ty_ref(*row) },
        ir::Kind::Stream { item } => rt::Kind::Stream {
            item: ty_ref(*item),
        },
        ir::Kind::Opaque { class: c } => rt::Kind::Opaque { class: class(*c) },
        ir::Kind::AnyError => rt::Kind::AnyError,
    }
}

fn kind_back(k: &rt::Kind) -> ir::Kind {
    match k {
        rt::Kind::Bool => ir::Kind::Bool,
        rt::Kind::Int => ir::Kind::Int,
        rt::Kind::Decimal => ir::Kind::Decimal,
        rt::Kind::Float => ir::Kind::Float,
        rt::Kind::Str => ir::Kind::Str,
        rt::Kind::Bytes => ir::Kind::Bytes,
        rt::Kind::Time => ir::Kind::Time,
        rt::Kind::Date => ir::Kind::Date,
        rt::Kind::Duration => ir::Kind::Duration,
        rt::Kind::Json => ir::Kind::Json,
        rt::Kind::Html => ir::Kind::Html,
        rt::Kind::Secret => ir::Kind::Secret,
        rt::Kind::Id { table, key } => ir::Kind::Id {
            table: table.clone(),
            key: id_key_back(*key),
        },
        rt::Kind::PlainEnum { cases } => ir::Kind::PlainEnum {
            cases: cases.clone(),
        },
        rt::Kind::List { elem } => ir::Kind::List {
            elem: ty_ref_back(*elem),
        },
        rt::Kind::Map { key, value } => ir::Kind::Map {
            key: ty_ref_back(*key),
            value: ty_ref_back(*value),
        },
        rt::Kind::Record { fields: f, row_of } => ir::Kind::Record {
            fields: fields_back(f),
            row_of: row_of.clone(),
        },
        rt::Kind::Enum { cases } => ir::Kind::Enum {
            cases: cases.iter().map(|c| type_id(*c)).collect(),
        },
        rt::Kind::Case {
            parent,
            index,
            fields: f,
        } => ir::Kind::Case {
            parent: type_id(*parent),
            index: *index,
            fields: fields_back(f),
        },
        rt::Kind::Error {
            status,
            fields: f,
            default_message,
        } => ir::Kind::Error {
            status: *status,
            fields: fields_back(f),
            default_message: default_message.clone(),
        },
        rt::Kind::Function { params, result } => ir::Kind::Function {
            params: params.iter().map(|p| ty_ref_back(*p)).collect(),
            result: ret_back(*result),
        },
        rt::Kind::Closure { function, captures } => ir::Kind::Closure {
            function: type_id(*function),
            captures: fields_back(captures),
        },
        rt::Kind::Query { row } => ir::Kind::Query {
            row: ty_ref_back(*row),
        },
        rt::Kind::Stream { item } => ir::Kind::Stream {
            item: ty_ref_back(*item),
        },
        rt::Kind::Opaque { class: c } => ir::Kind::Opaque {
            class: class_back(*c),
        },
        rt::Kind::AnyError => ir::Kind::AnyError,
    }
}

fn scalar(k: ir::ScalarKind) -> rt_layout::ScalarKind {
    use rt_layout::ScalarKind as R;
    match k {
        ir::ScalarKind::Bool => R::Bool,
        ir::ScalarKind::Int => R::Int,
        ir::ScalarKind::Float => R::Float,
        ir::ScalarKind::Time => R::Time,
        ir::ScalarKind::Date => R::Date,
        ir::ScalarKind::Duration => R::Duration,
        ir::ScalarKind::Enum { cases } => R::Enum { cases },
        ir::ScalarKind::Decimal => R::Decimal,
        ir::ScalarKind::Uuid => R::Uuid,
    }
}

fn scalar_back(k: rt_layout::ScalarKind) -> ir::ScalarKind {
    use rt_layout::ScalarKind as R;
    match k {
        R::Bool => ir::ScalarKind::Bool,
        R::Int => ir::ScalarKind::Int,
        R::Float => ir::ScalarKind::Float,
        R::Time => ir::ScalarKind::Time,
        R::Date => ir::ScalarKind::Date,
        R::Duration => ir::ScalarKind::Duration,
        R::Enum { cases } => ir::ScalarKind::Enum { cases },
        R::Decimal => ir::ScalarKind::Decimal,
        R::Uuid => ir::ScalarKind::Uuid,
    }
}

fn slot(s: ir::Slot) -> rt_layout::Slot {
    let repr = match s.repr {
        ir::Repr::Scalar(k) => rt_layout::Repr::Scalar(scalar(k)),
        ir::Repr::Ref => rt_layout::Repr::Ref,
    };
    rt_layout::Slot::new(repr, s.nullable)
}

fn slot_back(s: rt_layout::Slot) -> ir::Slot {
    let repr = match s.repr {
        rt_layout::Repr::Scalar(k) => ir::Repr::Scalar(scalar_back(k)),
        rt_layout::Repr::Ref => ir::Repr::Ref,
    };
    ir::Slot {
        repr,
        nullable: s.nullable,
    }
}

/// Every representation has the same words on both sides.
#[test]
fn a_slot_has_the_same_words() {
    let scalars = [
        ir::ScalarKind::Bool,
        ir::ScalarKind::Int,
        ir::ScalarKind::Float,
        ir::ScalarKind::Time,
        ir::ScalarKind::Date,
        ir::ScalarKind::Duration,
        ir::ScalarKind::Enum { cases: 1 },
        ir::ScalarKind::Enum { cases: 70_000 },
        ir::ScalarKind::Decimal,
        ir::ScalarKind::Uuid,
    ];
    let reprs = scalars.map(ir::Repr::Scalar);
    for repr in reprs.into_iter().chain([ir::Repr::Ref]) {
        for nullable in [false, true] {
            let s = ir::Slot { repr, nullable };
            assert_eq!(s.words(), slot(s).words(), "{s:?}");
            assert_eq!(s.is_ref(), slot(s).storage().is_ref(), "{s:?}");
            assert_eq!(slot_back(slot(s)), s);
        }
    }
}

/// The runtime's table of the types of an image, as the load makes it.
fn table(types: &ir::TypeTable) -> rt::DescTable {
    let mut b = rt::DescBuilder::new();
    for (t, e) in types.iter() {
        let k = kind(&e.kind);
        assert_eq!(kind_back(&k), e.kind);
        if t.0 >= rt::BUILTIN_COUNT {
            assert_eq!(b.add(e.name.clone(), k), desc(t));
        }
        for (f, d, p) in e.codecs.iter() {
            let plan = rt::CodecPlanId(p.0);
            b.set_codec(desc(t), format(f), direction(d), plan).unwrap();
        }
    }
    b.build().unwrap_or_else(|e| panic!("{e}"))
}

/// Compares all that LIR says of types with what the table says.
fn compare(types: &ir::TypeTable) {
    let table = table(types);
    assert_eq!(table.len(), types.len());
    for (t, e) in types.iter() {
        let d = table.get(desc(t)).unwrap();
        assert_eq!(d.name(), &*e.name);
        assert_eq!(kind_back(d.kind()), e.kind);
        for nullable in [false, true] {
            let ours = types.slot(ir::TyRef { ty: t, nullable }).unwrap();
            assert_eq!(slot(ours), d.slot(nullable), "{}", e.name);
            assert_eq!(ours.words(), d.slot(nullable).words(), "{}", e.name);
        }
        assert_eq!(types.is_data(t), d.is_data(), "{}: data", e.name);
        assert_eq!(types.is_ordered(t), d.ordered(), "{}: ordered", e.name);
        assert_eq!(d.field_decls().len(), e.kind.fields().len());
        for (f, x) in <ir::Format as Twin>::ALL.iter().flat_map(|f| {
            let all = <ir::Direction as Twin>::ALL.iter();
            all.map(move |d| (*f, *d))
        }) {
            let plan = d.codecs().get(format(f), direction(x)).map(|p| p.0);
            assert_eq!(e.codecs.get(f, x).map(|p| p.0), plan);
        }
        for (u, g) in types.iter() {
            let given = table.get(desc(u)).unwrap();
            assert_eq!(
                types.same_type(t, u),
                table.same_type(desc(t), desc(u)),
                "{} and {}",
                e.name,
                g.name
            );
            assert_eq!(
                types.accepts(t, u),
                table.accepts(desc(t), given),
                "{} accepts {}",
                e.name,
                g.name
            );
        }
    }
}

#[test]
fn the_built_in_types_have_the_same_ids() {
    let types = ir::TypeTable::new();
    assert_eq!(types.len(), rt::BUILTIN_COUNT as usize);
    compare(&types);
    for (ours, theirs) in [
        (ir_id::TypeId::BOOL, rt::DescId::BOOL),
        (ir_id::TypeId::INT, rt::DescId::INT),
        (ir_id::TypeId::DECIMAL, rt::DescId::DECIMAL),
        (ir_id::TypeId::FLOAT, rt::DescId::FLOAT),
        (ir_id::TypeId::STR, rt::DescId::STR),
        (ir_id::TypeId::BYTES, rt::DescId::BYTES),
        (ir_id::TypeId::TIME, rt::DescId::TIME),
        (ir_id::TypeId::DATE, rt::DescId::DATE),
        (ir_id::TypeId::DURATION, rt::DescId::DURATION),
        (ir_id::TypeId::JSON, rt::DescId::JSON),
        (ir_id::TypeId::HTML, rt::DescId::HTML),
        (ir_id::TypeId::SECRET, rt::DescId::SECRET),
        (ir_id::TypeId::ERROR, rt::DescId::ERROR),
    ] {
        assert_eq!(desc(ours), theirs);
        assert_eq!(type_id(theirs), ours);
    }
}

#[test]
fn the_types_of_the_examples_make_a_table() {
    for e in examples::all() {
        let image = Image::read(&e.image.to_bytes()).unwrap();
        compare(image.types());
    }
}

/// One type of each kind, and types that are one type written twice, taken
/// apart by whether they are data, whether they have an order, and what each
/// accepts.
#[test]
fn types_of_every_kind_follow_the_same_rules() {
    use ir::{FieldDecl, IdKey, Kind, OpaqueClass, Ret, TyRef};
    use ir_id::{PlanId, TypeId};
    let mut b = ryo_ir::image::ImageBuilder::new([0; 32]);
    let of = TyRef::of;
    let (int, str) = (TypeId::INT, TypeId::STR);
    let record = |fields: &[FieldDecl]| Kind::Record {
        fields: fields.into(),
        row_of: None,
    };
    let list = |t: TypeId| Kind::List { elem: of(t) };
    let map = |k: TypeId, v: TypeId| Kind::Map {
        key: of(k),
        value: of(v),
    };
    let function = |result| Kind::Function {
        params: [of(int)].into(),
        result,
    };

    // The same record with its fields in another order, and what is built
    // from each.
    let (x, y) = (FieldDecl::new("x", int), FieldDecl::optional("y", str));
    let ab = b.add_type("{ x, y }", record(&[x.clone(), y.clone()]));
    let ba = b.add_type("{ y, x }", record(&[y.clone(), x.clone()]));
    b.add_type("{ x }", record(std::slice::from_ref(&x)));
    b.add_type(
        "{ x, y: str }",
        record(&[x.clone(), FieldDecl::new("y", str)]),
    );
    b.add_type("[ab]", list(ab));
    b.add_type("[ba]", list(ba));
    b.add_type(
        "[ab?]",
        Kind::List {
            elem: TyRef::nullable(ab),
        },
    );
    b.add_type("map<int, ab>", map(int, ab));
    b.add_type("map<int, ba>", map(int, ba));
    b.add_type("map<str, ab>", map(str, ab));
    b.add_type("[int]", list(int));
    b.add_type("[str]", list(str));
    b.add_type("[json]", list(TypeId::JSON));
    let row = b.add_type(
        "Row",
        Kind::Record {
            fields: [x.clone(), y.clone()].into(),
            row_of: Some("rows".into()),
        },
    );
    let color = Kind::PlainEnum {
        cases: ["a".into(), "b".into()].into(),
    };
    let color = b.add_type("Color", color.clone());
    b.add_type("[Color]", list(color));

    let shape = b.reserve_type();
    let case = |index, fields: &[FieldDecl]| Kind::Case {
        parent: shape,
        index,
        fields: fields.into(),
    };
    let dot = b.add_type("Shape.dot", case(0, &[]));
    let line = b.add_type("Shape.line", case(1, std::slice::from_ref(&x)));
    let cases = [dot, line].into();
    b.define_type(shape, "Shape", Kind::Enum { cases });

    let error = |fields: &[FieldDecl]| Kind::Error {
        status: 404,
        fields: fields.into(),
        default_message: "no".into(),
    };
    let missing = b.add_type("Missing", error(std::slice::from_ref(&x)));
    b.add_type("Gone", error(&[]));
    b.add_type("[Error]", list(TypeId::ERROR));
    b.add_type("[Missing]", list(missing));
    b.add_type(
        "{ last: Error }",
        record(&[FieldDecl::new("last", TypeId::ERROR)]),
    );

    let given = b.add_type("fn(int): int", function(Ret::Value(of(int))));
    let again = b.add_type("fn(int): int, again", function(Ret::Value(of(int))));
    b.add_type("fn(int): void", function(Ret::Void));
    b.add_type("fn(int): never", function(Ret::Never));
    for (name, function) in [("one", given), ("two", again)] {
        let captures = [x.clone()].into();
        b.add_type(name, Kind::Closure { function, captures });
    }
    b.add_type("{ f: fn(int): int }", record(&[FieldDecl::new("f", given)]));
    b.add_type("[fn(int): int]", list(given));

    for (name, key) in [
        ("id<a>", IdKey::Generated),
        ("id<b>", IdKey::Generated),
        ("id<c>", IdKey::Declared(int)),
        ("id<d>", IdKey::Declared(str)),
    ] {
        let table = name[3..4].into();
        let id = b.add_type(name, Kind::Id { table, key });
        b.add_type(format!("[{name}]"), list(id));
    }
    b.add_type("query<Row>", Kind::Query { row: of(row) });
    b.add_type("stream<Row>", Kind::Stream { item: of(row) });
    let mut opaque = vec![OpaqueClass::Function, OpaqueClass::Handle];
    for (encodable, constant_time) in [(false, false), (false, true), (true, false), (true, true)] {
        opaque.push(OpaqueClass::Data {
            encodable,
            constant_time,
        });
    }
    for (i, class) in opaque.into_iter().enumerate() {
        assert_eq!(class_back(self::class(class)), class);
        let t = b.add_type(format!("opaque {i}"), Kind::Opaque { class });
        b.add_type(format!("[opaque {i}]"), list(t));
    }

    // A codec in every slot of one type, each of its own number.
    for n in 0..6 {
        b.add_plan(ir_abi::PlanSig::default(), n, b"");
    }
    for (n, (f, d)) in ir::Codecs::SLOTS.into_iter().enumerate() {
        b.set_codec(ab, f, d, PlanId(n as u32));
    }
    let image = b.finish().unwrap_or_else(|e| panic!("{e}"));
    compare(image.types());
}

// ---- natives ----

fn type_arg(a: ir_abi::TypeArg) -> rt_abi::TypeArg {
    let ir_abi::TypeArg { index, nullable } = a;
    if nullable {
        rt_abi::TypeArg::nullable(index)
    } else {
        rt_abi::TypeArg::new(index)
    }
}

fn type_arg_back(a: rt_abi::TypeArg) -> ir_abi::TypeArg {
    ir_abi::TypeArg {
        index: a.index() as u8,
        nullable: a.is_nullable(),
    }
}

/// The slot of a type: that of the type, or an open reference's.
fn slot_type(types: &ir::TypeTable, s: ir_abi::SlotType) -> rt_layout::Slot {
    match s {
        ir_abi::SlotType::Fixed(t) => slot(types.slot(t).unwrap()),
        ir_abi::SlotType::Open { nullable } => rt_layout::Slot::new(rt_layout::Repr::Ref, nullable),
    }
}

fn value_of(types: &ir::TypeTable, v: ir_abi::ValueOf) -> rt_abi::ValueOf {
    match v {
        ir_abi::ValueOf::Slot(s) => rt_abi::ValueOf::Slot(slot_type(types, s)),
        ir_abi::ValueOf::Arg(a) => rt_abi::ValueOf::Arg(type_arg(a)),
    }
}

fn shape(types: &ir::TypeTable, r: ir_abi::ResultShape) -> rt_abi::ResultShape {
    use rt_abi::ResultShape as R;
    match r {
        ir_abi::ResultShape::Void => R::Void,
        ir_abi::ResultShape::Never => R::Never,
        ir_abi::ResultShape::Value(s) => R::Value(slot_type(types, s)),
        ir_abi::ResultShape::Arg(a) => R::Arg(type_arg(a)),
        ir_abi::ResultShape::Receiver => R::Receiver,
        ir_abi::ResultShape::ReceiverAnd(v) => R::ReceiverAnd(value_of(types, v)),
    }
}

/// The way back, which has the slot and not the type: a reference comes
/// back open, a scalar as `of` finds it.
fn shape_back(
    of: impl Fn(rt_layout::Slot) -> ir_abi::SlotType,
    r: rt_abi::ResultShape,
) -> ir_abi::ResultShape {
    use rt_abi::ResultShape as R;
    match r {
        R::Void => ir_abi::ResultShape::Void,
        R::Never => ir_abi::ResultShape::Never,
        R::Value(s) => ir_abi::ResultShape::Value(of(s)),
        R::Arg(a) => ir_abi::ResultShape::Arg(type_arg_back(a)),
        R::Receiver => ir_abi::ResultShape::Receiver,
        R::ReceiverAnd(v) => ir_abi::ResultShape::ReceiverAnd(match v {
            rt_abi::ValueOf::Slot(s) => ir_abi::ValueOf::Slot(of(s)),
            rt_abi::ValueOf::Arg(a) => ir_abi::ValueOf::Arg(type_arg_back(a)),
        }),
    }
}

/// The type of an ordinary parameter stands in the runtime's form and
/// beside LIR's.
fn form(types: &ir::TypeTable, p: ir_abi::NativeParam) -> rt_abi::ParamForm {
    use rt_abi::ParamForm as R;
    match p.form {
        ir_abi::ParamForm::Ordinary => R::Ordinary(match value_of(types, p.ty) {
            rt_abi::ValueOf::Slot(s) => rt_abi::FormType::Slot(s),
            rt_abi::ValueOf::Arg(a) => rt_abi::FormType::Arg(a),
        }),
        ir_abi::ParamForm::Block => R::Block,
        ir_abi::ParamForm::Receiver => R::Receiver,
        ir_abi::ParamForm::TypeArg => R::TypeArg,
        ir_abi::ParamForm::Job => R::Job,
        ir_abi::ParamForm::JobArgs => R::JobArgs,
        ir_abi::ParamForm::Contexts => R::Contexts,
        ir_abi::ParamForm::Choice => R::Choice,
    }
}

fn form_back(p: rt_abi::ParamForm) -> ir_abi::ParamForm {
    use rt_abi::ParamForm as R;
    match p {
        R::Ordinary(
            rt_abi::FormType::Open | rt_abi::FormType::Slot(_) | rt_abi::FormType::Arg(_),
        ) => ir_abi::ParamForm::Ordinary,
        R::Block => ir_abi::ParamForm::Block,
        R::Receiver => ir_abi::ParamForm::Receiver,
        R::TypeArg => ir_abi::ParamForm::TypeArg,
        R::Job => ir_abi::ParamForm::Job,
        R::JobArgs => ir_abi::ParamForm::JobArgs,
        R::Contexts => ir_abi::ParamForm::Contexts,
        R::Choice => ir_abi::ParamForm::Choice,
    }
}

/// The result that a function's signature asks for, whose native has this
/// shape.
fn result_form(r: rt_abi::ResultShape) -> rt_abi::ResultForm {
    use rt_abi::{FormType, ResultForm, ResultShape as R, ValueOf};
    match r {
        R::Void | R::Receiver => ResultForm::Void,
        R::Never => ResultForm::Never,
        R::Value(s) | R::ReceiverAnd(ValueOf::Slot(s)) => ResultForm::Value(FormType::Slot(s)),
        R::Arg(a) | R::ReceiverAnd(ValueOf::Arg(a)) => ResultForm::Value(FormType::Arg(a)),
    }
}

/// Whether the runtime takes the native that `n` says. This is what the
/// load asks with the signature of the binding table in place of `sig`.
fn runtime_takes(types: &ir::TypeTable, n: &ir_abi::NativeDecl) -> Result<(), rt_abi::FormError> {
    let forms: Vec<_> = n.params.iter().map(|p| form(types, *p)).collect();
    let values = n.params.iter().zip(&forms).filter_map(|(p, f)| {
        assert_eq!(form_back(*f), p.form);
        let param = f.param()?;
        assert_eq!(pass_back(param.pass), p.pass, "{f:?}");
        Some(param)
    });
    let params: Vec<_> = values.collect();
    let result = shape(types, n.result);
    let sig = rt_abi::NativeSig::new(&params, result);
    rt_abi::check_forms(&forms, result_form(result), &sig)
}

#[test]
fn the_natives_of_the_examples_fit_the_runtime() {
    let mut symbols = Vec::new();
    for e in examples::all() {
        for n in e.image.natives() {
            runtime_takes(e.image.types(), n).unwrap_or_else(|x| panic!("{}: {x}", n.symbol));
            symbols.push(n.symbol.to_string());
        }
    }
    assert!(!symbols.is_empty());
}

/// Every form in every place, up to three of them: an image takes the
/// native where `check_forms` takes its signature.
#[test]
fn a_native_is_taken_by_both_or_by_neither() {
    use ir_abi::{NativeDecl, NativeParam, ParamForm, ResultShape, SlotType, TypeArg, ValueOf};
    assert_eq!(ir_abi::MAX_NATIVE_PARAMS, rt_abi::MAX_PARAMS);
    let types = ir::TypeTable::new();
    let int = ir::TyRef::of(ir_id::TypeId::INT);
    let arg = TypeArg::nullable(1);
    let forms = [
        NativeParam::ordinary(ValueOf::fixed(int)),
        NativeParam::ordinary(ValueOf::Arg(arg)),
        NativeParam::ordinary(ValueOf::Slot(SlotType::Open { nullable: true })),
        NativeParam::of_form(ParamForm::Block),
        NativeParam::RECEIVER,
        NativeParam::of_form(ParamForm::TypeArg),
        NativeParam::of_form(ParamForm::Job),
        NativeParam::of_form(ParamForm::JobArgs),
        NativeParam::of_form(ParamForm::Contexts),
        NativeParam::of_form(ParamForm::Choice),
    ];
    let mut lists: Vec<Vec<NativeParam>> = vec![Vec::new()];
    // Nothing here is unsafe, so Miri takes the short ones alone.
    let most = if cfg!(miri) { 2 } else { 3 };
    for n in 0..most {
        let longer: Vec<_> = lists
            .iter()
            .filter(|l| l.len() == n)
            .flat_map(|l| forms.iter().map(|f| [&l[..], &[*f]].concat()))
            .collect();
        lists.extend(longer);
    }
    assert_eq!(
        lists.len(),
        (0..=most as u32).map(|n| 10_usize.pow(n)).sum()
    );
    let of_scalar = |s: rt_layout::Slot| match slot_back(s).repr {
        ir::Repr::Scalar(k) => {
            assert_eq!(k, ir::ScalarKind::Int);
            SlotType::Fixed(int)
        }
        ir::Repr::Ref => SlotType::Open {
            nullable: s.nullable,
        },
    };
    let taken = |n: &NativeDecl| {
        let mut b = ryo_ir::image::ImageBuilder::new([0; 32]);
        b.add_native(n.clone());
        b.finish().is_ok()
    };
    let mut both = 0;
    for params in lists {
        let updating = params
            .first()
            .is_some_and(|p| p.form == ParamForm::Receiver);
        for result in [
            ResultShape::Void,
            ResultShape::Value(SlotType::Fixed(int)),
            ResultShape::Arg(arg),
            ResultShape::Receiver,
            ResultShape::ReceiverAnd(ValueOf::fixed(int)),
            ResultShape::ReceiverAnd(ValueOf::OPEN),
            ResultShape::ReceiverAnd(ValueOf::Arg(arg)),
        ] {
            assert_eq!(shape_back(of_scalar, shape(&types, result)), result);
            // A signature cannot ask for a receiver that it does not have.
            if updating != result.has_receiver() {
                continue;
            }
            let n = NativeDecl {
                symbol: "std_x".into(),
                params: params.clone().into(),
                result,
                waits: false,
            };
            let theirs = runtime_takes(&types, &n);
            assert_eq!(taken(&n), theirs.is_ok(), "{n:?}: {theirs:?}");
            both += u32::from(theirs.is_ok());
        }
    }
    assert!(both > if cfg!(miri) { 10 } else { 100 }, "{both}");
    for (count, fits) in [(64, true), (65, false)] {
        let n = NativeDecl {
            symbol: "std_x".into(),
            params: vec![forms[0]; count].into(),
            result: ResultShape::Never,
            waits: false,
        };
        assert_eq!((taken(&n), runtime_takes(&types, &n).is_ok()), (fits, fits));
        let result = shape(&types, ResultShape::Never);
        assert_eq!(shape_back(of_scalar, result), ResultShape::Never);
    }
}

/// The type that a type argument stands for in a call, and the types of a
/// call, are the same on both sides.
#[test]
fn a_type_argument_stands_for_the_same_type() {
    use ryo_ir::lir::wire::List;
    let table = table(&ir::TypeTable::new());
    let int = ir::Ret::Value(ir::TyRef::of(ir_id::TypeId::INT));
    let str = ir::Ret::Value(ir::TyRef::nullable(ir_id::TypeId::STR));
    let args = [int, str, ir::Ret::Void, ir::Ret::Never];
    let theirs = args.map(ret);
    assert_eq!(theirs.map(ret_back), args);
    for index in 0..5 {
        for a in [
            ir_abi::TypeArg::new(index),
            ir_abi::TypeArg::nullable(index),
        ] {
            assert_eq!(type_arg_back(type_arg(a)), a);
            let there = type_arg(a).resolve(&theirs, &table).ok();
            assert_eq!(a.resolve(List::of(&args)).map(ret), there, "{a:?}");
        }
    }
    let ours = ir_abi::CallTypes::updating(ir_id::TypeId::STR, int).with_args(&args);
    let there = rt_abi::CallTypes::new(&theirs).updating(rt::DescId::STR, theirs[0]);
    assert_eq!(ours.result.map(desc), there.result());
    assert_eq!(ours.value.map(ret), there.value());
    let given: Vec<_> = ours.type_args.iter().map(ret).collect();
    assert_eq!(given, there.type_args());
}
