//! What belongs to the statements of a stream of rows (§18.7), and what was
//! done before the first of them is sent (§18.3(3)). Every program makes a
//! query, and the policy of `Issue` says what became of it.

use super::fold::Fold;
use super::harbour::{Give, Harbour};
use super::later::{
    Own, Rows, in_batches, nothing_in, read, read_here, read_in, title, title_of_issue, titles_of,
};
use super::policies::{Guarded, later};
use super::situations::answers;
use super::world::{Draw, World, acts_of, defaulted, positional};
use crate::calls::{Act, Doer, Place, Unit};
use crate::hir::{
    self, Arg, ArgParam, ArgValue, Arm, Call, CallForm, Callee, ContextRef, Conversion, ErrorSet,
    ExprId, ExprKind, FieldPat, ItRole, LocalId, LocalOrigin, Over, PatId, PatKind, PlaceRoot,
    PlaceStep, ProjectEntry, RecordEntry, Rest, SiteKind, StepKind, StmtId, StmtKind,
};
use crate::ty::{DeclKind, DefId, EntryRef, Field, ParamForm, Ty, TyKind, TypeRef};
use ryo_sig::{Effect, Effects};

/// A query of `{ title: str }`.
type Query = fn(&mut Draw<'_>, &Own<'_>) -> ExprId;

/// Whether the policy of `Issue` counts for a `sudo` around the query, if its
/// rows are read after the `sudo` and if they are read in it. And whether what
/// the policy throws passes a `catch` that is around the maker of the stream.
type Found = [bool; 3];

/// It is sent with the rows.
const WITH_THE_ROWS: Found = [true, false, true];

/// A function of the program has done it. Its policies count like those of one
/// that is kept, but their errors are those of the call.
const BY_A_FUNCTION: Found = [true, false, false];

/// It was sent before.
const BEFORE: Found = [false, false, false];

/// It stands in a lambda that has a name. Then somebody may run it whenever he
/// likes, and only a `catch` tells what is sent with the rows.
const NAMED_WITH_THE_ROWS: Found = [true, true, true];
const NAMED_BEFORE: Found = [true, true, false];

fn found(query: Query) -> Found {
    let in_sudo = |is_later: bool| {
        Rows::new().count_in_sudo(|d, own| {
            let all = query(d, own);
            let all = in_batches(d, all);
            match is_later {
                true => read_in(d, all, "after_response"),
                false => read_here(d, all),
            }
        })
    };
    let passes = Rows::new().throw(|d, own| {
        let all = query(d, own);
        let all = in_batches(d, all);
        let ty = d.ty(all);
        let other = nothing_in(d, ty);
        let all = d.rescued(all, other);
        read_here(d, all)
    });
    [in_sudo(true), in_sudo(false), passes]
}

#[track_caller]
fn all_are(expected: Found, all: &[(&str, Query)]) {
    let found = all.iter().map(|&(name, query)| (name, found(query)));
    let wrong: Vec<_> = found.filter(|&(_, found)| found != expected).collect();
    assert_eq!(wrong, [], "expected: {expected:?}");
}

// ── What the programs are made of ──────────────────────────────────────────

/// `Issue.{ title }`, whose type does not name the table.
fn issues(d: &mut Draw<'_>, own: &Own<'_>) -> ExprId {
    titles_of(d, own.names.issue)
}

/// The same of a table without a policy.
fn plains(d: &mut Draw<'_>, own: &Own<'_>) -> ExprId {
    titles_of(d, own.plain)
}

/// `query<{ title: str }>`.
fn titles(d: &mut Draw<'_>) -> Ty {
    let title = title(d.w);
    d.w.types().query(title)
}

/// `Issue.count()`.
fn count(d: &mut Draw<'_>, own: &Own<'_>) -> ExprId {
    d.count(own.names.issue)
}

/// `all.limit(n)`.
fn limited(d: &mut Draw<'_>, all: ExprId, n: ExprId) -> ExprId {
    let ty = d.ty(all);
    d.of_value(all, "limit", vec![n], ty)
}

/// `q => q`.
fn same(d: &mut Draw<'_>) -> ExprId {
    let ty = titles(d);
    d.lambda(&[("q", ty)], |d, own| d.local(own[0]))
}

impl Draw<'_> {
    fn name_of(&mut self, name: &str, ty: Ty, origin: LocalOrigin) -> LocalId {
        let (name, span) = (self.w.p.name(name), self.w.span);
        self.b.local(name, ty, span, origin)
    }

    /// A name, and the pattern that gives it.
    pub(super) fn named(&mut self, name: &str, ty: Ty, origin: LocalOrigin) -> (LocalId, PatId) {
        let local = self.name_of(name, ty, origin);
        (local, self.pat(ty, PatKind::Bind(local)))
    }

    pub(super) fn pat(&mut self, ty: Ty, kind: PatKind) -> PatId {
        let span = self.w.span;
        self.b.pat(ty, span, kind)
    }

    /// `{ name: pat }`.
    pub(super) fn field_pat(&mut self, name: &str, pat: PatId) -> Vec<FieldPat> {
        let name = self.w.name(name);
        vec![FieldPat { name, pat }]
    }

    /// `let pat = value`.
    pub(super) fn let_be(&mut self, pat: PatId, value: ExprId) -> StmtId {
        let kind = StmtKind::Let {
            pat,
            ty: None,
            value,
        };
        self.b.stmt(self.w.span, kind)
    }

    /// `match subject { pat => body, _ => other }`.
    fn matched(&mut self, subject: ExprId, pat: PatId, body: ExprId, other: ExprId) -> ExprId {
        let (ty, span) = (self.ty(subject), self.w.span);
        let any = self.pat(ty, PatKind::Wildcard);
        let arms = [(pat, body), (any, other)].map(|(pat, body)| Arm {
            pat,
            guard: None,
            body,
            span,
        });
        let kind = ExprKind::Match {
            subject,
            arms: arms.into(),
        };
        self.expr(self.ty(body), kind)
    }

    /// `for … in over { … }` where the values are collected.
    fn gathered(
        &mut self,
        over: Over,
        names: &[(&str, Ty)],
        draw: impl FnOnce(&mut Self, &[LocalId]) -> ExprId,
    ) -> ExprId {
        let names: Vec<LocalId> = names
            .iter()
            .map(|&(name, ty)| self.name_of(name, ty, LocalOrigin::For))
            .collect();
        let value = draw(self, &names);
        let ty = self.ty(value);
        let ty = self.w.types().list(ty);
        let body = self.block(Vec::new(), Some(value));
        let kind = ExprKind::For {
            over,
            names,
            body,
            yields: true,
        };
        self.expr(ty, kind)
    }

    /// `local.steps`, as something that can be changed.
    pub(super) fn place(&mut self, local: LocalId, steps: Vec<(StepKind, Ty)>) -> hir::Place {
        let span = self.w.span;
        let step = |(kind, ty)| PlaceStep { kind, ty, span };
        hir::Place {
            root: PlaceRoot::Local(local),
            root_ty: self.b.local_mut(local).ty,
            steps: steps.into_iter().map(step).collect(),
            root_span: span,
            span,
        }
    }

    pub(super) fn assign(&mut self, place: hir::Place, value: ExprId) -> StmtId {
        let op = None;
        let kind = StmtKind::Assign { place, op, value };
        self.b.stmt(self.w.span, kind)
    }

    /// `place.name(args)`: the entry has this for its result, and for each
    /// argument a parameter `T` or, for a function that is no element, `(T) -> int`.
    fn update(&mut self, place: hir::Place, name: &str, args: Vec<ExprId>, result: Ty) -> ExprId {
        let list = place.steps.last().map_or(place.root_ty, |step| step.ty);
        let types = self.w.p.types();
        let TyKind::List(item) = types.kind(list) else {
            panic!("it is no list");
        };
        let is_function = |&arg: &ExprId| {
            let own = self.ty(arg);
            own != item && matches!(types.kind(own), TyKind::Function(..))
        };
        let functions: Vec<bool> = args.iter().map(is_function).collect();
        let part = self.w.prelude("coll");
        let entry = self.w.entry_with(part, name, &["T"], 0, |types, own| {
            let mut params = vec![ParamForm::Updated(types.list(own[0]))];
            params.extend(functions.iter().map(|is_function| {
                ParamForm::Value(match is_function {
                    true => types.function(&[own[0]], Ty::INT),
                    false => own[0],
                })
            }));
            let result = match result {
                Ty::VOID => Ty::VOID,
                _ => types.nullable(own[0]),
            };
            (params, result)
        });
        let args = (1..).zip(args).map(|(n, value)| Arg {
            param: ArgParam::Param(n),
            label: None,
            value: ArgValue::Expr(value),
        });
        let call = Call {
            callee: Callee::Library {
                entry,
                type_args: vec![item],
                job: None,
                choices: Vec::new(),
            },
            args: args.collect(),
            defaults: Vec::new(),
            form: CallForm::Dot,
            name: self.w.span,
        };
        self.expr(result, ExprKind::Update { place, call })
    }

    /// `[…].map(function)[0]`.
    fn mapped_first(&mut self, item: ExprId, function: ExprId) -> ExprId {
        let (map, from) = (self.w.map(), self.ty(item));
        let types = self.w.p.types();
        let TyKind::Function(_, to) = types.kind(self.ty(function)) else {
            panic!("it is no function");
        };
        let items = self.list(vec![item]);
        let ty = self.w.types().list(to);
        let all = self.library(map, vec![from, to], vec![items, function], ty);
        self.first(all)
    }

    /// `{ entries, ...last }`, of the type that they come to.
    fn spread(&mut self, fields: &[(&str, ExprId)], last: ExprId) -> ExprId {
        let more = self.w.p.types().fields(self.ty(last));
        let mut all: Vec<Field> = more.expect("it is a record").to_vec();
        for &(name, value) in fields {
            all.push(Field::required(self.w.p.name(name), self.ty(value)));
        }
        let ty = self.w.types().record(&all);
        self.spread_as(ty, fields, last)
    }

    /// The same of this type.
    fn spread_as(&mut self, ty: Ty, fields: &[(&str, ExprId)], last: ExprId) -> ExprId {
        let mut entries: Vec<_> = fields
            .iter()
            .map(|&(name, value)| RecordEntry::Field {
                name: self.w.name(name),
                value,
            })
            .collect();
        entries.push(RecordEntry::Spread(last));
        let defaults = Vec::new();
        self.expr(ty, ExprKind::Record { entries, defaults })
    }
}

/// `transaction { … }`, which is over with its block.
fn block_of(d: &mut Draw<'_>, draw: impl FnOnce(&mut Draw<'_>) -> ExprId) -> ExprId {
    let runner = d.w.runner("tx", "transaction");
    let block = d.lambda(&[], |d, _| draw(d));
    d.run(runner, block)
}

/// The type of what this function yields.
fn result_of(d: &Draw<'_>, f: ExprId) -> Ty {
    let TyKind::Function(_, result) = d.w.p.types().kind(d.ty(f)) else {
        panic!("it is no function");
    };
    result
}

