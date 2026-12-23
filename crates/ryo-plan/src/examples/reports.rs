//! `reports.ryo`: statements of the other kinds. Two change rows, one reads
//! two levels, one gives batches, and three run an `sql` literal. And a handler
//! of an event that another module declares.
//!
//! ```ryo
//! // Numbers for the chief, and what the chief does.
//!
//! type Growth { stage: Stage, trees: int, mean: float? }
//!
//! let archive = db.open(env("ARCHIVE_URL"), engine: .postgres)
//!
//! let recent = sql"planted > current_date - 365"
//!
//! fn growth(bed: id<Bed>, since: date?) -> [Growth] {
//!   let part = if since != null { sql"and planted >= {since}" } else { sql"" }
//!   sudo { sql"select stage, count(*) as trees, avg(height) as mean from tree where bed_id = {bed} {part} group by stage".all(Growth) }
//! }
//!
//! pub fn recent_trees() -> int? { sudo { sql"select count(*) from tree where {recent}".scalar(int) } }
//!
//! fn forget_all(beds: [id<Bed>]) {
//!   sudo { sql"delete from bed where id = any({beds})".run(on: archive) }
//! }
//!
//! fn overview() {
//!   Bed.order_by(b => b.name).{ id, name, keeper.{ badge, name }, trees.{ id, label } }.all()
//! }
//!
//! fn fell(tree: Tree, height: float) { tree.update({ stage: .sold, height }) }
//!
//! pub fn forget<T>(old: query<T>) -> int { old.delete() }
//!
//! fn label_all() {
//!   for batch in Tree.where(t => t.stage == .growing).{ id, label }.batches(100) { log.info("labels", batch) }
//! }
//!
//! on orders.Measured (m) { log.info("seen", m.tree) }
//! ```

use super::model::{of_the_caller, the_caller};
use super::names::{functions, literals, tables, types};
use super::sql::{always, enforced, past};
use super::{BIGINT, DATE, TEXT, UUID, array, changes, column, read, record, statement, step};
use crate::common::{Place, Signature, Ty};
use crate::id::{EventId, HandlerPlanId, PartId, StatementId, TypeId};
use crate::literal::{SqlColumn, SqlLiteral, SqlPiece, SqlTerminal, SqlType};
use crate::plans::Plans;
use crate::statement::{
    Answer, ColumnType, Order, Parameter, PartPlan, Refusal, RowError, RowNode, StatementPlan,
    Step, Stored, Value,
};
use crate::work::HandlerPlan;

fn at(line: u32, column: u32) -> Place {
    super::place("reports.ryo", line, column)
}

/// What the example and its other files use of this one.
pub(super) struct Reports {
    pub(super) since: PartId,
    pub(super) since_ever: PartId,
    pub(super) recent: PartId,
    pub(super) growth: StatementId,
    pub(super) recent_trees: StatementId,
    pub(super) forget_all: StatementId,
    pub(super) overview: StatementId,
    pub(super) fell: StatementId,
    pub(super) forget: StatementId,
    pub(super) labels: StatementId,
}

pub(super) fn add(plans: &mut Plans) -> Reports {
    for literal in literals() {
        plans.add_literal(literal);
    }
    let day = Parameter::new(Value::Operand(0), DATE);
    Reports {
        since: plans.add(sql_value(
            "and planted >= $1",
            [day],
            [TypeId::DATE.into()],
            at(10, 33),
        )),
        since_ever: plans.add(PartPlan {
            from: Box::default(),
            ..sql_value("", [], [], at(10, 70))
        }),
        recent: plans.add(sql_value("planted > current_date - 365", [], [], at(7, 14))),
        growth: plans.add(growth()),
        recent_trees: plans.add(recent_trees()),
        forget_all: plans.add(forget_all()),
        overview: plans.add(overview()),
        fell: plans.add(fell()),
        forget: plans.add(forget()),
        labels: plans.add(labels()),
    }
}

