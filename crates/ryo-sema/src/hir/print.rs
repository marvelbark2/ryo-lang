//! The printed form, for golden tests and for reading.
//!
//! One node takes one line: its depth as a number, what it is, and its type.
//! Nothing in it is an id of the program: definitions print as their paths,
//! sites as their labels and types as [`Types::show`] does. A local prints as
//! its name and its number in the body. The children of a node follow it in
//! the order written; where that does not say which is which, the line of the
//! node does.

use super::body::{Body, BodyOwner, ContextRef, ErrorSet, LocalOrigin, Slots, Use, UseTarget};
use super::decl::{
    DefKind, GroupMember, HeaderPart, HeaderRef, Implementation, OptionDecl, Origin, Parent,
    RoutePath, Segment, Target, UseModule,
};
use super::node::{
    Arg, ArgParam, ArgValue, At, Call, CallForm, Callee, Child, Conversion, ExprKind, FieldPat,
    Handler, LinkTarget, Literal, NameRef, Otherwise, Over, PatKind, PatLiteral, Place, PlaceRoot,
    ProjectEntry, Range, RecordEntry, StepKind, StmtKind, Subject, TemplatePart, Text, Value,
    Within,
};
use super::program::Program;
use super::walk::{Node, WalkEvent};
use super::{BodyId, LocalId};
use crate::ty::{
    ColumnKind, Contents, DefId, EntryRef, ParamDefault, ParamForm, Signature, SiteId, TableKey,
    Ty, Types, Via, decimal,
};
use std::fmt::Write as _;

/// Writes the parts of a line, separated by single blanks.
struct Line<'t> {
    types: &'t Types,
    out: String,
}

macro_rules! put {
    ($line:expr, $($arg:tt)*) => {{
        // Writing to a string does not fail.
        let _ = write!($line.out, $($arg)*);
    }};
}

