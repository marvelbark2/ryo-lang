//! `api.ryo`: a route that answers with a page of rows, another whose query is
//! put together from two parts, a socket route, and a route that takes all that
//! is left of its path.
//!
//! ```ryo
//! // What other programs ask.
//!
//! type Wanted {
//!   stage: Stage?
//!   species: id<Species>?
//!   size: int(1..100) = 25
//!   after: str?
//! }
//!
//! pub type Branch { height: float(0.0f..), branches: [Branch] = [] }
//!
//! pub enum Say { measured(tree: id<Tree>, shape: Branch), hush }
//!
//! pub enum Told { grown(tree: id<Tree>, height: float), felled(label: str) }
//!
//! pub let news = topic(Told, key: Bed)
//!
//! pub let weather = broadcast(str)
//!
//! fn prunings(since: date, until: date) {
//!   Pruning.where(p => p.day >= since && p.day <= until)
//!     .order_by(p => p.day, .desc)
//!     .{ id, day, words }
//! }
//!
//! group "/api" with { timeout: 5s, rate_limit: rate(100, 1m, key: () => grower.badge) } {
//!   get "/beds/{bed}/trees" (bed: Bed, wanted: Wanted) {
//!     bed.trees
//!       .where(t => wanted.stage == null || t.stage == wanted.stage)
//!       .where(t => wanted.species == null || t.species == wanted.species)
//!       .order_by(t => t.planted, .desc)
//!       .{ id, label, stage, species.{ name, price }, prunings: it.prunings.count() }
//!       .page(after: wanted.after, size: wanted.size)
//!   }
//!
//!   get "/prunings" (bed: Bed, since: date, until: date = since.add_days(30), after: str?) with { cache: cache.private(1m) } {
//!     prunings(since, until)
//!       .where(p => p.tree.bed == bed)
//!       .page(after: after, size: 50)
//!   }
//!
//!   ws "/beds/{bed}/live" (bed: Bed, conn: Socket<Say, Told>) with { max_body: 4kb, cors: cors.allow(["https://nursery.test"]) } {
//!     conn.forward(news.subscribe(bed))
//!     conn.each { said =>
//!       match said {
//!         .measured(tree, shape) => emit(orders.Measured(tree: tree, shape: shape))
//!         .hush => conn.close()
//!       }
//!     }
//!   }
//! }
//!
//! get "/echo/{said...}" (said: str(1..80)) with { public: true } { said }
//! ```

use super::model::{Model, of_the_caller, the_caller};
use super::names::{constants, contexts, functions, lets, tables, types};
use super::sql::{always, enforced, given, past, pieces};
use super::{
    BIGINT, DATE, PRICE, TEXT, UUID, answers, column, endpoint, input, literal, read, record,
    route, statement, step, uses,
};
use crate::codec::{Case, Check, CodecPlan, Field, Limit, Node, Number, Shape};
use crate::common::{Content, DefaultValue, Place, Setting, Signature, Ty, Verb};
use crate::id::{CodecId, PartId, ResultId, RouteId, SocketId, StatementId, TopicId, TypeId};
use crate::plans::Plans;
use crate::route::{
    Endpoint, Guard, Input, Lookup, RateLimit, Resolve, ResultPlan, ResultRow, RoutePlan, Segment,
    SocketPlan, Source, Use,
};
use crate::statement::{
    Answer, Key, Order, Parameter, PartPlan, Refusal, RowError, StatementPlan, Step, Value,
};
use crate::work::TopicPlan;

fn at(line: u32, column: u32) -> Place {
    super::place("api.ryo", line, column)
}

/// What the example and its other files use of this one.
pub(super) struct Api {
    pub(super) trees: RouteId,
    pub(super) trees_result: ResultId,
    pub(super) tree_page: StatementId,
    pub(super) prunings: RouteId,
    pub(super) prunings_since: PartId,
    pub(super) prunings_of_a_bed: PartId,
    pub(super) pruning_page: StatementId,
    pub(super) live: SocketId,
    pub(super) news: TopicId,
    pub(super) weather: TopicId,
    /// `Branch`.
    pub(super) branch: CodecId,
    /// `str`.
    pub(super) text: CodecId,
}

