//! What the tasks after the checker add to a fixture, worked out by plain
//! rules: values, checked links, the conversions of results, origins, the
//! order of the top-level `let`s, and every slot.
//!
//! A body is changed through [`Edit`](crate::hir::Edit) alone, so this is
//! also a test of that interface.

use super::super::*;
use super::pen::Assets;
use super::{Fixture, facts};
use crate::ty::{DefId, EntryRef, FloatBits, Scalar, Ty, TyKind, Types};
use rustc_hash::FxHashSet;
use ryo_sig::{Effect, Effects};
use ryo_syntax::lex::{
    StringPiece, TextSpace, cron_value, raw_string_value, regex_value, string_value,
    template_value, text_value,
};

/// Fills in everything that later tasks find out about a fixture.
///
/// The slots of a route are those of its handler and of finding its
/// parameters. What stands around it is not in them: the guards of its groups,
/// its options and middleware, whose bodies have slots of their own, and what
/// the server refuses before the handler runs, such as a body that is too
/// large (§12.5). Nor is it said that a library entry reads the request, as
/// `sessions.current()` does: no signature tells.
#[must_use]
pub fn complete(mut fixture: Fixture) -> Fixture {
    let program = &mut fixture.program;
    let paths = paths(program);
    let response = facts::library_def(program, "Response");
    let response = response.map(|def| program.types.declared(def, &[]));
    for id in program.bodies().ids() {
        let links = links(program, program.body(id), &paths, fixture.assets);
        let results = Results::of(program, program.body(id), response);
        let filled = program.edit(id, |edit, types| {
            edit.each_value(types, &mut |slot| fill(slot, types));
            for (literal, target) in links {
                let ty = edit.body().expr(literal).ty;
                edit.wrap(literal, ty, |literal| ExprKind::Link { literal, target });
            }
            results.convert(edit, types);
        });
        filled.expect("the body stays a tree");
    }
    origins(program);
    order(program);
    facts::fill(program, &fixture.library);
    super::pen::accepted(fixture.name, &fixture.program, &fixture.sources);
    fixture
}

/// Reads a number, a text or a piece of text.
fn fill(slot: ValueSlot<'_>, types: &Types) {
    match slot {
        ValueSlot::Literal { literal, ty } => {
            literal.value = Some(value(literal, scalar(types, ty)));
        }
        ValueSlot::Template {
            kind: _,
            mut pieces,
        } => {
            let sources: Vec<StringPiece<Box<str>>> = pieces
                .iter()
                .map(|piece| match piece {
                    Some(text) => StringPiece::Text(text.text.clone()),
                    None => StringPiece::Hole,
                })
                .collect();
            let sources: Vec<StringPiece<&str>> = sources
                .iter()
                .map(|piece| match piece {
                    StringPiece::Text(text) => StringPiece::Text(&**text),
                    StringPiece::Hole => StringPiece::Hole,
                })
                .collect();
            for (piece, value) in pieces.iter_mut().zip(template_value(&sources)) {
                if let (Some(text), StringPiece::Text(value)) = (piece, value) {
                    text.value = Some(value.into());
                }
            }
        }
        ValueSlot::Text { text, space } => {
            let value = match space {
                TextIn::Markup { kept: false } => text_value(&text.text, TextSpace::Collapsed),
                TextIn::Markup { kept: true } => text_value(&text.text, TextSpace::Kept),
                TextIn::Raw | TextIn::Comment => (*text.text).into(),
            };
            text.value = Some(value.into());
        }
    }
}

/// The built-in type below refinements, if it is one.
fn scalar(types: &Types, ty: Ty) -> Option<Scalar> {
    match types.kind(types.base(types.without_null(ty))) {
        TyKind::Scalar(scalar) => Some(scalar),
        _ => None,
    }
}

const ONE: i128 = 1_000_000_000_000_000_000;