impl Line<'_> {
    fn end(&mut self) {
        while self.out.ends_with(' ') {
            self.out.pop();
        }
        self.out.push('\n');
    }

    fn ty(&mut self, ty: Ty) {
        put!(self, "{}", self.types.show(ty));
    }

    fn tys(&mut self, list: &[Ty]) {
        if !list.is_empty() {
            self.out.push('<');
            self.list(list, |line, &ty| line.ty(ty));
            self.out.push('>');
        }
    }

    fn list<T>(&mut self, items: &[T], mut one: impl FnMut(&mut Self, &T)) {
        for (n, item) in items.iter().enumerate() {
            if n > 0 {
                self.out.push_str(", ");
            }
            one(self, item);
        }
    }

    fn def(&mut self, def: DefId) {
        self.out.push_str(self.types.path(def));
    }

    fn defs(&mut self, defs: &[DefId]) {
        self.list(defs, |line, &def| line.def(def));
    }

    fn entry(&mut self, entry: EntryRef) {
        self.out.push_str(&self.types.show_entry(entry));
    }

    fn site(&mut self, site: SiteId) {
        self.out.push_str(self.types.label(site));
    }

    fn name(&mut self, name: ryo_base::Symbol) {
        self.out.push_str(self.types.text(name));
    }

    fn contexts(&mut self, contexts: &[ContextRef]) {
        self.list(contexts, |line, context| line.context(*context));
    }

    fn context(&mut self, context: ContextRef) {
        match context {
            ContextRef::Request => self.out.push_str("req"),
            ContextRef::Def(def) => self.def(def),
        }
    }

    fn errors(&mut self, set: &ErrorSet) {
        self.defs(set.errors());
        if set.any() {
            self.out.push_str(if set.errors().is_empty() {
                "any"
            } else {
                ", any"
            });
        }
    }

    /// The slots that are filled, each on a line of its own that begins with
    /// `start`.
    fn slots(&mut self, start: &str, slots: &Slots) {
        let mut slot = |name: &str, put: &mut dyn FnMut(&mut Self)| {
            put!(self, "{start}{name}: ");
            put(self);
            self.end();
        };
        if let Some(errors) = &slots.errors {
            slot("errors", &mut |line| line.errors(errors));
        }
        for (name, effects) in [
            ("effects", slots.effects),
            ("after_commit", slots.after_commit),
            ("after_response", slots.after_response),
        ] {
            if let Some(effects) = effects {
                slot(name, &mut |line| put!(line, "{effects}"));
            }
        }
        for (name, contexts) in [
            ("policy_contexts", &slots.policy_contexts),
            ("contexts", &slots.contexts),
        ] {
            if let Some(contexts) = contexts {
                slot(name, &mut |line| line.contexts(contexts));
            }
        }
        for (name, tables) in [
            ("tables_read", &slots.tables_read),
            ("tables_written", &slots.tables_written),
        ] {
            if let Some(tables) = tables {
                slot(name, &mut |line| line.defs(tables));
            }
        }
        for (name, known) in [("runs_sql", slots.runs_sql), ("can_wait", slots.can_wait)] {
            if let Some(known) = known {
                slot(name, &mut |line| put!(line, "{known}"));
            }
        }
    }

    // ── Nodes ──────────────────────────────────────────────────────────────

    fn local(&mut self, body: &Body, local: LocalId) {
        self.name(body.locals[local].name);
        put!(self, "#{}", crate::ty::Id::index(local));
    }

    fn locals(&mut self, body: &Body, locals: &[LocalId]) {
        self.list(locals, |line, &local| line.local(body, local));
    }

    fn declared(&mut self, body: &Body, local: LocalId) {
        self.local(body, local);
        self.out.push_str(": ");
        self.ty(body.locals[local].ty);
    }

    fn value(&mut self, value: &Value) {
        match value {
            Value::Bool(value) => put!(self, "{value}"),
            Value::Int(value) => put!(self, "{value}"),
            Value::Decimal(units) => {
                let _ = decimal(*units, &mut self.out);
            }
            Value::Float(value) => put!(self, "{:?}f", value.get()),
            Value::Duration(micros) => put!(self, "{micros}us"),
            Value::Text(text) => put!(self, "{text:?}"),
            Value::Null => self.out.push_str("null"),
        }
    }

    fn literal(&mut self, literal: &Literal) {
        put!(self, "{:?} `{}`", literal.kind, escape(&literal.text));
        if let Some(value) = &literal.value {
            self.out.push_str(" = ");
            self.value(value);
        }
    }

    fn pat_literal(&mut self, literal: &PatLiteral) {
        self.out.push_str(if literal.negative { "-" } else { "" });
        self.literal(&literal.literal);
    }

    fn text(&mut self, text: &Text) {
        put!(self, "`{}`", escape(&text.text));
        if let Some(value) = &text.value {
            put!(self, " = {value:?}");
        }
    }

    fn children(&mut self, children: &[Child]) {
        self.list(children, |line, child| match child {
            Child::Text(text) => line.text(text),
            Child::Raw(text) => {
                line.out.push_str("raw ");
                line.text(text);
            }
            Child::Comment(text) => {
                line.out.push_str("comment ");
                line.text(text);
            }
            Child::Hole(_) => line.out.push_str("hole"),
            Child::Markup(_) => line.out.push_str("markup"),
        });
    }

    fn arg(&mut self, arg: &Arg) {
        match arg.param {
            ArgParam::Param(n) => put!(self, "{n}"),
            ArgParam::JobParam(n) => put!(self, "job {n}"),
            ArgParam::Context(context) => {
                self.out.push_str("context ");
                self.context(context);
            }
            ArgParam::Position(n) => put!(self, "at {n}"),
            ArgParam::Label(name) => self.name(name),
        }
        if arg.label.is_some() && !matches!(arg.param, ArgParam::Label(_)) {
            self.out.push_str(" labelled");
        }
        match arg.value {
            ArgValue::Expr(_) => {}
            ArgValue::Type(ty) => {
                self.out.push_str(" = type ");
                self.ty(ty.ty);
            }
            ArgValue::Job { def, .. } => {
                self.out.push_str(" = job ");
                self.def(def);
            }
        }
    }

    fn args(&mut self, args: &[Arg]) {
        self.out.push('(');
        self.list(args, Self::arg);
        self.out.push(')');
    }

    fn call(&mut self, call: &Call) {
        self.out.push_str(match call.form {
            CallForm::Plain => "Plain ",
            CallForm::Dot => "Dot ",
            CallForm::Bare => "Bare ",
            CallForm::Tag { close: _ } => "Tag ",
        });
        match &call.callee {
            Callee::Function { def, type_args } => {
                self.out.push_str("function ");
                self.def(*def);
                self.tys(type_args);
            }
            Callee::Job(def) => {
                self.out.push_str("job ");
                self.def(*def);
            }
            Callee::Library {
                entry,
                type_args,
                job,
                choices,
            } => {
                self.out.push_str("library ");
                self.entry(*entry);
                self.tys(type_args);
                if let Some(job) = job {
                    self.out.push_str(" job ");
                    self.def(job.def);
                    if !job.defaults.is_empty() {
                        put!(self, " defaults {:?}", job.defaults);
                    }
                }
                for (param, ty) in choices {
                    put!(self, " choice {param} = ");
                    self.ty(*ty);
                }
            }
            Callee::ClientFn(def) => {
                self.out.push_str("client ");
                self.def(*def);
            }
            Callee::Value(_) => self.out.push_str("value"),
            Callee::Record(ty) => {
                self.out.push_str("record ");
                self.ty(*ty);
            }
            Callee::Case(case) => put!(self, "case {case}"),
            Callee::Error(def) => {
                self.out.push_str("error ");
                self.def(*def);
            }
            Callee::Convert => self.out.push_str("convert"),
            Callee::Parse(ty) => {
                self.out.push_str("parse ");
                self.ty(*ty);
            }
            Callee::Cases(ty) => {
                self.out.push_str("cases ");
                self.ty(*ty);
            }
        }
        self.out.push(' ');
        self.args(&call.args);
        if !call.defaults.is_empty() {
            put!(self, " defaults {:?}", call.defaults);
        }
    }

    fn place(&mut self, body: &Body, place: &Place) {
        match &place.root {
            PlaceRoot::Local(local) => self.local(body, *local),
            PlaceRoot::Error(_) => self.out.push_str("<error>"),
        }
        self.out.push_str(": ");
        self.ty(place.root_ty);
        for step in &place.steps {
            match &step.kind {
                StepKind::Field(name) => {
                    self.out.push_str(" .");
                    self.name(*name);
                }
                StepKind::Index(_) => self.out.push_str(" [_]"),
                StepKind::Error(_) => self.out.push_str(" <error>"),
            }
            self.out.push_str(": ");
            self.ty(step.ty);
        }
    }

    fn arms(&mut self, arms: &[super::Arm]) {
        self.out.push('[');
        self.list(arms, |line, arm| {
            line.out.push_str(if arm.guard.is_some() {
                "pattern if => value"
            } else {
                "pattern => value"
            });
        });
        self.out.push(']');
    }

    #[expect(clippy::too_many_lines, reason = "one arm for each kind of expression")]
    fn expr(&mut self, body: &Body, kind: &ExprKind) {
        let dots = |range: &Range| if range.inclusive { ".." } else { "..<" };
        match kind {
            ExprKind::Literal(literal) => {
                self.out.push_str("Literal ");
                self.literal(literal);
            }
            ExprKind::Template(template) => {
                put!(self, "Template {:?} [", template.kind);
                self.list(&template.parts, |line, part| match part {
                    TemplatePart::Text(text) => line.text(text),
                    TemplatePart::Hole(_) => line.out.push_str("hole"),
                });
                self.out.push(']');
            }
            ExprKind::Local(local) => {
                self.out.push_str("Local ");
                self.local(body, *local);
            }
            ExprKind::Name(name) => {
                self.out.push_str("Name ");
                match name {
                    NameRef::Function { def, type_args } => {
                        self.out.push_str("function ");
                        self.def(*def);
                        self.tys(type_args);
                    }
                    NameRef::Entry { entry, type_args } => {
                        self.out.push_str("library ");
                        self.entry(*entry);
                        self.tys(type_args);
                    }
                    NameRef::ClientFn(def) => {
                        self.out.push_str("client ");
                        self.def(*def);
                    }
                    NameRef::Let(def) => {
                        self.out.push_str("let ");
                        self.def(*def);
                    }
                    NameRef::Context(context) => {
                        self.out.push_str("context ");
                        self.context(*context);
                    }
                    NameRef::Table(def) => {
                        self.out.push_str("table ");
                        self.def(*def);
                    }
                    NameRef::Case(case) => put!(self, "case {case}"),
                }
            }
            ExprKind::OwnField(name) => {
                self.out.push_str("OwnField ");
                self.name(*name);
            }
            ExprKind::Unary { op, operand: _ } => put!(self, "Unary {op:?}"),
            ExprKind::Binary {
                op,
                left: _,
                right: _,
            } => put!(self, "Binary {op:?}"),
            ExprKind::Logic {
                op,
                left: _,
                right: _,
            } => put!(self, "Logic {op:?}"),
            ExprKind::In { value: _, within } => match within {
                Within::Values(_) => self.out.push_str("In values"),
                Within::Range(range) => put!(self, "In range {}", dots(range)),
            },
            ExprKind::Is { value: _, pat: _ } => self.out.push_str("Is"),
            ExprKind::Throw(_) => self.out.push_str("Throw"),
            ExprKind::Field { subject: _, name } => {
                self.out.push_str("Field ");
                self.name(*name);
            }
            ExprKind::Safe {
                subject: _,
                receiver,
                access: _,
            } => {
                self.out.push_str("Safe ");
                self.declared(body, *receiver);
            }
            ExprKind::Index { subject: _, at } => match at {
                At::One(_) => self.out.push_str("Index one"),
                At::Range(range) => put!(self, "Index range {}", dots(range)),
            },
            ExprKind::Call(call) => {
                self.out.push_str("Call ");
                self.call(call);
            }
            ExprKind::Update { place, call } => {
                self.out.push_str("Update [");
                self.place(body, place);
                self.out.push_str("] ");
                self.call(call);
            }
            ExprKind::Operation {
                subject,
                name,
                args,
                it,
            } => {
                self.out.push_str("Operation ");
                match subject {
                    Subject::Table { def, span: _ } => {
                        self.out.push_str("table ");
                        self.def(*def);
                    }
                    Subject::Value(_) => self.out.push_str("value"),
                    Subject::Markup => self.out.push_str("markup"),
                }
                self.out.push_str(" .");
                self.name(name.symbol);
                self.out.push(' ');
                self.args(args);
                if let Some(it) = it {
                    self.out.push_str(" over ");
                    self.declared(body, *it);
                }
            }
            ExprKind::Relation { subject: _, name } => {
                self.out.push_str("Relation ");
                self.name(*name);
            }
            ExprKind::Project {
                subject: _,
                it,
                entries,
            } => {
                self.out.push_str("Project ");
                self.declared(body, *it);
                self.out.push_str(" [");
                self.list(entries, |line, entry| match entry {
                    ProjectEntry::Field { name, value: _ } => line.name(name.symbol),
                    ProjectEntry::Spread(ty) => {
                        line.out.push_str("...");
                        line.ty(ty.ty);
                    }
                });
                self.out.push(']');
            }
            ExprKind::Record { entries, defaults } => {
                self.out.push_str("Record [");
                self.list(entries, |line, entry| match entry {
                    RecordEntry::Field { name, value: _ } => line.name(name.symbol),
                    RecordEntry::Spread(_) => line.out.push_str("..."),
                });
                self.out.push(']');
                if !defaults.is_empty() {
                    put!(self, " defaults {defaults:?}");
                }
            }
            ExprKind::List(items) => put!(self, "List {}", items.len()),
            ExprKind::Map(entries) => put!(self, "Map {}", entries.len()),
            ExprKind::Block(block) => {
                let value = if block.value.is_some() {
                    "value"
                } else {
                    "no value"
                };
                put!(self, "Block {} {value}", block.stmts.len());
            }
            ExprKind::If {
                cond: _,
                then: _,
                otherwise,
            } => {
                self.out
                    .push_str(if otherwise.is_some() { "If else" } else { "If" });
            }
            ExprKind::Match { subject: _, arms } => {
                self.out.push_str("Match ");
                self.arms(arms);
            }
            ExprKind::Catch {
                operand: _,
                handler,
            } => match handler {
                Handler::All { error, body: _ } => {
                    self.out.push_str("Catch all");
                    if let Some(error) = error {
                        self.out.push(' ');
                        self.declared(body, *error);
                    }
                }
                Handler::Arms(arms) => {
                    self.out.push_str("Catch ");
                    self.arms(arms);
                }
            },
            ExprKind::For {
                over,
                names,
                body: _,
                yields,
            } => {
                self.out.push_str("For ");
                self.list(names, |line, &name| line.declared(body, name));
                match over {
                    Over::List(_) => self.out.push_str(" over list"),
                    Over::Map(_) => self.out.push_str(" over map"),
                    Over::Range(range) => put!(self, " over range {}", dots(range)),
                    Over::Stream(_) => self.out.push_str(" over stream"),
                    Over::Query(_) => self.out.push_str(" over query"),
                }
                self.out.push_str(if *yields { " yields" } else { "" });
            }
            ExprKind::Lambda(_) => self.out.push_str("Lambda"),
            ExprKind::Element(element) => {
                self.out.push_str("Element ");
                self.name(element.name.symbol);
                self.out.push_str(" [");
                self.list(&element.attrs, |line, attr| {
                    line.name(attr.name.symbol);
                    line.out
                        .push_str(if attr.value.is_some() { "=" } else { "" });
                });
                self.out.push_str("] [");
                self.children(&element.children);
                self.out.push(']');
            }
            ExprKind::Fragment(children) => {
                self.out.push_str("Fragment [");
                self.children(children);
                self.out.push(']');
            }
            ExprKind::Convert {
                operand: _,
                conversion,
            } => {
                self.out.push_str("Convert ");
                match conversion {
                    Conversion::Nullable => self.out.push_str("3 nullable"),
                    Conversion::IntToDecimal => self.out.push_str("4 int to decimal"),
                    Conversion::RowToId => self.out.push_str("5 row to id"),
                    Conversion::Unrefine => self.out.push_str("6 unrefine"),
                    Conversion::Refine { proved } => {
                        let how = if *proved { "proved" } else { "checked" };
                        put!(self, "7 refine {how}");
                    }
                    Conversion::Record { dropped, filled } => {
                        self.out.push_str("8 record drops [");
                        self.list(dropped, |line, &name| line.name(name));
                        self.out.push_str("] fills [");
                        self.list(filled, |line, &name| line.name(name));
                        self.out.push(']');
                    }
                    Conversion::ToError => self.out.push_str("9 to Error"),
                    Conversion::Discard => self.out.push_str("10 discard"),
                }
            }
            ExprKind::Narrow(_) => self.out.push_str("Narrow"),
            ExprKind::ResultConversion(conversion) => {
                put!(self, "ResultConversion {:?}", conversion.row);
                if conversion.operand.is_none() {
                    self.out.push_str(" without operand");
                }
                if let Some(effects) = conversion.effects {
                    put!(self, " effects {effects}");
                }
                if let Some(can_wait) = conversion.can_wait {
                    put!(self, " can_wait {can_wait}");
                }
            }
            ExprKind::Link { literal: _, target } => match target {
                LinkTarget::Route(def) => {
                    self.out.push_str("Link route ");
                    self.def(*def);
                }
                LinkTarget::Asset(path) => put!(self, "Link asset `{path}`"),
            },
            ExprKind::Error(parts) => put!(self, "Error {}", parts.len()),
        }
    }

    fn written(&mut self, ty: Option<crate::ty::TypeRef>) {
        if let Some(ty) = ty {
            self.out.push_str(" written ");
            self.ty(ty.ty);
        }
    }

    fn stmt(&mut self, body: &Body, kind: &StmtKind) {
        match kind {
            StmtKind::Let {
                pat: _,
                ty,
                value: _,
            } => {
                self.out.push_str("Let");
                self.written(*ty);
            }
            StmtKind::Var {
                local,
                ty,
                value: _,
            } => {
                self.out.push_str("Var ");
                self.declared(body, *local);
                self.written(*ty);
            }
            StmtKind::Assign {
                place,
                op,
                value: _,
            } => {
                self.out.push_str("Assign ");
                if let Some(op) = op {
                    put!(self, "{op:?} ");
                }
                self.out.push('[');
                self.place(body, place);
                self.out.push(']');
            }
            StmtKind::While { cond: _, body: _ } => self.out.push_str("While"),
            StmtKind::Return(value) => {
                self.out.push_str(if value.is_some() {
                    "Return value"
                } else {
                    "Return"
                });
            }
            StmtKind::Break => self.out.push_str("Break"),
            StmtKind::Continue => self.out.push_str("Continue"),
            StmtKind::Require { cond: _, otherwise } => self.out.push_str(match otherwise {
                Otherwise::Bare => "Require bare",
                Otherwise::Error(_) => "Require else error",
                Otherwise::Message(_) => "Require else message",
            }),
            StmtKind::Defer(_) => self.out.push_str("Defer"),
            StmtKind::Parallel(branches) => {
                self.out.push_str("Parallel [");
                self.list(branches, |line, branch| {
                    line.out.push_str(if branch.pat.is_some() {
                        "pattern = branch"
                    } else {
                        "branch"
                    });
                    line.written(branch.ty);
                });
                self.out.push(']');
            }
            StmtKind::Expr(_) => self.out.push_str("Expr"),
        }
    }

    fn field_pats(&mut self, fields: &[FieldPat]) {
        self.out.push_str(" [");
        self.list(fields, |line, field| line.name(field.name.symbol));
        self.out.push(']');
    }

    fn pat(&mut self, body: &Body, kind: &PatKind) {
        self.out.push_str("Pattern ");
        match kind {
            PatKind::Wildcard => self.out.push('_'),
            PatKind::Bind(local) => {
                self.out.push_str("Bind ");
                self.local(body, *local);
            }
            PatKind::Literal(literal) => {
                self.out.push_str("Literal ");
                self.pat_literal(literal);
            }
            PatKind::Range {
                low,
                high,
                inclusive,
            } => {
                self.out.push_str("Range ");
                self.pat_literal(low);
                self.out.push_str(if *inclusive { " .. " } else { " ..< " });
                self.pat_literal(high);
            }
            PatKind::Case {
                case,
                name: _,
                fields,
            } => {
                put!(self, "Case {case}");
                self.field_pats(fields);
            }
            PatKind::ErrorType {
                error,
                name: _,
                fields,
            } => {
                self.out.push_str("ErrorType ");
                self.def(*error);
                self.field_pats(fields);
            }
            PatKind::Record(fields) => {
                self.out.push_str("Record");
                self.field_pats(fields);
            }
            PatKind::List { items, rest } => {
                put!(self, "List {}", items.len());
                match rest {
                    Some(super::Rest {
                        local: Some(local), ..
                    }) => {
                        self.out.push_str(" rest ");
                        self.declared(body, *local);
                    }
                    Some(_) => self.out.push_str(" rest"),
                    None => {}
                }
            }
            PatKind::Or(items) => put!(self, "Or {}", items.len()),
            PatKind::Error(parts) => put!(self, "Error {}", parts.len()),
        }
    }

    fn uses(&mut self, uses: &[Use]) {
        for item in uses {
            self.out.push_str("use ");
            match item.target {
                UseTarget::Def(def) => self.def(def),
                UseTarget::Entry(entry) => self.entry(entry),
            }
            put!(self, " {:?}", item.how);
            if let Some(lambda) = item.lambda {
                put!(self, " in lambda {}", crate::ty::Id::index(lambda));
            }
            self.end();
        }
    }

    fn body(&mut self, body: &Body) {
        put!(self, "body {:?} ", body.kind);
        match body.owner {
            BodyOwner::Def(def) => self.def(def),
            BodyOwner::Site(site) => self.site(site),
            BodyOwner::EntryDefault { entry, param } => {
                self.entry(entry);
                put!(self, " parameter {param}");
            }
        }
        self.tys(&body.type_args);
        self.out.push_str(" (");
        self.list(&body.params, |line, &param| line.declared(body, param));
        self.out.push_str("): ");
        self.ty(body.result);
        self.end();
        self.slots("slot ", &body.slots);
        for (id, local) in body.locals.iter() {
            self.out.push_str("local ");
            self.declared(body, id);
            put!(self, " {}", origin(local.origin));
            self.out.push_str(if local.written.is_some() {
                " written"
            } else {
                ""
            });
            self.end();
        }
        self.uses(&body.uses);
        let mut walk = body.walk();
        while let Some(event) = walk.next() {
            let WalkEvent::Enter(node) = event else {
                continue;
            };
            put!(self, "{} ", walk.depth());
            match node {
                Node::Expr(id) => {
                    let expr = &body.exprs[id];
                    self.expr(body, &expr.kind);
                    self.out.push_str(" : ");
                    self.ty(expr.ty);
                }
                Node::Stmt(id) => self.stmt(body, &body.stmts[id].kind),
                Node::Pat(id) => {
                    let pat = &body.pats[id];
                    self.pat(body, &pat.kind);
                    self.out.push_str(" : ");
                    self.ty(pat.ty);
                }
                Node::Lambda(id) => {
                    let lambda = &body.lambdas[id];
                    put!(self, "Lambda {} (", crate::ty::Id::index(id));
                    self.list(&lambda.params, |line, &param| line.declared(body, param));
                    self.out.push_str("): ");
                    self.ty(lambda.result);
                    if !lambda.captures.is_empty() {
                        self.out.push_str(" captures ");
                        self.locals(body, &lambda.captures);
                    }
                    let mut slots = Line {
                        types: self.types,
                        out: String::new(),
                    };
                    slots.slots("", &lambda.slots);
                    for slot in slots.out.lines() {
                        put!(self, "; {slot}");
                    }
                }
            }
            self.end();
        }
    }

    // ── Headers ────────────────────────────────────────────────────────────

    fn signature(&mut self, signature: &Signature) {
        if !signature.type_params.is_empty() {
            self.out.push('<');
            self.list(&signature.type_params, |line, param| {
                line.name(param.name.symbol);
                if let Some(bound) = param.bound {
                    put!(line, ": {}", bound.name());
                }
            });
            self.out.push('>');
        }
        self.out.push('(');
        self.list(&signature.params, |line, param| {
            line.name(param.name.symbol);
            match &param.form {
                ParamForm::Value(ty) => {
                    line.out.push_str(": ");
                    line.ty(*ty);
                }
                ParamForm::Choice(members) => {
                    line.out.push_str(": one of ");
                    line.list(members, |line, &ty| line.ty(ty));
                }
                ParamForm::Updated(ty) => {
                    line.out.push_str(": var ");
                    line.ty(*ty);
                }
                ParamForm::Type(n) => put!(line, ": type argument {n}"),
                ParamForm::Job => line.out.push_str(": job"),
                ParamForm::JobRest => line.out.push_str(": ...job"),
                ParamForm::ContextRest => line.out.push_str(": ...context"),
            }
            match param.default {
                ParamDefault::None => {}
                ParamDefault::Site(site) => {
                    line.out.push_str(" = ");
                    line.site(site);
                }
                ParamDefault::Entry => line.out.push_str(" = default"),
            }
        });
        self.out.push(')');
        match signature.result {
            crate::ty::ResultType::Written(ty) => {
                self.out.push_str(" -> ");
                self.ty(ty.ty);
            }
            crate::ty::ResultType::Inferred(Some(ty)) => {
                self.out.push_str(" -> inferred ");
                self.ty(ty);
            }
            crate::ty::ResultType::Inferred(None) => self.out.push_str(" -> not inferred"),
        }
    }

    fn path(&mut self, path: &RoutePath) {
        self.out.push('"');
        for segment in &path.segments {
            self.out.push('/');
            match segment {
                Segment::Literal { text, span: _ } => self.out.push_str(text),
                Segment::Param { name, field } => {
                    self.out.push('{');
                    self.name(name.symbol);
                    if let Some(field) = field {
                        self.out.push('.');
                        self.name(field.symbol);
                    }
                    self.out.push('}');
                }
                Segment::Rest(name) => {
                    self.out.push('{');
                    self.name(name.symbol);
                    self.out.push_str("...}");
                }
            }
        }
        if path.segments.is_empty() {
            self.out.push('/');
        }
        self.out.push('"');
    }

    fn origin(&mut self, origin: Option<Origin>) {
        match origin {
            None => {}
            Some(Origin::PathRow(Some(field))) => {
                self.out.push_str(" from PathRow by ");
                self.name(field);
            }
            Some(Origin::PathRow(None)) => self.out.push_str(" from PathRow"),
            Some(origin) => put!(self, " from {origin:?}"),
        }
    }

    fn options(&mut self, options: &[OptionDecl]) {
        if !options.is_empty() {
            self.out.push_str(" with ");
            self.list(options, |line, option| line.site(option.site));
        }
    }

    fn target(&mut self, target: Target) {
        match target {
            Target::Def(def) => self.def(def),
            Target::Entry(entry) => self.entry(entry),
            Target::Error => self.out.push_str("<error>"),
        }
    }

    fn handler(&mut self, handler: Option<&HeaderRef>) {
        if let Some(handler) = handler {
            self.out.push_str(" => ");
            self.target(handler.target);
        }
    }

    fn part(&mut self, part: &HeaderPart) {
        put!(self, "part {:?}", part.kind);
        if let Some(name) = part.name {
            self.out.push(' ');
            self.name(name.symbol);
        }
        self.written(part.ty);
        self.end();
    }

    fn fields(&mut self, ty: Ty) {
        self.ty(ty);
        self.end();
    }

    fn contents(&mut self, def: DefId) {
        let Some(contents) = self.types.contents(def) else {
            return;
        };
        let invariants = match contents {
            Contents::Record(record) => {
                self.out.push_str("record ");
                self.fields(record.fields);
                &record.invariants[..]
            }
            Contents::Alias(ty) => {
                self.out.push_str("alias ");
                self.fields(*ty);
                &[]
            }
            Contents::Enum(cases) => {
                for case in cases {
                    self.out.push_str("case ");
                    self.name(case.name);
                    self.out.push(' ');
                    self.fields(case.payload);
                }
                &[]
            }
            Contents::Error(error) => {
                put!(self, "error {} ", error.status);
                self.fields(error.fields);
                &[]
            }
            Contents::Opaque(opaque) => {
                put!(self, "opaque {:?}", opaque.kind);
                self.out
                    .push_str(if opaque.encodable { " encodable " } else { " " });
                match opaque.fields {
                    Some(ty) => self.fields(ty),
                    None => self.end(),
                }
                &[]
            }
            Contents::Table(table) => {
                self.table(table);
                &table.invariants[..]
            }
        };
        for line in invariants {
            self.out.push_str("invariant ");
            self.site(line.site);
            put!(self, " {:?}", line.message);
            self.end();
        }
    }

    fn table(&mut self, table: &crate::ty::TableDecl) {
        let stored = |line: &mut Self, name: Option<ryo_base::Symbol>| {
            if let Some(name) = name {
                put!(line, " as {:?}", line.types.text(name));
            }
        };
        self.out.push_str("table key ");
        match table.key {
            TableKey::Generated => self.out.push_str("generated"),
            TableKey::Column(n) => self.name(table.columns[n as usize].name),
        }
        stored(self, table.stored_name);
        self.end();
        for column in &table.columns {
            self.out.push_str("column ");
            self.name(column.name);
            self.out.push_str(": ");
            self.ty(column.ty);
            if let ColumnKind::ToOne { target, cascade } = column.kind {
                self.out.push_str(" to one ");
                self.def(target);
                self.out.push_str(if cascade { " cascade" } else { "" });
            }
            if let Some(default) = column.default {
                self.out.push_str(" = ");
                self.site(default);
            }
            self.out
                .push_str(if column.unique { " unique" } else { "" });
            stored(self, column.stored_name);
            self.end();
        }
        for many in &table.many {
            self.out.push_str("relation ");
            self.name(many.name);
            self.out.push_str(" to many ");
            self.def(many.target);
            self.out.push_str(" via ");
            match many.via {
                Via::Field(name) => self.name(name),
                Via::Table { table, near, far } => {
                    self.def(table);
                    self.out.push('.');
                    self.name(near);
                    self.out.push_str(" and ");
                    self.name(far);
                }
            }
            self.end();
        }
        for (what, lists) in [("unique", &table.uniques), ("index", &table.indexes)] {
            for list in lists {
                put!(self, "{what} ");
                self.list(list, |line, &n| line.name(table.columns[n as usize].name));
                self.end();
            }
        }
        for policy in &table.policies {
            put!(self, "policy {:?} ", policy.action);
            self.site(policy.site);
            self.end();
        }
    }
}