/// The row of the bed that a path or a query names.
pub(super) fn the_bed(model: &Model) -> Lookup {
    Lookup {
        key: model.bed_key,
        rows: Resolve {
            table: tables::BED,
            find: functions::FIND_BED,
            statement: model.bed,
        },
    }
}

pub(super) fn add(plans: &mut Plans, model: &Model) -> Api {
    let text = plans.add(CodecPlan {
        nodes: [Node::leaf(TypeId::STR)].into(),
        place: at(18, 29),
    });
    let branch = add_branch(plans);
    let tree_page = plans.add(tree_page());
    let codec = plans.add(tree_page_codec());
    let trees_result = plans.add(ResultPlan {
        row: ResultRow::Data(codec),
        ..answers([types::TREE_PAGE.into()], at(28, 5))
    });
    let trees = trees_route(plans, model, tree_page, trees_result);
    let trees = plans.add(trees);

    let prunings_since = plans.add(prunings_since());
    let prunings_of_a_bed = plans.add(prunings_of_a_bed());
    let pruning_page = plans.add(pruning_page());
    let reached = [
        uses(model.bed),
        uses(model.grower),
        uses(prunings_since),
        uses(prunings_of_a_bed),
        uses(pruning_page),
    ];
    let prunings = RoutePlan {
        endpoint: Endpoint {
            statements: reached.into(),
            ..prunings_endpoint(plans, model)
        },
        results: [add_pruning_result(plans)].into(),
        cache: Some(lets::PRUNINGS_CACHE),
        ..route(Verb::Get, functions::PRUNINGS, at(36, 3))
    };
    let prunings = plans.add(prunings);

    let told = plans.add(told_codec());
    let live = live_route(plans, model, branch, told);
    let live = plans.add(live);
    let news = plans.add(TopicPlan {
        name: "news".into(),
        value: lets::NEWS,
        key: Some(model.bed_key),
        message: told,
        place: at(16, 9),
    });
    let weather = plans.add(TopicPlan {
        name: "weather".into(),
        value: lets::WEATHER,
        key: None,
        message: text,
        place: at(18, 9),
    });
    Api {
        trees,
        trees_result,
        tree_page,
        prunings,
        prunings_since,
        prunings_of_a_bed,
        pruning_page,
        live,
        news,
        weather,
        branch,
        text,
    }
}

/// `Branch`, whose program names itself.
fn add_branch(plans: &mut Plans) -> CodecId {
    let branch = plans.reserve::<CodecPlan>();
    let height = Limit::Range {
        low: Some(Number::Float(0f64.to_bits())),
        high: None,
        below: false,
    };
    let no_branches = DefaultValue::Constant(constants::NO_BRANCHES);
    let fields = [
        Field::required("height", 0, 0),
        Field::default("branches", 1, 2, no_branches),
    ];
    let nodes = [
        Node::leaf(TypeId::FLOAT).with([Check::Limit(height)]),
        Node::new(types::BRANCH, Shape::Program(branch)),
        Node::new(types::BRANCHES, Shape::List(1)),
        Node::new(types::BRANCH, Shape::Record(fields.into())),
    ];
    plans.define(
        branch,
        CodecPlan {
            nodes: nodes.into(),
            place: at(10, 10),
        },
    );
    branch
}

fn wanted_codec() -> CodecPlan {
    let size = Limit::Range {
        low: Some(Number::Int(1)),
        high: Some(Number::Int(100)),
        below: false,
    };
    let fields = [
        Field::required("stage", 0, 0),
        Field::required("species", 1, 1),
        Field::default("size", 2, 2, DefaultValue::Constant(constants::SIZE)),
        Field::required("after", 3, 3),
    ];
    let nodes = [
        Node::leaf(Ty::nullable(types::STAGE)),
        Node::new(Ty::nullable(types::SPECIES_ID), Shape::Id(tables::SPECIES)),
        Node::leaf(TypeId::INT).with([Check::Limit(size)]),
        Node::leaf(Ty::nullable(TypeId::STR)),
        Node::new(types::WANTED, Shape::Record(fields.into())),
    ];
    CodecPlan {
        nodes: nodes.into(),
        place: at(3, 6),
    }
}

