//! An image and a table of natives fit, or are not linked.

use ryo_ir::image::{Image, ImageBuilder};
use ryo_ir::lir::abi::{
    CallTypes, NativeDecl, NativeParam, ParamForm, Pass, ResultShape as Gives, SlotType,
    TypeArg as Arg, ValueOf as Takes,
};
use ryo_ir::lir::id::{NativeId, TypeId};
use ryo_ir::lir::ty::{IdKey, Kind, TyRef};
use ryo_rt::abi::testing::TestHost;
use ryo_rt::abi::{
    Args, Failure, FormError, Native, NativeCx, NativeFn, NativeSig, Outcome, Param, ResultShape,
    Results, Status, TypeArg, ValueOf,
};
use ryo_rt::layout::{Repr, ScalarKind, Slot};
use ryo_rt::region::Region;
use ryo_vm::interp::testing::descs;
use ryo_vm::native::{LinkError, Natives, Record, Step, run};

/// Natives that nobody calls: each a name, a symbol, its parameters and its
/// result.
macro_rules! signatures {
    ($($name:ident $symbol:literal ($($param:expr),*) $result:expr;)*) => {
        $(
            struct $name;

            impl Native for $name {
                const SIG: NativeSig<'static> = NativeSig::new(&[$($param),*], $result);

                fn run<'r>(
                    _: &mut NativeCx<'_, 'r>,
                    _: &Args<'_, 'r>,
                    _: &mut Results<'_, 'r>,
                ) -> Status {
                    unreachable!("it is only linked")
                }
            }
        )*

        /// All of them, none marked as one that waits.
        static ALL: &[Record] = &[$(Record::new(NativeFn::new::<$name>($symbol), false)),*];
    };
}

const fn scalar(kind: ScalarKind) -> Param {
    Param::new(Slot::scalar(kind))
}

const INT: Param = scalar(ScalarKind::Int);
const REF: Param = Param::new(Slot::REF);
const GIVES_INT: ResultShape = ResultShape::Value(Slot::scalar(ScalarKind::Int));
const T: TypeArg = TypeArg::new(0);

signatures! {
    Nothing "nothing" () ResultShape::Void;
    Never "never" () ResultShape::Never;
    OneInt "one_int" (INT) GIVES_INT;
    TwoInts "two_ints" (INT, INT) GIVES_INT;
    IntRef "int_ref" (INT, REF) GIVES_INT;
    RefInt "ref_int" (REF, INT) GIVES_INT;
    Ref "ref" (REF) ResultShape::Void;
    TwoRefs "two_refs" (REF, REF) ResultShape::Void;
    RefOrNull "ref_or_null" (Param::new(Slot::NULLABLE_REF)) ResultShape::Void;
    IntOrNull "int_or_null" (Param::new(Slot::new(Repr::Scalar(ScalarKind::Int), true))) ResultShape::Void;
    GivesRef "gives_ref" () ResultShape::Value(Slot::REF);
    GivesRefOrNull "gives_ref_or_null" () ResultShape::Value(Slot::NULLABLE_REF);
    First "first" (Param::of(T)) ResultShape::Arg(T);
    FirstOrNull "first_or_null" (Param::of(T)) ResultShape::Arg(TypeArg::nullable(0));
    Second "second" (Param::of(TypeArg::new(1))) ResultShape::Arg(T);
    Updates "updates" (Param::receiver(), INT) ResultShape::Receiver;
    UpdatesAndInt "updates_and_int" (Param::receiver(), INT)
        ResultShape::ReceiverAnd(ValueOf::Slot(Slot::scalar(ScalarKind::Int)));
    UpdatesAndFirst "updates_and_first" (Param::receiver(), INT)
        ResultShape::ReceiverAnd(ValueOf::Arg(T));
    Bool "bool" (scalar(ScalarKind::Bool)) ResultShape::Void;
    Int "int" (INT) ResultShape::Void;
    Float "float" (scalar(ScalarKind::Float)) ResultShape::Void;
    Time "time" (scalar(ScalarKind::Time)) ResultShape::Void;
    Date "date" (scalar(ScalarKind::Date)) ResultShape::Void;
    Duration "duration" (scalar(ScalarKind::Duration)) ResultShape::Void;
    Decimal "decimal" (scalar(ScalarKind::Decimal)) ResultShape::Void;
    Uuid "uuid" (scalar(ScalarKind::Uuid)) ResultShape::Void;
    TwoCases "two_cases" (scalar(ScalarKind::Enum { cases: 2 })) ResultShape::Void;
    ThreeCases "three_cases" (scalar(ScalarKind::Enum { cases: 3 })) ResultShape::Void;
}