fn origin(origin: LocalOrigin) -> String {
    match origin {
        LocalOrigin::Param(n) => format!("parameter {n}"),
        LocalOrigin::Earlier(n) => format!("earlier parameter {n}"),
        LocalOrigin::Lambda(n) => format!("lambda parameter {n}"),
        LocalOrigin::It(role) => format!("it {role:?}"),
        LocalOrigin::Let
        | LocalOrigin::Var
        | LocalOrigin::For
        | LocalOrigin::Pattern
        | LocalOrigin::Catch
        | LocalOrigin::Receiver => format!("{origin:?}").to_lowercase(),
    }
}

/// A text on one line.
fn escape(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
}

impl Body {
    /// The printed form of the body: its header, the slots that are filled,
    /// its locals, what it names, and its nodes.
    ///
    /// # Panics
    ///
    /// If `types` is not the table the body was built with.
    #[must_use]
    pub fn print(&self, types: &Types) -> String {
        let mut line = Line {
            types,
            out: String::new(),
        };
        line.body(self);
        line.out
    }
}

impl Program {
    /// The printed form of one body.
    ///
    /// # Panics
    ///
    /// If the id is of another program.
    #[must_use]
    pub fn print_body(&self, id: BodyId) -> String {
        self.bodies[id].print(&self.types)
    }

