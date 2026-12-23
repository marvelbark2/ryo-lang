//! Plans written by hand: a program of a tree nursery, as lowering would make
//! it, for the tests of everything that reads or executes plans.
//!
//! [`nursery`] gives the [`Plans`], with the ids by which to find what is in
//! them. [`COUNTS`] says how many types, functions and so on an image with
//! these plans has, and [`names`] what each of them is.
//!
//! The source is in the notes of the files next to this one, one for each file
//! of the program. The places in the plans are those of the source: of the
//! name that is declared, of the verb of a route, of the name of an option, or
//! of the first character of an expression.
//!
//! | Value | What it has |
//! |---|---|
//! | [`Nursery::trees`] | a `get` that answers with JSON, for a bed in its path and a record in the query string, and with a limit that has a key |
//! | [`Nursery::bed_page`] | a `get` that answers with a page, in a group with a `require` |
//! | [`Nursery::order`] | a public `post`, not a transaction, idempotent, with a body and three results |
//! | [`Nursery::tree_page`] | a statement with conditions that fold, a to-one relation and a count, whose answer is a page |
//! | [`Nursery::overview`] | one with a further step |
//! | [`Nursery::prunings_since`], [`Nursery::prunings_of_a_bed`], [`Nursery::pruning_page`] | a chain of two parts, and a page over it |
//! | [`Nursery::fell`], [`Nursery::forget`] | changes, of one row and of a chain |
//! | [`Nursery::page`] | markup with holes of each sort and two parts that come later, one with something to send if it fails |
//! | [`Nursery::branch`] | a codec program that names itself |
//!
//! # What it does not say
//!
//! - **Not everything in the source has a plan.** What is left out would show
//!   nothing new.
//! - **Defaults of options are made up.** Where the source does not state an
//!   option, the plan has some value for it, and that value says nothing of
//!   what the language does.
//! - **The texts of the statements are one way to put them.** That they do what
//!   the source says matters here, not that lowering will find the same words.
//! - **No query has a limit**, since what one does on the second page is open
//!   ([`crate::statement`]).
//!
//! ## Alternatives rejected
//!
//! - **Small values, each for itself**: a route that names statements that are
//!   not there passes no check, and shows nobody how the plans hang together.
//! - **The output of lowering, stored**: there is no lowering yet, and it is to
//!   be tested against something that was written before it.

use crate::common::{Isolation, Place, Setting, Signature, Ty, Verb};
use crate::id::{
    ClientId, CodecId, EnvId, ErrorPageId, EventId, FuncId, HandlerPlanId, JobId, MarkupId, PartId,
    PlanId, ResultId, RouteId, ScheduleId, SocketId, StatementId, TableId, TopicId, TypeId,
};
use crate::plans::Plans;
use crate::route::{Endpoint, Input, ResultPlan, ResultRow, RoutePlan, Segment, Source, Use};
use crate::statement::{
    Access, Answer, ColumnType, Fragment, Parameter, RowNode, StatementPlan, Step, Stored,
};

mod api;
mod model;
pub mod names;
mod office;
mod reports;
mod shop;
mod sql;
mod work;

pub use names::COUNTS;

/// The program, with the ids of what is worth finding in it.
#[derive(Clone, Debug)]
pub struct Nursery {
    /// All of it.
    pub plans: Plans,

    /// `get "/api/beds/{bed}/trees"`.
    pub trees: RouteId,
    /// `get "/api/prunings"`.
    pub prunings: RouteId,
    /// `get "/office/beds/{bed}"`.
    pub bed_page: RouteId,
    /// `post "/office/beds/{bed}"`, which shows its form again if it is not
    /// filled in well.
    pub rename: RouteId,
    /// `post "/orders"`.
    pub order: RouteId,
    /// `get "/echo/{said...}"`, whose input is the rest of the path.
    pub echo: RouteId,
    /// `ws "/api/beds/{bed}/live"`.
    pub live: SocketId,
    /// The error page of the group `/office`.
    pub error_page: ErrorPageId,

    /// The result of [`Nursery::trees`], a page of rows.
    pub trees_result: ResultId,
    /// The results of [`Nursery::order`].
    pub order_results: [ResultId; 3],
    /// A result that is a stream, of a `str` after the other.
    pub labels_result: ResultId,
    /// A result that is empty.
    pub felled_result: ResultId,

