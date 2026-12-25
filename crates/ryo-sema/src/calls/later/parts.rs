//! What the statements of a query are made of.
//!
//! It is followed backwards: from a stream to the query that it is made of, and
//! from there to whatever the value of an expression may come from. A value is
//! followed only as long as its type can have a query in it, or a function,
//! which may yield one.
//!
//! Four things are not told apart, so that more counts than what is sent and
//! never less: when a variable or a context has which of its values, the
//! elements of a list, two or more fields that one value is asked for, and the
//! calls of a lambda: whatever one of them gives to a parameter, it has in all
//! (SFI-560). A single field is followed by itself.

use super::is_query;
use super::names::{By, Holder, Names, Source, behind, field_of, is_constructor};
use crate::hir::{
    ArgParam, ArgValue, Body, Call, Callee, ExprId, ExprKind, Handler, LocalId, LocalOrigin,
    NameRef, Node, Place, PlaceRoot, ProjectEntry, RecordEntry,
};
use crate::ty::{Field, Presence, Ty, Types};
use rustc_hash::FxHashMap;
use ryo_base::Symbol;
use std::collections::hash_map::Entry;

/// What a node has to do with the queries.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Part {
    /// What it does is done by each of their statements.
    pub(super) is_sent: bool,
    /// The query may be what it yields.
    pub(super) yields: bool,
    /// The query may be what it gives to a function.
    pub(super) hands_on: bool,
}

/// What is asked of a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wanted {
    /// Every query in it.
    All,
    /// Those that this field has.
    Field(Symbol),
}

enum Step {
    Ask(Holder, Wanted),
    /// The node belongs to the statement.
    Sent(Node),
}

/// The nodes that the queries of these streams come from.
pub(super) fn of(
    streams: Vec<ExprId>,
    body: &Body,
    types: &Types,
    names: &Names<'_>,
    may_have: &mut dyn FnMut(Ty) -> bool,
) -> FxHashMap<Node, Part> {
    let mut parts = Parts {
        body,
        types,
        names,
        may_have,
        asked: FxHashMap::default(),
        found: FxHashMap::default(),
        open: Vec::new(),
    };
    for stream in streams {
        parts.is_sent(Node::Expr(stream));
    }
    while let Some(step) = parts.open.pop() {
        match step {
            Step::Ask(holder, wanted) => parts.holder(holder, wanted),
            Step::Sent(node) => parts.sent(node),
        }
    }
    parts.found
}

struct Parts<'b, 'f> {
    body: &'b Body,
    types: &'b Types,
    names: &'b Names<'b>,
    /// Whether a value of the type can be a query, or a function that yields
    /// one, or hold any of these.
    may_have: &'f mut dyn FnMut(Ty) -> bool,
    /// What was asked. Who is asked for a second field is asked for all, so
    /// nobody is asked more than twice.
    asked: FxHashMap<Holder, Wanted>,
    found: FxHashMap<Node, Part>,
    open: Vec<Step>,
}

impl Parts<'_, '_> {
    fn ask(&mut self, holder: Holder, wanted: Wanted) {
        let wanted = match self.asked.entry(holder) {
            Entry::Vacant(entry) => *entry.insert(wanted),
            Entry::Occupied(entry) if [Wanted::All, wanted].contains(entry.get()) => return,
            Entry::Occupied(mut entry) => {
                entry.insert(Wanted::All);
                Wanted::All
            }
        };
        self.open.push(Step::Ask(holder, wanted));
    }

    fn ask_expr(&mut self, id: ExprId, wanted: Wanted) {
        self.ask(Holder::Expr(id), wanted);
    }

    fn part(&mut self, id: ExprId) -> &mut Part {
        self.found.entry(Node::Expr(id)).or_default()
    }

    fn is_sent(&mut self, node: Node) {
        let part = self.found.entry(node).or_default();
        if !std::mem::replace(&mut part.is_sent, true) {
            self.open.push(Step::Sent(node));
        }
    }

    fn holder(&mut self, holder: Holder, wanted: Wanted) {
        let names = self.names;
        match holder {
            Holder::Expr(id) => self.value(id, wanted),
            Holder::Local(local) => {
                for source in names.sources(local) {
                    let wanted = match (source.by, wanted) {
                        (By::Itself, wanted) => wanted,
                        (By::Out(name), _) => Wanted::Field(name),
                        (By::Into(name), Wanted::Field(field)) if name != field => continue,
                        (By::Into(_), _) => Wanted::All,
                    };
                    self.ask(source.from, wanted);
                }
            }
            Holder::Context(context) => {
                for &value in names.context(context) {
                    self.ask_expr(value, wanted);
                }
            }
            Holder::Given(lambda) => {
                for from in names.given(lambda) {
                    self.ask(from, Wanted::All);
                }
            }
            Holder::Handed(id) => {
                self.part(id).hands_on = true;
                match &self.body.expr(id).kind {
                    ExprKind::Call(call) => self.arguments(call),
                    ExprKind::Update { place, call } => {
                        self.place(place, Wanted::All);
                        self.arguments(call);
                    }
                    _ => {}
                }
            }
            Holder::Anything => {
                for &call in &names.open_calls {
                    self.ask(Holder::Handed(call), Wanted::All);
                }
            }
        }
    }