    /// The printed form of the whole program: packages and modules, the
    /// library entries it uses, its definitions with their headers, and its
    /// bodies.
    #[must_use]
    pub fn print(&self) -> String {
        let mut line = Line {
            types: &self.types,
            out: String::new(),
        };
        for (_, package) in self.packages.iter() {
            line.out.push_str("package ");
            line.name(package.name);
            put!(line, " edition {}", package.edition);
            line.end();
            for &module in &package.modules {
                let module = &self.modules[module];
                put!(line, "module `{}`", module.path);
                for file in &module.files {
                    put!(line, " {}", file.name);
                }
                line.end();
            }
        }
        for (entry, known) in &self.library {
            line.out.push_str("entry ");
            line.entry(*entry);
            line.out.push(' ');
            line.signature(&known.signature);
            match known.implementation {
                Implementation::Native => line.out.push_str(" native"),
                Implementation::Prelude { function: None } => {
                    line.out.push_str(" prelude without body");
                }
                Implementation::Prelude {
                    function: Some(def),
                } => {
                    line.out.push_str(" prelude ");
                    line.def(def);
                }
            }
            line.end();
        }
        for id in self.defs.ids() {
            self.print_def(id, &mut line);
        }
        for (_, body) in self.bodies.iter() {
            line.end();
            line.body(body);
        }
        line.out
    }