fn value(literal: &Literal, ty: Option<Scalar>) -> Value {
    let text = &*literal.text;
    let digits = text.replace('_', "");
    let float = |digits: &str| {
        let value = digits.parse().ok().and_then(FloatBits::new);
        Value::Float(value.expect("a number in range"))
    };
    let int = |value: i128| Value::Int(value.try_into().expect("a number in range"));
    match literal.kind {
        LiteralKind::Int => {
            let (digits, radix) = match digits.get(..2) {
                Some("0x") => (&digits[2..], 16),
                Some("0b") => (&digits[2..], 2),
                _ => (&*digits, 10),
            };
            let value = i128::from_str_radix(digits, radix).expect("a number");
            match ty {
                Some(Scalar::Decimal) => Value::Decimal(value * ONE),
                Some(Scalar::Float) => float(&value.to_string()),
                _ => int(value),
            }
        }
        LiteralKind::Decimal if ty == Some(Scalar::Float) => float(&digits),
        LiteralKind::Decimal => {
            let (whole, part) = digits.split_once('.').expect("a point");
            let units: i128 = format!("{whole}{part:0<18}").parse().expect("a number");
            Value::Decimal(units)
        }
        LiteralKind::Float => float(digits.trim_end_matches('f')),
        LiteralKind::Duration => {
            let unit = digits.trim_start_matches(|c: char| c.is_ascii_digit());
            let many: i64 = digits[..digits.len() - unit.len()]
                .parse()
                .expect("a number");
            let micros = match unit {
                "ms" => 1_000,
                "s" => 1_000_000,
                "m" => 60_000_000,
                "h" => 3_600_000_000,
                _ => 86_400_000_000,
            };
            Value::Duration(many * micros)
        }
        LiteralKind::Size => {
            let unit = digits.trim_start_matches(|c: char| c.is_ascii_digit());
            let many: i128 = digits[..digits.len() - unit.len()]
                .parse()
                .expect("a number");
            int(many
                << match unit {
                    "kb" => 10,
                    "mb" => 20,
                    _ => 30,
                })
        }
        LiteralKind::Str | LiteralKind::Sql | LiteralKind::Sh => {
            Value::Text(string_value(text).into())
        }
        LiteralKind::RawStr => Value::Text(raw_string_value(text).into()),
        LiteralKind::Regex => Value::Text(regex_value(text).into()),
        LiteralKind::Cron => Value::Text(cron_value(text).into()),
        LiteralKind::True => Value::Bool(true),
        LiteralKind::False => Value::Bool(false),
        LiteralKind::Null => Value::Null,
    }
}

/// Whether this is the library's type with this name.
pub(super) fn is_library_type(program: &Program, ty: Ty, name: &str) -> bool {
    let types = &program.types;
    match types.kind(types.base(types.without_null(ty))) {
        TyKind::Declared(def, _) => {
            matches!(program.def(def).parent, Parent::Library(_))
                && types.text(types.decl_name(def)) == name
        }
        _ => false,
    }
}

/// Every route with its whole path; `None` stands for a parameter.
type Paths = Vec<(DefId, Vec<PathPart>)>;

enum PathPart {
    Text(Box<str>),
    One,
    Rest,
}

fn paths(program: &Program) -> Paths {
    let mut paths = Vec::new();
    for (id, def) in program.defs().iter() {
        let DefKind::Route(route) = &def.kind else {
            continue;
        };
        let mut parts: Vec<&RoutePath> = vec![&route.path];
        let mut parent = def.parent;
        while let Parent::Def(group) = parent {
            if let DefKind::Group(decl) = &program.def(group).kind {
                parts.extend(&decl.path);
            }
            parent = program.def(group).parent;
        }
        let segments = parts.iter().rev().flat_map(|path| &path.segments);
        let path = segments.map(|segment| match segment {
            Segment::Literal { text, span: _ } => PathPart::Text(text.clone()),
            Segment::Param { .. } => PathPart::One,
            Segment::Rest(_) => PathPart::Rest,
        });
        paths.push((id, path.collect()));
    }
    paths
}