    /// Goes to what the value of an expression comes from.
    fn value(&mut self, id: ExprId, wanted: Wanted) {
        let body = self.body;
        let expr = body.expr(id);
        if !(self.may_have)(expr.ty) {
            return;
        }
        match &expr.kind {
            ExprKind::Local(local) => self.ask(Holder::Local(*local), wanted),
            // What a function has is what it yields.
            ExprKind::Lambda(lambda) => self.ask_expr(body.lambda(*lambda).body, wanted),
            ExprKind::Block(block) => {
                if let Some(value) = block.value {
                    self.ask_expr(value, wanted);
                }
            }
            ExprKind::If {
                then, otherwise, ..
            } => {
                self.ask_expr(*then, wanted);
                if let Some(otherwise) = otherwise {
                    self.ask_expr(*otherwise, wanted);
                }
            }
            ExprKind::Match { arms, .. } => {
                arms.iter().for_each(|arm| self.ask_expr(arm.body, wanted));
            }
            ExprKind::Catch { operand, handler } => {
                self.ask_expr(*operand, wanted);
                match handler {
                    Handler::All { body, .. } => self.ask_expr(*body, wanted),
                    Handler::Arms(arms) => {
                        arms.iter().for_each(|arm| self.ask_expr(arm.body, wanted));
                    }
                }
            }
            ExprKind::Logic { left, right, .. } | ExprKind::Binary { left, right, .. } => {
                self.ask_expr(*left, wanted);
                self.ask_expr(*right, wanted);
            }
            ExprKind::Convert { operand, .. } => {
                // It may fill in the defaults of fields.
                self.part(id).yields = true;
                self.ask_expr(*operand, wanted);
            }
            ExprKind::Narrow(inner)
            | ExprKind::Safe { access: inner, .. }
            | ExprKind::Index { subject: inner, .. }
            | ExprKind::For { body: inner, .. } => self.ask_expr(*inner, wanted),
            ExprKind::Field { subject, name } => self.ask_expr(*subject, Wanted::Field(*name)),
            ExprKind::List(items) => items.iter().for_each(|&item| self.ask_expr(item, wanted)),
            ExprKind::Map(entries) => {
                for &(_, value) in entries {
                    self.ask_expr(value, wanted);
                }
            }
            ExprKind::Record { entries, .. } => {
                self.part(id).yields = true;
                self.record(entries, wanted);
            }
            ExprKind::Call(call) => self.call(id, expr.ty, call, wanted),
            ExprKind::Update { place, call } => {
                let wanted = field_of(place).map_or(wanted, Wanted::Field);
                self.place(place, wanted);
                self.call(id, expr.ty, call, Wanted::All);
            }
            ExprKind::Operation { .. }
            | ExprKind::Relation { .. }
            | ExprKind::Name(NameRef::Table(_)) => self.is_sent(Node::Expr(id)),
            ExprKind::Project {
                subject, entries, ..
            } => {
                if is_query(self.types, expr.ty) {
                    self.is_sent(Node::Expr(id));
                } else {
                    self.shaped(*subject, entries, wanted);
                }
            }
            ExprKind::Name(NameRef::Context(context)) => {
                // It may be what it is by itself, or what the body sets it to.
                self.part(id).yields = true;
                self.ask(Holder::Context(*context), wanted);
            }
            // A function that has a name counts where it is given or called, and
            // what the top of a file has was made there.
            ExprKind::Name(
                NameRef::Function { .. }
                | NameRef::Entry { .. }
                | NameRef::ClientFn(_)
                | NameRef::Let(_)
                | NameRef::Case(_),
            ) => {}
            // None of them yields what it is made of.
            ExprKind::Literal(_)
            | ExprKind::Template(_)
            | ExprKind::OwnField(_)
            | ExprKind::Unary { .. }
            | ExprKind::In { .. }
            | ExprKind::Is { .. }
            | ExprKind::Throw(_)
            | ExprKind::Element(_)
            | ExprKind::Fragment(_)
            | ExprKind::ResultConversion(_)
            | ExprKind::Link { .. }
            | ExprKind::Error(_) => {}
        }
    }

    fn place(&mut self, place: &Place, wanted: Wanted) {
        if let PlaceRoot::Local(local) = place.root {
            self.ask(Holder::Local(local), wanted);
        }
    }

