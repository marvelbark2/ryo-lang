#![doc = include_str!("describe.md")]

use super::{End, Example, FuncTable, Kit, Needs, SiteTable, run};
use crate::image::ConstValue;
use crate::lir::builder::FuncBuilder;
use crate::lir::func::{FuncKind, Param, Signature};
use crate::lir::id::{ConstId, FieldId, Reg, TypeId};
use crate::lir::inst::Inst;
use crate::lir::operand::TextPart;
use crate::lir::reg::{RegType, Use};
use crate::lir::ty::{FieldDecl, Kind, TyRef};
use crate::lir::wire::List;

/// The source.
pub const SOURCE: &str = r#"type Owner { name: str, nick: str? }

enum Shape {
  dot,
  circle(radius: decimal(scale: 2)),
  owned(shape: Shape, by: Owner?),
}

fn describe(shape: Shape) -> str {
  match shape {
    .dot => "a dot"
    .circle(radius: r) if r > 100 => "a large circle"
    .circle(radius: r) => "a circle of {r}"
    .owned(shape: .circle(radius: r), by) => "a circle of {r} for {by?.nick ?? "nobody"}"
    .owned(by) => "something of {by?.name ?? "somebody"}"
  }
}
"#;

const NAME: FieldId = FieldId(0);
const NICK: FieldId = FieldId(1);
const RADIUS: FieldId = FieldId(0);
const SHAPE: FieldId = FieldId(0);
const BY: FieldId = FieldId(1);