fn tree_page_codec() -> CodecPlan {
    let species = [
        Field::required("name", 0, 1),
        Field::required("price", 1, 3),
    ];
    let tree = [
        Field::required("id", 0, 0),
        Field::required("label", 1, 1),
        Field::required("stage", 2, 2),
        Field::required("species", 3, 4),
        Field::required("prunings", 4, 5),
    ];
    let page = [
        Field::required("items", 0, 7),
        Field::required("next", 1, 8),
    ];
    let nodes = [
        Node::new(types::TREE_ID, Shape::Id(tables::TREE)),
        Node::leaf(TypeId::STR),
        Node::leaf(types::STAGE),
        Node::leaf(TypeId::DECIMAL).with([Check::Limit(Limit::Scale(2))]),
        Node::new(types::SPECIES_LINE, Shape::Record(species.into())),
        Node::leaf(TypeId::INT),
        Node::new(types::TREE_LINE, Shape::Record(tree.into())),
        Node::new(types::TREE_LINES, Shape::List(6)),
        Node::leaf(Ty::nullable(TypeId::STR)),
        Node::new(types::TREE_PAGE, Shape::Record(page.into())),
    ];
    CodecPlan {
        nodes: nodes.into(),
        place: at(28, 5),
    }
}

/// The statement of the first route. What `where` compares with a value that
/// may be null is a fragment that is sent if there is a value. Every tree has a
/// species. If the caller cannot read that, the tree is not left out without a
/// word: the last column says so, and the statement is refused.
fn tree_page() -> StatementPlan {
    let policy = format!(" and {}", of_the_caller(0, 3, 4, 5));
    let fragments = [
        always(
            "select {a0}.id, {a0}.label, {a0}.stage, {a1}.name, {a1}.price, \
             (select count(*) from pruning {a2} where {a2}.tree_id = {a0}.id), {a0}.planted, \
             true",
        ),
        enforced(" and {a1}.price > 0"),
        always(
            " from tree {a0} join species {a1} on {a1}.id = {a0}.species_id \
             where {a0}.bed_id = $1",
        ),
        given(1, " and {a0}.stage = $2"),
        given(3, " and {a0}.species_id = $3"),
        enforced(&policy),
        past(" and ({a0}.planted < $6 or ({a0}.planted = $6 and {a0}.id > $7))"),
        always(" order by {a0}.planted desc, {a0}.id limit $8"),
    ];
    let [chief, badge] = the_caller();
    let parameters = [
        Parameter::new(Value::Operand(0), UUID),
        Parameter::new(Value::Operand(2), TEXT),
        Parameter::new(Value::Operand(4), UUID),
        chief,
        badge,
        Parameter::new(Value::Position(0), DATE),
        Parameter::new(Value::Position(1), UUID),
        Parameter::new(Value::PageSize, BIGINT),
    ];
    let rows = [
        column(0, types::TREE_ID, UUID),
        column(1, TypeId::STR, TEXT),
        column(2, types::STAGE, TEXT),
        column(3, TypeId::STR, TEXT),
        column(4, TypeId::DECIMAL, PRICE),
        record(types::SPECIES_LINE, [3, 4]),
        column(5, TypeId::INT, BIGINT),
        record(types::TREE_LINE, [0, 1, 2, 5, 6]),
    ];
    let operands = [
        types::BED_ID.into(),
        TypeId::BOOL.into(),
        Ty::nullable(types::STAGE),
        TypeId::BOOL.into(),
        Ty::nullable(types::SPECIES_ID),
        Ty::nullable(TypeId::STR),
        TypeId::INT.into(),
    ];
    let answer = Answer::Page {
        after: 5,
        size: 6,
        order: Order {
            keys: [(6, DATE), (0, UUID)].into(),
            text: "Tree.planted desc, Tree.id".into(),
        },
    };
    let refusal = Refusal {
        column: 7,
        error: RowError::Forbidden,
    };
    let indexes = [
        "tree_bed_id_planted_idx",
        "species_pkey",
        "pruning_tree_id_idx",
        "bed_pkey",
    ];
    StatementPlan {
        steps: [Step {
            refusals: [refusal].into(),
            ..step(fragments, parameters, rows)
        }]
        .into(),
        tables: read([tables::BED, tables::PRUNING, tables::SPECIES, tables::TREE]),
        indexes: indexes.map(Box::from).into(),
        ..statement(
            answer,
            Signature::waiting(operands, [types::TREE_PAGE.into()]),
            at(28, 5),
        )
    }
}

