//! From the forms of a signature to a native's parameters and result, and
//! the records a library crate registers: written without `unsafe`, as such
//! a crate must.

#![forbid(unsafe_code)]

use ryo_rt::abi::testing::TestArena;
use ryo_rt::abi::{
    Args, CallArg, CallTypes, Called, FormError, FormType, Moved, Native, NativeCx, NativeFn,
    NativeSig, NewObj, OpaqueType, Owned, Param, ParamForm, Pass, ResultForm, ResultShape, Results,
    Status, TypeArg, Updated, Value, ValueOf, check_forms,
};
use ryo_rt::abi::{CalledUpdating, testing::TestReply};
use ryo_rt::desc::{
    DescBuilder, DescId, DescTable, FieldDecl, Kind, OpaqueClass, OwnerHooks, Ret, TyRef,
};
use ryo_rt::layout::{Repr, Scalar, ScalarKind, Slot};
use ryo_rt::rc::make_unique;

const INT: Slot = Slot::scalar(ScalarKind::Int);
const T: TypeArg = TypeArg::new(0);

const fn slot(s: Slot) -> ParamForm {
    ParamForm::Ordinary(FormType::Slot(s))
}

const fn arg(a: TypeArg) -> ParamForm {
    ParamForm::Ordinary(FormType::Arg(a))
}

const OPEN: ParamForm = ParamForm::Ordinary(FormType::Open);

/// `fn enqueue(j: job, ...job, delay: ...)`-like: each form of a job, then a
/// block. Answers a text made of what it was given.
struct Job;

impl Native for Job {
    const SIG: NativeSig<'static> = NativeSig::new(
        &[Param::job(), Param::job_args()],
        ResultShape::Value(Slot::REF),
    );

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let name = args.val(0).unwrap().str().unwrap();
        let given = args.val(1).unwrap();
        let mut text = name.to_owned();
        for (i, f) in given.desc().field_decls().iter().enumerate() {
            text += &format!(" {}={:?}", f.name, given.field(i).unwrap().as_scalar());
        }
        out.put(str(cx, &text)).unwrap();
        Status::Done
    }
}

/// A native that sets contexts for its block and yields what it yields.
struct WithContexts;

impl Native for WithContexts {
    const SIG: NativeSig<'static> =
        NativeSig::new(&[Param::contexts(), Param::block()], ResultShape::Arg(T));

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        assert_eq!(args.val(0).unwrap().desc().field_index("user"), Some(0));
        match cx.call_fn(args.pass(1), &[]).unwrap() {
            Called::Done(v) => {
                out.put_value(v).unwrap();
                Status::Done
            }
            Called::Failed(f) => cx.fail(f),
            Called::Waiting(_) => panic!("it does not wait"),
        }
    }
}

/// `fn size(limit: int, of: str | [T]) -> int`: a choice, told apart by the
/// header: a built-in member by its descriptor, another by its kind.
struct SizeOf;

impl Native for SizeOf {
    const SIG: NativeSig<'static> =
        NativeSig::new(&[Param::new(INT), Param::choice()], ResultShape::Value(INT));

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let v = args.val(1).unwrap();
        let n = if cx.descs().accepts(DescId::STR, v.desc()) {
            v.str().unwrap().len()
        } else {
            match v.desc().kind() {
                Kind::List { .. } => v.list_len().unwrap(),
                Kind::Case { parent, index, .. } => (parent.index() * 1000) + *index as usize,
                other => panic!("{other:?}"),
            }
        };
        out.put_int(n as i64).unwrap();
        Status::Done
    }
}

/// `fn push<T>(var xs: [T], x: T) -> void`.
struct Push;

impl Native for Push {
    const SIG: NativeSig<'static> =
        NativeSig::new(&[Param::receiver(), Param::of(T)], ResultShape::Receiver);

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let mut xs = make_unique(cx, args.take(0).unwrap()).unwrap();
        xs.as_mut().push(cx, args.value(1)).unwrap();
        out.put_updated(xs.into_owned(), Value::Void).unwrap();
        Status::Done
    }
}

fn str<'r>(cx: &mut NativeCx<'_, 'r>, s: &str) -> Owned<'r> {
    let descs = cx.descs();
    NewObj::byte_string(cx, &descs[DescId::STR], s.as_bytes()).unwrap()
}

static HOOKS: OwnerHooks = OwnerHooks::slots();

/// What a library crate exports.
static FUNCTIONS: &[NativeFn] = &[
    NativeFn::new::<Job>("test.job"),
    NativeFn::new::<WithContexts>("test.with_contexts"),
    NativeFn::new::<SizeOf>("test.size_of"),
    NativeFn::new::<Push>("test.push"),
];