/// The path literals of a body and what they lead to.
fn links(
    program: &Program,
    body: &Body,
    paths: &Paths,
    assets: Assets,
) -> Vec<(ExprId, LinkTarget)> {
    let mut found = Vec::new();
    for (id, expr) in body.exprs().iter() {
        if !is_library_type(program, expr.ty, "Path") {
            continue;
        }
        // A hole is one character that no path has.
        let text: String = match &expr.kind {
            ExprKind::Literal(literal) => string_value(&literal.text).into(),
            ExprKind::Template(template) => {
                let part = |part: &TemplatePart| match part {
                    TemplatePart::Text(text) => String::from(&*text.text),
                    TemplatePart::Hole(_) => "\0".into(),
                };
                template.parts.iter().map(part).collect()
            }
            _ => continue,
        };
        if let Some(file) = text.strip_prefix("/assets/") {
            let known = assets.iter().any(|(path, _)| *path == file);
            assert!(known, "there is no asset {file}");
            found.push((id, LinkTarget::Asset(file.into())));
            continue;
        }
        let path = text.split('?').next().unwrap_or_default();
        let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
        let fits = |path: &[PathPart]| {
            let rest = matches!(path.last(), Some(PathPart::Rest));
            let long = if rest {
                parts.len() >= path.len()
            } else {
                parts.len() == path.len()
            };
            long && path.iter().zip(&parts).all(|(want, part)| match want {
                PathPart::Text(text) => **text == **part,
                PathPart::One | PathPart::Rest => true,
            })
        };
        // The most specific one, compared from the left (§12.2(7)), and of
        // equal ones the first.
        let rank = |path: &[PathPart]| -> Vec<u8> {
            let kinds = path.iter().map(|part| match part {
                PathPart::Text(_) => 2,
                PathPart::One => 1,
                PathPart::Rest => 0,
            });
            kinds.collect()
        };
        let route = paths.iter().filter(|(_, path)| fits(path)).rev();
        let route = route.max_by_key(|(_, path)| rank(path));
        let (route, _) = route.unwrap_or_else(|| panic!("no route has the path {text}"));
        found.push((id, LinkTarget::Route(*route)));
    }
    found
}

/// The places where a result becomes a response (§13.1).
#[derive(Default)]
struct Results {
    /// The type `Response`.
    response: Option<Ty>,
    /// Those of a route: its last expression and the operands of `return`.
    route: Vec<ExprId>,
    /// `return` without a value.
    empty_returns: Vec<StmtId>,
    /// The arguments of `respond` and `created`.
    given: Vec<ExprId>,
}

impl Results {
    fn of(program: &Program, body: &Body, response: Option<Ty>) -> Results {
        let mut results = Results {
            response,
            ..Results::default()
        };
        for (_, expr) in body.exprs().iter() {
            let ExprKind::Call(Call {
                callee: Callee::Library { entry, .. },
                args,
                ..
            }) = &expr.kind
            else {
                continue;
            };
            if matches!(program.types.text(entry.name), "respond" | "created")
                && let ArgValue::Expr(value) = args[0].value
            {
                results.given.push(value);
            }
        }
        let BodyOwner::Def(def) = body.owner else {
            return results;
        };
        let DefKind::Route(route) = &program.def(def).kind else {
            return results;
        };
        if route.verb == Verb::Ws {
            return results;
        }
        results.route.push(body.root);
        let mut walk = body.walk();
        while let Some(event) = walk.next() {
            let WalkEvent::Enter(node) = event else {
                continue;
            };
            match node {
                Node::Lambda(_) => walk.skip_children(),
                Node::Stmt(id) => match body.stmt(id).kind {
                    StmtKind::Return(Some(value)) => results.route.push(value),
                    StmtKind::Return(None) => results.empty_returns.push(id),
                    _ => {}
                },
                Node::Expr(_) | Node::Pat(_) => {}
            }
        }
        results
    }