    /// `Bed.find(key)`.
    pub find_bed: StatementId,
    /// `Grower.find(key)`.
    pub find_grower: StatementId,
    /// Which of some species the caller can read.
    pub find_species: StatementId,
    /// Which of some trees the caller can read.
    pub find_trees: StatementId,
    /// The statement of [`Nursery::trees`].
    pub tree_page: StatementId,
    /// The first part of the query of [`Nursery::prunings`].
    pub prunings_since: PartId,
    /// The second part, which reads a row that the caller may not see.
    pub prunings_of_a_bed: PartId,
    /// The page over these parts.
    pub pruning_page: StatementId,
    /// The statement of [`Nursery::bed_page`].
    pub tree_names: StatementId,
    /// The statement of [`Nursery::rename`].
    pub renamed: StatementId,
    /// The beds, each with its trees: two steps.
    pub overview: StatementId,
    /// A change of a row.
    pub fell: StatementId,
    /// A change of the rows of a query value.
    pub forget: StatementId,
    /// Trees, in batches.
    pub labels: StatementId,
    /// A new row, which it gives back.
    pub insert_purchase: StatementId,
    /// Many new rows.
    pub insert_lines: StatementId,
    /// An `sql` literal with another inside.
    pub growth: StatementId,
    /// An `sql` literal that gives one value.
    pub recent_trees: StatementId,
    /// An `sql` literal for another database.
    pub forget_all: StatementId,
    /// An `sql` literal that is a value, with a parameter.
    pub since: PartId,
    /// One without a text.
    pub since_ever: PartId,
    /// One without a parameter.
    pub recent: PartId,

    /// The page of a bed.
    pub page: MarkupId,
    /// What is sent if a part of it fails: no holes.
    pub fallback: MarkupId,
    /// A line of the page, with a form that is sent as a `delete`.
    pub tree_line: MarkupId,
    /// Markup with a `decimal` and a `Raw`.
    pub price_tag: MarkupId,

    /// `Branch`, which contains itself.
    pub branch: CodecId,
    /// `error SoldOut`.
    pub sold_out: CodecId,

    /// `carrier.quote`: a value in the path, one in the query string.
    pub quote: ClientId,
    /// `carrier.book`: a body, and an answer that is not read.
    pub book: ClientId,
    /// `carrier.track`: a record as the query string, and a stream.
    pub track: ClientId,
    /// `env("CARRIER_URL")`, with a default.
    pub carrier_url: EnvId,
    /// `env("CARRIER_KEY")`, without one.
    pub carrier_key: EnvId,
    /// `env("WATER_EVERY")`, a `duration`.
    pub water_every: EnvId,

    /// `orders.confirm`, the only job with parameters.
    pub confirm: JobId,
    /// `orders.tally`, whose name a handler has too.
    pub tally: JobId,
    /// `orders.sweep`.
    pub sweep: JobId,
    /// `orders.water`.
    pub water: JobId,
    /// When the last three run: every hour, at certain times, and as often as
    /// a `let` says.
    pub schedules: [ScheduleId; 3],
    /// `orders.Measured`.
    pub measured: EventId,
    /// The handler that has the name of its event.
    pub on_measured: HandlerPlanId,
    /// The handler that has the name `orders.tally`.
    pub tallied: HandlerPlanId,
    /// A handler in another module than its event: in the root module, so its
    /// name is `Measured`.
    pub seen: HandlerPlanId,
    /// `news`, which has a key.
    pub news: TopicId,
    /// `weather`, which has none.
    pub weather: TopicId,
}

/// The program (this module's notes).
pub fn nursery() -> Nursery {
    let mut plans = Plans::new();
    let model = model::add(&mut plans);
    let api = api::add(&mut plans, &model);
    let reports = reports::add(&mut plans);
    let office = office::add(&mut plans, &model, &reports, api.text);
    let shop = shop::add(&mut plans, &model, api.text);
    let work = work::add(&mut plans, api.branch);
    let echo = api::add_echo(&mut plans);
    let seen = reports::add_seen(&mut plans, work.measured);
    Nursery {
        plans,

        trees: api.trees,
        prunings: api.prunings,
        bed_page: office.bed_page,
        rename: office.rename,
        order: shop.order,
        echo,
        live: api.live,
        error_page: office.error_page,

        trees_result: api.trees_result,
        order_results: shop.order_results,
        labels_result: office.labels_result,
        felled_result: office.felled_result,

        find_bed: model.bed,
        find_grower: model.grower,
        find_species: model.species,
        find_trees: model.trees,
        tree_page: api.tree_page,
        prunings_since: api.prunings_since,
        prunings_of_a_bed: api.prunings_of_a_bed,
        pruning_page: api.pruning_page,
        tree_names: office.names,
        renamed: office.renamed,
        overview: reports.overview,
        fell: reports.fell,
        forget: reports.forget,
        labels: reports.labels,
        insert_purchase: shop.insert_purchase,
        insert_lines: shop.insert_lines,
        growth: reports.growth,
        recent_trees: reports.recent_trees,
        forget_all: reports.forget_all,
        since: reports.since,
        since_ever: reports.since_ever,
        recent: reports.recent,

        page: office.page,
        fallback: office.fallback,
        tree_line: office.tree_line,
        price_tag: office.price_tag,

        branch: api.branch,
        sold_out: shop.sold_out,

        quote: shop.quote,
        book: shop.book,
        track: shop.track,
        carrier_url: shop.carrier_url,
        carrier_key: shop.carrier_key,
        water_every: work.water_every,

        confirm: work.confirm,
        tally: work.tally,
        sweep: work.sweep,
        water: work.water,
        schedules: work.schedules,
        measured: work.measured,
        on_measured: work.on_measured,
        tallied: work.tallied,
        seen,
        news: api.news,
        weather: api.weather,
    }
}