static TYPES: &[OpaqueType] = &[
    OpaqueType::new(
        "test.Path",
        OpaqueClass::Data {
            encodable: true,
            constant_time: false,
        },
    )
    .with_hooks(&HOOKS),
    OpaqueType::new(
        "test.Seal",
        OpaqueClass::Data {
            encodable: false,
            constant_time: true,
        },
    ),
    OpaqueType::new("test.Socket", OpaqueClass::Handle),
];

/// The forms of the four functions, as their signatures declare them.
const DECLARED: [(&[ParamForm], ResultForm); 4] = [
    (
        &[ParamForm::Job, ParamForm::JobArgs],
        ResultForm::Value(FormType::Slot(Slot::REF)),
    ),
    (
        &[ParamForm::Contexts, ParamForm::Block],
        ResultForm::Value(FormType::Arg(T)),
    ),
    (
        &[slot(INT), ParamForm::Choice],
        ResultForm::Value(FormType::Slot(INT)),
    ),
    (&[ParamForm::Receiver, arg(T)], ResultForm::Void),
];

#[test]
fn each_record_fits_the_forms_of_its_signature() {
    for (f, (forms, result)) in FUNCTIONS.iter().zip(DECLARED) {
        assert_eq!(
            check_forms(forms, result, f.sig()),
            Ok(()),
            "{}",
            f.symbol()
        );
    }
    // Records are plain constants: made in one, and compared by symbol. The
    // address of an entry says nothing, for a function can have several;
    // `abi9_entry.rs` calls entries through records.
    const ONE: NativeFn = NativeFn::new::<Push>("test.push");
    assert_eq!(ONE.symbol(), FUNCTIONS[3].symbol());
    assert_eq!(ONE.sig().params, Push::SIG.params);
}

#[test]
fn the_record_of_an_opaque_type_gives_its_descriptor() {
    let mut b = DescBuilder::new();
    let ids: Vec<DescId> = TYPES
        .iter()
        .map(|t| {
            let id = b.add(t.symbol(), Kind::Opaque { class: t.class() });
            if let Some(h) = t.hooks() {
                b.set_hooks(id, h).unwrap();
            }
            id
        })
        .collect();
    let descs = b.build().unwrap();
    assert!(descs[ids[0]].hooks().is_some_and(OwnerHooks::has_slots));
    assert!(descs[ids[1]].hooks().is_none());
    assert_eq!(
        descs[ids[2]].kind(),
        &Kind::Opaque {
            class: OpaqueClass::Handle
        }
    );
}

struct Table {
    descs: DescTable,
    ints: DescId,
    args: DescId,
    contexts: DescId,
    block: DescId,
    shape: DescId,
    case: DescId,
}

fn table() -> Table {
    let mut b = DescBuilder::new();
    let int = TyRef::of(DescId::INT);
    let ints = b.add("[int]", Kind::List { elem: int });
    let record = |fields: Vec<FieldDecl>| Kind::Record {
        fields: fields.into(),
        row_of: None,
    };
    let args = b.add(
        "the arguments of a job",
        record(vec![
            FieldDecl::new("id", int),
            FieldDecl::new("times", TyRef::nullable(DescId::INT)),
        ]),
    );
    let contexts = b.add(
        "contexts",
        record(vec![FieldDecl::new("user", TyRef::of(DescId::STR))]),
    );
    let f = b.add(
        "() -> int",
        Kind::Function {
            params: [].into(),
            result: Ret::Value(int),
        },
    );
    let block = b.add(
        "a block",
        Kind::Closure {
            function: f,
            captures: [].into(),
        },
    );
    let shape = b.reserve("Shape");
    let case = b.add(
        "Shape.Square",
        Kind::Case {
            parent: shape,
            index: 0,
            fields: [FieldDecl::new("side", int)].into(),
        },
    );
    b.define(
        shape,
        Kind::Enum {
            cases: [case].into(),
        },
    )
    .unwrap();
    Table {
        descs: b.build().unwrap(),
        ints,
        args,
        contexts,
        block,
        shape,
        case,
    }
}