    /// A record literal. Of the entries for one field the last counts, and one
    /// before a record that is spread counts if that may lack the field.
    fn record(&mut self, entries: &[RecordEntry], wanted: Wanted) {
        for entry in entries.iter().rev() {
            let (value, field) = match *entry {
                RecordEntry::Field { name, value } => {
                    let field =
                        (wanted == Wanted::Field(name.symbol)).then_some(Presence::Required);
                    (value, field)
                }
                RecordEntry::Spread(more) => {
                    let ty = self.body.expr(more).ty;
                    let field = match wanted {
                        Wanted::All => None,
                        Wanted::Field(name) => self.types.field(ty, name),
                    };
                    (more, field.map(Field::presence))
                }
            };
            if wanted == Wanted::All {
                self.ask_expr(value, Wanted::All);
            } else if let Some(presence) = field {
                let wanted = match entry {
                    RecordEntry::Field { .. } => Wanted::All,
                    RecordEntry::Spread(_) => wanted,
                };
                self.ask_expr(value, wanted);
                if presence == Presence::Required {
                    return;
                }
            }
        }
    }

    /// A projection of what the program has at hand. A query among the entries
    /// was run for the record and is none any more.
    fn shaped(&mut self, subject: ExprId, entries: &[ProjectEntry], wanted: Wanted) {
        for entry in entries {
            match entry {
                ProjectEntry::Field { name, value } => {
                    let is_wanted = match wanted {
                        Wanted::All => true,
                        Wanted::Field(field) => name.symbol == field,
                    };
                    if is_wanted && !is_query(self.types, self.body.expr(*value).ty) {
                        self.ask_expr(*value, Wanted::All);
                    }
                }
                ProjectEntry::Spread(_) => self.ask_expr(subject, wanted),
            }
        }
    }

    fn arguments(&mut self, call: &Call) {
        for arg in &call.args {
            if let ArgValue::Expr(value) = arg.value {
                self.ask_expr(value, Wanted::All);
            }
        }
    }

    /// Any argument may come back as the result. Of a lambda of this body it is
    /// known what it yields, and of a constructor where it puts what.
    fn call(&mut self, id: ExprId, ty: Ty, call: &Call, wanted: Wanted) {
        if let Callee::Value(callee) = call.callee {
            self.ask_expr(callee, wanted);
            if self.names.lambda(callee).is_some() {
                return;
            }
        }
        self.part(id).yields = true;
        if !is_constructor(&call.callee) {
            self.arguments(call);
            return;
        }
        let types = self.types;
        let fields = match call.callee {
            Callee::Case(case) => types.payload(ty, case),
            _ => types.constructor_fields(ty),
        };
        for arg in &call.args {
            let field = match arg.param {
                ArgParam::Param(n) => fields.and_then(|fields| fields.get(n as usize)),
                _ => None,
            };
            let is_other = |field: &Field| match wanted {
                Wanted::All => false,
                Wanted::Field(name) => field.name != name,
            };
            if let ArgValue::Expr(value) = arg.value
                && !field.is_some_and(is_other)
            {
                self.ask_expr(value, Wanted::All);
            }
        }
    }

    /// What is in a node that belongs to a statement. A query in it is a part
    /// too, and so is all that needs a row. The rest was there before
    /// (§18.3(3)).
    fn sent(&mut self, node: Node) {
        let body = self.body;
        let kind = match node {
            Node::Expr(id) => Some(&body.expr(id).kind),
            _ => None,
        };
        let is_operation = matches!(kind, Some(ExprKind::Operation { .. }));
        body.each_child(node, &mut |child| match child {
            Node::Expr(id) => match &body.expr(behind(body, id)).kind {
                // It is asked about each row.
                ExprKind::Lambda(lambda) if is_operation => self.is_sent(Node::Lambda(*lambda)),
                _ => {
                    if is_query(self.types, body.expr(id).ty) {
                        self.ask_expr(id, Wanted::All);
                    }
                    if self.names.needs_row(id) {
                        self.is_sent(child);
                    }
                }
            },
            Node::Stmt(_) | Node::Pat(_) | Node::Lambda(_) => self.is_sent(child),
        });
        if let Some(ExprKind::Relation { subject, .. }) = kind
            && let Some(before) = self.relation_before(*subject)
        {
            self.is_sent(Node::Expr(before));
        }
    }

    /// The relation that leads to this row, if one does. One statement follows
    /// both.
    fn relation_before(&self, mut row: ExprId) -> Option<ExprId> {
        loop {
            row = match &self.body.expr(row).kind {
                ExprKind::Relation { .. } => return Some(row),
                ExprKind::Convert { operand, .. } | ExprKind::Narrow(operand) => *operand,
                ExprKind::Safe { access, .. } => *access,
                // What a `?.` guards starts at the row before it.
                ExprKind::Local(local) if self.is_receiver(*local) => {
                    let [
                        Source {
                            from: Holder::Expr(row),
                            ..
                        },
                    ] = self.names.sources(*local)
                    else {
                        return None;
                    };
                    *row
                }
                _ => return None,
            };
        }
    }

    fn is_receiver(&self, local: LocalId) -> bool {
        self.body.local(local).origin == LocalOrigin::Receiver
    }
}