/// `with_context(name: value) { … }`, where the context by itself is `own`.
fn with_context(
    d: &mut Draw<'_>,
    name: &str,
    value: ExprId,
    own: impl FnOnce(&mut Draw<'_>) -> ExprId,
    draw: impl FnOnce(&mut Draw<'_>, DefId) -> ExprId,
) -> ExprId {
    let ty = d.ty(value);
    let context = d.w.context(name, ty, own);
    with(d, context, value, |d| draw(d, context))
}

/// The same for a context that is there already.
fn with(
    d: &mut Draw<'_>,
    context: DefId,
    value: ExprId,
    draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
) -> ExprId {
    let part = d.w.prelude("context");
    let with_context =
        d.w.entry_with(part, "with_context", &["T"], 0, |types, own| {
            let block = types.function(&[], own[0]);
            (
                vec![ParamForm::ContextRest, ParamForm::Value(block)],
                own[0],
            )
        });
    let block = d.lambda(&[], |d, _| draw(d));
    let result = result_of(d, block);
    let given = [Give::Context(context, value), Give::Value(block)];
    d.std(with_context, &[result], &given, result)
}

/// `var g = q => q; g(…)` of `Issue`, of which nobody asks what it yields.
fn a_variable_that_is_called(d: &mut Draw<'_>, own: &Own<'_>) -> Vec<StmtId> {
    let same = same(d);
    let (bound, g) = d.variable("g", same);
    let (other, g) = (issues(d, own), d.local(g));
    let other = d.call_value(g, vec![other]);
    vec![bound, d.stmt(other)]
}

/// `{ …; 1 }`, which reads the query in batches.
fn read_all(d: &mut Draw<'_>, all: ExprId, is_later: bool) -> ExprId {
    let all = in_batches(d, all);
    let stmts = match is_later {
        true => read_in(d, all, "after_response"),
        false => read_here(d, all),
    };
    let one = d.int();
    d.block(stmts, Some(one))
}

/// `q => { …; 1 }`, which reads it later.
fn reads_later(d: &mut Draw<'_>) -> ExprId {
    let ty = titles(d);
    d.lambda(&[("q", ty)], |d, own| {
        let q = d.local(own[0]);
        read_all(d, q, true)
    })
}

/// `enum Choice { only(q: query<{ title: str }>) }`, and one with this in it.
fn chosen(d: &mut Draw<'_>, value: ExprId) -> ExprId {
    let choice = d.w.declare(DeclKind::Enum, "Choice", &[]);
    let (name, ty) = (d.w.p.name("q"), d.ty(value));
    d.w.fill(choice, &[Field::required(name, ty)]);
    let choice = d.w.types().declared(choice, &[]);
    let args = positional(vec![value], ArgParam::Param);
    d.called(choice, Callee::Case(0), args)
}

/// `let r = { q: …, p: … }; [r.a, r.b][0]`, of these two fields.
fn two_fields(d: &mut Draw<'_>, own: &Own<'_>, names: [&str; 2]) -> ExprId {
    let (all, other) = (issues(d, own), plains(d, own));
    let ty = d.ty(all);
    let record = d.record(&[("q", all), ("p", other)]);
    let (bound, r) = d.bind("r", record);
    let two = names.map(|name| {
        let own = d.local(r);
        d.field(own, name, ty)
    });
    let two = d.list(two.into());
    let q = d.first(two);
    d.block(vec![bound], Some(q))
}

/// `var g = q => q; g(…)` of `Plain`, after `draw` has done something else with
/// a query of `Issue`.
fn beside_a_variable(
    d: &mut Draw<'_>,
    own: &Own<'_>,
    draw: fn(&mut Draw<'_>, ExprId, ExprId) -> Vec<StmtId>,
) -> ExprId {
    let ty = titles(d);
    let newest = d.w.function("newest", &[("q", ty)], ty, |d| d.param(0));
    let (other, newest) = (issues(d, own), d.function(newest));
    let mut stmts = draw(d, other, newest);
    let same = same(d);
    let (bound, g) = d.variable("g", same);
    let (all, g) = (plains(d, own), d.local(g));
    let all = d.call_value(g, vec![all]);
    stmts.push(bound);
    d.block(stmts, Some(all))
}

/// `var r = { qs: [q], ps: [p] }; r.name.pop() ?? other`.
fn last_of(d: &mut Draw<'_>, name: &str, [q, p, other]: [ExprId; 3]) -> ExprId {
    let ty = d.ty(q);
    let [qs, ps] = [q, p].map(|one| d.list(vec![one]));
    let list = d.ty(qs);
    let record = d.record(&[("qs", qs), ("ps", ps)]);
    let (bound, r) = d.variable("r", record);
    let field = StepKind::Field(d.w.p.name(name));
    let place = d.place(r, vec![(field, list)]);
    let some = d.w.types().nullable(ty);
    let last = d.update(place, "pop", Vec::new(), some);
    let last = d.or(last, other);
    d.block(vec![bound], Some(last))
}

/// `Page(q, p)`, of a record type with these two fields.
fn page(d: &mut Draw<'_>, q: ExprId, p: ExprId) -> ExprId {
    let page = d.w.declare(DeclKind::Record, "Page", &[]);
    let fields = [("q", q), ("p", p)];
    let fields = fields.map(|(name, value)| Field::required(d.w.p.name(name), d.ty(value)));
    d.w.fill(page, &fields);
    let page = d.w.types().declared(page, &[]);
    let args = positional(vec![q, p], ArgParam::Param);
    d.called(page, Callee::Record(page), args)
}

/// `.only(q)`, and the name.
fn only(d: &mut Draw<'_>, choice: Ty, q: PatId) -> PatId {
    let (name, fields) = (d.w.span, d.field_pat("q", q));
    let kind = PatKind::Case {
        case: 0,
        name,
        fields,
    };
    d.pat(choice, kind)
}

/// `Shelf.where(s => s.notes.where(n => …).exists())`.
fn shelves_where(
    d: &mut Draw<'_>,
    own: &Own<'_>,
    draw: impl FnOnce(&mut Draw<'_>, LocalId) -> ExprId,
) -> ExprId {
    let (shelf, note) = (d.w.row(own.shelf), d.w.row(own.note));
    let (shelves, notes) = (d.w.types().query(shelf), d.w.types().query(note));
    let has_one = d.lambda(&[("s", shelf)], |d, row| {
        let shelf = d.local(row[0]);
        let all = d.relation(shelf, "notes", notes);
        let is_it = d.lambda(&[("n", note)], |d, row| draw(d, row[0]));
        let some = d.of_value(all, "where", vec![is_it], notes);
        d.of_value(some, "exists", Vec::new(), Ty::BOOL)
    });
    let all = d.of_table(own.shelf, "where", vec![has_one], shelves);
    d.titles(all)
}

/// `Plain.where(p => …).{ title }`.
fn plains_where(
    d: &mut Draw<'_>,
    own: &Own<'_>,
    draw: impl FnOnce(&mut Draw<'_>, LocalId) -> ExprId,
) -> ExprId {
    let row = d.w.row(own.plain);
    let all = d.w.types().query(row);
    let is_it = d.lambda(&[("p", row)], |d, row| draw(d, row[0]));
    let all = d.of_table(own.plain, "where", vec![is_it], all);
    d.titles(all)
}

/// `Issue.where(i => i.title == title)`.
fn issues_called(d: &mut Draw<'_>, own: &Own<'_>, title: ExprId) -> ExprId {
    let row = d.w.row(own.names.issue);
    let all = d.w.types().query(row);
    let is_it = d.lambda(&[("i", row)], |d, row| {
        let issue = d.local(row[0]);
        let own = d.field(issue, "title", Ty::STR);
        d.equal(own, title)
    });
    d.of_table(own.names.issue, "where", vec![is_it], all)
}

/// `local.title`.
fn title_of(d: &mut Draw<'_>, local: LocalId) -> ExprId {
    let own = d.local(local);
    d.field(own, "title", Ty::STR)
}

// ── Names ──────────────────────────────────────────────────────────────────

/// A name that a pattern gives, that of a `for` and a parameter stand for what
/// they are given, like the name of a `let`.
#[test]
fn a_query_is_found_behind_every_name() {
    let all: [(&str, Query); 17] = [
        ("the name of an arm", |d, own| {
            let (all, other) = (issues(d, own), plains(d, own));
            let (q, pat) = d.named("q", d.ty(all), LocalOrigin::Pattern);
            let q = d.local(q);
            d.matched(all, pat, q, other)
        }),
        ("a field in braces", |d, own| {
            let all = issues(d, own);
            let (q, pat) = d.named("q", d.ty(all), LocalOrigin::Let);
            let record = d.record(&[("q", all)]);
            let fields = d.field_pat("q", pat);
            let pat = d.pat(d.ty(record), PatKind::Record(fields));
            let (bound, q) = (d.let_be(pat, record), d.local(q));
            d.block(vec![bound], Some(q))
        }),
        ("a field in a field", |d, own| {
            let all = issues(d, own);
            let (q, pat) = d.named("q", d.ty(all), LocalOrigin::Let);
            let inner = d.record(&[("q", all)]);
            let fields = d.field_pat("q", pat);
            let pat = d.pat(d.ty(inner), PatKind::Record(fields));
            let outer = d.record(&[("r", inner)]);
            let fields = d.field_pat("r", pat);
            let pat = d.pat(d.ty(outer), PatKind::Record(fields));
            let (bound, q) = (d.let_be(pat, outer), d.local(q));
            d.block(vec![bound], Some(q))
        }),
        ("an element", |d, own| {
            let (all, other) = (issues(d, own), plains(d, own));
            let (q, pat) = d.named("q", d.ty(all), LocalOrigin::Pattern);
            let (list, q) = (d.list(vec![all]), d.local(q));
            let (items, rest) = (vec![pat], None);
            let pat = d.pat(d.ty(list), PatKind::List { items, rest });
            d.matched(list, pat, q, other)
        }),
        ("the other elements", |d, own| {
            let (first, all, other) = (plains(d, own), issues(d, own), plains(d, own));
            let any = d.pat(d.ty(first), PatKind::Wildcard);
            let list = d.list(vec![first, all]);
            let ty = d.ty(list);
            let local = d.name_of("rest", ty, LocalOrigin::Pattern);
            let rest = Some(Rest {
                local: Some(local),
                span: d.w.span,
            });
            let items = vec![any];
            let pat = d.pat(ty, PatKind::List { items, rest });
            let rest = d.local(local);
            let q = d.first(rest);
            d.matched(list, pat, q, other)
        }),
        ("what a case has", |d, own| {
            let (all, other) = (issues(d, own), plains(d, own));
            let (q, pat) = d.named("q", d.ty(all), LocalOrigin::Pattern);
            let choice = chosen(d, all);
            let pat = only(d, d.ty(choice), pat);
            let q = d.local(q);
            d.matched(choice, pat, q, other)
        }),
        ("a name in each of two patterns", |d, own| {
            let (all, other) = (issues(d, own), plains(d, own));
            let ty = d.ty(all);
            let (q, first) = d.named("q", ty, LocalOrigin::Pattern);
            let second = d.pat(ty, PatKind::Bind(q));
            let choice = chosen(d, all);
            let ty = d.ty(choice);
            let sides = [first, second].map(|pat| only(d, ty, pat));
            let pat = d.pat(ty, PatKind::Or(sides.into()));
            let q = d.local(q);
            d.matched(choice, pat, q, other)
        }),
        ("a name after `is`", |d, own| {
            let (all, other) = (issues(d, own), plains(d, own));
            let ty = d.ty(all);
            let (q, pat) = d.named("q", ty, LocalOrigin::Pattern);
            let value = chosen(d, all);
            let pat = only(d, d.ty(value), pat);
            let cond = d.expr(Ty::BOOL, ExprKind::Is { value, pat });
            let q = d.local(q);
            d.choose(cond, q, other)
        }),
        ("what a branch yields", |d, own| {
            let all = issues(d, own);
            let (both, parts) = d.parallel(&[all]);
            let q = d.local(parts[0]);
            d.block(vec![both], Some(q))
        }),
        ("the name of a `for`", |d, own| {
            let all = issues(d, own);
            let (ty, list) = (d.ty(all), d.list(vec![all]));
            let all = d.gathered(Over::List(list), &[("q", ty)], |d, own| d.local(own[0]));
            d.first(all)
        }),
        ("the second name of a `for`", |d, own| {
            let all = issues(d, own);
            let (ty, list) = (d.ty(all), d.list(vec![all]));
            let names = [("n", Ty::INT), ("q", ty)];
            let all = d.gathered(Over::List(list), &names, |d, own| d.local(own[1]));
            d.first(all)
        }),
        ("the value of an entry", |d, own| {
            let (key, all) = (d.text(), issues(d, own));
            let ty = d.ty(all);
            let map = d.w.types().map(Ty::STR, ty);
            let map = d.expr(map, ExprKind::Map(vec![(key, all)]));
            let names = [("k", Ty::STR), ("q", ty)];
            let all = d.gathered(Over::Map(map), &names, |d, own| d.local(own[1]));
            d.first(all)
        }),
        ("a parameter", |d, own| {
            let (all, same) = (issues(d, own), same(d));
            d.mapped_first(all, same)
        }),
        ("a parameter of a function with a name", |d, own| {
            let same = same(d);
            let (bound, f) = d.bind("f", same);
            let (all, f) = (issues(d, own), d.local(f));
            let all = d.mapped_first(all, f);
            d.block(vec![bound], Some(all))
        }),
        ("a parameter of a function that is called", |d, own| {
            let same = same(d);
            let (bound, f) = d.bind("f", same);
            let (all, f) = (issues(d, own), d.local(f));
            let all = d.call_value(f, vec![all]);
            d.block(vec![bound], Some(all))
        }),
        ("a name of a name", |d, own| {
            let all = issues(d, own);
            let (first, q) = d.bind("q", all);
            let q = d.local(q);
            let (second, r) = d.bind("r", q);
            let r = d.local(r);
            d.block(vec![first, second], Some(r))
        }),
        ("a context", |d, own| {
            let (all, plain) = (issues(d, own), own.plain);
            let by_itself = |d: &mut Draw<'_>| titles_of(d, plain);
            with_context(d, "shown", all, by_itself, |d, shown| d.context(shown))
        }),
    ];
    all_are(WITH_THE_ROWS, &all);
}

/// A context has a query from the body that sets it. The stream is made and read
/// under its name.
#[test]
fn a_query_that_a_context_is_set_to_can_be_read_later() {
    /// Makes a query out of three contexts: one is set to a query of `Issue`,
    /// one to a query of `Plain`, and one to a record of both.
    type Shown = fn(&mut Draw<'_>, [DefId; 3]) -> ExprId;
    fn shown(
        d: &mut Draw<'_>,
        own: &Own<'_>,
        shown: Shown,
        draw: impl FnOnce(&mut Draw<'_>, ExprId) -> ExprId,
    ) -> ExprId {
        let plain = own.plain;
        let by_itself = |d: &mut Draw<'_>| titles_of(d, plain);
        let both_by_itself = |d: &mut Draw<'_>| {
            let [q, p] = [plain; 2].map(|table| titles_of(d, table));
            d.record(&[("q", q), ("p", p)])
        };
        let (q, p) = (issues(d, own), plains(d, own));
        let both = d.record(&[("q", q), ("p", p)]);
        let (q, p) = (issues(d, own), plains(d, own));
        with_context(d, "both", both, both_by_itself, |d, both| {
            with_context(d, "q", q, by_itself, |d, q| {
                with_context(d, "p", p, by_itself, |d, p| {
                    let all = shown(d, [q, p, both]);
                    draw(d, all)
                })
            })
        })
    }
    fn field(d: &mut Draw<'_>, both: DefId, name: &str) -> ExprId {
        let (ty, both) = (titles(d), d.context(both));
        d.field(both, name, ty)
    }
    let all: [(&str, bool, Shown); 5] = [
        ("one", true, |d, [q, _, _]| d.context(q)),
        ("another one", false, |d, [_, p, _]| d.context(p)),
        ("a field", true, |d, [_, _, both]| field(d, both, "q")),
        ("another field", false, |d, [_, _, both]| {
            field(d, both, "p")
        }),
        ("by a name", true, |d, [q, _, _]| {
            let q = d.context(q);
            let (bound, q) = d.bind("own", q);
            let q = d.local(q);
            d.block(vec![bound], Some(q))
        }),
    ];
    for (name, is_issue, query) in all {
        let counts = |is_later: bool| {
            Rows::new().count_in_sudo(|d, own| {
                let found = shown(d, own, query, |d, all| read_all(d, all, is_later));
                vec![d.stmt(found)]
            })
        };
        assert_eq!([counts(true), counts(false)], [is_issue, false], "{name}");
        let passes = Rows::new().throw(|d, own| {
            let all = shown(d, own, query, in_batches);
            let ty = d.ty(all);
            let other = nothing_in(d, ty);
            let all = d.rescued(all, other);
            read_here(d, all)
        });
        assert_eq!(passes, is_issue, "{name}");
    }
    let counts = |shown: Query, yielded: Query| {
        Rows::new().count_in_sudo(|d, own| {
            let (all, yielded, plain) = (shown(d, own), yielded(d, own), own.plain);
            let by_itself = |d: &mut Draw<'_>| titles_of(d, plain);
            let found = with_context(d, "shown", all, by_itself, |d, shown| {
                let all = d.context(shown);
                let all = in_batches(d, all);
                let stmts = read_in(d, all, "after_response");
                d.block(stmts, Some(yielded))
            });
            vec![d.stmt(found)]
        })
    };
    let found = [counts(issues, plains), counts(plains, issues)];
    assert_eq!(found, [true, false], "beside what the block yields");
}

/// Where a context is set more than once, all of it counts wherever the context
/// is read.
#[test]
fn a_context_that_is_set_twice_has_both_values() {
    let counts = |first: Query, second: Query| {
        Rows::new().count_in_sudo(|d, own| {
            let (first, second, plain) = (first(d, own), second(d, own), own.plain);
            let by_itself = |d: &mut Draw<'_>| titles_of(d, plain);
            let found = with_context(d, "shown", first, by_itself, |d, shown| {
                with(d, shown, second, |d| {
                    let all = d.context(shown);
                    read_all(d, all, true)
                })
            });
            vec![d.stmt(found)]
        })
    };
    assert!(counts(plains, issues));
    assert!(counts(issues, plains), "stricter than what is read");
    assert!(!counts(plains, plains));
}

/// `let f = () => […].map(makes)[0]; with_context(makes: q => …) { f() }`: a
/// function may read a context that gets its value further down.
#[test]
fn a_function_reads_a_context_that_is_set_after_it() {
    let passes = |query: Query| {
        Rows::new().throw(|d, own| {
            let (ty, all) = (titles(d), query(d, own));
            let makes = d.lambda(&[("q", ty)], |d, own| {
                let q = d.local(own[0]);
                in_batches(d, q)
            });
            let result = result_of(d, makes);
            let by_itself = |d: &mut Draw<'_>| d.lambda(&[("q", ty)], |d, _| nothing_in(d, result));
            let mut stmts = Vec::new();
            let all = with_context(d, "makes", makes, by_itself, |d, makes| {
                let f = d.lambda(&[], |d, _| {
                    let makes = d.context(makes);
                    d.mapped_first(all, makes)
                });
                let (bound, f) = d.bind("f", f);
                stmts.push(bound);
                let f = d.local(f);
                d.call_value(f, Vec::new())
            });
            let all = d.block(stmts, Some(all));
            let other = nothing_in(d, result);
            let all = d.rescued(all, other);
            read_here(d, all)
        })
    };
    assert_eq!([passes(issues), passes(plains)], [true, false]);
}

/// A lambda is given what its call has, and nothing that another function of
/// the body is given.
#[test]
fn a_lambda_reads_what_its_own_call_has() {
    type Reads = fn(&mut Draw<'_>, ExprId, ExprId) -> Vec<StmtId>;
    let all: [(&str, Reads); 3] = [
        ("as it stands", |d, all, f| {
            let found = d.mapped_first(all, f);
            vec![d.stmt(found)]
        }),
        ("by its name", |d, all, f| {
            let (bound, f) = d.bind("f", f);
            let f = d.local(f);
            let found = d.mapped_first(all, f);
            vec![bound, d.stmt(found)]
        }),
        ("for a list that it sorts", |d, all, f| {
            let list = d.list(vec![all]);
            let (bound, qs) = d.variable("qs", list);
            let place = d.place(qs, Vec::new());
            let sorted = d.update(place, "sort_by", vec![f], Ty::VOID);
            vec![bound, d.stmt(sorted)]
        }),
    ];
    for (name, reads) in all {
        let counts = |query: Query| {
            Rows::new().count_in_sudo(|d, own| {
                let mut stmts = a_variable_that_is_called(d, own);
                let (all, f) = (query(d, own), reads_later(d));
                stmts.extend(reads(d, all, f));
                stmts
            })
        };
        assert_eq!([counts(issues), counts(plains)], [true, false], "{name}");
    }
}

/// `f`, which makes a stream of a query, is called by `g => g(…)`, which has
/// the query and is of this body too, whoever brings the two together.
#[test]
fn a_lambda_is_given_what_another_one_has() {
    type Gives<'a> = &'a dyn Fn(&mut Draw<'_>) -> ExprId;
    type Meet = fn(&mut Draw<'_>, ExprId, Gives<'_>) -> ExprId;
    /// `both(f, other)`, of the library.
    fn both(d: &mut Draw<'_>, f: ExprId, other: ExprId) -> ExprId {
        let (one, two) = (d.ty(f), d.ty(other));
        let result = result_of(d, f);
        let part = d.w.prelude("coll");
        let both =
            d.w.entry(part, "both", &[], |_, _| (vec![one, two], result));
        d.library(both, Vec::new(), vec![f, other], result)
    }
    let all: [(&str, Meet); 10] = [
        ("on the spot", |d, f, gives| {
            let gives = gives(d);
            d.call_value(gives, vec![f])
        }),
        ("under the name of a `let`", |d, f, gives| {
            let gives = gives(d);
            let (bound, gives) = d.bind("gives", gives);
            let gives = d.local(gives);
            let all = d.call_value(gives, vec![f]);
            d.block(vec![bound], Some(all))
        }),
        ("in a variable", |d, f, gives| {
            let gives = gives(d);
            let (bound, gives) = d.variable("gives", gives);
            let gives = d.local(gives);
            let all = d.call_value(gives, vec![f]);
            d.block(vec![bound], Some(all))
        }),
        ("by the library", |d, f, gives| {
            let gives = gives(d);
            both(d, f, gives)
        }),
        ("by the library, from a record", |d, f, gives| {
            let gives = gives(d);
            let record = d.record(&[("run", gives)]);
            both(d, f, record)
        }),
        (
            "by the library, from what a function yields",
            |d, f, gives| {
                let gives = d.lambda(&[], |d, _| gives(d));
                both(d, f, gives)
            },
        ),
        ("after a call has yielded it", |d, f, gives| {
            let of = d.ty(f);
            let part = d.w.prelude("coll");
            let kept =
                d.w.entry(part, "kept", &["T"], |_, own| (vec![own[0]], own[0]));
            let kept = d.library(kept, vec![of], vec![f], of);
            let gives = gives(d);
            d.call_value(gives, vec![kept])
        }),
        ("by a function of the program", |d, f, gives| {
            let gives = gives(d);
            let (one, two) = (d.ty(f), d.ty(gives));
            let result = result_of(d, f);
            let params = [("f", one), ("gives", two)];
            let meet = d.w.function("meet", &params, result, |d| {
                let (f, gives) = (d.param(0), d.param(1));
                d.call_value(gives, vec![f])
            });
            d.call(meet, vec![f, gives])
        }),
        ("from a list that has got it", |d, f, gives| {
            let ty = titles(d);
            let result = result_of(d, f);
            let first = d.lambda(&[("q", ty)], |d, _| nothing_in(d, result));
            let list = d.list(vec![first]);
            let (bound, fs) = d.variable("fs", list);
            let place = d.place(fs, Vec::new());
            let pushed = d.update(place, "push", vec![f], Ty::VOID);
            let (pushed, fs, gives) = (d.stmt(pushed), d.local(fs), gives(d));
            let f = d.first(fs);
            let all = d.call_value(gives, vec![f]);
            d.block(vec![bound, pushed], Some(all))
        }),
        ("as a context", |d, f, gives| {
            let ty = titles(d);
            let result = result_of(d, f);
            let by_itself = |d: &mut Draw<'_>| d.lambda(&[("q", ty)], |d, _| nothing_in(d, result));
            with_context(d, "makes", f, by_itself, |d, makes| {
                let (gives, makes) = (gives(d), d.context(makes));
                d.call_value(gives, vec![makes])
            })
        }),
    ];
    fn gives(d: &mut Draw<'_>, own: &Own<'_>, query: Query, result: Ty) -> ExprId {
        let ty = titles(d);
        let of = d.w.types().function(&[ty], result);
        d.lambda(&[("g", of)], |d, names| {
            let (g, all) = (d.local(names[0]), query(d, own));
            d.call_value(g, vec![all])
        })
    }
    for (name, meet) in all {
        let passes = |query: Query| {
            Rows::new().throw(|d, own| {
                let ty = titles(d);
                let f = d.lambda(&[("q", ty)], |d, own| {
                    let q = d.local(own[0]);
                    in_batches(d, q)
                });
                let result = result_of(d, f);
                let all = meet(d, f, &|d| gives(d, own, query, result));
                let other = nothing_in(d, result);
                let all = d.rescued(all, other);
                read_here(d, all)
            })
        };
        assert_eq!([passes(issues), passes(plains)], [true, false], "{name}");
    }
    let counts = |query: Query| {
        Rows::new().count_in_sudo(|d, own| {
            let f = reads_later(d);
            let gives = gives(d, own, query, Ty::INT);
            let found = both(d, f, gives);
            vec![d.stmt(found)]
        })
    };
    assert_eq!([counts(issues), counts(plains)], [true, false]);
}

/// `[f].map(g)`, or the like of it, where the library calls `g` with `f`, and
/// `g` is a function of the program that has the query. The nodes of `g` are in
/// another body, so the node that is given it says that a lambda here may make
/// a stream of the query (§8.5(1), §18.7).
#[test]
fn a_function_that_the_library_calls_gives_a_lambda_the_query() {
    type Meet = fn(&mut Draw<'_>, &Own<'_>, Query, ExprId) -> ExprId;
    /// `fn give(g) { g(query) }`.
    fn give(d: &mut Draw<'_>, own: &Own<'_>, query: Query, of: Ty) -> ExprId {
        let give = d.w.function("give", &[("g", of)], Ty::INT, |d| {
            let (g, all) = (d.param(0), query(d, own));
            d.call_value(g, vec![all])
        });
        d.function(give)
    }
    /// `[item].map(function)`.
    fn mapped(d: &mut Draw<'_>, item: ExprId, function: ExprId) -> ExprId {
        let (map, from) = (d.w.map(), d.ty(item));
        let items = d.list(vec![item]);
        let ints = d.w.types().list(Ty::INT);
        d.library(map, vec![from, Ty::INT], vec![items, function], ints)
    }
    let all: [(&str, Meet); 5] = [
        ("[f].map(give)", |d, own, query, f| {
            let of = d.ty(f);
            let give = give(d, own, query, of);
            mapped(d, f, give)
        }),
        ("both(f, give)", |d, own, query, f| {
            let of = d.ty(f);
            let give = give(d, own, query, of);
            let two = d.ty(give);
            let part = d.w.prelude("coll");
            let both =
                d.w.entry(part, "both", &[], |_, _| (vec![of, two], Ty::INT));
            d.library(both, Vec::new(), vec![f, give], Ty::INT)
        }),
        (
            "[{ run: f }].map(tool), where tool(t) is t.run(…)",
            |d, own, query, f| {
                let of = d.ty(f);
                let record = d.record(&[("run", f)]);
                let ty = d.ty(record);
                let tool = d.w.function("tool", &[("t", ty)], Ty::INT, |d| {
                    let (t, all) = (d.param(0), query(d, own));
                    let run = d.field(t, "run", of);
                    d.call_value(run, vec![all])
                });
                let tool = d.function(tool);
                mapped(d, record, tool)
            },
        ),
        ("var fs = [f]; fs.sort_by(give)", |d, own, query, f| {
            let of = d.ty(f);
            let give = give(d, own, query, of);
            let list = d.list(vec![f]);
            let (bound, fs) = d.variable("fs", list);
            let place = d.place(fs, Vec::new());
            let sorted = d.update(place, "sort_by", vec![give], Ty::VOID);
            let (sorted, one) = (d.stmt(sorted), d.int());
            d.block(vec![bound, sorted], Some(one))
        }),
        (
            "second(f, step), where step(n, g) is g(…)",
            |d, own, query, f| {
                let of = d.ty(f);
                let step =
                    d.w.function("step", &[("n", Ty::INT), ("g", of)], Ty::INT, |d| {
                        let (g, all) = (d.param(1), query(d, own));
                        d.call_value(g, vec![all])
                    });
                let step = d.function(step);
                let two = d.ty(step);
                let part = d.w.prelude("coll");
                let second =
                    d.w.entry(part, "second", &[], |_, _| (vec![of, two], Ty::INT));
                d.library(second, Vec::new(), vec![f, step], Ty::INT)
            },
        ),
    ];
    for (name, meet) in all {
        let counts = |query: Query, is_later: bool| {
            Rows::new().count_in_sudo(|d, own| {
                let ty = titles(d);
                let f = d.lambda(&[("q", ty)], |d, own| {
                    let q = d.local(own[0]);
                    read_all(d, q, is_later)
                });
                let found = meet(d, own, query, f);
                vec![d.stmt(found)]
            })
        };
        let found = [
            counts(issues, true),
            counts(issues, false),
            counts(plains, true),
        ];
        assert_eq!(found, [true, false, false], "{name}");
    }
}

/// A default is a body of its own, which runs when the call leaves its argument
/// out. A lambda that stands for an earlier parameter gets there what the
/// default makes, and nothing from a default that does not name it.
#[test]
fn a_default_gives_a_lambda_before_it_the_query() {
    /// The default of `n`, and how it gets at `g`.
    type Makes = fn(&mut Draw<'_>, &Own<'_>, Query, fn(&mut Draw<'_>) -> ExprId) -> ExprId;
    let all: [(&str, bool, Makes); 3] = [
        ("n: int = g(…)", true, |d, own, query, g| {
            let (g, all) = (g(d), query(d, own));
            d.call_value(g, vec![all])
        }),
        (
            "n: int = give(g), where give(g) is g(…)",
            true,
            |d, own, query, g| {
                let g = g(d);
                let of = d.ty(g);
                let give = d.w.function("give", &[("g", of)], Ty::INT, |d| {
                    let (g, all) = (d.param(0), query(d, own));
                    d.call_value(g, vec![all])
                });
                d.call(give, vec![g])
            },
        ),
        (
            "n: int = …, which reads the query",
            false,
            |d, own, query, _| {
                let all = query(d, own);
                read_all(d, all, false)
            },
        ),
    ];
    for (name, gets_it, makes) in all {
        let counts = |query: Query, is_later: bool| {
            Rows::new().count_in_sudo(|d, own| {
                let ty = titles(d);
                let of = d.w.types().function(&[ty], Ty::INT);
                let params = [("g", of), ("n", Ty::INT)];
                let last = |d: &mut Draw<'_>| d.param(1);
                let (run, sites) = d.w.with_defaults("run", &params, 1, Ty::INT, last);
                d.w.default(sites[0], Ty::INT, |d| {
                    makes(d, own, query, |d| {
                        let (name, ty) = (d.w.p.name("g"), titles(d));
                        let of = d.w.types().function(&[ty], Ty::INT);
                        let g = d.b.param(name, of, d.w.span, LocalOrigin::Earlier(0));
                        d.local(g)
                    })
                });
                let f = d.lambda(&[("q", ty)], |d, own| {
                    let q = d.local(own[0]);
                    read_all(d, q, is_later)
                });
                let found = d.call_without(run, vec![f], vec![1]);
                vec![d.stmt(found)]
            })
        };
        let found = [
            counts(issues, true),
            counts(issues, false),
            counts(plains, true),
        ];
        assert_eq!(found, [gets_it, false, false], "{name}");
    }
}

/// A function in a field of a parameter: nobody here says which it is. What the
/// library calls has one more act beside the one by which it is given,
/// if it can be given a lambda, and none if it only gets a number.
#[test]
fn a_function_from_outside_that_the_library_calls_may_give_the_query() {
    let kept = |gets: fn(Ty) -> Vec<Ty>| {
        let mut g = Guarded::new();
        let ty = {
            let title = title(&mut g.w);
            g.w.types().query(title)
        };
        let reads = g.w.types().function(&[ty], Ty::INT);
        let of = g.w.types().function(&gets(reads), Ty::INT);
        let part = g.w.prelude("coll");
        let both =
            g.w.entry(part, "both", &[], |_, _| (vec![reads, of], Ty::INT));
        let field = Field::required(g.w.p.name("f"), of);
        let record = g.w.types().record(&[field]);
        let own = g.w.function("own", &[("r", record)], Ty::INT, |d| {
            let (f, r) = (reads_later(d), d.param(0));
            let given = d.field(r, "f", of);
            d.library(both, Vec::new(), vec![f, given], Ty::INT)
        });
        let made = g.w.finish();
        let acts = acts_of(&made.calls(), made.unit(own));
        let is_kept = |act: &&Act| {
            matches!(
                act,
                Act::Given {
                    place: Place::Kept,
                    what: Doer::Unit(Unit::Values(_)),
                }
            )
        };
        acts.iter().filter(is_kept).count()
    };
    let all: [fn(Ty) -> Vec<Ty>; 3] = [
        |reads| vec![reads],
        |reads| vec![Ty::INT, reads],
        |_| vec![Ty::INT],
    ];
    assert_eq!(all.map(kept), [1, 1, 0]);
}

/// Which lambda a query comes to. The first of the two answers is about the
/// query that stands in the program, the other about one without a policy.
#[test]
fn a_lambda_is_given_what_its_own_parameter_gets() {
    type Draws = fn(&mut Draw<'_>, &Own<'_>, Query) -> Vec<StmtId>;
    /// `(n, q) => { …; 1 }`, which reads `q` later.
    fn second(d: &mut Draw<'_>) -> ExprId {
        let ty = titles(d);
        d.lambda(&[("n", Ty::INT), ("q", ty)], |d, own| {
            let q = d.local(own[1]);
            read_all(d, q, true)
        })
    }
    /// `name(first, second)`, of the library.
    fn library(d: &mut Draw<'_>, name: &str, first: ExprId, second: ExprId) -> StmtId {
        let (one, two) = (d.ty(first), d.ty(second));
        let part = d.w.prelude("coll");
        let entry = d.w.entry(part, name, &[], |_, _| (vec![one, two], Ty::INT));
        let all = d.library(entry, Vec::new(), vec![first, second], Ty::INT);
        d.stmt(all)
    }
    /// `var g = q => q; g(query)`, which hands the query on.
    fn handed(d: &mut Draw<'_>, own: &Own<'_>, query: Query) -> Vec<StmtId> {
        let same = same(d);
        let (bound, g) = d.variable("g", same);
        let (g, all) = (d.local(g), query(d, own));
        let all = d.call_value(g, vec![all]);
        vec![bound, d.stmt(all)]
    }
    /// `var g = q => { …; 1 }; g(…)` of `Plain`.
    fn plain_read_later(d: &mut Draw<'_>, own: &Own<'_>) -> Vec<StmtId> {
        let reads = reads_later(d);
        let (bound, g) = d.variable("g", reads);
        let (g, all) = (d.local(g), plains(d, own));
        let all = d.call_value(g, vec![all]);
        vec![bound, d.stmt(all)]
    }
    let its_own: [(&str, Draws); 6] = [
        ("numbered(query, (n, q) => …)", |d, own, query| {
            let (all, f) = (query(d, own), second(d));
            vec![library(d, "numbered", all, f)]
        }),
        ("both(q => …, (n, g) => g(query))", |d, own, query| {
            let f = reads_later(d);
            let of = d.ty(f);
            let gives = d.lambda(&[("n", Ty::INT), ("g", of)], |d, names| {
                let (g, all) = (d.local(names[1]), query(d, own));
                d.call_value(g, vec![all])
            });
            vec![library(d, "both", f, gives)]
        }),
        (
            "let r = { run: f }; r.run(query), and f has a name",
            |d, own, query| {
                let f = reads_later(d);
                let of = d.ty(f);
                let (first, f) = d.bind("f", f);
                let f = d.local(f);
                let record = d.record(&[("run", f)]);
                let (second, r) = d.bind("r", record);
                let (r, all) = (d.local(r), query(d, own));
                let run = d.field(r, "run", of);
                let all = d.call_value(run, vec![all]);
                vec![first, second, d.stmt(all)]
            },
        ),
        ("var g = f; g(query), and f has a name", |d, own, query| {
            let f = reads_later(d);
            let (first, f) = d.bind("f", f);
            let f = d.local(f);
            let (second, g) = d.variable("g", f);
            let (g, all) = (d.local(g), query(d, own));
            let all = d.call_value(g, vec![all]);
            vec![first, second, d.stmt(all)]
        }),
        ("let f = (n, q) => …; f(1, query)", |d, own, query| {
            let f = second(d);
            let (first, f) = d.bind("f", f);
            let (f, one, all) = (d.local(f), d.int(), query(d, own));
            let all = d.call_value(f, vec![one, all]);
            vec![first, d.stmt(all)]
        }),
        (
            "two contexts that are functions, each for a query",
            |d, own, query| {
                let ty = titles(d);
                let quiet = |d: &mut Draw<'_>| d.lambda(&[("q", ty)], |d, _| d.int());
                let (f, first) = (reads_later(d), quiet(d));
                let (all, other) = (query(d, own), plains(d, own));
                let found = with_context(d, "a", first, quiet, |d, a| {
                    with_context(d, "b", f, quiet, |d, b| {
                        let (a, b) = (d.context(a), d.context(b));
                        let first = d.mapped_first(other, a);
                        let second = d.mapped_first(all, b);
                        let first = d.stmt(first);
                        d.block(vec![first], Some(second))
                    })
                });
                vec![d.stmt(found)]
            },
        ),
    ];
    let of_another: [(&str, Draws); 6] = [
        ("let h = q => q; h(query)", |d, own, query| {
            let same = same(d);
            let (first, h) = d.bind("h", same);
            let (h, all) = (d.local(h), query(d, own));
            let all = d.call_value(h, vec![all]);
            let mut stmts = vec![first, d.stmt(all)];
            stmts.extend(plain_read_later(d, own));
            stmts
        }),
        (
            "let p = Page(q => …, query); p.q(…) of `Plain`",
            |d, own, query| {
                let (f, all) = (reads_later(d), query(d, own));
                let of = d.ty(f);
                let page = page(d, f, all);
                let (first, p) = d.bind("p", page);
                let (p, all) = (d.local(p), plains(d, own));
                let run = d.field(p, "q", of);
                let all = d.call_value(run, vec![all]);
                vec![first, d.stmt(all)]
            },
        ),
        (
            "uses(load, query), and load is behind a conversion",
            |d, own, query| {
                let quiet = d.w.function("quiet", &[], Ty::INT, |d| d.int());
                let (all, quiet) = (query(d, own), d.function(quiet));
                let quiet = d.nullable(quiet);
                let mut stmts = vec![library(d, "uses", quiet, all)];
                stmts.extend(plain_read_later(d, own));
                stmts
            },
        ),
        (
            "r.qs.sort_by(q => …), beside a function in r",
            |d, own, query| {
                let mut stmts = handed(d, own, query);
                let quiet = d.w.function("quiet", &[], Ty::INT, |d| d.int());
                let (all, quiet) = (plains(d, own), d.function(quiet));
                let qs = d.list(vec![all]);
                let list = d.ty(qs);
                let record = d.record(&[("qs", qs), ("f", quiet)]);
                let (bound, r) = d.variable("r", record);
                let field = StepKind::Field(d.w.p.name("qs"));
                let place = d.place(r, vec![(field, list)]);
                let f = reads_later(d);
                let sorted = d.update(place, "sort_by", vec![f], Ty::VOID);
                stmts.extend([bound, d.stmt(sorted)]);
                stmts
            },
        ),
        (
            "var fs = [made()]; fs.clear(), where made() reads the query",
            |d, own, query| {
                let ty = titles(d);
                let thunk = d.w.thunk(ty);
                let others = d.w.function("others", &[], ty, |d| plains(d, own));
                let made = d.w.function("made", &[], thunk, |d| {
                    let all = query(d, own);
                    let read = read_all(d, all, false);
                    let (read, others) = (d.stmt(read), d.function(others));
                    d.block(vec![read], Some(others))
                });
                let made = d.call(made, Vec::new());
                let list = d.list(vec![made]);
                let (bound, fs) = d.variable("fs", list);
                let place = d.place(fs, Vec::new());
                let cleared = d.update(place, "clear", Vec::new(), Ty::VOID);
                let mut stmts = vec![bound, d.stmt(cleared)];
                stmts.extend(plain_read_later(d, own));
                stmts
            },
        ),
        (
            "uses(q => …, …) of `Plain`, and the lambda is behind a conversion",
            |d, own, query| {
                let mut stmts = handed(d, own, query);
                let (ty, f) = (titles(d), reads_later(d));
                let f = d.nullable(f);
                let of = d.ty(f);
                let uses = d.w.function("uses", &[("f", of), ("q", ty)], Ty::INT, |d| {
                    let f = d.param(0);
                    let f = d.narrowed(f);
                    let q = d.param(1);
                    d.call_value(f, vec![q])
                });
                let all = plains(d, own);
                let used = d.call(uses, vec![f, all]);
                stmts.push(d.stmt(used));
                stmts
            },
        ),
    ];
    let its_own = its_own.map(|one| (one, [true, false]));
    let of_another = of_another.map(|one| (one, [false, false]));
    for ((name, draw), expected) in its_own.into_iter().chain(of_another) {
        let counts = |query: Query| Rows::new().count_in_sudo(|d, own| draw(d, own, query));
        assert_eq!([counts(issues), counts(plains)], expected, "{name}");
    }
}

/// Stricter than §21.5(1): the calls of one lambda are not told apart, so each
/// query that it is ever given counts with every stream (SFI-560). Two lambdas
/// are.
#[test]
fn a_lambda_for_two_queries_counts_with_both() {
    /// `q => q.limit(1)`.
    fn top(d: &mut Draw<'_>) -> ExprId {
        let ty = titles(d);
        d.lambda(&[("q", ty)], |d, own| {
            let (q, one) = (d.local(own[0]), d.int());
            limited(d, q, one)
        })
    }
    fn two(d: &mut Draw<'_>, own: &Own<'_>, is_one: bool, is_called: bool) -> ExprId {
        let first = top(d);
        let (bound, first) = d.bind("top", first);
        let mut stmts = vec![bound];
        let second = if is_one {
            first
        } else {
            let second = top(d);
            let (bound, second) = d.bind("top", second);
            stmts.push(bound);
            second
        };
        let asked = |d: &mut Draw<'_>, f: LocalId, all: ExprId| {
            let f = d.local(f);
            match is_called {
                true => d.call_value(f, vec![all]),
                false => d.mapped_first(all, f),
            }
        };
        let other = issues(d, own);
        let other = asked(d, first, other);
        stmts.push(d.stmt(other));
        let all = plains(d, own);
        let all = asked(d, second, all);
        d.block(stmts, Some(all))
    }
    all_are(
        WITH_THE_ROWS,
        &[
            ("one, called", |d, own| two(d, own, true, true)),
            ("one, given", |d, own| two(d, own, true, false)),
        ],
    );
    all_are(
        BEFORE,
        &[
            ("two, called", |d, own| two(d, own, false, true)),
            ("two, given", |d, own| two(d, own, false, false)),
        ],
    );
}

/// A function that is not called by its own name, and one of several: whatever
/// the body gives a function of the type may be what it gets.
#[test]
fn a_parameter_stands_for_what_a_function_of_the_type_is_given() {
    let all: [(&str, Query); 4] = [
        ("a function in a record", |d, own| {
            let same = same(d);
            let ty = d.ty(same);
            let record = d.record(&[("f", same)]);
            let (bound, r) = d.bind("r", record);
            let (all, r) = (issues(d, own), d.local(r));
            let f = d.field(r, "f", ty);
            let all = d.call_value(f, vec![all]);
            d.block(vec![bound], Some(all))
        }),
        ("a function in a variable", |d, own| {
            let same = same(d);
            let (bound, f) = d.variable("f", same);
            let (all, f) = (issues(d, own), d.local(f));
            let all = d.call_value(f, vec![all]);
            d.block(vec![bound], Some(all))
        }),
        ("one of two functions", |d, own| {
            let (first, second) = (same(d), same(d));
            let one = d.one_of(first, second);
            let (bound, f) = d.bind("f", one);
            let (all, f) = (issues(d, own), d.local(f));
            let all = d.call_value(f, vec![all]);
            d.block(vec![bound], Some(all))
        }),
        ("one of two that is given", |d, own| {
            let (first, second) = (same(d), same(d));
            let one = d.one_of(first, second);
            let (bound, f) = d.bind("f", one);
            let (all, f) = (issues(d, own), d.local(f));
            let all = d.mapped_first(all, f);
            d.block(vec![bound], Some(all))
        }),
    ];
    all_are(WITH_THE_ROWS, &all);
}

/// The stream itself is made and read under such a name.
#[test]
fn a_query_with_any_name_can_be_read_later() {
    type Reads = fn(&mut Draw<'_>, ExprId) -> Vec<StmtId>;
    fn read_later(d: &mut Draw<'_>, all: ExprId) -> Vec<StmtId> {
        let all = in_batches(d, all);
        read_in(d, all, "after_response")
    }
    /// `with_context(reads: q => { …; 1 }) { … }`.
    fn with_reads(
        d: &mut Draw<'_>,
        draw: impl FnOnce(&mut Draw<'_>, ExprId) -> ExprId,
    ) -> Vec<StmtId> {
        let ty = titles(d);
        let block = reads_later(d);
        let nothing = |d: &mut Draw<'_>| d.lambda(&[("q", ty)], |d, _| d.int());
        let found = with_context(d, "reads", block, nothing, |d, reads| {
            let reads = d.context(reads);
            draw(d, reads)
        });
        vec![d.stmt(found)]
    }
    let all: [(&str, Reads); 9] = [
        ("in an arm", |d, all| {
            let (q, pat) = d.named("q", d.ty(all), LocalOrigin::Pattern);
            let q = d.local(q);
            let stmts = read_later(d, q);
            let (one, other) = (d.int(), d.int());
            let body = d.block(stmts, Some(one));
            let found = d.matched(all, pat, body, other);
            vec![d.stmt(found)]
        }),
        ("in a loop", |d, all| {
            let (ty, list) = (d.ty(all), d.list(vec![all]));
            let each = d.each_with(Over::List(list), ty, |d, q| {
                let q = d.local(q);
                let mut stmts = read_later(d, q);
                let one = d.int();
                stmts.push(d.stmt(one));
                d.block(stmts, None)
            });
            vec![d.stmt(each)]
        }),
        ("in a function that the library calls", |d, all| {
            let block = reads_later(d);
            let found = d.mapped_first(all, block);
            vec![d.stmt(found)]
        }),
        ("in a function that a variable has", |d, all| {
            let block = reads_later(d);
            let (bound, f) = d.variable("f", block);
            let f = d.local(f);
            let found = d.call_value(f, vec![all]);
            vec![bound, d.stmt(found)]
        }),
        ("in one that the library gets from a variable", |d, all| {
            let block = reads_later(d);
            let (bound, f) = d.variable("f", block);
            let f = d.local(f);
            let found = d.mapped_first(all, f);
            vec![bound, d.stmt(found)]
        }),
        ("in a function that a context is", |d, all| {
            with_reads(d, |d, reads| d.call_value(reads, vec![all]))
        }),
        ("in one that the library gets from a context", |d, all| {
            with_reads(d, |d, reads| d.mapped_first(all, reads))
        }),
        ("in a function by which a list is sorted", |d, all| {
            let list = d.list(vec![all]);
            let (bound, qs) = d.variable("qs", list);
            let block = reads_later(d);
            let place = d.place(qs, Vec::new());
            let sorted = d.update(place, "sort_by", vec![block], Ty::VOID);
            vec![bound, d.stmt(sorted)]
        }),
        ("in a function that a program calls", |d, all| {
            let ty = d.ty(all);
            let given = d.w.types().function(&[ty], Ty::INT);
            let params = [("q", ty), ("f", given)];
            let with = d.w.function("with", &params, Ty::INT, |d| {
                let (q, f) = (d.param(0), d.param(1));
                d.call_value(f, vec![q])
            });
            let block = reads_later(d);
            let found = d.call(with, vec![all, block]);
            vec![d.stmt(found)]
        }),
    ];
    for (name, reads) in all {
        let is_later = Rows::new().count_in_sudo(|d, own| {
            let all = issues(d, own);
            reads(d, all)
        });
        assert!(is_later, "{name}");
    }
}

/// `with_titles(q => …)`: the function has built the query.
#[test]
fn a_function_may_give_a_query_to_another_one() {
    let counts = Rows::new().count_in_sudo(|d, own| {
        let ty = titles(d);
        let given = d.w.types().function(&[ty], Ty::INT);
        let issue = own.names.issue;
        let with = d.w.function("with_titles", &[("f", given)], Ty::INT, |d| {
            let (all, f) = (titles_of(d, issue), d.param(0));
            d.call_value(f, vec![all])
        });
        let block = d.lambda(&[("q", ty)], |d, own| {
            let q = d.local(own[0]);
            let all = in_batches(d, q);
            let stmts = read_in(d, all, "after_response");
            let one = d.int();
            d.block(stmts, Some(one))
        });
        let found = d.call(with, vec![block]);
        vec![d.stmt(found)]
    });
    assert!(counts);
}

// ── Values ─────────────────────────────────────────────────────────────────

/// A query can be in whatever holds a function (§8.5(1)).
#[test]
fn a_query_is_found_in_what_holds_it() {
    let all: [(&str, Query); 20] = [
        ("a list", |d, own| {
            let all = [plains(d, own), issues(d, own)];
            let list = d.list(all.into());
            d.first(list)
        }),
        ("a field", |d, own| {
            let (all, other) = (issues(d, own), plains(d, own));
            let ty = d.ty(all);
            let record = d.record(&[("q", all), ("p", other)]);
            d.field(record, "q", ty)
        }),
        ("a field of a field", |d, own| {
            let all = issues(d, own);
            let ty = d.ty(all);
            let inner = d.record(&[("q", all)]);
            let of = d.ty(inner);
            let outer = d.record(&[("r", inner)]);
            let inner = d.field(outer, "r", of);
            d.field(inner, "q", ty)
        }),
        ("a field of what is spread", |d, own| {
            let (all, other) = (issues(d, own), plains(d, own));
            let ty = d.ty(all);
            let more = d.record(&[("q", all)]);
            let record = d.spread(&[("p", other)], more);
            d.field(record, "q", ty)
        }),
        ("a field before what is spread", |d, own| {
            let (all, other) = (issues(d, own), plains(d, own));
            let ty = d.ty(all);
            let more = d.record(&[("p", other)]);
            let record = d.spread(&[("q", all)], more);
            d.field(record, "q", ty)
        }),
        ("a field that what is spread may lack", |d, own| {
            let (all, name) = (issues(d, own), d.w.p.name("q"));
            let ty = d.ty(all);
            let more = d.w.types().record(&[Field::optional(name, ty)]);
            let more = d.record_as(more, &[], Vec::new());
            let record = d.w.types().record(&[Field::required(name, ty)]);
            let record = d.spread_as(record, &[("q", all)], more);
            d.field(record, "q", ty)
        }),
        ("a field that a projection takes over", |d, own| {
            let all = issues(d, own);
            let ty = d.ty(all);
            let subject = d.record(&[("q", all)]);
            let of = d.ty(subject);
            let it = d.name_of("it", of, LocalOrigin::It(ItRole::Subject));
            let span = d.w.span;
            let entries = vec![ProjectEntry::Spread(TypeRef { ty: of, span })];
            let kind = ExprKind::Project {
                subject,
                it,
                entries,
            };
            let shaped = d.expr(of, kind);
            d.field(shaped, "q", ty)
        }),
        ("an argument of a constructor", |d, own| {
            let (all, other) = (issues(d, own), plains(d, own));
            let ty = d.ty(all);
            let page = page(d, all, other);
            d.field(page, "q", ty)
        }),
        ("the first of two fields that are read", |d, own| {
            two_fields(d, own, ["q", "p"])
        }),
        ("the second of two fields that are read", |d, own| {
            two_fields(d, own, ["p", "q"])
        }),
        ("a variable that a branch sets", |d, own| {
            let plain = plains(d, own);
            let (bound, q) = d.variable("q", plain);
            let all = issues(d, own);
            let place = d.place(q, Vec::new());
            let set = d.assign(place, all);
            let then = d.block(vec![set], None);
            let cond = d.yes();
            let kind = ExprKind::If {
                cond,
                then,
                otherwise: None,
            };
            let set = d.expr(Ty::VOID, kind);
            let (set, q) = (d.stmt(set), d.local(q));
            d.block(vec![bound, set], Some(q))
        }),
        ("a field of a variable", |d, own| {
            let first = plains(d, own);
            let ty = d.ty(first);
            let record = d.record(&[("q", first)]);
            let (bound, r) = d.variable("r", record);
            let (value, name) = (issues(d, own), d.w.p.name("q"));
            let place = d.place(r, vec![(StepKind::Field(name), ty)]);
            let (set, r) = (d.assign(place, value), d.local(r));
            let q = d.field(r, "q", ty);
            d.block(vec![bound, set], Some(q))
        }),
        ("an element of a variable", |d, own| {
            let first = plains(d, own);
            let ty = d.ty(first);
            let list = d.list(vec![first]);
            let (bound, qs) = d.variable("qs", list);
            let (value, at) = (issues(d, own), d.int());
            let place = d.place(qs, vec![(StepKind::Index(at), ty)]);
            let (set, qs) = (d.assign(place, value), d.local(qs));
            let q = d.first(qs);
            d.block(vec![bound, set], Some(q))
        }),
        ("a list that has got one more", |d, own| {
            let first = plains(d, own);
            let list = d.list(vec![first]);
            let (bound, qs) = d.variable("qs", list);
            let more = issues(d, own);
            let place = d.place(qs, Vec::new());
            let pushed = d.update(place, "push", vec![more], Ty::VOID);
            let (pushed, qs) = (d.stmt(pushed), d.local(qs));
            let q = d.first(qs);
            d.block(vec![bound, pushed], Some(q))
        }),
        ("the last of a list", |d, own| {
            let all = issues(d, own);
            let ty = d.ty(all);
            let list = d.list(vec![all]);
            let (bound, qs) = d.variable("qs", list);
            let some = d.w.types().nullable(ty);
            let place = d.place(qs, Vec::new());
            let last = d.update(place, "pop", Vec::new(), some);
            let other = plains(d, own);
            let q = d.or(last, other);
            d.block(vec![bound], Some(q))
        }),
        ("the last of a list in a field", |d, own| {
            let three = [issues, plains, plains].map(|query| query(d, own));
            last_of(d, "qs", three)
        }),
        ("what a handler yields", |d, own| {
            let (all, other) = (plains(d, own), issues(d, own));
            d.rescued(all, other)
        }),
        ("what a function was given", |d, own| {
            let ty = titles(d);
            let of = |d: &mut Draw<'_>| d.param(0);
            let newest = d.w.function("newest", &[("q", ty)], ty, of);
            let all = issues(d, own);
            d.call(newest, vec![all])
        }),
        ("two lists that are one", |d, own| {
            let (first, all) = (plains(d, own), issues(d, own));
            let (left, right) = (d.list(vec![first]), d.list(vec![all]));
            let ty = d.ty(left);
            let op = crate::hir::BinaryOp::Add;
            let both = d.expr(ty, ExprKind::Binary { op, left, right });
            d.first(both)
        }),
        ("the value that a function has so far", |d, own| {
            let ty = titles(d);
            let part = d.w.prelude("coll");
            let fold = d.w.entry(part, "fold", &["T", "U"], |types, own| {
                let next = types.function(&[own[1], own[0]], own[1]);
                (vec![types.list(own[0]), own[1], next], own[1])
            });
            let one = d.int();
            let (ones, all) = (d.list(vec![one]), issues(d, own));
            let next = d.lambda(&[("q", ty), ("n", Ty::INT)], |d, own| {
                let (q, n) = (d.local(own[0]), d.local(own[1]));
                limited(d, q, n)
            });
            d.library(fold, vec![Ty::INT, ty], vec![ones, all, next], ty)
        }),
    ];
    all_are(WITH_THE_ROWS, &all);
}

/// What the value has not is not read with it.
#[test]
fn what_is_beside_a_query_is_none_of_its_parts() {
    let all: [(&str, Query); 28] = [
        ("another field", |d, own| {
            let (other, all) = (issues(d, own), plains(d, own));
            let ty = d.ty(all);
            let record = d.record(&[("q", other), ("p", all)]);
            d.field(record, "p", ty)
        }),
        ("another field in braces", |d, own| {
            let (other, all) = (issues(d, own), plains(d, own));
            let (p, pat) = d.named("p", d.ty(all), LocalOrigin::Let);
            let record = d.record(&[("q", other), ("p", all)]);
            let fields = d.field_pat("p", pat);
            let pat = d.pat(d.ty(record), PatKind::Record(fields));
            let (bound, p) = (d.let_be(pat, record), d.local(p));
            d.block(vec![bound], Some(p))
        }),
        ("another field of a variable", |d, own| {
            let (first, all) = (plains(d, own), plains(d, own));
            let ty = d.ty(first);
            let record = d.record(&[("q", first), ("p", all)]);
            let (bound, r) = d.variable("r", record);
            let (value, name) = (issues(d, own), d.w.p.name("q"));
            let place = d.place(r, vec![(StepKind::Field(name), ty)]);
            let (set, r) = (d.assign(place, value), d.local(r));
            let p = d.field(r, "p", ty);
            d.block(vec![bound, set], Some(p))
        }),
        ("another field before what is spread", |d, own| {
            let (other, all) = (issues(d, own), plains(d, own));
            let ty = d.ty(all);
            let more = d.record(&[("p", all)]);
            let record = d.spread(&[("q", other)], more);
            d.field(record, "p", ty)
        }),
        ("a field that what is spread has as well", |d, own| {
            let (other, all) = (issues(d, own), plains(d, own));
            let ty = d.ty(all);
            let more = d.record(&[("q", all)]);
            let record = d.ty(more);
            let record = d.spread_as(record, &[("q", other)], more);
            d.field(record, "q", ty)
        }),
        ("another field of what is spread", |d, own| {
            let (other, all) = (issues(d, own), plains(d, own));
            let ty = d.ty(all);
            let more = d.record(&[("q", other), ("p", all)]);
            let one = d.int();
            let record = d.spread(&[("n", one)], more);
            d.field(record, "p", ty)
        }),
        ("another value of a case", |d, own| {
            let (other, all) = (issues(d, own), plains(d, own));
            let ty = d.ty(all);
            let two = d.w.declare(DeclKind::Enum, "Two", &[]);
            let fields = ["q", "p"].map(|name| Field::required(d.w.p.name(name), ty));
            d.w.fill(two, &fields);
            let two = d.w.types().declared(two, &[]);
            let args = positional(vec![other, all], ArgParam::Param);
            let both = d.called(two, Callee::Case(0), args);
            let (p, pat) = d.named("p", ty, LocalOrigin::Pattern);
            let (case, name, fields) = (0, d.w.span, d.field_pat("p", pat));
            let pat = d.pat(two, PatKind::Case { case, name, fields });
            let (p, other) = (d.local(p), plains(d, own));
            d.matched(both, pat, p, other)
        }),
        ("another argument of a constructor", |d, own| {
            let (other, all) = (issues(d, own), plains(d, own));
            let ty = d.ty(all);
            let page = page(d, other, all);
            d.field(page, "p", ty)
        }),
        ("the last of a list in another field", |d, own| {
            let three = [issues, plains, plains].map(|query| query(d, own));
            last_of(d, "ps", three)
        }),
        ("what a variable was given, beside a lambda", |d, own| {
            let stmts = a_variable_that_is_called(d, own);
            let (all, same) = (plains(d, own), same(d));
            let all = d.mapped_first(all, same);
            d.block(stmts, Some(all))
        }),
        (
            "the same beside one that a named function gets",
            |d, own| {
                let mut stmts = a_variable_that_is_called(d, own);
                let ty = titles(d);
                let of = d.w.types().function(&[ty], ty);
                let asked = d.w.types().function(&[Ty::INT], Ty::INT);
                let asked = d.w.types().nullable(asked);
                let first = d.w.function("first", &[], asked, |d| {
                    let f = d.lambda(&[("n", Ty::INT)], |d, own| d.local(own[0]));
                    d.nullable(f)
                });
                let params = [("q", ty), ("f", of), ("asked", asked)];
                let run = d.w.function("run", &params, ty, |d| {
                    let (q, f) = (d.param(0), d.param(1));
                    d.call_value(f, vec![q])
                });
                let (all, same, asked) = (plains(d, own), same(d), d.call(first, Vec::new()));
                let (bound, all) = d.bind("all", all);
                stmts.push(bound);
                let all = d.local(all);
                let all = d.call(run, vec![all, same, asked]);
                d.block(stmts, Some(all))
            },
        ),
        ("what a lambda was given, beside a variable", |d, own| {
            let (other, first) = (issues(d, own), same(d));
            let other = d.mapped_first(other, first);
            let second = same(d);
            let (bound, g) = d.variable("g", second);
            let (all, g) = (plains(d, own), d.local(g));
            let stmts = vec![d.stmt(other), bound];
            let all = d.call_value(g, vec![all]);
            d.block(stmts, Some(all))
        }),
        ("what the library gave to a context", |d, own| {
            let (ty, plain) = (titles(d), own.plain);
            let of = d.w.types().function(&[ty], ty);
            let run = d.w.context("run", of, |d| {
                d.lambda(&[("q", ty)], |d, _| titles_of(d, plain))
            });
            let (other, run) = (issues(d, own), d.context(run));
            let other = d.mapped_first(other, run);
            let same = same(d);
            let (bound, g) = d.variable("g", same);
            let (all, g) = (plains(d, own), d.local(g));
            let stmts = vec![d.stmt(other), bound];
            let all = d.call_value(g, vec![all]);
            d.block(stmts, Some(all))
        }),
        ("the same beside the name of one", |d, own| {
            let mut stmts = a_variable_that_is_called(d, own);
            let same = same(d);
            let (bound, f) = d.bind("f", same);
            stmts.push(bound);
            let (all, f) = (plains(d, own), d.local(f));
            let all = d.mapped_first(all, f);
            d.block(stmts, Some(all))
        }),
        ("the same beside its second name", |d, own| {
            let mut stmts = a_variable_that_is_called(d, own);
            let same = same(d);
            let (bound, f) = d.bind("f", same);
            stmts.push(bound);
            let f = d.local(f);
            let (bound, g) = d.bind("g", f);
            stmts.push(bound);
            let (all, g) = (plains(d, own), d.local(g));
            let all = d.call_value(g, vec![all]);
            d.block(stmts, Some(all))
        }),
        ("another argument of a function with a name", |d, own| {
            let ty = titles(d);
            let second = d.lambda(&[("a", ty), ("b", ty)], |d, own| d.local(own[1]));
            let (bound, f) = d.bind("f", second);
            let (other, all, f) = (issues(d, own), plains(d, own), d.local(f));
            let all = d.call_value(f, vec![other, all]);
            d.block(vec![bound], Some(all))
        }),
        ("a query that was run for the same record", |d, own| {
            let ty = titles(d);
            let shaped = block_of(d, |d| {
                let one = d.int();
                let record = d.record(&[("n", one)]);
                d.projected(record, |d, _| {
                    let all = plains(d, own);
                    vec![("ps", d.list(vec![all])), ("rows", issues(d, own))]
                })
            });
            let list = d.w.types().list(ty);
            let all = d.field(shaped, "ps", list);
            d.first(all)
        }),
        ("what a branch asks", |d, own| {
            let cond = d.of_table(own.names.issue, "exists", Vec::new(), Ty::BOOL);
            let (then, other) = (plains(d, own), plains(d, own));
            d.choose(cond, then, other)
        }),
        ("what a `match` is about", |d, own| {
            let all = issues(d, own);
            let list = d.list(vec![all]);
            let any = d.pat(d.ty(list), PatKind::Wildcard);
            let (body, other) = (plains(d, own), plains(d, own));
            d.matched(list, any, body, other)
        }),
        ("a query with another name", |d, own| {
            let all = issues(d, own);
            let (bound, _) = d.bind("q", all);
            let plain = plains(d, own);
            d.block(vec![bound], Some(plain))
        }),
        ("what a filter asks", |d, own| {
            let ty = titles(d);
            let part = d.w.prelude("coll");
            let filter = d.w.entry(part, "filter", &["T"], |types, own| {
                let is_it = types.function(&[own[0]], Ty::BOOL);
                let list = types.list(own[0]);
                (vec![list, is_it], list)
            });
            let all = plains(d, own);
            let list = d.list(vec![all]);
            let is_it = d.lambda(&[("q", ty)], |d, _| {
                let (count, one) = (count(d, own), d.int());
                d.equal(count, one)
            });
            let of = d.ty(list);
            let some = d.library(filter, vec![ty], vec![list, is_it], of);
            d.first(some)
        }),
        ("what a function yields that is only asked", |d, own| {
            let ty = titles(d);
            let part = d.w.prelude("coll");
            let keep = d.w.entry(part, "keep", &["T"], |types, own| {
                (vec![own[0], types.function(&[], Ty::INT)], own[0])
            });
            let (all, load) = (plains(d, own), d.function(own.names.load));
            d.library(keep, vec![ty], vec![all, load], ty)
        }),
        ("what a function of the library was given", |d, own| {
            beside_a_variable(d, own, |d, other, newest| {
                let ty = d.ty(other);
                let part = d.w.prelude("coll");
                let same =
                    d.w.entry(part, "same", &["T"], |_, own| (vec![own[0]], own[0]));
                let other = d.library(same, vec![ty], vec![other], ty);
                vec![d.stmt(other), d.bind("newest", newest).0]
            })
        }),
        ("what a function of the program was given", |d, own| {
            beside_a_variable(d, own, |d, other, newest| {
                let other = d.mapped_first(other, newest);
                vec![d.stmt(other)]
            })
        }),
        ("what another function than this one was given", |d, own| {
            let (f, g) = (same(d), same(d));
            let ((first, f), (second, g)) = (d.variable("f", f), d.bind("g", g));
            let (other, f) = (issues(d, own), d.local(f));
            let other = d.call_value(f, vec![other]);
            let (third, _) = d.bind("other", other);
            let (all, g) = (plains(d, own), d.local(g));
            let all = d.call_value(g, vec![all]);
            d.block(vec![first, second, third], Some(all))
        }),
        (
            "what a function does that is given beside a lambda",
            |d, own| {
                let ty = titles(d);
                let part = d.w.prelude("coll");
                let with = d.w.entry(part, "with", &["T"], |types, own| {
                    let (asked, next) = (
                        types.function(&[], Ty::INT),
                        types.function(&[own[0]], own[0]),
                    );
                    (vec![own[0], asked, next], own[0])
                });
                let (all, load, same) = (plains(d, own), d.function(own.names.load), same(d));
                d.library(with, vec![ty], vec![all, load, same], ty)
            },
        ),
        ("who yields a function that yields no query", |d, own| {
            let (ty, issue) = (titles(d), own.names.issue);
            let asked = d.w.thunk(Ty::STR);
            let some = d.w.types().nullable(asked);
            let text = d.w.function("text", &[], Ty::STR, |d| d.text());
            let first = d.w.function("first", &[], some, |d| {
                let n = d.count(issue);
                let (n, text) = (d.stmt(n), d.function(text));
                let text = d.nullable(text);
                d.block(vec![n], Some(text))
            });
            let params = [("q", ty), ("f", some)];
            let pick = d.w.function("pick", &params, ty, |d| d.param(0));
            let (all, first) = (plains(d, own), d.call(first, Vec::new()));
            d.call(pick, vec![all, first])
        }),
        ("a function of the type that was given another", |d, own| {
            let (f, g) = (same(d), same(d));
            let ((first, f), (second, g)) = (d.bind("f", f), d.bind("g", g));
            let (other, f) = (issues(d, own), d.local(f));
            let other = d.call_value(f, vec![other]);
            let (third, _) = d.bind("other", other);
            let (all, g) = (plains(d, own), d.local(g));
            let all = d.call_value(g, vec![all]);
            d.block(vec![first, second, third], Some(all))
        }),
    ];
    all_are(BEFORE, &all);
}

// ── Functions ──────────────────────────────────────────────────────────────

/// What a function of the program has built is not looked into, so the whole
/// function counts.
#[test]
fn a_function_that_builds_a_query_counts_as_a_whole() {
    let all: [(&str, Query); 6] = [
        ("one that is called", |d, own| {
            d.call(own.titles, Vec::new())
        }),
        ("one that is given", |d, own| {
            let runner = d.w.runner("tx", "transaction");
            let titles = d.function(own.titles);
            d.run(runner, titles)
        }),
        ("a context", |d, own| {
            let (ty, issue) = (titles(d), own.names.issue);
            let all = d.w.context("all_titles", ty, |d| titles_of(d, issue));
            d.context(all)
        }),
        ("the default of a parameter", |d, own| {
            let (ty, issue) = (titles(d), own.names.issue);
            let params = [("n", Ty::INT), ("q", ty)];
            let (newest, sites) = d.w.with_defaults("newest", &params, 1, ty, |d| d.param(1));
            d.w.default(sites[0], ty, |d| titles_of(d, issue));
            let one = d.int();
            d.call_without(newest, vec![one], vec![1])
        }),
        ("the default of a field", |d, own| {
            let (ty, issue) = (titles(d), own.names.issue);
            let page = d.w.declare(DeclKind::Record, "Page", &[]);
            let field = d.w.p.name("q");
            let kind = SiteKind::FieldDefault { case: None, field };
            let site = d.w.p.site(page, kind, d.w.span);
            let field = defaulted(d.w.types(), "q", ty, site, &[]);
            d.w.fill(page, &[field]);
            d.w.default(site, ty, |d| titles_of(d, issue));
            let page = d.w.types().declared(page, &[]);
            let page = d.record_as(page, &[], vec![0]);
            d.field(page, "q", ty)
        }),
        ("the default that a conversion fills in", |d, own| {
            let (ty, issue) = (titles(d), own.names.issue);
            let page = d.w.declare(DeclKind::Record, "Page", &[]);
            let (n, field) = (d.w.p.name("n"), d.w.p.name("q"));
            let kind = SiteKind::FieldDefault { case: None, field };
            let site = d.w.p.site(page, kind, d.w.span);
            let q = defaulted(d.w.types(), "q", ty, site, &[]);
            d.w.fill(page, &[Field::required(n, Ty::INT), q]);
            d.w.default(site, ty, |d| titles_of(d, issue));
            let page = d.w.types().declared(page, &[]);
            let one = d.int();
            let operand = d.record(&[("n", one)]);
            let conversion = Conversion::Record {
                dropped: Vec::new(),
                filled: vec![field],
            };
            let kind = ExprKind::Convert {
                operand,
                conversion,
            };
            let page = d.expr(page, kind);
            d.field(page, "q", ty)
        }),
    ];
    all_are(BY_A_FUNCTION, &all);
}

/// A function that a parameter has in a field: nobody here says which it is, so
/// all count that the program uses as values of the type (§10.3(4)). It yields
/// the query, or gives it to a lambda.
#[test]
fn a_function_from_outside_may_have_built_the_query() {
    let counts = |yields: bool, is_later: bool| {
        let mut g = Guarded::new();
        let issue = g.issue;
        let title = title(&mut g.w);
        let ty = g.w.types().query(title);
        let reads = g.w.types().function(&[ty], Ty::INT);
        let f = if yields {
            g.w.function("titles", &[], ty, |d| titles_of(d, issue))
        } else {
            g.w.function("with_titles", &[("f", reads)], Ty::INT, |d| {
                let (all, f) = (titles_of(d, issue), d.param(0));
                d.call_value(f, vec![all])
            })
        };
        let of = match yields {
            true => g.w.thunk(ty),
            false => g.w.types().function(&[reads], Ty::INT),
        };
        g.w.function("other", &[], of, |d| d.function(f));
        let field = Field::required(g.w.p.name("f"), of);
        let record = g.w.types().record(&[field]);
        let read = |d: &mut Draw<'_>, all: ExprId| {
            let all = in_batches(d, all);
            let stmts = match is_later {
                true => read_in(d, all, "after_response"),
                false => read_here(d, all),
            };
            let one = d.int();
            d.block(stmts, Some(one))
        };
        let own = g.w.function("own", &[("r", record)], Ty::INT, |d| {
            d.sudo(|d| {
                let r = d.param(0);
                let f = d.field(r, "f", of);
                if yields {
                    let all = d.call_value(f, Vec::new());
                    read(d, all)
                } else {
                    let block = d.lambda(&[("q", ty)], |d, own| {
                        let all = d.local(own[0]);
                        read(d, all)
                    });
                    d.call_value(f, vec![block])
                }
            })
        });
        let made = g.w.finish();
        let contexts = Fold::of(&made.calls()).all_contexts(made.unit(own));
        contexts.contains(&ContextRef::Def(g.region))
    };
    assert_eq!([counts(true, true), counts(true, false)], [true, false]);
    assert_eq!([counts(false, true), counts(false, false)], [true, false]);
}

/// `with(…, r.f, q => q)`: the library calls what the parameter has, and is done
/// with it. Only the lambda gets the query.
#[test]
fn a_function_from_outside_that_is_only_asked_was_there_before() {
    let mut g = Guarded::new();
    let (load, thunk) = (g.load, g.w.thunk(Ty::INT));
    let plain = g.w.table("Smooth", &[("title", Ty::STR)]);
    g.w.function("other", &[], thunk, |d| d.function(load));
    let field = Field::required(g.w.p.name("f"), thunk);
    let record = g.w.types().record(&[field]);
    let own = g.w.function("own", &[("r", record)], Ty::INT, |d| {
        d.sudo(|d| {
            let ty = titles(d);
            let part = d.w.prelude("coll");
            let with = d.w.entry(part, "with", &["T"], |types, own| {
                let next = types.function(&[own[0]], own[0]);
                (vec![own[0], thunk, next], own[0])
            });
            let r = d.param(0);
            let (all, f, same) = (titles_of(d, plain), d.field(r, "f", thunk), same(d));
            let all = d.library(with, vec![ty], vec![all, f, same], ty);
            read_all(d, all, true)
        })
    });
    let made = g.w.finish();
    let contexts = Fold::of(&made.calls()).all_contexts(made.unit(own));
    assert!(!contexts.contains(&ContextRef::Def(g.region)));
}

/// The numbers that a function on the way needs were found when it was called,
/// also one that it was not given.
#[test]
fn a_default_that_is_no_query_was_there_before() {
    let all: [(&str, Query); 2] = [
        ("of a parameter", |d, own| {
            let ty = titles(d);
            let params = [("q", ty), ("n", Ty::INT)];
            let some = |d: &mut Draw<'_>| d.param(0);
            let (some, sites) = d.w.with_defaults("some", &params, 1, ty, some);
            let issue = own.names.issue;
            d.w.default(sites[0], Ty::INT, |d| d.count(issue));
            let all = plains(d, own);
            d.call_without(some, vec![all], vec![1])
        }),
        ("of a field", |d, own| {
            let (ty, issue) = (titles(d), own.names.issue);
            let page = d.w.declare(DeclKind::Record, "Page", &[]);
            let (q, n) = (d.w.p.name("q"), d.w.p.name("n"));
            let kind = SiteKind::FieldDefault {
                case: None,
                field: n,
            };
            let site = d.w.p.site(page, kind, d.w.span);
            let n = defaulted(d.w.types(), "n", Ty::INT, site, &[]);
            d.w.fill(page, &[Field::required(q, ty), n]);
            d.w.default(site, Ty::INT, |d| d.count(issue));
            let page = d.w.types().declared(page, &[]);
            let all = plains(d, own);
            let page = d.record_as(page, &[("q", all)], vec![1]);
            d.field(page, "q", ty)
        }),
    ];
    all_are(BEFORE, &all);
}

/// A lambda under the name of a `let`, given or called.
#[test]
fn a_lambda_with_a_name_is_looked_into() {
    fn by_name(
        d: &mut Draw<'_>,
        own: &Own<'_>,
        is_called: bool,
        draw: fn(&mut Draw<'_>, &Own<'_>) -> ExprId,
    ) -> ExprId {
        let block = d.lambda(&[], |d, _| draw(d, own));
        let (bound, f) = d.bind("f", block);
        let f = d.local(f);
        let all = if is_called {
            d.call_value(f, Vec::new())
        } else {
            let runner = d.w.runner("tx", "transaction");
            d.run(runner, f)
        };
        d.block(vec![bound], Some(all))
    }
    /// `{ let n = Issue.count(); Plain.{ title }.limit(n) }`.
    fn counted(d: &mut Draw<'_>, own: &Own<'_>) -> ExprId {
        let n = count(d, own);
        let (bound, n) = d.bind("n", n);
        let (all, n) = (plains(d, own), d.local(n));
        let all = limited(d, all, n);
        d.block(vec![bound], Some(all))
    }
    all_are(
        NAMED_WITH_THE_ROWS,
        &[
            ("given", |d, own| by_name(d, own, false, issues)),
            ("called", |d, own| by_name(d, own, true, issues)),
            ("in a record", |d, own| {
                let block = d.lambda(&[], |d, _| issues(d, own));
                let ty = d.ty(block);
                let record = d.record(&[("f", block)]);
                let (bound, r) = d.bind("r", record);
                let r = d.local(r);
                let f = d.field(r, "f", ty);
                let all = d.call_value(f, Vec::new());
                d.block(vec![bound], Some(all))
            }),
        ],
    );
    all_are(
        NAMED_BEFORE,
        &[
            ("given", |d, own| by_name(d, own, false, counted)),
            ("called", |d, own| by_name(d, own, true, counted)),
        ],
    );
}

// ── The statement ──────────────────────────────────────────────────────────

/// What hangs on a row is asked for with the row, however deep it stands.
#[test]
fn what_needs_a_row_is_sent_with_it() {
    let all: [(&str, Query); 8] = [
        ("a relation in a condition in a condition", |d, own| {
            shelves_where(d, own, |d, note| {
                let (title, text) = (title_of_issue(d, own, note), d.text());
                d.equal(title, text)
            })
        }),
        ("a query that asks for the row around it", |d, own| {
            plains_where(d, own, |d, plain| {
                let title = title_of(d, plain);
                let all = issues_called(d, own, title);
                d.of_value(all, "exists", Vec::new(), Ty::BOOL)
            })
        }),
        ("a count in a projection", |d, own| {
            let note = d.w.row(own.note);
            let notes = d.w.types().query(note);
            let all = d.query(own.shelf);
            let counted = d.projected(all, |d, it| {
                let (title, shelf) = (title_of(d, it), d.local(it));
                let all = d.relation(shelf, "notes", notes);
                let is_it = d.lambda(&[("n", note)], |d, row| {
                    let (title, text) = (title_of_issue(d, own, row[0]), d.text());
                    d.equal(title, text)
                });
                let some = d.of_value(all, "where", vec![is_it], notes);
                let count = d.of_value(some, "count", Vec::new(), Ty::INT);
                vec![("title", title), ("n", count)]
            });
            assert!(matches!(
                d.w.p.types().kind(d.ty(counted)),
                TyKind::Query(_)
            ));
            counted
        }),
        ("the row that a relation leads to", |d, own| {
            let issue = d.w.row(own.names.issue);
            let all = d.query(own.note);
            d.projected(all, |d, it| {
                let note = d.local(it);
                let issue = d.relation(note, "issue", issue);
                let shaped = d.projected(issue, |d, it| vec![("title", title_of(d, it))]);
                vec![("issue", shaped)]
            })
        }),
        ("the rows of a relation in a projection", |d, own| {
            let note = d.w.row(own.note);
            let notes = d.w.types().query(note);
            let all = d.query(own.shelf);
            d.projected(all, |d, it| {
                let shelf = d.local(it);
                let all = d.relation(shelf, "notes", notes);
                let all = d.projected(all, |d, it| vec![("title", title_of_issue(d, own, it))]);
                vec![("notes", all)]
            })
        }),
        (
            "a count about the row that a relation leads to",
            |d, own| {
                let (shelf, note) = (d.w.row(own.shelf), d.w.row(own.note));
                let notes = d.w.types().query(note);
                let all = d.query(own.note);
                d.projected(all, |d, it| {
                    let one = d.local(it);
                    let one = d.relation(one, "shelf", shelf);
                    let shaped = d.projected(one, |d, it| {
                        let shelf = d.local(it);
                        let all = d.relation(shelf, "notes", notes);
                        let is_it = d.lambda(&[("n", note)], |d, row| {
                            let (title, text) = (title_of_issue(d, own, row[0]), d.text());
                            d.equal(title, text)
                        });
                        let some = d.of_value(all, "where", vec![is_it], notes);
                        vec![("n", d.of_value(some, "count", Vec::new(), Ty::INT))]
                    });
                    vec![("shelf", shaped)]
                })
            },
        ),
        ("a relation behind a name in the condition", |d, own| {
            let note = d.w.row(own.note);
            let issue = d.w.row(own.names.issue);
            let all = d.w.types().query(note);
            let is_it = d.lambda(&[("n", note)], |d, row| {
                let own = d.local(row[0]);
                let own = d.relation(own, "issue", issue);
                let (bound, own) = d.bind("own", own);
                let (title, text) = (title_of(d, own), d.text());
                let is_it = d.equal(title, text);
                d.block(vec![bound], Some(is_it))
            });
            let all = d.of_table(own.note, "where", vec![is_it], all);
            d.titles(all)
        }),
        ("a query beside the row", |d, own| {
            let all = d.query(own.plain);
            d.projected(all, |d, it| {
                vec![("title", title_of(d, it)), ("others", issues(d, own))]
            })
        }),
    ];
    all_are(WITH_THE_ROWS, &all);
}

/// A named function of the program, if it gets the row, belongs to the statement
/// as a whole.
#[test]
fn a_function_that_gets_the_row_is_sent_with_it() {
    fn known(d: &mut Draw<'_>, own: &Own<'_>, params: &[(&str, Ty)]) -> crate::ty::DefId {
        let issue = own.names.issue;
        d.w.function("known", params, Ty::BOOL, |d| {
            let (count, one) = (d.count(issue), d.int());
            d.equal(count, one)
        })
    }
    let all: [(&str, Query); 4] = [
        ("by its name", |d, own| {
            let row = d.w.row(own.plain);
            let all = d.w.types().query(row);
            let known = known(d, own, &[("p", row)]);
            let known = d.function(known);
            let all = d.of_table(own.plain, "where", vec![known], all);
            d.titles(all)
        }),
        ("in a call", |d, own| {
            let row = d.w.row(own.plain);
            let known = known(d, own, &[("p", row)]);
            plains_where(d, own, |d, plain| {
                let plain = d.local(plain);
                d.call(known, vec![plain])
            })
        }),
        ("as the default of a parameter after it", |d, own| {
            near(d, own, |d, own, plain| {
                let title = title_of(d, plain);
                let all = issues_called(d, own, title);
                d.of_value(all, "count", Vec::new(), Ty::INT)
            })
        }),
        ("in a call with a field", |d, own| {
            let known = known(d, own, &[("title", Ty::STR)]);
            plains_where(d, own, |d, plain| {
                let title = title_of(d, plain);
                d.call(known, vec![title])
            })
        }),
    ];
    all_are(BY_A_FUNCTION, &all);
}

/// `Plain.where(p => near(p))`, whose second parameter `n: int` has this
/// default. It gets the name of the first.
fn near(
    d: &mut Draw<'_>,
    own: &Own<'_>,
    draw: fn(&mut Draw<'_>, &Own<'_>, LocalId) -> ExprId,
) -> ExprId {
    let row = d.w.row(own.plain);
    let params = [("p", row), ("n", Ty::INT)];
    let yes = |d: &mut Draw<'_>| d.yes();
    let (near, sites) = d.w.with_defaults("near", &params, 1, Ty::BOOL, yes);
    d.w.default(sites[0], Ty::INT, |d| {
        let (name, span) = (d.w.p.name("p"), d.w.span);
        let plain = d.b.param(name, row, span, LocalOrigin::Earlier(0));
        draw(d, own, plain)
    });
    plains_where(d, own, |d, plain| {
        let plain = d.local(plain);
        d.call_without(near, vec![plain], vec![1])
    })
}

/// Before the first statement is sent, all that needs no row has a value
/// (§18.3(3)), and the statements are given that.
#[test]
fn what_needs_no_row_was_sent_before() {
    let all: [(&str, Query); 11] = [
        ("an argument", |d, own| {
            let (n, all) = (count(d, own), plains(d, own));
            limited(d, all, n)
        }),
        ("a value with a name", |d, own| {
            let n = count(d, own);
            let (bound, n) = d.bind("n", n);
            let (all, n) = (plains(d, own), d.local(n));
            let all = limited(d, all, n);
            d.block(vec![bound], Some(all))
        }),
        ("in a block on the way", |d, own| {
            block_of(d, |d| {
                let n = count(d, own);
                let (bound, n) = d.bind("n", n);
                let (all, n) = (plains(d, own), d.local(n));
                let all = limited(d, all, n);
                d.block(vec![bound], Some(all))
            })
        }),
        ("a condition without the row", |d, own| {
            plains_where(d, own, |d, _| {
                let (n, one) = (count(d, own), d.int());
                d.equal(n, one)
            })
        }),
        ("one side of a condition", |d, own| {
            plains_where(d, own, |d, plain| {
                let (n, one) = (count(d, own), d.int());
                let is_one = d.equal(n, one);
                let (title, text) = (title_of(d, plain), d.text());
                let is_it = d.equal(title, text);
                d.logic(crate::hir::LogicOp::And, is_one, is_it)
            })
        }),
        ("a function without the row", |d, own| {
            let load = own.names.load;
            plains_where(d, own, |d, plain| {
                let (n, one) = (d.call(load, Vec::new()), d.int());
                let is_one = d.equal(n, one);
                let (title, text) = (title_of(d, plain), d.text());
                let is_it = d.equal(title, text);
                d.logic(crate::hir::LogicOp::And, is_one, is_it)
            })
        }),
        ("a query with a condition of its own", |d, own| {
            plains_where(d, own, |d, plain| {
                let text = d.text();
                let all = issues_called(d, own, text);
                let some = d.of_value(all, "exists", Vec::new(), Ty::BOOL);
                let (title, text) = (title_of(d, plain), d.text());
                let is_it = d.equal(title, text);
                d.logic(crate::hir::LogicOp::And, some, is_it)
            })
        }),
        ("a record that is shaped in a condition", |d, own| {
            plains_where(d, own, |d, plain| {
                let text = d.text();
                let record = d.record(&[("t", text)]);
                let shaped = d.projected(record, |d, it| {
                    let one = d.local(it);
                    let title = d.field(one, "t", Ty::STR);
                    let all = issues_called(d, own, title);
                    vec![("some", d.of_value(all, "exists", Vec::new(), Ty::BOOL))]
                });
                let some = d.field(shaped, "some", Ty::BOOL);
                let (title, text) = (title_of(d, plain), d.text());
                let is_it = d.equal(title, text);
                d.logic(crate::hir::LogicOp::And, some, is_it)
            })
        }),
        ("what a function has left out in a condition", |d, own| {
            near(d, own, |d, own, _| count(d, own))
        }),
        ("an entry without the row", |d, own| {
            let all = d.query(own.plain);
            d.projected(all, |d, it| {
                vec![("title", title_of(d, it)), ("n", count(d, own))]
            })
        }),
        ("a count beside a name of the way", |d, own| {
            let same = d.lambda(&[("n", Ty::INT)], |d, own| d.local(own[0]));
            let (bound, f) = d.bind("f", same);
            let (n, f) = (count(d, own), d.local(f));
            let n = d.call_value(f, vec![n]);
            let all = plains(d, own);
            let all = limited(d, all, n);
            d.block(vec![bound], Some(all))
        }),
    ];
    all_are(BEFORE, &all);
}

/// What a `sudo` has done by itself stays exempt when a query is told the
/// outcome, wherever that stands (§21.5(1)).
#[test]
fn a_sudo_in_a_query_that_is_read_later_still_helps() {
    type Told = fn(&mut Draw<'_>, &Own<'_>, ExprId) -> ExprId;
    let all: [(&str, Told); 4] = [
        ("in an argument", |d, own, n| {
            let all = plains(d, own);
            limited(d, all, n)
        }),
        ("before it", |d, own, n| {
            let (bound, n) = d.bind("n", n);
            let (all, n) = (plains(d, own), d.local(n));
            let all = limited(d, all, n);
            d.block(vec![bound], Some(all))
        }),
        ("in a block on the way", |d, own, n| {
            block_of(d, |d| {
                let (bound, n) = d.bind("n", n);
                let (all, n) = (plains(d, own), d.local(n));
                let all = limited(d, all, n);
                d.block(vec![bound], Some(all))
            })
        }),
        ("in a condition", |d, own, n| {
            plains_where(d, own, |d, plain| {
                let one = d.int();
                let is_one = d.equal(n, one);
                let (title, text) = (title_of(d, plain), d.text());
                let is_it = d.equal(title, text);
                d.logic(crate::hir::LogicOp::And, is_one, is_it)
            })
        }),
    ];
    for (name, told) in all {
        let counts = |is_later: bool| {
            Rows::new().count(|d, own| {
                let n = d.sudo(|d| count(d, own));
                let all = told(d, own, n);
                let all = in_batches(d, all);
                let stmts = match is_later {
                    true => read_in(d, all, "after_response"),
                    false => read_here(d, all),
                };
                let one = d.int();
                d.block(stmts, Some(one))
            })
        };
        assert_eq!([counts(true), counts(false)], [false, false], "{name}");
    }
}

/// An error that was caught in a query does not come back with its rows.
#[test]
fn an_error_that_a_query_has_caught_is_over() {
    let (mut w, h) = Harbour::new();
    let mut one = |is_later: bool| {
        w.function("one", &[], Ty::VOID, |d| {
            let (count, other) = (d.count(h.boat), d.int());
            let n = d.rescued(count, other);
            let all = d.query(h.port);
            let all = limited(d, all, n);
            let all = in_batches(d, all);
            let mut stmts = match is_later {
                true => read_in(d, all, "after_response"),
                false => read_here(d, all),
            };
            let one = d.int();
            stmts.push(d.stmt(one));
            d.block(stmts, None)
        })
    };
    let both = [one(true), one(false)];
    answers(w, &h, |made, answers| {
        let found = both.map(|def| answers.errors(made.unit(def)));
        assert!(found.iter().all(ErrorSet::is_empty), "{found:?}");
    });
}

// ── What else a block on the way does ──────────────────────────────────────

/// `send()`, which writes to the network and throws `Full`.
fn sending(w: &mut World) -> (EntryRef, crate::ty::DefId) {
    let full = w.declare(DeclKind::Error, "Full", &[]);
    w.fill(full, &[]);
    let mail = w.prelude("mail");
    let send = w.entry(mail, "send", &[], |_, _| (Vec::new(), Ty::VOID));
    w.info(send).effects = Effects::NONE.with(Effect::NetWrite);
    w.info(send).errors = ErrorSet::of([full], false);
    (send, full)
}

/// That the rows are read later changes neither when the other things in the
/// block are done nor what comes of them (§10.5(1)).
#[test]
fn what_a_block_leaves_for_later_stays_there() {
    /// How the block is given: as it stands, by its name, or by the name of a
    /// function.
    #[derive(Debug, Clone, Copy)]
    enum Given {
        Here,
        Named,
        Function,
    }
    #[derive(Debug, Clone, Copy)]
    enum Read {
        Here,
        Later,
        Kept,
    }
    for name in ["after_response", "after_commit"] {
        for given in [Given::Here, Given::Named, Given::Function] {
            let answer = |read: Read| {
                let mut w = World::new();
                let plain = w.table("Plain", &[("title", Ty::STR)]);
                let (send, full) = sending(&mut w);
                let any = w.any_error;
                let block = |d: &mut Draw<'_>| {
                    let later = later(d, name);
                    let block = d.lambda(&[], |d, _| {
                        d.library(send, Vec::new(), Vec::new(), Ty::VOID)
                    });
                    let call = d.library(later, Vec::new(), vec![block], Ty::VOID);
                    let (call, all) = (d.stmt(call), titles_of(d, plain));
                    d.block(vec![call], Some(all))
                };
                let title = title(&mut w);
                let ty = w.types().query(title);
                let made = w.function("made", &[], ty, block);
                let f = w.function("f", &[], Ty::VOID, |d| {
                    let runner = d.w.runner("tx", "transaction");
                    let mut stmts = Vec::new();
                    let given = match given {
                        Given::Here => d.lambda(&[], |d, _| block(d)),
                        Given::Named => {
                            let block = d.lambda(&[], |d, _| block(d));
                            let (bound, block) = d.bind("block", block);
                            stmts.push(bound);
                            d.local(block)
                        }
                        Given::Function => d.function(made),
                    };
                    let all = d.run(runner, given);
                    let all = in_batches(d, all);
                    stmts.extend(match read {
                        Read::Later => read_in(d, all, "after_response"),
                        Read::Here => read_here(d, all),
                        // Whoever gets it.
                        Read::Kept => vec![d.bind("s", all).0],
                    });
                    let one = d.int();
                    stmts.push(d.stmt(one));
                    d.block(stmts, None)
                });
                let made = w.finish();
                let calls = made.calls();
                let errors = super::errors::Errors::of(&calls, any).answer(made.unit(f));
                assert!(!errors.contains(full), "{name}, {given:?}");
                Fold::of(&calls).answer(made.unit(f))
            };
            let [later, kept, here] = [Read::Later, Read::Kept, Read::Here].map(answer);
            assert_eq!([&later, &kept], [&here; 2], "{name}, {given:?}");
            assert_eq!(here.effects, Effects::NONE.with(Effect::DbRead));
        }
    }
}

/// A function that somebody has for later is none that hands on a query, though
/// it yields one and nobody says which it is.
#[test]
fn a_function_for_later_stays_there() {
    let answer = |is_later: bool| {
        let mut w = World::new();
        let plain = w.table("Plain", &[("title", Ty::STR)]);
        let (send, _) = sending(&mut w);
        let held = w.prelude("held");
        let later = w.entry(held, "after_response", &["T"], |types, own| {
            (vec![types.function(&[], own[0])], Ty::VOID)
        });
        let f = w.function("f", &[], Ty::VOID, |d| {
            let titles = titles(d);
            let block = d.lambda(&[], |d, _| {
                let sent = d.library(send, Vec::new(), Vec::new(), Ty::VOID);
                let (sent, all) = (d.stmt(sent), titles_of(d, plain));
                d.block(vec![sent], Some(all))
            });
            let (first, f) = d.variable("f", block);
            let same = same(d);
            let (second, g) = d.variable("g", same);
            let f = d.local(f);
            let call = d.library(later, vec![titles], vec![f], Ty::VOID);
            let (call, all, g) = (d.stmt(call), titles_of(d, plain), d.local(g));
            let all = d.call_value(g, vec![all]);
            let all = in_batches(d, all);
            let mut stmts = vec![first, second, call];
            stmts.extend(match is_later {
                true => read_in(d, all, "after_commit"),
                false => read_here(d, all),
            });
            let one = d.int();
            stmts.push(d.stmt(one));
            d.block(stmts, None)
        });
        let made = w.finish();
        let calls = made.calls();
        let acts = acts_of(&calls, made.unit(f));
        let mut places = Vec::new();
        for act in &acts {
            if let Act::Given {
                place: Place::AfterResponse,
                what,
            } = act
            {
                assert!(matches!(what, Doer::Unit(Unit::Values(_))), "{what:?}");
                places.extend(acts.iter().filter_map(|act| match act {
                    Act::Given { place, what: own } if own == what => Some(*place),
                    _ => None,
                }));
            }
        }
        places
    };
    let there = vec![Place::AfterResponse];
    assert_eq!([answer(true), answer(false)], [there.clone(), there]);
}

/// The items are read where the loop is, whatever they are made of.
#[test]
fn a_loop_over_what_a_query_was_made_of_reads_at_once() {
    let counts = Rows::new().count_in_sudo(|d, own| {
        let all = d.query(own.names.issue);
        let (bound, all) = d.bind("all", all);
        let first = d.local(all);
        let first = in_batches(d, first);
        let first = read(d, first);
        let plain = plains(d, own);
        let plain = in_batches(d, plain);
        let mut stmts = vec![bound, d.stmt(first)];
        stmts.extend(read_in(d, plain, "after_response"));
        stmts
    });
    assert!(!counts);
}