    fn convert(self, edit: &mut Edit<'_>, types: &mut Types) {
        let Some(response) = self.response else {
            return;
        };
        // Nothing comes of a `never`, and the error type says nothing.
        let is_left = |ty: Ty| ty == Ty::NEVER || ty == Ty::ERROR;
        for value in self.given {
            if !is_left(edit.body().expr(value).ty) {
                wrap(edit, types, value, response);
            }
        }
        let nothing = || {
            ExprKind::ResultConversion(ResultConversion {
                operand: None,
                row: ResultRow::Void,
                effects: Some(Effects::NONE),
                can_wait: Some(false),
            })
        };
        for stmt in self.empty_returns {
            let span = edit.body().stmt(stmt).span;
            let value = edit.add(response, span, nothing());
            edit.replace_stmt(stmt, StmtKind::Return(Some(value)));
        }
        if !self.route.is_empty() {
            edit.retype_result(None, response);
        }
        let mut pending = self.route;
        while let Some(expr) = pending.pop() {
            let Expr { ty, span, kind } = edit.body().expr(expr).clone();
            if is_left(ty) {
                continue;
            }
            match kind {
                ExprKind::Block(Block {
                    value: Some(value), ..
                }) => pending.push(value),
                ExprKind::Block(Block { stmts, value: None }) => {
                    let value = Some(edit.add(response, span, nothing()));
                    edit.replace(expr, response, ExprKind::Block(Block { stmts, value }));
                }
                ExprKind::If {
                    then,
                    otherwise: Some(otherwise),
                    ..
                } => {
                    pending.extend([then, otherwise]);
                }
                ExprKind::Match { arms, .. } => pending.extend(arms.iter().map(|arm| arm.body)),
                ExprKind::Catch { operand, handler } => {
                    pending.push(operand);
                    match handler {
                        Handler::All { body, .. } => pending.push(body),
                        Handler::Arms(arms) => pending.extend(arms.iter().map(|arm| arm.body)),
                    }
                }
                _ => {
                    wrap(edit, types, expr, response);
                    continue;
                }
            }
            edit.retype(expr, response);
        }
    }
}

/// Puts the conversion around a value.
fn wrap(edit: &mut Edit<'_>, types: &Types, value: ExprId, response: Ty) {
    let ty = edit.body().expr(value).ty;
    let (row, effects, can_wait) = match types.kind(types.base(types.resolve(ty))) {
        _ if types.same(ty, response) => (ResultRow::Response, Effects::NONE, false),
        TyKind::Void => (ResultRow::Void, Effects::NONE, false),
        // What it defers is made while it is written.
        TyKind::Scalar(Scalar::Html) => (ResultRow::Html, Effects::NONE, true),
        TyKind::Stream(_) => (ResultRow::Stream, Effects::NONE, false),
        TyKind::Query(_) => (ResultRow::Query, Effects::NONE.with(Effect::DbRead), true),
        _ => (ResultRow::Data, Effects::NONE, holds_html(types, ty)),
    };
    let outer = edit.wrap(value, response, |value| {
        ExprKind::ResultConversion(ResultConversion {
            operand: Some(value),
            row,
            effects: None,
            can_wait: None,
        })
    });
    assert!(edit.set_result_facts(outer, effects, can_wait));
}

/// Whether a value of the type can hold markup, whose encoding can wait.
pub(super) fn holds_html(types: &Types, ty: Ty) -> bool {
    holds(types, ty, |part| part == Ty::HTML)
}

/// Whether a value of the type can hold one of a type that `wanted` picks. A
/// key holds nothing of the row that it is the key of.
pub(super) fn holds(types: &Types, ty: Ty, mut wanted: impl FnMut(Ty) -> bool) -> bool {
    let mut seen = FxHashSet::default();
    let mut pending = vec![ty];
    while let Some(ty) = pending.pop() {
        if wanted(ty) {
            return true;
        }
        // An error is encoded with its fields, and any may be behind the name.
        assert!(
            !matches!(types.kind(ty), TyKind::Declared(def, _) if types.path(def) == "Error"),
            "no fixture encodes an `Error`"
        );
        if !seen.insert(ty) || matches!(types.kind(ty), TyKind::Id(_)) {
            continue;
        }
        let cases = 0..types.cases(ty).map_or(0, |cases| cases.len());
        let payloads = cases.filter_map(|case| types.payload(ty, u32::try_from(case).ok()?));
        let fields = types.fields(ty).into_iter().chain(payloads);
        pending.extend(fields.flatten().map(|field| field.ty));
        types.each_part(ty, &mut |part| pending.push(part));
    }
    false
}