/// What the group says of everything in it.
fn in_the_group(path: impl Into<Box<[Segment]>>) -> Endpoint {
    Endpoint {
        guards: [Guard::Context(contexts::GROWER)].into(),
        timeout: Setting::Known(5_000_000),
        rate_limit: Some(RateLimit {
            scope: "group /api".into(),
            keyed: true,
            value: lets::API_RATE,
        }),
        ..endpoint(path)
    }
}

fn trees_route(plans: &mut Plans, model: &Model, page: StatementId, result: ResultId) -> RoutePlan {
    let wanted = plans.add(wanted_codec());
    let path = [
        literal("api"),
        literal("beds"),
        Segment::Param(0),
        literal("trees"),
    ];
    let inputs = [
        input("bed", types::BED, Source::PathRow(the_bed(model))),
        input("wanted", types::WANTED, Source::QueryRecord(wanted)),
    ];
    let species = Resolve {
        table: tables::SPECIES,
        find: functions::FIND_SPECIES,
        statement: model.species,
    };
    let reached = [
        uses(model.bed),
        uses(model.grower),
        uses(model.species),
        uses(page),
    ];
    RoutePlan {
        endpoint: Endpoint {
            inputs: inputs.into(),
            ids: [species].into(),
            statements: reached.into(),
            ..in_the_group(path)
        },
        results: [result].into(),
        ..route(Verb::Get, functions::TREES, at(27, 3))
    }
}

/// The first part of the chain: the table, a condition and an order. The key of
/// the table is the last of the keys, and the table the first of the tables.
fn prunings_since() -> PartPlan {
    let rows = [
        column(0, types::PRUNING_ID, UUID),
        column(1, TypeId::DATE, DATE),
        column(2, TypeId::STR, TEXT),
        record(types::PRUNING_LINE, [0, 1, 2]),
    ];
    let day = Key {
        name: "Pruning.day desc".into(),
        value: pieces("{a0}.day"),
        stored: DATE,
        order: pieces("{a0}.day desc"),
        past: pieces("{a0}.day < $3"),
        same: pieces("{a0}.day = $3"),
    };
    let id = Key {
        name: "Pruning.id".into(),
        value: pieces("{a0}.id"),
        stored: UUID,
        order: pieces("{a0}.id"),
        past: pieces("{a0}.id > $4"),
        same: pieces("{a0}.id = $4"),
    };
    let parameters = [
        Parameter::new(Value::Operand(0), DATE),
        Parameter::new(Value::Operand(1), DATE),
        Parameter::new(Value::Position(0), DATE),
        Parameter::new(Value::Position(1), UUID),
    ];
    PartPlan {
        base: None,
        select: [step([always("{a0}.id, {a0}.day, {a0}.words")], [], rows)].into(),
        from: [always("pruning {a0}")].into(),
        filter: [always("{a0}.day >= $1 and {a0}.day <= $2")].into(),
        keys: [day, id].into(),
        needs: Box::default(),
        limit: None,
        offset: None,
        parameters: parameters.into(),
        tables: read([tables::PRUNING]),
        indexes: Box::default(),
        signature: Signature::direct([TypeId::DATE.into(); 2], [types::PRUNING_QUERY.into()]),
        place: at(21, 3),
    }
}