/// The literals, each at the place that is its number
/// ([`names::literals`](super::names::literals)).
fn literals() -> [SqlLiteral; 6] {
    let of = |stored: Stored| SqlType {
        column: stored.column,
        array: stored.array,
        nullable: false,
    };
    let text = |s: &str| SqlPiece::Text(s.into());
    let part = |pieces: Vec<SqlPiece>, parameters: Vec<SqlType>, place| SqlLiteral {
        pieces: pieces.into(),
        parameters: parameters.into(),
        terminal: SqlTerminal::Fragment,
        columns: Box::default(),
        sudo: false,
        database: None,
        place,
    };
    let columns = [
        SqlColumn {
            name: "stage".into(),
            ty: of(TEXT),
            required: true,
        },
        SqlColumn {
            name: "trees".into(),
            ty: of(BIGINT),
            required: true,
        },
        // It can be null, and is there all the same.
        SqlColumn {
            name: "mean".into(),
            ty: SqlType {
                nullable: true,
                ..of(FLOAT)
            },
            required: true,
        },
    ];
    let growth = vec![
        text("select stage, count(*) as trees, avg(height) as mean from tree where bed_id = "),
        SqlPiece::Parameter(0),
        text(" "),
        SqlPiece::Splice(None),
        text(" group by stage"),
    ];
    let recent_trees = vec![
        text("select count(*) from tree where "),
        SqlPiece::Splice(Some(literals::RECENT)),
    ];
    let forget_all = vec![
        text("delete from bed where id = any("),
        SqlPiece::Parameter(0),
        text(")"),
    ];
    let since = vec![text("and planted >= "), SqlPiece::Parameter(0)];
    [
        part(since, vec![of(DATE)], at(10, 33)),
        part(vec![], vec![], at(10, 70)),
        SqlLiteral {
            terminal: SqlTerminal::All,
            columns: columns.into(),
            sudo: true,
            ..part(growth, vec![of(UUID)], at(11, 10))
        },
        part(
            vec![text("planted > current_date - 365")],
            vec![],
            at(7, 14),
        ),
        SqlLiteral {
            terminal: SqlTerminal::Scalar,
            columns: [SqlColumn {
                name: "".into(),
                ty: of(BIGINT),
                required: true,
            }]
            .into(),
            sudo: true,
            ..part(recent_trees, vec![], at(14, 40))
        },
        SqlLiteral {
            terminal: SqlTerminal::Run,
            sudo: true,
            database: Some("archive".into()),
            ..part(forget_all, vec![of(array(ColumnType::Uuid))], at(17, 10))
        },
    ]
}

const FLOAT: Stored = Stored::of(ColumnType::DoublePrecision);

/// An `sql` literal that is a value.
fn sql_value(
    text: &str,
    parameters: impl Into<Box<[Parameter]>>,
    operands: impl Into<Box<[Ty]>>,
    place: Place,
) -> PartPlan {
    PartPlan {
        base: None,
        select: Box::default(),
        from: [always(text)].into(),
        filter: Box::default(),
        keys: Box::default(),
        needs: Box::default(),
        limit: None,
        offset: None,
        parameters: parameters.into(),
        tables: Box::default(),
        indexes: Box::default(),
        signature: Signature::direct(operands, [types::SQL.into()]),
        place,
    }
}

/// A literal that is run, with another in it. Its columns are found in the
/// answer by their names.
fn growth() -> StatementPlan {
    let text = always(
        "select stage, count(*) as trees, avg(height) as mean from tree \
         where bed_id = $1 {%1 from} group by stage",
    );
    let rows = [
        column(0, types::STAGE, TEXT),
        column(1, TypeId::INT, BIGINT),
        column(2, Ty::nullable(TypeId::FLOAT), FLOAT),
        record(types::GROWTH, [0, 1, 2]),
    ];
    StatementPlan {
        literal: Some(literals::GROWTH),
        steps: [step(
            [text],
            [Parameter::new(Value::Operand(0), UUID)],
            rows,
        )]
        .into(),
        ..statement(
            Answer::Rows,
            Signature::waiting(
                [types::BED_ID.into(), types::SQL.into()],
                [types::GROWTHS.into()],
            ),
            at(11, 10),
        )
    }
}