/// The example.
pub fn example() -> Example {
    let mut kit = Kit::new("describe", SOURCE);
    let maybe_str = TyRef::nullable(TypeId::STR);
    let owner_type = kit.image.add_type(
        "Owner",
        Kind::Record {
            fields: [
                FieldDecl::new("name", TypeId::STR),
                FieldDecl::new("nick", maybe_str),
            ]
            .into(),
            row_of: None,
        },
    );
    let shape_type = kit.image.reserve_type();
    let mut case = |name: &str, index, fields: Box<[FieldDecl]>| {
        kit.image.add_type(
            format!("Shape.{name}"),
            Kind::Case {
                parent: shape_type,
                index,
                fields,
            },
        )
    };
    let dot = case("dot", 0, [].into());
    let circle = case(
        "circle",
        1,
        [FieldDecl::new("radius", TypeId::DECIMAL)].into(),
    );
    let owned = case(
        "owned",
        2,
        [
            FieldDecl::new("shape", shape_type),
            FieldDecl::new("by", TyRef::nullable(owner_type)),
        ]
        .into(),
    );
    kit.image.define_type(
        shape_type,
        "Shape",
        Kind::Enum {
            cases: [dot, circle, owned].into(),
        },
    );
    let sig = Signature::direct([Param::borrowed(shape_type)], [TyRef::of(TypeId::STR)]);
    let id = kit.image.declare(sig.clone());
    let texts = [
        "a dot",
        "a large circle",
        "a circle of ",
        " for ",
        "nobody",
        "something of ",
        "somebody",
    ]
    .map(|s| kit.str(s));
    let hundred = kit.cents(10_000);

    let mut f = kit.func("describe", FuncKind::Function, "fn ^describe", &sig);
    let shape = f.param(0);
    let (which, cond) = (f.plain(TypeId::INT), f.plain(TypeId::BOOL));
    let text = f.lasting(TypeId::STR);
    let result = f.owned(TypeId::STR);
    let as_circle = f.lasting(circle);
    let (r, limit) = (f.plain(TypeId::DECIMAL), f.plain(TypeId::DECIMAL));
    let as_owned = f.lasting(owned);
    let inner = f.lasting(shape_type);
    let by = f.lasting(RegType::nullable(owner_type));
    let owner = f.lasting(owner_type);
    let nick = f.lasting(RegType::Value(maybe_str));
    let [is_dot, is_circle, large, other, is_owned] = [(); 5].map(|()| f.block());
    let [circle_of, has_owner, has_nick, nobody, circle_for] = [(); 5].map(|()| f.block());
    let [rest, has_name, somebody, something] = [(); 4].map(|()| f.block());

    // A constant is given back as a count of its own, which is free: it is
    // frozen.
    let constant = |f: &mut FuncBuilder, k: ConstId| {
        f.konst(text, k);
        f.push(Inst::Retain {
            dst: result,
            src: text,
        });
        f.ret(&[result]);
    };
    let build = |f: &mut FuncBuilder, parts: &[TextPart]| {
        f.push(Inst::TextBuild {
            dst: result,
            parts: List::of(parts),
        });
        f.ret(&[result]);
    };
    let money = |reg: Reg| TextPart::Value {
        reg,
        places: Some(2),
    };
    let plain = |reg: Reg| TextPart::Value { reg, places: None };

    f.push(Inst::CaseIndex {
        dst: which,
        value: shape,
    });
    f.push(Inst::Switch {
        value: which,
        targets: List::of(&[is_dot, is_circle]),
        otherwise: is_owned,
    });

    f.start(is_dot);
    constant(&mut f, texts[0]);

    f.start(is_circle);
    f.at(kit.at("^.circle(radius: r) if"));
    f.push(Inst::AsType {
        dst: as_circle,
        value: Use::read(shape),
        ty: circle,
    });
    f.push(Inst::FieldGet {
        dst: r,
        object: as_circle,
        field: RADIUS,
    });
    f.konst(limit, hundred);
    f.push(Inst::Lt {
        dst: cond,
        a: limit,
        b: r,
    });
    f.branch(cond, large, other);

    f.start(large);
    constant(&mut f, texts[1]);

    f.start(other);
    f.at(kit.at("^\"a circle of {r}\""));
    build(&mut f, &[TextPart::Const(texts[2]), money(r)]);

    f.start(is_owned);
    f.at(kit.at("^.owned(shape: .circle"));
    f.push(Inst::AsType {
        dst: as_owned,
        value: Use::read(shape),
        ty: owned,
    });
    f.push(Inst::FieldGet {
        dst: inner,
        object: as_owned,
        field: SHAPE,
    });
    f.push(Inst::FieldGet {
        dst: by,
        object: as_owned,
        field: BY,
    });
    f.push(Inst::IsType {
        dst: cond,
        value: inner,
        ty: circle,
    });
    f.branch(cond, circle_of, rest);

    f.start(circle_of);
    f.at(kit.at(".owned(shape: ^.circle"));
    f.push(Inst::AsType {
        dst: as_circle,
        value: Use::read(inner),
        ty: circle,
    });
    f.push(Inst::FieldGet {
        dst: r,
        object: as_circle,
        field: RADIUS,
    });
    f.push(Inst::IsNull {
        dst: cond,
        value: by,
    });
    f.branch(cond, nobody, has_owner);

    f.start(has_owner);
    f.at(kit.at("^by?.nick"));
    f.push(Inst::FromNullable {
        dst: owner,
        src: Use::read(by),
    });
    f.push(Inst::FieldGet {
        dst: nick,
        object: owner,
        field: NICK,
    });
    f.push(Inst::IsNull {
        dst: cond,
        value: nick,
    });
    f.branch(cond, nobody, has_nick);

    f.start(has_nick);
    f.push(Inst::FromNullable {
        dst: text,
        src: Use::read(nick),
    });
    f.jump(circle_for);

    f.start(nobody);
    f.konst(text, texts[4]);
    f.jump(circle_for);

    f.start(circle_for);
    f.at(kit.at("^\"a circle of {r} for"));
    build(
        &mut f,
        &[
            TextPart::Const(texts[2]),
            money(r),
            TextPart::Const(texts[3]),
            plain(text),
        ],
    );

    f.start(rest);
    f.push(Inst::IsNull {
        dst: cond,
        value: by,
    });
    f.branch(cond, somebody, has_name);

    f.start(has_name);
    f.at(kit.at("^by?.name"));
    f.push(Inst::FromNullable {
        dst: owner,
        src: Use::read(by),
    });
    f.push(Inst::FieldGet {
        dst: text,
        object: owner,
        field: NAME,
    });
    f.jump(something);

    f.start(somebody);
    f.konst(text, texts[6]);
    f.jump(something);

    f.start(something);
    f.at(kit.at("^\"something of"));
    build(&mut f, &[TextPart::Const(texts[5]), plain(text)]);
    kit.define(id, f);

    let null_owner = kit.constant(TyRef::nullable(owner_type), ConstValue::Null);
    let null_nick = kit.constant(maybe_str, ConstValue::Null);
    let mut owner = |name: &str, nick: Option<&str>| {
        let name = kit.str(name);
        let nick = match nick {
            Some(n) => kit.constant(maybe_str, ConstValue::Str(n.into())),
            None => null_nick,
        };
        let fields = [Some(name), Some(nick)].into();
        kit.constant(TyRef::nullable(owner_type), ConstValue::Object(fields))
    };
    let (ann, bob) = (owner("Ann", Some("annie")), owner("Bob", None));
    let a_dot = kit.object(dot, &[]);
    let mut circle_of = |cents| {
        let r = kit.cents(cents);
        kit.object(circle, &[r])
    };
    let (small, large) = (circle_of(250), circle_of(10_001));
    let mut case =
        |about, shape, text: &str| run(about, vec![shape], End::Done(vec![kit.str(text)]));
    let mut runs = vec![
        case("takes the case without payload", a_dot, "a dot"),
        case("takes the arm whose guard holds", large, "a large circle"),
        case("shows two places", small, "a circle of 2.50"),
    ];
    let mut of = |about, inner, by, text: &str| {
        let shape = kit.object(owned, &[inner, by]);
        run(about, vec![shape], End::Done(vec![kit.str(text)]))
    };
    runs.extend([
        of(
            "matches a pattern inside another",
            small,
            ann,
            "a circle of 2.50 for annie",
        ),
        of("has no nick", small, bob, "a circle of 2.50 for nobody"),
        of(
            "has no owner",
            large,
            null_owner,
            "a circle of 100.01 for nobody",
        ),
        of("reads a field of the owner", a_dot, bob, "something of Bob"),
        of("reads none", a_dot, null_owner, "something of somebody"),
    ]);
    Example {
        name: "describe",
        source: SOURCE,
        image: kit.finish(),
        entry: id,
        needs: Needs::NOTHING,
        runs,
        tables: TABLES,
    }
}

/// As the builder gave them, kept so that a change shows. That they are right
/// is checked by `tests/lir_tables.rs`, which works them out another way.
const TABLES: &[FuncTable] = &[
    // describe
    FuncTable {
        words: 18,
        results: &[2],
        regs: &[3, 4, 5, 6, 7, 8, 9, 11, 13, 14, 15, 16, 17],
        sites: &[
            SiteTable {
                op: "as_type",
                at: (11, 4),
                handler: None,
                writes: &[5],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "text_build",
                at: (12, 26),
                handler: None,
                writes: &[4],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "as_type",
                at: (13, 4),
                handler: None,
                writes: &[8],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "as_type",
                at: (13, 18),
                handler: None,
                writes: &[5],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "from_nullable",
                at: (13, 67),
                handler: None,
                writes: &[11],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "from_nullable",
                at: (13, 67),
                handler: None,
                writes: &[3],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "text_build",
                at: (13, 45),
                handler: None,
                writes: &[4],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "from_nullable",
                at: (14, 33),
                handler: None,
                writes: &[11],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "text_build",
                at: (14, 18),
                handler: None,
                writes: &[4],
                owned: &[],
                live: None,
            },
        ],
        kept: &[],
    },
];
