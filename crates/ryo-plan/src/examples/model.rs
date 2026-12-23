//! `model.ryo`: the tables, and the statements by which everything else finds
//! a row. The table `Tree` has an object of each kind. The policy of `Species`
//! reads no context, so a route that anybody may call can use the table.
//!
//! ```ryo
//! // What the nursery keeps.
//!
//! pub enum Stage { seedling, growing, ready, sold }
//!
//! pub table Bed {
//!   name: str(1..60) unique
//!   shade: bool = false
//!   keeper: Grower?
//!   trees: [Tree]
//! }
//!
//! pub table Grower as "growers" {
//!   badge: str(4..8) key
//!   name: str(1..80)
//!   chief: bool = false
//! }
//!
//! pub table Species {
//!   name: str(1..80) unique
//!   latin: str(re"[A-Z][a-z]+ [a-z]+")?
//!   price: decimal(0.., scale: 2)
//!   policy read = it.price > 0.0
//! }
//!
//! pub table Tree {
//!   bed: Bed cascade
//!   species: Species
//!   label: str(1..40)
//!   stage: Stage = .seedling
//!   height: float?
//!   planted: date = today()
//!   notes: [str] = []
//!   prunings: [Pruning]
//!   unique(bed, label)
//!   index(bed, planted)
//!   require stage != .sold || height != null else "Measure a tree before it is sold"
//!   policy read = grower.chief || it.bed.keeper == grower
//!   policy write = grower.chief || it.bed.keeper == grower
//! }
//!
//! pub table Pruning {
//!   tree: Tree cascade
//!   day: date
//!   words: str
//! }
//!
//! pub table Purchase {
//!   email: str
//!   postcode: str(2..10)
//!   note: str(..500)?
//!   placed: time = now()
//!   lines: [Line]
//! }
//!
//! pub table Line {
//!   purchase: Purchase cascade
//!   species: Species
//!   count: int(1..50)
//! }
//!
//! pub context grower: Grower {
//!   let badge = req.header("x-badge") ?? throw Unauthorized()
//!   Grower.find(Grower.id(badge)) ?? throw Unauthorized()
//! }
//! ```

use super::names::{functions, tables, types};
use super::sql::{always, enforced};
use super::{BIGINT, BOOLEAN, DATE, TEXT, UUID, array, column, read, record, statement, step};
use crate::codec::{CodecPlan, Limit, Node, Number, Shape};
use crate::common::{Place, Signature, Ty};
use crate::id::{CodecId, StatementId, TableId, TypeId};
use crate::plans::Plans;
use crate::statement::{Answer, ColumnType, Parameter, StatementPlan, Value};
use crate::table::{
    Column, Object, ObjectKind, OnDelete, Policies, StoredDefault, Table, TableKey,
};

fn at(line: u32, column: u32) -> Place {
    super::place("model.ryo", line, column)
}

/// What the other files of the program use of this one.
pub(super) struct Model {
    /// The key of a bed, as a segment of a path has it.
    pub(super) bed_key: CodecId,
    /// `Bed.find(key)`.
    pub(super) bed: StatementId,
    /// `Grower.find(key)`, in the context `grower`.
    pub(super) grower: StatementId,
    /// Which of some species the caller can read.
    pub(super) species: StatementId,
    /// Which of some trees the caller can read.
    pub(super) trees: StatementId,
}

/// The condition of the policies of `Tree`: `tree` and `bed` are the aliases,
/// and `$chief` and `$badge` the parameters.
pub(super) fn of_the_caller(tree: u32, bed: u32, chief: u32, badge: u32) -> String {
    format!(
        "(${chief} or exists (select 1 from bed {{a{bed}}} \
         where {{a{bed}}}.id = {{a{tree}}}.bed_id and {{a{bed}}}.keeper_id = ${badge}))"
    )
}

/// What [`of_the_caller`] sends.
pub(super) fn the_caller() -> [Parameter; 2] {
    [
        Parameter::new(Value::Computed(functions::IS_CHIEF), BOOLEAN),
        Parameter::new(Value::Computed(functions::BADGE), TEXT),
    ]
}