/// The second part. Its condition reads the tree of a pruning, and there may
/// be trees that this caller cannot read. So the part works out once for each
/// row whether the policy of `Tree` holds (alias 2), keeps the row if it does
/// not, and has it in `needs`. Inside of `sudo` the policy is left out, and
/// what is worked out is always true.
fn prunings_of_a_bed() -> PartPlan {
    let policy = format!(" and {}", of_the_caller(1, 3, 2, 3));
    let from = [
        always(
            " join tree {a1} on {a1}.id = {a0}.tree_id \
             cross join lateral (select true",
        ),
        enforced(&policy),
        always(" as may) {a2}"),
    ];
    let [chief, badge] = the_caller();
    PartPlan {
        base: Some(0),
        select: Box::default(),
        from: from.into(),
        filter: [always("{a1}.bed_id = $1 or not {a2}.may")].into(),
        keys: Box::default(),
        needs: [always("{a2}.may")].into(),
        limit: None,
        offset: None,
        parameters: [Parameter::new(Value::Operand(1), UUID), chief, badge].into(),
        tables: read([tables::BED, tables::TREE]),
        indexes: ["tree_pkey".into(), "bed_pkey".into()].into(),
        signature: Signature::direct(
            [types::PRUNING_QUERY.into(), types::BED_ID.into()],
            [types::PRUNING_QUERY.into()],
        ),
        place: at(37, 5),
    }
}

/// A page of a query value. What to do about a limit is left open
/// ([`crate::statement`]). The program puts none on this query, and the
/// statement says nothing of one.
fn pruning_page() -> StatementPlan {
    let fragments = [
        always("select {%0 select} from {%0 from} where {%0 where}"),
        past(" and ({%0 past})"),
        always(" order by {%0 order} limit $1"),
    ];
    let answer = Answer::Page {
        after: 1,
        size: 2,
        order: Order::default(),
    };
    let operands = [
        types::PRUNING_QUERY.into(),
        Ty::nullable(TypeId::STR),
        TypeId::INT.into(),
    ];
    StatementPlan {
        steps: [step(
            fragments,
            [Parameter::new(Value::PageSize, BIGINT)],
            [],
        )]
        .into(),
        ..statement(
            answer,
            Signature::waiting(operands, [types::PRUNING_PAGE.into()]),
            at(37, 5),
        )
    }
}

fn add_pruning_result(plans: &mut Plans) -> ResultId {
    let line = [
        Field::required("id", 0, 0),
        Field::required("day", 1, 1),
        Field::required("words", 2, 2),
    ];
    let page = [
        Field::required("items", 0, 4),
        Field::required("next", 1, 5),
    ];
    let nodes = [
        Node::new(types::PRUNING_ID, Shape::Id(tables::PRUNING)),
        Node::leaf(TypeId::DATE),
        Node::leaf(TypeId::STR),
        Node::new(types::PRUNING_LINE, Shape::Record(line.into())),
        Node::new(types::PRUNING_LINES, Shape::List(3)),
        Node::leaf(Ty::nullable(TypeId::STR)),
        Node::new(types::PRUNING_PAGE, Shape::Record(page.into())),
    ];
    let codec = plans.add(CodecPlan {
        nodes: nodes.into(),
        place: at(37, 5),
    });
    plans.add(ResultPlan {
        row: ResultRow::Data(codec),
        ..answers([types::PRUNING_PAGE.into()], at(37, 5))
    })
}

/// Its bed is in the query string, and what stands for a missing `until` takes
/// the inputs before it.
fn prunings_endpoint(plans: &mut Plans, model: &Model) -> Endpoint {
    let day = plans.add(CodecPlan {
        nodes: [Node::leaf(TypeId::DATE)].into(),
        place: at(36, 37),
    });
    let after = plans.add(CodecPlan {
        nodes: [Node::leaf(Ty::nullable(TypeId::STR))].into(),
        place: at(36, 84),
    });
    let inputs = [
        input("bed", types::BED, Source::QueryRow(the_bed(model))),
        input("since", TypeId::DATE, Source::Query(day)),
        Input {
            default: Some(DefaultValue::Computed(functions::UNTIL)),
            ..input("until", TypeId::DATE, Source::Query(day))
        },
        input("after", Ty::nullable(TypeId::STR), Source::Query(after)),
    ];
    Endpoint {
        inputs: inputs.into(),
        ..in_the_group([literal("api"), literal("prunings")])
    }
}