fn recent_trees() -> StatementPlan {
    let text = always("select count(*) from tree where {%0 from}");
    StatementPlan {
        literal: Some(literals::RECENT_TREES),
        steps: [step([text], [], [column(0, TypeId::INT, BIGINT)])].into(),
        ..statement(
            Answer::Value,
            Signature::waiting([types::SQL.into()], [Ty::nullable(TypeId::INT)]),
            at(14, 40),
        )
    }
}

/// A literal that goes to another database.
fn forget_all() -> StatementPlan {
    let text = always("delete from bed where id = any($1)");
    let ids = Parameter::new(Value::Operand(0), array(ColumnType::Uuid));
    StatementPlan {
        literal: Some(literals::FORGET_ALL),
        steps: [step([text], [ids], [])].into(),
        on: Some(1),
        ..statement(
            Answer::Affected,
            Signature::waiting(
                [types::BED_IDS.into(), types::DATABASE.into()],
                [TypeId::INT.into()],
            ),
            at(17, 10),
        )
    }
}

/// Two levels: the trees of all beds that the first step has read come with
/// one statement more. A bed that nobody keeps has no row of `growers`.
fn overview() -> StatementPlan {
    let beds = always(
        "select {a0}.id, {a0}.name, {a1}.badge is not null, {a1}.badge, {a1}.name \
         from bed {a0} left join growers {a1} on {a1}.badge = {a0}.keeper_id \
         order by {a0}.name, {a0}.id",
    );
    let keeper = RowNode::Record {
        ty: Ty::nullable(types::KEEPER),
        fields: [(0, 2), (1, 3)].into(),
        present: Some(2),
    };
    let trees_of_it = RowNode::Rows {
        ty: types::TREE_LABELS.into(),
        step: 1,
        parent: 0,
        child: 0,
    };
    let bed_rows = [
        column(0, types::BED_ID, UUID),
        column(1, TypeId::STR, TEXT),
        column(3, types::GROWER_ID, TEXT),
        column(4, TypeId::STR, TEXT),
        keeper,
        trees_of_it,
        record(types::BED_LINE, [0, 1, 4, 5]),
    ];
    let trees = [
        always(
            "select {a0}.bed_id, {a0}.id, {a0}.label from tree {a0} \
             where {a0}.bed_id = any($1)",
        ),
        enforced(&format!(" and {}", of_the_caller(0, 1, 2, 3))),
        always(" order by {a0}.id"),
    ];
    let [chief, badge] = the_caller();
    let beds_read = Value::Keys { step: 0, column: 0 };
    let tree_parameters = [
        Parameter::new(beds_read, array(ColumnType::Uuid)),
        chief,
        badge,
    ];
    let tree_rows = [
        column(1, types::TREE_ID, UUID),
        column(2, TypeId::STR, TEXT),
        record(types::TREE_LABEL, [0, 1]),
    ];
    StatementPlan {
        steps: [
            step([beds], [], bed_rows),
            step(trees, tree_parameters, tree_rows),
        ]
        .into(),
        tables: read([tables::BED, tables::GROWER, tables::TREE]),
        indexes: ["growers_pkey", "tree_bed_id_label_key", "bed_pkey"]
            .map(Into::into)
            .into(),
        ..statement(
            Answer::Rows,
            Signature::waiting([], [types::BED_LINES.into()]),
            at(21, 3),
        )
    }
}