#[test]
fn each_form_reaches_its_native() {
    let t = table();
    let arena = TestArena::new();
    let mut host = arena.host(&t.descs).with_call(Box::new(|_, _| {
        TestReply::Done(Value::Scalar(Scalar::Int(9)))
    }));
    let mut cx = NativeCx::new(&mut host);
    let cx = &mut cx;
    let done = |c: Result<Called<'_>, _>| match c.unwrap() {
        Called::Done(v) => format!("{v:?}"),
        other => panic!("{other:?}"),
    };

    // A job's name and its arguments, a default filled in by the caller.
    let name = str(cx, "mail.send");
    let mut args = NewObj::fields(cx, &t.descs[t.args]).unwrap();
    args.set_scalar(0, Scalar::Int(3)).unwrap();
    args.set_null(1).unwrap();
    let args = args.finish().unwrap();
    let Called::Done(Value::Obj(v)) = cx
        .call_native::<Job>(
            &[CallArg::owned(&name), CallArg::owned(&args)],
            Some(DescId::STR),
        )
        .unwrap()
    else {
        panic!("a text")
    };
    assert_eq!(v.val().str(), Some("mail.send id=Some(Int(3)) times=None"));

    // Contexts, and a block whose result is a type argument.
    let user = str(cx, "ada");
    let mut contexts = NewObj::fields(cx, &t.descs[t.contexts]).unwrap();
    contexts.set(0, user).unwrap();
    let contexts = contexts.finish().unwrap();
    let block = NewObj::closure(cx, &t.descs[t.block], 0)
        .unwrap()
        .finish()
        .unwrap();
    let types = [Ret::Value(TyRef::of(DescId::INT))];
    let called = cx.call_native_with::<WithContexts>(
        &[CallArg::owned(&contexts), CallArg::owned(&block)],
        CallTypes::new(&types),
    );
    assert_eq!(done(called), "Scalar(Int(9))");

    // The members of a choice.
    let five = CallArg::scalar(Scalar::Int(5));
    let mut ints = NewObj::list(cx, &t.descs[t.ints], 2).unwrap();
    ints.push_scalar(Scalar::Int(1)).unwrap();
    ints.push_scalar(Scalar::Int(2)).unwrap();
    let ints = ints.finish().unwrap();
    let mut square = NewObj::fields(cx, &t.descs[t.case]).unwrap();
    square.set_scalar(0, Scalar::Int(4)).unwrap();
    let square = square.finish().unwrap();
    for (v, want) in [
        (&name, 9),
        (&ints, 2),
        (&square, t.shape.index() as i64 * 1000),
    ] {
        let called = cx.call_native::<SizeOf>(&[five, CallArg::owned(v)], None);
        assert_eq!(done(called), format!("Scalar(Int({want}))"));
    }

    // An updated receiver, and a parameter of a type argument.
    let xs = Moved::new(ints);
    let called = cx
        .call_updating::<Push>(
            &[CallArg::moved(&xs), five],
            CallTypes::new(&types).with_result(t.ints),
        )
        .unwrap();
    let CalledUpdating::Done(Updated { receiver, value }) = called else {
        panic!("{called:?}")
    };
    assert!(matches!(value, Value::Void));
    assert_eq!(receiver.val().list_len(), Some(3));
}

/// The first difference between `forms`, `result` and a native of `params`
/// and `shape`.
fn differs(
    forms: &[ParamForm],
    result: ResultForm,
    params: &[Param],
    shape: ResultShape,
) -> FormError {
    let sig = NativeSig::new(params, shape);
    let e = check_forms(forms, result, &sig).unwrap_err();
    assert!(!e.to_string().is_empty());
    e
}

#[test]
fn another_number_of_parameters_is_refused() {
    // A type argument has none; every other form has one.
    let forms = [ParamForm::TypeArg, slot(INT), ParamForm::JobArgs];
    let two = [Param::new(INT), Param::job_args()];
    let ok = NativeSig::new(&two, ResultShape::Void);
    assert_eq!(check_forms(&forms, ResultForm::Void, &ok), Ok(()));
    for (params, given) in [
        (&[Param::new(INT)][..], 1),
        (&[Param::new(INT), Param::job_args(), Param::block()], 3),
    ] {
        assert_eq!(
            differs(&forms, ResultForm::Void, params, ResultShape::Void),
            FormError::Count { expected: 2, given }
        );
    }
}

#[test]
fn another_pass_is_refused() {
    let receiver = [ParamForm::Receiver];
    assert_eq!(
        differs(
            &receiver,
            ResultForm::Void,
            &[Param::new(Slot::REF)],
            ResultShape::Receiver
        ),
        FormError::Pass {
            param: 0,
            expected: Pass::Move
        }
    );
    // Every other form is borrowed, an open one too.
    for form in [
        OPEN,
        slot(Slot::REF),
        ParamForm::Block,
        ParamForm::Job,
        ParamForm::JobArgs,
        ParamForm::Contexts,
    ] {
        assert_eq!(
            differs(
                &[form],
                ResultForm::Void,
                &[Param::moved(Slot::REF)],
                ResultShape::Void
            ),
            FormError::Pass {
                param: 0,
                expected: Pass::Borrow
            }
        );
    }
}