fn told_codec() -> CodecPlan {
    let grown = [
        Field::required("tree", 0, 0),
        Field::required("height", 1, 1),
    ];
    let cases = [
        Case {
            name: "grown".into(),
            fields: grown.into(),
        },
        Case {
            name: "felled".into(),
            fields: [Field::required("label", 0, 2)].into(),
        },
    ];
    let nodes = [
        Node::new(types::TREE_ID, Shape::Id(tables::TREE)),
        Node::leaf(TypeId::FLOAT),
        Node::leaf(TypeId::STR),
        Node::new(types::TOLD, Shape::Enum(cases.into())),
    ];
    CodecPlan {
        nodes: nodes.into(),
        place: at(14, 10),
    }
}

fn say_codec(branch: CodecId) -> CodecPlan {
    let measured = [
        Field::required("tree", 0, 0),
        Field::required("shape", 1, 1),
    ];
    let cases = [
        Case {
            name: "measured".into(),
            fields: measured.into(),
        },
        Case {
            name: "hush".into(),
            fields: Box::default(),
        },
    ];
    let nodes = [
        Node::new(types::TREE_ID, Shape::Id(tables::TREE)),
        Node::new(types::BRANCH, Shape::Program(branch)),
        Node::new(types::SAY, Shape::Enum(cases.into())),
    ];
    CodecPlan {
        nodes: nodes.into(),
        place: at(12, 10),
    }
}

fn live_route(plans: &mut Plans, model: &Model, branch: CodecId, told: CodecId) -> SocketPlan {
    let say = plans.add(say_codec(branch));
    let path = [
        literal("api"),
        literal("beds"),
        Segment::Param(0),
        literal("live"),
    ];
    let inputs = [
        input("bed", types::BED, Source::PathRow(the_bed(model))),
        input("conn", types::SAY_TOLD, Source::Connection),
    ];
    let trees = Resolve {
        table: tables::TREE,
        find: functions::FIND_TREES,
        statement: model.trees,
    };
    // The bed is found when the connection is opened. The guard is asked again
    // for every message, and the trees are those of one.
    let for_a_message = |statement: StatementId| Use {
        many: true,
        ..uses(statement)
    };
    let reached = [
        uses(model.bed),
        for_a_message(model.grower),
        for_a_message(model.trees),
    ];
    SocketPlan {
        endpoint: Endpoint {
            inputs: inputs.into(),
            statements: reached.into(),
            cors: Some(lets::LIVE_CORS),
            max_body: Setting::Known(4096),
            ..in_the_group(path)
        },
        body: functions::LIVE,
        incoming: Content::Json(say),
        outgoing: Content::Json(told),
        message_ids: [trees].into(),
        place: at(42, 3),
    }
}

/// The last route. Its parameter is the rest of the path, and has bounds. So it
/// is no [`Source::PathRest`], and a text that is too long is `NotFound`. The
/// result is that text as JSON, by the same program.
pub(super) fn add_echo(plans: &mut Plans) -> RouteId {
    let short = Limit::Count {
        low: 1,
        high: Some(80),
    };
    let said = plans.add(CodecPlan {
        nodes: [Node::leaf(TypeId::STR).with([Check::Limit(short)])].into(),
        place: at(53, 30),
    });
    let result = plans.add(ResultPlan {
        row: ResultRow::Data(said),
        ..answers([TypeId::STR.into()], at(53, 66))
    });
    plans.add(RoutePlan {
        endpoint: Endpoint {
            inputs: [input("said", TypeId::STR, Source::Path(said))].into(),
            ..endpoint([literal("echo"), Segment::Rest(0)])
        },
        results: [result].into(),
        ..route(Verb::Get, functions::ECHO, at(53, 1))
    })
}