/// A change of one row. It answers whether the row is there and whether the
/// caller may change it, and changes nothing if one is false.
fn fell() -> StatementPlan {
    let fragments = [
        always("with asked as (select {a0}.id, true"),
        enforced(&format!(" and {}", of_the_caller(0, 1, 3, 4))),
        always(
            " as may from tree {a0} where {a0}.id = $1 for update), \
             changed as (update tree set stage = 'sold', height = $2 from asked \
             where tree.id = asked.id and asked.may) \
             select exists (select 1 from asked), coalesce((select may from asked), true)",
        ),
    ];
    let [chief, badge] = the_caller();
    let parameters = [
        Parameter::new(Value::Operand(0), UUID),
        Parameter::writes("height", Value::Operand(1), FLOAT),
        chief,
        badge,
    ];
    let refusals = [
        Refusal {
            column: 0,
            error: RowError::NotFound(tables::TREE),
        },
        Refusal {
            column: 1,
            error: RowError::Forbidden,
        },
    ];
    StatementPlan {
        steps: [Step {
            refusals: refusals.into(),
            ..step(fragments, parameters, [])
        }]
        .into(),
        tables: changes([tables::BED], tables::TREE),
        indexes: ["tree_pkey".into(), "bed_pkey".into()].into(),
        ..statement(
            Answer::Done,
            Signature::waiting([types::TREE_ID.into(), TypeId::FLOAT.into()], []),
            at(24, 38),
        )
    }
}

/// A change of all rows of a query value. How many it changed is a column of
/// the answer, beside the one that says whether it was allowed to.
fn forget() -> StatementPlan {
    let text = always(
        "with found as (select {a0}.id, ({%0 needs}) as may from {%0 from} \
         where {%0 where}{%0 unlimited} for update of {a0}), \
         gone as (delete from pruning using found \
         where pruning.id = found.id and (select bool_and(may) from found) returning 1) \
         select (select count(*) from gone), coalesce((select bool_and(may) from found), true)",
    );
    let refusal = Refusal {
        column: 1,
        error: RowError::Forbidden,
    };
    StatementPlan {
        steps: [Step {
            refusals: [refusal].into(),
            ..step([text], [], [column(0, TypeId::INT, BIGINT)])
        }]
        .into(),
        tables: changes([], tables::PRUNING),
        ..statement(
            Answer::Value,
            Signature::waiting([types::PRUNING_QUERY.into()], [TypeId::INT.into()]),
            at(26, 42),
        )
    }
}

fn labels() -> StatementPlan {
    let fragments = [
        always("select {a0}.id, {a0}.label from tree {a0} where {a0}.stage = 'growing'"),
        enforced(&format!(" and {}", of_the_caller(0, 1, 1, 2))),
        past(" and {a0}.id > $3"),
        always(" order by {a0}.id limit $4"),
    ];
    let [chief, badge] = the_caller();
    let parameters = [
        chief,
        badge,
        Parameter::new(Value::Position(0), UUID),
        Parameter::new(Value::Operand(0), BIGINT),
    ];
    let rows = [
        column(0, types::TREE_ID, UUID),
        column(1, TypeId::STR, TEXT),
        record(types::TREE_LABEL, [0, 1]),
    ];
    let answer = Answer::Batches {
        size: 0,
        order: Order {
            keys: [(0, UUID)].into(),
            text: "Tree.id".into(),
        },
    };
    StatementPlan {
        steps: [step(fragments, parameters, rows)].into(),
        tables: read([tables::BED, tables::TREE]),
        indexes: ["tree_pkey".into(), "bed_pkey".into()].into(),
        ..statement(
            answer,
            Signature::waiting([TypeId::INT.into()], [types::BATCHES.into()]),
            at(29, 16),
        )
    }
}

/// A handler that says no name, of an event of the module `orders`. Its own
/// module is the root, which has no path, so all that is left for a name is
/// that of the event as it is declared.
pub(super) fn add_seen(plans: &mut Plans, measured: EventId) -> HandlerPlanId {
    plans.add(HandlerPlan {
        name: "Measured".into(),
        event: measured,
        function: functions::SEEN,
        options: super::work::options(),
        place: at(32, 11),
    })
}