/// An image builder with the ids of a table and two enums without fields, and
/// these types.
fn builder() -> (ImageBuilder, [TypeId; 3]) {
    let mut image = ImageBuilder::new([0; 32]);
    let id = Kind::Id {
        table: "a".into(),
        key: IdKey::Generated,
    };
    let id = image.add_type("id", id);
    let [two, three] = [2, 3].map(|n| {
        let cases = (0..n).map(|i| format!("case{i}").into()).collect();
        image.add_type(format!("of{n}"), Kind::PlainEnum { cases })
    });
    (image, [id, two, three])
}

fn decl(symbol: &str, params: &[NativeParam], result: Gives, waits: bool) -> NativeDecl {
    NativeDecl {
        symbol: symbol.into(),
        params: params.into(),
        result,
        waits,
    }
}

/// An image with these natives, which the verifier takes.
fn image(natives: Vec<NativeDecl>) -> Image {
    let (mut image, _) = builder();
    for n in natives {
        image.add_native(n);
    }
    let image = image.finish().expect("an image");
    ryo_ir::verify::verify(&image).expect("the verifier takes it");
    image
}

fn of(t: impl Into<TyRef>) -> NativeParam {
    NativeParam::ordinary(Takes::fixed(t.into()))
}

/// What an image can say of each native of [`ALL`]: all ways to write it.
fn sayings([id, two, three]: [TypeId; 3]) -> Vec<(&'static str, Vec<NativeParam>, Gives)> {
    let int = of(TypeId::INT);
    let str = of(TypeId::STR);
    let gives = |t: TyRef| Gives::Value(SlotType::Fixed(t));
    let open = |nullable| SlotType::Open { nullable };
    let int_type = TyRef::of(TypeId::INT);
    let str_type = TyRef::of(TypeId::STR);
    let arg = |a| NativeParam::ordinary(Takes::Arg(a));
    let (t, null_t) = (Arg::new(0), Arg::nullable(0));
    let receiver = NativeParam::RECEIVER;
    let form = NativeParam::of_form;
    vec![
        ("nothing", vec![], Gives::Void),
        ("nothing", vec![form(ParamForm::TypeArg)], Gives::Void),
        ("never", vec![], Gives::Never),
        ("one_int", vec![int], gives(int_type)),
        ("two_ints", vec![int, int], gives(int_type)),
        ("int_ref", vec![int, str], gives(int_type)),
        (
            "int_ref",
            vec![int, form(ParamForm::Block)],
            gives(int_type),
        ),
        ("ref_int", vec![str, int], gives(int_type)),
        (
            "ref_int",
            vec![str, form(ParamForm::TypeArg), int],
            gives(int_type),
        ),
        ("ref", vec![str], Gives::Void),
        ("ref", vec![NativeParam::ordinary(Takes::OPEN)], Gives::Void),
        ("ref", vec![form(ParamForm::Block)], Gives::Void),
        ("ref", vec![form(ParamForm::Job)], Gives::Void),
        ("ref", vec![form(ParamForm::Contexts)], Gives::Void),
        ("two_refs", vec![str, form(ParamForm::Choice)], Gives::Void),
        (
            "two_refs",
            vec![form(ParamForm::Job), form(ParamForm::JobArgs)],
            Gives::Void,
        ),
        (
            "ref_or_null",
            vec![of(TyRef::nullable(TypeId::STR))],
            Gives::Void,
        ),
        (
            "ref_or_null",
            vec![NativeParam::ordinary(Takes::Slot(open(true)))],
            Gives::Void,
        ),
        (
            "int_or_null",
            vec![of(TyRef::nullable(TypeId::INT))],
            Gives::Void,
        ),
        ("gives_ref", vec![], gives(str_type)),
        ("gives_ref", vec![], Gives::Value(open(false))),
        (
            "gives_ref_or_null",
            vec![],
            gives(TyRef::nullable(TypeId::STR)),
        ),
        ("gives_ref_or_null", vec![], Gives::Value(open(true))),
        ("first", vec![arg(t)], Gives::Arg(t)),
        ("first_or_null", vec![arg(t)], Gives::Arg(null_t)),
        ("second", vec![arg(Arg::new(1))], Gives::Arg(t)),
        ("updates", vec![receiver, int], Gives::Receiver),
        (
            "updates_and_int",
            vec![receiver, int],
            Gives::ReceiverAnd(Takes::fixed(int_type)),
        ),
        (
            "updates_and_first",
            vec![receiver, int],
            Gives::ReceiverAnd(Takes::Arg(t)),
        ),
        ("bool", vec![of(TypeId::BOOL)], Gives::Void),
        ("int", vec![int], Gives::Void),
        ("float", vec![of(TypeId::FLOAT)], Gives::Void),
        ("time", vec![of(TypeId::TIME)], Gives::Void),
        ("date", vec![of(TypeId::DATE)], Gives::Void),
        ("duration", vec![of(TypeId::DURATION)], Gives::Void),
        ("decimal", vec![of(TypeId::DECIMAL)], Gives::Void),
        ("uuid", vec![of(id)], Gives::Void),
        ("two_cases", vec![of(two)], Gives::Void),
        ("three_cases", vec![of(three)], Gives::Void),
    ]
}