pub(super) fn add(plans: &mut Plans) -> Model {
    for table in [
        bed(),
        grower(),
        line(),
        pruning(),
        purchase(),
        species(),
        tree(),
    ] {
        plans.add_table(table);
    }
    Model {
        bed_key: plans.add(CodecPlan {
            nodes: [Node::new(types::BED_ID, Shape::Id(tables::BED))].into(),
            place: at(5, 11),
        }),
        bed: plans.add(find_bed()),
        grower: plans.add(find_grower()),
        species: plans.add(find_species()),
        trees: plans.add(find_trees()),
    }
}

fn find_bed() -> StatementPlan {
    let text = always(
        "select {a0}.id, {a0}.name, {a0}.shade, {a0}.keeper_id from bed {a0} where {a0}.id = $1",
    );
    let rows = [
        column(0, types::BED_ID, UUID),
        column(1, TypeId::STR, TEXT),
        column(2, TypeId::BOOL, BOOLEAN),
        column(3, Ty::nullable(types::GROWER_ID), TEXT),
        record(types::BED, [0, 1, 2, 3]),
    ];
    StatementPlan {
        steps: [step(
            [text],
            [Parameter::new(Value::Operand(0), UUID)],
            rows,
        )]
        .into(),
        tables: read([tables::BED]),
        indexes: ["bed_pkey".into()].into(),
        ..statement(
            Answer::First,
            Signature::waiting([types::BED_ID.into()], [Ty::nullable(types::BED)]),
            at(5, 11),
        )
    }
}

fn find_grower() -> StatementPlan {
    let text =
        always("select {a0}.badge, {a0}.name, {a0}.chief from growers {a0} where {a0}.badge = $1");
    let rows = [
        column(0, types::GROWER_ID, TEXT),
        column(1, TypeId::STR, TEXT),
        column(2, TypeId::BOOL, BOOLEAN),
        record(types::GROWER, [0, 1, 2]),
    ];
    StatementPlan {
        steps: [step(
            [text],
            [Parameter::new(Value::Operand(0), TEXT)],
            rows,
        )]
        .into(),
        tables: read([tables::GROWER]),
        indexes: ["growers_pkey".into()].into(),
        ..statement(
            Answer::First,
            Signature::waiting([types::GROWER_ID.into()], [Ty::nullable(types::GROWER)]),
            at(63, 3),
        )
    }
}

fn find_species() -> StatementPlan {
    let text = always("select {a0}.id from species {a0} where {a0}.id = any($1)");
    let policy = enforced(" and {a0}.price > 0");
    let ids = Parameter::new(Value::Operand(0), array(ColumnType::Uuid));
    StatementPlan {
        steps: [step(
            [text, policy],
            [ids],
            [column(0, types::SPECIES_ID, UUID)],
        )]
        .into(),
        tables: read([tables::SPECIES]),
        indexes: ["species_pkey".into()].into(),
        ..statement(
            Answer::Rows,
            Signature::waiting([types::SPECIES_IDS.into()], [types::SPECIES_IDS.into()]),
            at(18, 11),
        )
    }
}

fn find_trees() -> StatementPlan {
    let text = always("select {a0}.id from tree {a0} where {a0}.id = any($1)");
    let policy = enforced(&format!(" and {}", of_the_caller(0, 1, 2, 3)));
    let ids = Parameter::new(Value::Operand(0), array(ColumnType::Uuid));
    let [chief, badge] = the_caller();
    StatementPlan {
        steps: [step(
            [text, policy],
            [ids, chief, badge],
            [column(0, types::TREE_ID, UUID)],
        )]
        .into(),
        tables: read([tables::BED, tables::TREE]),
        indexes: ["tree_pkey".into(), "bed_pkey".into()].into(),
        ..statement(
            Answer::Rows,
            Signature::waiting([types::TREE_IDS.into()], [types::TREE_IDS.into()]),
            at(25, 11),
        )
    }
}

/// A column that is not null and has no default.
fn field(name: &str, stored: &str, column: ColumnType, shape: &str) -> Column {
    Column {
        name: name.into(),
        stored: stored.into(),
        column,
        nullable: false,
        default: None,
        shape: shape.into(),
        cases: Box::default(),
        patterns: Box::default(),
        references: None,
    }
}

/// The column of a generated key.
fn key(shape: &str) -> Column {
    field("id", "id", UUID.column, shape)
}

/// The column of a to-one relation.
fn relation(name: &str, column: ColumnType, shape: &str, of: TableId) -> Column {
    Column {
        references: Some(of),
        ..field(name, &format!("{name}_id"), column, shape)
    }
}

fn constant(text: &str) -> Option<StoredDefault> {
    Some(StoredDefault::Constant(text.into()))
}