/// A place in a file, both counted from 1 as an editor does.
fn place(file: &str, line: u32, column: u32) -> Place {
    Place::new(file, line.saturating_sub(1), column.saturating_sub(1))
}

const BIGINT: Stored = Stored::of(ColumnType::Bigint);
const BOOLEAN: Stored = Stored::of(ColumnType::Boolean);
const DATE: Stored = Stored::of(ColumnType::Date);
const PRICE: Stored = Stored::of(ColumnType::Numeric { scale: Some(2) });
const TEXT: Stored = Stored::of(ColumnType::Text);
const UUID: Stored = Stored::of(ColumnType::Uuid);

const fn array(column: ColumnType) -> Stored {
    Stored::array(column)
}

fn column(column: u32, ty: impl Into<Ty>, stored: Stored) -> RowNode {
    RowNode::Column {
        column,
        ty: ty.into(),
        stored,
    }
}

/// A record whose fields, in the order of the type, are these nodes.
fn record<const N: usize>(ty: TypeId, nodes: [u32; N]) -> RowNode {
    let fields: Vec<(u32, u32)> = (0u32..).zip(nodes).collect();
    RowNode::Record {
        ty: ty.into(),
        fields: fields.into(),
        present: None,
    }
}

fn step(
    fragments: impl Into<Box<[Fragment]>>,
    parameters: impl Into<Box<[Parameter]>>,
    rows: impl Into<Box<[RowNode]>>,
) -> Step {
    Step {
        fragments: fragments.into(),
        parameters: parameters.into(),
        rows: rows.into(),
        refusals: Box::default(),
    }
}

/// A statement of the application's database that has no steps yet.
fn statement(answer: Answer, signature: Signature, place: Place) -> StatementPlan {
    StatementPlan {
        literal: None,
        steps: Box::default(),
        answer,
        on: None,
        tables: Box::default(),
        indexes: Box::default(),
        signature,
        place,
    }
}

fn read<const N: usize>(tables: [TableId; N]) -> Box<[Access]> {
    let read = |table| Access {
        table,
        write: false,
    };
    tables.map(read).into()
}

/// These tables are read, and `table` is changed.
fn changes<const N: usize>(tables: [TableId; N], table: TableId) -> Box<[Access]> {
    let change = Access { table, write: true };
    let mut all = Vec::from(read(tables));
    all.push(change);
    all.into()
}

fn uses(plan: impl Into<PlanId>) -> Use {
    Use {
        plan: plan.into(),
        many: false,
    }
}

fn literal(text: &str) -> Segment {
    Segment::Literal(text.into())
}

fn input(name: &str, ty: impl Into<Ty>, source: Source) -> Input {
    Input {
        name: name.into(),
        ty: ty.into(),
        source,
        default: None,
    }
}

/// An endpoint without inputs, for which nothing is stated.
fn endpoint(path: impl Into<Box<[Segment]>>) -> Endpoint {
    Endpoint {
        path: path.into(),
        host: None,
        guards: Box::default(),
        inputs: Box::default(),
        ids: Box::default(),
        statements: Box::default(),
        cors: None,
        timeout: Setting::Known(30_000_000),
        max_body: Setting::Known(1 << 20),
        rate_limit: None,
    }
}

/// A route for which nothing is stated. Whoever calls this gives it an
/// endpoint.
fn route(verb: Verb, handler: FuncId, place: Place) -> RoutePlan {
    let safe = verb == Verb::Get;
    RoutePlan {
        verb,
        endpoint: endpoint([]),
        handler,
        results: Box::default(),
        safe,
        transaction: !safe,
        isolation: Setting::Known(Isolation::Serializable),
        idempotent: false,
        cache: None,
        invalid: None,
        error_page: None,
        middleware: Box::default(),
        place,
    }
}

/// A result that is empty, with the operand that another would take.
fn answers(operands: impl Into<Box<[Ty]>>, place: Place) -> ResultPlan {
    ResultPlan {
        row: ResultRow::Empty,
        signature: Signature::direct(operands, [names::types::RESPONSE.into()]),
        place,
    }
}