    fn print_def(&self, id: DefId, line: &mut Line<'_>) {
        let def = &self.defs[id];
        line.out.push_str("def ");
        line.def(id);
        if !matches!(def.parent, Parent::Library(_)) {
            put!(line, " {:?}", def.visibility);
        }
        line.out.push(' ');
        let mut parts = None;
        match &def.kind {
            DefKind::Use(decl) => {
                line.out.push_str("Use ");
                match decl.module {
                    UseModule::Module(module) => {
                        let module = &self.modules[module];
                        line.name(self.packages[module.package].name);
                        put!(line, " `{}`", module.path);
                    }
                    UseModule::Library(path) => {
                        line.out.push_str("library ");
                        line.name(path);
                    }
                    UseModule::Error => line.out.push_str("<error>"),
                }
                if let Some(names) = &decl.names {
                    line.out.push_str(" [");
                    line.list(names, |line, name| line.target(name.target));
                    line.out.push(']');
                }
            }
            DefKind::Let(decl) => {
                line.out.push_str("Let");
                line.written(decl.written);
                if let Some(ty) = decl.ty {
                    line.out.push_str(" : ");
                    line.ty(ty);
                }
                if let Some(order) = decl.order {
                    put!(line, " order {order}");
                }
            }
            DefKind::Function(decl) => {
                line.out.push_str(if decl.component {
                    "Component"
                } else {
                    "Function"
                });
                line.signature(&decl.signature);
            }
            DefKind::Type(decl) => parts = Some(("Type", &decl.parts)),
            DefKind::Enum(decl) => parts = Some(("Enum", &decl.parts)),
            DefKind::Error(decl) => parts = Some(("Error", &decl.parts)),
            DefKind::Table(decl) => parts = Some(("Table", &decl.parts)),
            DefKind::Opaque(decl) => parts = Some(("Opaque", &decl.parts)),
            DefKind::Route(route) => {
                put!(line, "Route {:?} ", route.verb);
                line.path(&route.path);
                line.out.push_str(" (");
                line.list(&route.params, |line, param| {
                    line.name(param.name.symbol);
                    line.out.push_str(": ");
                    line.ty(param.ty.ty);
                    if let Some(scope) = param.scope {
                        line.out.push_str(" in ");
                        line.site(scope);
                    }
                    if let Some(default) = param.default {
                        line.out.push_str(" = ");
                        line.site(default);
                    }
                    line.origin(param.origin);
                });
                line.out.push(')');
                line.options(&route.options);
                line.handler(route.handler.as_ref());
            }
            DefKind::Group(group) => {
                line.out.push_str("Group");
                if let Some(path) = &group.path {
                    line.out.push(' ');
                    line.path(path);
                }
                line.options(&group.options);
                line.out.push_str(" [");
                line.list(&group.members, |line, member| match member {
                    GroupMember::Def(def) => line.def(*def),
                    GroupMember::Guard(site) => line.site(*site),
                });
                line.out.push(']');
            }
            DefKind::Context(context) => {
                line.out.push_str("Context: ");
                line.ty(context.ty.ty);
            }
            DefKind::Job(job) => {
                line.out.push_str("Job");
                line.signature(&job.signature);
                line.options(&job.options);
            }
            DefKind::On(on) => {
                line.out.push_str("On ");
                line.target(on.event.target);
                if let Some(param) = on.param {
                    line.out.push_str(" (");
                    line.name(param.symbol);
                    line.out.push(')');
                }
                line.options(&on.options);
                line.handler(on.handler.as_ref());
            }
            DefKind::Client(client) => {
                line.out.push_str("Client");
                line.options(&client.options);
                line.out.push_str(" [");
                line.defs(&client.functions);
                line.out.push(']');
            }
            DefKind::ClientFn(decl) => {
                put!(line, "ClientFn {:?} ", decl.verb);
                line.path(&decl.path);
                line.out.push(' ');
                line.signature(&decl.signature);
                for (n, origin) in decl.origins.iter().enumerate() {
                    if origin.is_some() {
                        put!(line, " {n}");
                        line.origin(*origin);
                    }
                }
                line.options(&decl.options);
                if let Some(errors) = &decl.errors {
                    line.out.push_str(" errors: ");
                    line.errors(errors);
                }
                if let Some(effects) = decl.effects {
                    put!(line, " effects: {effects}");
                }
            }
            DefKind::Test(test) => put!(line, "Test {:?}", test.title),
        }
        if let Some((kind, parts)) = parts {
            line.out.push_str(kind);
            if self.types.decl_kind(id).is_some() {
                let params = self.types.decl_params(id);
                if !params.is_empty() {
                    line.out.push('<');
                    line.list(params, |line, &name| line.name(name));
                    line.out.push('>');
                }
                line.out.push_str(if self.types.is_recursive(id) {
                    " recursive"
                } else {
                    ""
                });
            }
            line.end();
            line.contents(id);
            parts.iter().for_each(|part| line.part(part));
        } else {
            line.end();
        }
    }
}