fn object(name: &str, columns: impl Into<Box<[u32]>>, kind: ObjectKind) -> Object {
    Object {
        name: name.into(),
        columns: columns.into(),
        kind,
    }
}

fn foreign(table: TableId, delete: OnDelete) -> ObjectKind {
    ObjectKind::Foreign { table, delete }
}

/// The bounds of a text that has so many characters.
fn long(low: u64, high: u64) -> ObjectKind {
    let high = Some(high);
    ObjectKind::Refined([Limit::Count { low, high }].into())
}

const AUTOMATIC: ObjectKind = ObjectKind::Index { automatic: true };

fn bed() -> Table {
    let columns = [
        key("id<Bed>"),
        field("name", "name", TEXT.column, "str(1..60)"),
        Column {
            default: constant("false"),
            ..field("shade", "shade", BOOLEAN.column, "bool")
        },
        Column {
            nullable: true,
            ..relation("keeper", TEXT.column, "Grower?", tables::GROWER)
        },
    ];
    let objects = [
        object("bed_pkey", [0], ObjectKind::PrimaryKey),
        object("bed_name_key", [1], ObjectKind::Unique),
        object(
            "bed_keeper_id_fkey",
            [3],
            foreign(tables::GROWER, OnDelete::SetNull),
        ),
        object("bed_keeper_id_idx", [3], AUTOMATIC),
        object("bed_name_check", [1], long(1, 60)),
    ];
    Table {
        name: "Bed".into(),
        stored: "bed".into(),
        key: TableKey::Generated,
        columns: columns.into(),
        objects: objects.into(),
        policies: Policies::default(),
        place: at(5, 11),
    }
}

fn grower() -> Table {
    let columns = [
        field("badge", "badge", TEXT.column, "str(4..8)"),
        field("name", "name", TEXT.column, "str(1..80)"),
        Column {
            default: constant("false"),
            ..field("chief", "chief", BOOLEAN.column, "bool")
        },
    ];
    let objects = [
        object("growers_pkey", [0], ObjectKind::PrimaryKey),
        object("growers_badge_check", [0], long(4, 8)),
        object("growers_name_check", [1], long(1, 80)),
    ];
    Table {
        name: "Grower".into(),
        stored: "growers".into(),
        key: TableKey::Declared(0),
        columns: columns.into(),
        objects: objects.into(),
        policies: Policies::default(),
        place: at(12, 11),
    }
}

fn line() -> Table {
    let columns = [
        key("id<Line>"),
        relation("purchase", UUID.column, "Purchase", tables::PURCHASE),
        relation("species", UUID.column, "Species", tables::SPECIES),
        field("count", "count", BIGINT.column, "int(1..50)"),
    ];
    let count = Limit::Range {
        low: Some(Number::Int(1)),
        high: Some(Number::Int(50)),
        below: false,
    };
    let objects = [
        object("line_pkey", [0], ObjectKind::PrimaryKey),
        object(
            "line_purchase_id_fkey",
            [1],
            foreign(tables::PURCHASE, OnDelete::Cascade),
        ),
        object(
            "line_species_id_fkey",
            [2],
            foreign(tables::SPECIES, OnDelete::Restrict),
        ),
        object("line_purchase_id_idx", [1], AUTOMATIC),
        object("line_species_id_idx", [2], AUTOMATIC),
        object("line_count_check", [3], ObjectKind::Refined([count].into())),
    ];
    Table {
        name: "Line".into(),
        stored: "line".into(),
        key: TableKey::Generated,
        columns: columns.into(),
        objects: objects.into(),
        policies: Policies::default(),
        place: at(55, 11),
    }
}

fn pruning() -> Table {
    let columns = [
        key("id<Pruning>"),
        relation("tree", UUID.column, "Tree", tables::TREE),
        field("day", "day", DATE.column, "date"),
        field("words", "words", TEXT.column, "str"),
    ];
    let objects = [
        object("pruning_pkey", [0], ObjectKind::PrimaryKey),
        object(
            "pruning_tree_id_fkey",
            [1],
            foreign(tables::TREE, OnDelete::Cascade),
        ),
        object("pruning_tree_id_idx", [1], AUTOMATIC),
    ];
    Table {
        name: "Pruning".into(),
        stored: "pruning".into(),
        key: TableKey::Generated,
        columns: columns.into(),
        objects: objects.into(),
        policies: Policies::default(),
        place: at(41, 11),
    }
}