/// Each native fits what is said of it, and nothing that is said of another
/// one, whatever the symbol.
#[test]
fn a_native_fits_only_what_is_said_of_it() {
    let (_, types) = builder();
    let mut fits = Vec::new();
    for (name, params, result) in sayings(types) {
        for record in ALL {
            let image = image(vec![decl(record.symbol(), &params, result, false)]);
            let linked = Natives::link(&image, &[ALL]);
            let what = format!("{name} linked with {}", record.symbol());
            match linked {
                Ok(natives) => {
                    assert_eq!((name, natives.len()), (record.symbol(), 1), "{what}");
                    fits.push(name);
                }
                Err(errors) => {
                    assert_ne!(name, record.symbol(), "{what}: {errors:?}");
                    let [LinkError::Forms { symbol, .. }] = &errors[..] else {
                        panic!("{what}: {errors:?}");
                    };
                    assert_eq!(&**symbol, record.symbol());
                }
            }
        }
    }
    fits.dedup();
    assert_eq!(fits.len(), ALL.len(), "all have been linked");
}

/// The verifier asks nothing of the type of a parameter that takes one of
/// several, and by the forms alone it is a reference. An `int` there would be
/// read as the address of an object.
#[test]
fn a_choice_of_scalars_is_not_linked() {
    let mut refused = Vec::new();
    for form in [ParamForm::Choice, ParamForm::Block, ParamForm::Job] {
        for ty in [
            Takes::fixed(TyRef::of(TypeId::INT)),
            Takes::fixed(TyRef::nullable(TypeId::STR)),
            Takes::Arg(Arg::new(0)),
        ] {
            let param = NativeParam {
                form,
                pass: Pass::Borrow,
                ty,
            };
            let (mut builder, _) = builder();
            let first = of(TypeId::STR);
            builder.add_native(decl("two_refs", &[first, param], Gives::Void, false));
            // Only some of these get past the checks of an image.
            let Ok(image) = builder.finish() else {
                continue;
            };
            if ryo_ir::verify::verify(&image).is_err() {
                continue;
            }
            let errors = Natives::link(&image, &[ALL]).expect_err("it does not fit");
            let [LinkError::Forms { error, .. }] = &errors[..] else {
                panic!("{errors:?}");
            };
            let misfit = matches!(error, FormError::Slot { param: 1, .. })
                || matches!(error, FormError::TypeArg { param: 1, .. });
            assert!(misfit, "{error:?}");
            refused.push(form);
        }
    }
    let choice = refused.iter().filter(|f| **f == ParamForm::Choice);
    assert_eq!(choice.count(), 3, "{refused:?}");
}