#[test]
fn another_slot_is_refused_unless_it_is_left_open() {
    let nullable = Slot::new(Repr::Ref, true);
    for (form, given) in [
        (slot(INT), Slot::REF),
        (slot(Slot::REF), nullable),
        (ParamForm::Block, nullable),
        (ParamForm::Job, INT),
        (ParamForm::JobArgs, nullable),
        (ParamForm::Contexts, nullable),
        (ParamForm::Receiver, nullable),
    ] {
        let pass = form.param().unwrap().pass;
        let (p, shape) = match pass {
            Pass::Move => (Param::moved(given), ResultShape::Receiver),
            Pass::Borrow => (Param::new(given), ResultShape::Void),
        };
        assert_eq!(
            differs(&[form], ResultForm::Void, &[p], shape),
            FormError::Slot {
                param: 0,
                expected: form.param().unwrap().slot,
                given
            }
        );
    }
    for s in [INT, Slot::REF, nullable] {
        let sig = [Param::new(s)];
        let sig = NativeSig::new(&sig, ResultShape::Value(s));
        let any = ResultForm::Value(FormType::Open);
        assert_eq!(check_forms(&[OPEN], any, &sig), Ok(()));
    }
}

#[test]
fn another_type_argument_is_refused() {
    let nullable = TypeArg::nullable(0);
    let one = Param::of(TypeArg::new(1));
    for (form, given, expected) in [
        (arg(T), one, Some(T)),
        (arg(T), Param::of(nullable), Some(T)),
        (arg(nullable), Param::of(T), Some(nullable)),
        (arg(T), Param::new(Slot::NULLABLE_REF), Some(T)),
        (slot(Slot::REF), Param::of(T), None),
        (OPEN, Param::of(T), None),
        (ParamForm::Block, Param::of(T), None),
    ] {
        assert_eq!(
            differs(&[form], ResultForm::Void, &[given], ResultShape::Void),
            FormError::TypeArg {
                param: 0,
                expected,
                given: given.type_arg()
            }
        );
    }
}

#[test]
fn another_result_is_refused() {
    let value = |t| ResultForm::Value(t);
    let forms: [&[ParamForm]; 2] = [&[], &[ParamForm::Receiver]];
    let params: [&[Param]; 2] = [&[], &[Param::receiver()]];
    // What each result asks for, without and with an updated receiver.
    let rows = [
        (ResultForm::Void, ResultShape::Void, ResultShape::Receiver),
        (ResultForm::Never, ResultShape::Never, ResultShape::Never),
        (
            value(FormType::Slot(INT)),
            ResultShape::Value(INT),
            ResultShape::ReceiverAnd(ValueOf::Slot(INT)),
        ),
        (
            value(FormType::Arg(T)),
            ResultShape::Arg(T),
            ResultShape::ReceiverAnd(ValueOf::Arg(T)),
        ),
        (
            value(FormType::Arg(TypeArg::nullable(0))),
            ResultShape::Arg(TypeArg::nullable(0)),
            ResultShape::ReceiverAnd(ValueOf::Arg(TypeArg::nullable(0))),
        ),
    ];
    let shapes: Vec<ResultShape> = rows.iter().flat_map(|&(_, a, b)| [a, b]).collect();
    for (result, plain, updating) in rows {
        for (i, want) in [plain, updating].into_iter().enumerate() {
            assert_eq!(result.shape(i == 1), Some(want));
            for &shape in &shapes {
                let sig = NativeSig::new(params[i], shape);
                let checked = check_forms(forms[i], result, &sig);
                if shape == want {
                    assert_eq!(checked, Ok(()));
                } else {
                    assert_eq!(
                        checked,
                        Err(FormError::Result {
                            expected: Some(want),
                            given: shape
                        })
                    );
                }
            }
        }
    }
    // An open result still is a value, and of no type argument.
    let open = value(FormType::Open);
    for shape in [ResultShape::Void, ResultShape::Never, ResultShape::Arg(T)] {
        assert_eq!(
            differs(&[], open, &[], shape),
            FormError::Result {
                expected: None,
                given: shape
            }
        );
    }
    differs(
        &[ParamForm::Receiver],
        open,
        &[Param::receiver()],
        ResultShape::Value(INT),
    );
}

#[test]
fn forms_out_of_their_place_are_refused() {
    use ParamForm::{Block, Choice, Contexts, JobArgs, Receiver};
    let rows: [(&[ParamForm], usize); 7] = [
        (&[OPEN, Receiver], 1),
        (&[Choice], 0),
        (&[Block, OPEN], 0),
        (&[JobArgs, OPEN], 0),
        (&[Contexts, OPEN, Block], 0),
        (&[JobArgs, Contexts], 0),
        (&[JobArgs, Contexts, Block], 0),
    ];
    for (forms, form) in rows {
        let params: Vec<Param> = forms
            .iter()
            .map(|f| f.param().unwrap_or(Param::new(INT)))
            .collect();
        assert_eq!(
            differs(forms, ResultForm::Void, &params, ResultShape::Void),
            FormError::Order { form },
            "{forms:?}"
        );
    }
}