fn purchase() -> Table {
    let columns = [
        key("id<Purchase>"),
        field("email", "email", TEXT.column, "str"),
        field("postcode", "postcode", TEXT.column, "str(2..10)"),
        Column {
            nullable: true,
            ..field("note", "note", TEXT.column, "str(..500)?")
        },
        Column {
            default: Some(StoredDefault::Computed),
            ..field("placed", "placed", ColumnType::Timestamptz, "time")
        },
    ];
    let objects = [
        object("purchase_pkey", [0], ObjectKind::PrimaryKey),
        object("purchase_postcode_check", [2], long(2, 10)),
        object("purchase_note_check", [3], long(0, 500)),
    ];
    Table {
        name: "Purchase".into(),
        stored: "purchase".into(),
        key: TableKey::Generated,
        columns: columns.into(),
        objects: objects.into(),
        policies: Policies::default(),
        place: at(47, 11),
    }
}

fn species() -> Table {
    let price = ColumnType::Numeric { scale: Some(2) };
    let columns = [
        key("id<Species>"),
        field("name", "name", TEXT.column, "str(1..80)"),
        Column {
            nullable: true,
            patterns: ["[A-Z][a-z]+ [a-z]+".into()].into(),
            ..field(
                "latin",
                "latin",
                TEXT.column,
                "str(re\"[A-Z][a-z]+ [a-z]+\")?",
            )
        },
        field("price", "price", price, "decimal(0.., scale: 2)"),
    ];
    let not_below_zero = Limit::Range {
        low: Some(Number::Decimal(0)),
        high: None,
        below: false,
    };
    let objects = [
        object("species_pkey", [0], ObjectKind::PrimaryKey),
        object("species_name_key", [1], ObjectKind::Unique),
        object("species_name_check", [1], long(1, 80)),
        object(
            "species_price_check",
            [3],
            ObjectKind::Refined([not_below_zero].into()),
        ),
    ];
    Table {
        name: "Species".into(),
        stored: "species".into(),
        key: TableKey::Generated,
        columns: columns.into(),
        objects: objects.into(),
        policies: Policies {
            read: true,
            ..Policies::default()
        },
        place: at(18, 11),
    }
}

fn tree() -> Table {
    let stages = ["seedling", "growing", "ready", "sold"];
    let columns = [
        key("id<Tree>"),
        relation("bed", UUID.column, "Bed", tables::BED),
        relation("species", UUID.column, "Species", tables::SPECIES),
        field("label", "label", TEXT.column, "str(1..40)"),
        Column {
            default: constant("seedling"),
            cases: stages.map(Box::from).into(),
            ..field("stage", "stage", TEXT.column, "Stage")
        },
        Column {
            nullable: true,
            ..field("height", "height", ColumnType::DoublePrecision, "float?")
        },
        Column {
            default: Some(StoredDefault::Computed),
            ..field("planted", "planted", DATE.column, "date")
        },
        Column {
            default: constant("[]"),
            ..field("notes", "notes", ColumnType::Jsonb, "[str]")
        },
    ];
    let require = ObjectKind::Require {
        number: 1,
        message: "Measure a tree before it is sold".into(),
        condition: Some("stage <> 'sold' or height is not null".into()),
    };
    let objects = [
        object("tree_pkey", [0], ObjectKind::PrimaryKey),
        object("tree_bed_id_label_key", [1, 3], ObjectKind::Unique),
        object(
            "tree_bed_id_fkey",
            [1],
            foreign(tables::BED, OnDelete::Cascade),
        ),
        object(
            "tree_species_id_fkey",
            [2],
            foreign(tables::SPECIES, OnDelete::Restrict),
        ),
        object(
            "tree_bed_id_planted_idx",
            [1, 6],
            ObjectKind::Index { automatic: false },
        ),
        object("tree_species_id_idx", [2], AUTOMATIC),
        object("tree_label_check", [3], long(1, 40)),
        object("tree_stage_check", [4], ObjectKind::Cases),
        object("tree_require_1", [4, 5], require),
    ];
    Table {
        name: "Tree".into(),
        stored: "tree".into(),
        key: TableKey::Generated,
        columns: columns.into(),
        objects: objects.into(),
        policies: Policies {
            read: true,
            write: true,
            create: false,
        },
        place: at(25, 11),
    }
}