/// Everything that is wrong is said at once.
#[test]
fn all_errors_are_given() {
    let int = of(TypeId::INT);
    let image = image(vec![
        decl("missing", &[], Gives::Void, false),
        decl("nothing", &[], Gives::Void, true),
        decl("ref", &[int], Gives::Void, true),
        decl("int", &[int], Gives::Void, false),
        decl("never", &[], Gives::Never, false),
        decl("missing_too", &[], Gives::Void, true),
    ]);
    // `int` is there three times, and so is `date`, which the image does not
    // name.
    let more = [ALL, ALL].concat();
    let doubled = |r: &&Record| ["int", "date"].contains(&r.symbol());
    let more: Vec<_> = more.iter().filter(doubled).copied().collect();
    let errors = Natives::link(&image, &[ALL, &more]).expect_err("nothing fits");
    let symbol = |s: &str| -> Box<str> { s.into() };
    let slot = FormError::Slot {
        param: 0,
        expected: Slot::scalar(ScalarKind::Int),
        given: Slot::REF,
    };
    let wanted = [
        LinkError::Twice {
            symbol: symbol("int"),
        },
        LinkError::Twice {
            symbol: symbol("date"),
        },
        LinkError::Missing {
            symbol: symbol("missing"),
        },
        LinkError::Waits {
            symbol: symbol("nothing"),
        },
        LinkError::Forms {
            symbol: symbol("ref"),
            error: slot,
        },
        LinkError::Waits {
            symbol: symbol("ref"),
        },
        LinkError::Missing {
            symbol: symbol("missing_too"),
        },
    ];
    assert_eq!(errors, wanted);
    for error in errors {
        let name = match &error {
            LinkError::Missing { symbol }
            | LinkError::Twice { symbol }
            | LinkError::Forms { symbol, .. }
            | LinkError::Waits { symbol } => symbol.clone(),
        };
        assert!(error.to_string().contains(&*name), "{error}");
    }
}

/// A call by a number that is not linked, whether the image has a native of that
/// number or not, is a fault that says which it is.
#[test]
fn a_native_that_is_not_linked() {
    let image = image(vec![decl("nothing", &[], Gives::Void, false)]);
    let descs = descs(&image, &[]);
    let region = Region::new();
    let mut host = TestHost::over(&region, &descs);
    let mut cx = NativeCx::new(&mut host);
    let natives = Natives::default();
    for (number, says) in [(0, "with its native `nothing`"), (1, "no native 1")] {
        let native = NativeId(number);
        let begins = Step::Start { args: &[] };
        let none = CallTypes::NONE;
        // SAFETY: neither has a parameter or a result, so there are no words.
        let end = unsafe { run(&mut cx, &image, &natives, native, none, begins, &mut []) };
        let Outcome::Failed(Failure::Fault(fault)) = end else {
            panic!("{number}: {end:?}");
        };
        assert_eq!(fault.kind.name(), "internal", "{number}");
        assert!(fault.message.contains(says), "{number}: {}", fault.message);
    }
}

/// An image without natives is linked with any table, and its calls, which it
/// cannot have, would find none.
#[test]
fn an_image_without_natives() {
    let natives = Natives::link(&image(vec![]), &[ALL]).expect("nothing is asked");
    assert!(natives.is_empty());
    let natives = Natives::link(&image(vec![]), &[]).expect("nothing is asked");
    assert_eq!(natives.len(), 0);
}