/// Says where the parameters of routes come from (§12.4) and where those of
/// client functions go (§23.2).
fn origins(program: &mut Program) {
    for id in program.defs().ids() {
        let given: Vec<Origin> = match &program.def(id).kind {
            DefKind::Route(route) => {
                let body = !matches!(route.verb, Verb::Get | Verb::Ws);
                let params = route
                    .params
                    .iter()
                    .map(|param| (param.name.symbol, param.ty.ty));
                params
                    .map(|(name, ty)| origin(program, &route.path, name, ty, body))
                    .collect()
            }
            DefKind::ClientFn(client) => {
                let body = !matches!(client.verb, Verb::Get | Verb::Delete);
                let params = client.signature.params.iter();
                params
                    .map(|param| {
                        let ty = param.ty().expect("a value");
                        origin(program, &client.path, param.name.symbol, ty, body)
                    })
                    .collect()
            }
            _ => continue,
        };
        match &mut program.def_mut(id).kind {
            DefKind::Route(route) => {
                for (param, origin) in route.params.iter_mut().zip(given) {
                    param.origin = Some(origin);
                }
            }
            DefKind::ClientFn(client) => {
                client.origins = given.into_iter().map(Some).collect();
            }
            _ => {}
        }
    }
}

fn origin(
    program: &Program,
    path: &RoutePath,
    name: ryo_base::Symbol,
    ty: Ty,
    body: bool,
) -> Origin {
    let types = &program.types;
    let is_row = types.row_table(types.without_null(ty)).is_some();
    for segment in &path.segments {
        match segment {
            Segment::Param { name: own, field } if own.symbol == name => {
                return match is_row {
                    true => Origin::PathRow(field.map(|field| field.symbol)),
                    false => Origin::Path,
                };
            }
            Segment::Rest(own) if own.symbol == name => return Origin::PathRest,
            _ => {}
        }
    }
    if is_row {
        return Origin::QueryRow;
    }
    if is_library_type(program, ty, "Socket") {
        return Origin::Connection;
    }
    if is_library_type(program, ty, "LinkToken") {
        return Origin::LinkToken;
    }
    let ty = types.base(types.without_null(types.resolve(ty)));
    match types.kind(ty) {
        TyKind::Stream(_) => Origin::RawBody,
        TyKind::Scalar(Scalar::Json) => Origin::JsonBody,
        _ if types.fields(ty).is_none() => Origin::QueryKey,
        _ if body => Origin::RecordBody,
        _ => Origin::RecordQuery,
    }
}

/// Numbers the top-level `let`s in the order in which they are evaluated: each
/// after those that it needs, and otherwise in the order of the source
/// (§11.2(1)).
fn order(program: &mut Program) {
    let is_let = |id: DefId| matches!(program.def(id).kind, DefKind::Let(_));
    let mut done: Vec<DefId> = Vec::new();
    let mut seen = FxHashSet::default();
    for id in program.defs().ids().filter(|&id| is_let(id)) {
        // What is named comes first; a `let` is done after all that it names.
        let mut pending = vec![(id, false)];
        while let Some((def, named)) = pending.pop() {
            if named {
                if is_let(def) {
                    done.push(def);
                }
                continue;
            }
            if !seen.insert(def) {
                continue;
            }
            pending.push((def, true));
            let mut names: Vec<DefId> = Vec::new();
            for body in program.bodies_of(BodyOwner::Def(def)) {
                let uses = program.body(body).uses().iter();
                names.extend(
                    uses.filter(|used| used.how != UseKind::JobArgument)
                        .filter_map(|used| match used.target {
                            UseTarget::Def(def) => Some(def),
                            UseTarget::Entry(entry) => implementation(program, entry),
                        }),
                );
            }
            names.sort_unstable();
            pending.extend(names.into_iter().rev().map(|def| (def, false)));
        }
    }
    for (n, def) in done.into_iter().enumerate() {
        if let DefKind::Let(decl) = &mut program.def_mut(def).kind {
            decl.order = Some(n.try_into().expect("a small program"));
        }
    }
}

/// The function that runs for a library entry, if it is one of the program.
pub(super) fn implementation(program: &Program, entry: EntryRef) -> Option<DefId> {
    match program.entry(entry)?.implementation {
        Implementation::Native => None,
        Implementation::Prelude { function } => function,
    }
}
