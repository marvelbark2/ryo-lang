//! The walk that maps every definition, type, site, name and span of a body or
//! a header to another one.
//!
//! No pattern here has `..`: a field that is added to the model does not
//! compile until this walk says what becomes of it.

use super::ModuleId;
use super::body::{Body, BodyOwner, ContextRef, ErrorSet, Lambda, Local, Slots, Use, UseTarget};
use super::decl::{
    ClientDecl, ClientFnDecl, ContextDecl, Def, DefKind, FunctionDecl, GroupDecl, GroupMember,
    HeaderPart, HeaderRef, Implementation, JobDecl, LetDecl, LibraryEntry, Mention, OnDecl,
    OptionDecl, Origin, Parent, PartKind, RouteDecl, RouteParam, RoutePath, Segment, Site,
    SiteKind, Target, TestDecl, TypeDecl, UseDecl, UseModule,
};
use super::node::{
    Arg, ArgParam, ArgValue, Arm, Attr, Block, Branch, Call, CallForm, Callee, Child, Conversion,
    Element, Expr, ExprKind, FieldPat, GivenJob, Handler, LinkTarget, Literal, NameRef, Pat,
    PatKind, PatLiteral, Place, PlaceStep, ProjectEntry, RecordEntry, Rest, ResultConversion,
    StepKind, Stmt, StmtKind, Subject, Template, TemplatePart, Text,
};
use crate::ty::{
    CaseDecl, Column, ColumnKind, Contents, DefId, ErrorDecl, Id, Invariant, LibraryPart, MapIds,
    Name, OpaqueDecl, Param, ParamDefault, ParamForm, Policy, RecordDecl, ResultType, Signature,
    TableDecl, TableKey, ToMany, Ty, TypeParamDecl, TypeRef, Types, Via,
};

type Map<'m> = &'m mut dyn MapIds;

/// [Expands](Types::expand) every type that the walk comes to and leaves all
/// ids as they are. So whoever reads a program can read each type that a node,
/// a local or a header has, and what it leads to, without a thought of
/// declarations that grow.
pub(super) struct Expand<'t>(pub &'t mut Types);

impl MapIds for Expand<'_> {
    fn ty(&mut self, ty: Ty) -> Ty {
        // One that the table lacks is for the verifier to refuse.
        if ty.index() < self.0.len() {
            self.0.expand(ty);
        }
        ty
    }
}

impl Body {
    /// Maps every id in the body that is not of the body itself: definitions,
    /// sites, types, names and spans. Its own ids stay, so whatever was noted
    /// under them stays true.
    ///
    /// With [`Merge`](crate::ty::Merge) as the map, this moves a body that
    /// was checked in another program, or by another thread, into this one.
    pub fn map_ids(&mut self, map: &mut dyn MapIds) {
        let Body {
            owner,
            type_args,
            kind: _,
            result,
            span,
            params: _,
            root: _,
            slots,
            exprs,
            stmts,
            pats,
            locals,
            lambdas,
            uses,
            mentions: names,
            detached: _,
            dropped: _,
        } = self;
        *owner = match *owner {
            BodyOwner::Def(def) => BodyOwner::Def(map.def(def)),
            BodyOwner::Site(site) => BodyOwner::Site(map.site(site)),
            BodyOwner::EntryDefault { entry, param } => BodyOwner::EntryDefault {
                entry: entry.map_ids(map),
                param,
            },
        };
        tys(type_args, map);
        *result = map.ty(*result);
        *span = map.span(*span);
        map_slots(slots, map);
        for (_, local) in locals.iter_mut() {
            let Local {
                name,
                ty,
                span,
                origin: _,
                written,
            } = local;
            *name = map.name(*name);
            *ty = map.ty(*ty);
            *span = map.span(*span);
            if let Some(span) = written {
                *span = map.span(*span);
            }
        }
        for (_, item) in exprs.iter_mut() {
            let Expr { ty, span, kind } = item;
            *ty = map.ty(*ty);
            *span = map.span(*span);
            expr(kind, map);
        }
        for (_, item) in stmts.iter_mut() {
            let Stmt { span, kind } = item;
            *span = map.span(*span);
            stmt(kind, map);
        }
        for (_, item) in pats.iter_mut() {
            let Pat { ty, span, kind } = item;
            *ty = map.ty(*ty);
            *span = map.span(*span);
            pat(kind, map);
        }
        for (_, lambda) in lambdas.iter_mut() {
            let Lambda {
                params: _,
                body: _,
                result,
                span,
                captures: _,
                slots,
            } = lambda;
            *result = map.ty(*result);
            *span = map.span(*span);
            map_slots(slots, map);
        }
        mentions(names, map);
        for item in uses {
            let Use {
                target,
                how: _,
                expr: _,
                lambda: _,
            } = item;
            *target = match *target {
                UseTarget::Def(def) => UseTarget::Def(map.def(def)),
                UseTarget::Entry(entry) => UseTarget::Entry(entry.map_ids(map)),
            };
        }
    }
}

fn tys(list: &mut [Ty], map: Map<'_>) {
    for ty in list {
        *ty = map.ty(*ty);
    }
}

fn defs(list: &mut Option<Vec<DefId>>, map: Map<'_>) {
    for def in list.iter_mut().flatten() {
        *def = map.def(*def);
    }
}

fn context(context: ContextRef, map: Map<'_>) -> ContextRef {
    match context {
        ContextRef::Request => ContextRef::Request,
        ContextRef::Def(def) => ContextRef::Def(map.def(def)),
    }
}

fn map_slots(slots: &mut Slots, map: Map<'_>) {
    let Slots {
        errors,
        effects: _,
        after_commit: _,
        after_response: _,
        policy_contexts,
        contexts,
        tables_read,
        tables_written,
        runs_sql: _,
        can_wait: _,
    } = slots;
    if let Some(set) = errors {
        *set = ErrorSet::of(set.errors().iter().map(|&def| map.def(def)), set.any());
    }
    for item in [policy_contexts, contexts].into_iter().flatten().flatten() {
        *item = context(*item, map);
    }
    defs(tables_read, map);
    defs(tables_written, map);
    slots.sort();
}

fn name(name: &mut Name, map: Map<'_>) {
    let Name { symbol, span } = name;
    *symbol = map.name(*symbol);
    *span = map.span(*span);
}

fn type_ref(ty: &mut TypeRef, map: Map<'_>) {
    let TypeRef { ty, span } = ty;
    *ty = map.ty(*ty);
    *span = map.span(*span);
}

fn text(text: &mut Text, map: Map<'_>) {
    let Text {
        text: _,
        value: _,
        span,
    } = text;
    *span = map.span(*span);
}

const fn literal(literal: &Literal) {
    let Literal {
        kind: _,
        text: _,
        value: _,
    } = literal;
}

fn expr(kind: &mut ExprKind, map: Map<'_>) {
    match kind {
        ExprKind::Literal(item) => literal(item),
        ExprKind::Template(Template { kind: _, parts }) => {
            for part in parts {
                match part {
                    TemplatePart::Text(item) => text(item, map),
                    TemplatePart::Hole(_) => {}
                }
            }
        }
        ExprKind::Name(item) => match item {
            NameRef::Function { def, type_args } => {
                *def = map.def(*def);
                tys(type_args, map);
            }
            NameRef::Entry { entry, type_args } => {
                *entry = entry.map_ids(map);
                tys(type_args, map);
            }
            NameRef::ClientFn(def) | NameRef::Let(def) | NameRef::Table(def) => {
                *def = map.def(*def);
            }
            NameRef::Context(item) => *item = context(*item, map),
            NameRef::Case(_) => {}
        },
        ExprKind::OwnField(symbol)
        | ExprKind::Field {
            subject: _,
            name: symbol,
        }
        | ExprKind::Relation {
            subject: _,
            name: symbol,
        } => *symbol = map.name(*symbol),
        ExprKind::Call(item) => call(item, map),
        ExprKind::Update {
            place: item,
            call: made,
        } => {
            place(item, map);
            call(made, map);
        }
        ExprKind::Operation {
            subject,
            name: item,
            args,
            it: _,
        } => {
            match subject {
                Subject::Table { def, span } => {
                    *def = map.def(*def);
                    *span = map.span(*span);
                }
                Subject::Value(_) | Subject::Markup => {}
            }
            name(item, map);
            args.iter_mut().for_each(|item| arg(item, map));
        }
        ExprKind::Project {
            subject: _,
            it: _,
            entries,
        } => {
            for entry in entries {
                match entry {
                    ProjectEntry::Field {
                        name: item,
                        value: _,
                    } => name(item, map),
                    ProjectEntry::Spread(ty) => type_ref(ty, map),
                }
            }
        }
        ExprKind::Record {
            entries,
            defaults: _,
        } => {
            for entry in entries {
                match entry {
                    RecordEntry::Field {
                        name: item,
                        value: _,
                    } => name(item, map),
                    RecordEntry::Spread(_) => {}
                }
            }
        }
        ExprKind::Match { subject: _, arms } => arms.iter_mut().for_each(|item| arm(item, map)),
        ExprKind::Catch {
            operand: _,
            handler,
        } => match handler {
            Handler::All { error: _, body: _ } => {}
            Handler::Arms(arms) => arms.iter_mut().for_each(|item| arm(item, map)),
        },
        ExprKind::Element(Element {
            name: item,
            attrs,
            children,
        }) => {
            name(item, map);
            for Attr {
                name: item,
                value: _,
            } in attrs
            {
                name(item, map);
            }
            children.iter_mut().for_each(|item| child(item, map));
        }
        ExprKind::Fragment(children) => children.iter_mut().for_each(|item| child(item, map)),
        ExprKind::Convert {
            operand: _,
            conversion,
        } => match conversion {
            Conversion::Record { dropped, filled } => {
                for symbol in dropped.iter_mut().chain(filled) {
                    *symbol = map.name(*symbol);
                }
            }
            Conversion::Nullable
            | Conversion::IntToDecimal
            | Conversion::RowToId
            | Conversion::Unrefine
            | Conversion::Refine { proved: _ }
            | Conversion::ToError
            | Conversion::Discard => {}
        },
        ExprKind::Link { literal: _, target } => match target {
            LinkTarget::Route(def) => *def = map.def(*def),
            LinkTarget::Asset(_) => {}
        },
        ExprKind::Block(Block { stmts: _, value: _ })
        | ExprKind::ResultConversion(ResultConversion {
            operand: _,
            row: _,
            effects: _,
            can_wait: _,
        })
        | ExprKind::Local(_)
        | ExprKind::Unary { op: _, operand: _ }
        | ExprKind::Binary {
            op: _,
            left: _,
            right: _,
        }
        | ExprKind::Logic {
            op: _,
            left: _,
            right: _,
        }
        | ExprKind::In {
            value: _,
            within: _,
        }
        | ExprKind::Is { value: _, pat: _ }
        | ExprKind::Throw(_)
        | ExprKind::Safe {
            subject: _,
            receiver: _,
            access: _,
        }
        | ExprKind::Index { subject: _, at: _ }
        | ExprKind::List(_)
        | ExprKind::Map(_)
        | ExprKind::If {
            cond: _,
            then: _,
            otherwise: _,
        }
        | ExprKind::For {
            over: _,
            names: _,
            body: _,
            yields: _,
        }
        | ExprKind::Lambda(_)
        | ExprKind::Narrow(_)
        | ExprKind::Error(_) => {}
    }
}

fn call(call: &mut Call, map: Map<'_>) {
    let Call {
        callee,
        args,
        defaults: _,
        form,
        name,
    } = call;
    *name = map.span(*name);
    match form {
        CallForm::Plain | CallForm::Dot | CallForm::Bare => {}
        CallForm::Tag { close } => {
            if let Some(span) = close {
                *span = map.span(*span);
            }
        }
    }
    match callee {
        Callee::Function { def, type_args } => {
            *def = map.def(*def);
            tys(type_args, map);
        }
        Callee::Job(def) | Callee::ClientFn(def) | Callee::Error(def) => *def = map.def(*def),
        Callee::Library {
            entry,
            type_args,
            job,
            choices,
        } => {
            *entry = entry.map_ids(map);
            tys(type_args, map);
            if let Some(GivenJob { def, defaults: _ }) = job {
                *def = map.def(*def);
            }
            for (_, ty) in choices {
                *ty = map.ty(*ty);
            }
        }
        Callee::Record(ty) | Callee::Parse(ty) | Callee::Cases(ty) => *ty = map.ty(*ty),
        Callee::Value(_) | Callee::Case(_) | Callee::Convert => {}
    }
    args.iter_mut().for_each(|item| arg(item, map));
}

fn arg(arg: &mut Arg, map: Map<'_>) {
    let Arg {
        param,
        label,
        value,
    } = arg;
    match param {
        ArgParam::Context(item) => *item = context(*item, map),
        ArgParam::Label(symbol) => *symbol = map.name(*symbol),
        ArgParam::Param(_) | ArgParam::JobParam(_) | ArgParam::Position(_) => {}
    }
    if let Some(label) = label {
        name(label, map);
    }
    match value {
        ArgValue::Expr(_) => {}
        ArgValue::Type(ty) => type_ref(ty, map),
        ArgValue::Job { def, span } => {
            *def = map.def(*def);
            *span = map.span(*span);
        }
    }
}

fn arm(arm: &mut Arm, map: Map<'_>) {
    let Arm {
        pat: _,
        guard: _,
        body: _,
        span,
    } = arm;
    *span = map.span(*span);
}

fn child(child: &mut Child, map: Map<'_>) {
    match child {
        Child::Text(item) | Child::Raw(item) | Child::Comment(item) => text(item, map),
        Child::Hole(_) | Child::Markup(_) => {}
    }
}

fn place(place: &mut Place, map: Map<'_>) {
    let Place {
        root: _,
        root_ty,
        steps,
        root_span,
        span,
    } = place;
    *root_ty = map.ty(*root_ty);
    *root_span = map.span(*root_span);
    *span = map.span(*span);
    for PlaceStep { kind, ty, span } in steps {
        match kind {
            StepKind::Field(symbol) => *symbol = map.name(*symbol),
            StepKind::Index(_) | StepKind::Error(_) => {}
        }
        *ty = map.ty(*ty);
        *span = map.span(*span);
    }
}

fn stmt(kind: &mut StmtKind, map: Map<'_>) {
    match kind {
        StmtKind::Let {
            pat: _,
            ty,
            value: _,
        }
        | StmtKind::Var {
            local: _,
            ty,
            value: _,
        } => {
            if let Some(ty) = ty {
                type_ref(ty, map);
            }
        }
        StmtKind::Assign {
            place: item,
            op: _,
            value: _,
        } => place(item, map),
        StmtKind::Parallel(branches) => {
            for Branch {
                pat: _,
                ty,
                lambda: _,
                span,
            } in branches
            {
                if let Some(ty) = ty {
                    type_ref(ty, map);
                }
                *span = map.span(*span);
            }
        }
        StmtKind::While { cond: _, body: _ }
        | StmtKind::Return(_)
        | StmtKind::Break
        | StmtKind::Continue
        | StmtKind::Require {
            cond: _,
            otherwise: _,
        }
        | StmtKind::Defer(_)
        | StmtKind::Expr(_) => {}
    }
}

fn pat(kind: &mut PatKind, map: Map<'_>) {
    match kind {
        PatKind::Literal(PatLiteral {
            negative: _,
            literal: item,
        }) => literal(item),
        PatKind::Range {
            low,
            high,
            inclusive: _,
        } => {
            for PatLiteral {
                negative: _,
                literal: item,
            } in [low, high]
            {
                literal(item);
            }
        }
        PatKind::Record(fields) => field_pats(fields, map),
        PatKind::Case {
            case: _,
            name,
            fields,
        } => {
            *name = map.span(*name);
            field_pats(fields, map);
        }
        PatKind::ErrorType {
            error,
            name,
            fields,
        } => {
            *error = map.def(*error);
            *name = map.span(*name);
            field_pats(fields, map);
        }
        PatKind::List { items: _, rest } => {
            if let Some(Rest { local: _, span }) = rest {
                *span = map.span(*span);
            }
        }
        PatKind::Wildcard | PatKind::Bind(_) | PatKind::Or(_) | PatKind::Error(_) => {}
    }
}

// ── Headers ────────────────────────────────────────────────────────────────

impl Def {
    /// Maps every id in the header. A type table has no ids of modules, so
    /// `module` maps these.
    pub(super) fn map_ids(
        &mut self,
        map: &mut dyn MapIds,
        module: &mut dyn FnMut(ModuleId) -> ModuleId,
    ) {
        let Def {
            parent,
            name: own,
            span,
            visibility: _,
            kind,
            mentions: names,
        } = self;
        match parent {
            Parent::Library(LibraryPart::Module(part) | LibraryPart::Prelude(part)) => {
                *part = map.name(*part);
            }
            Parent::Module(id) => *id = module(*id),
            Parent::Def(def) => *def = map.def(*def),
        }
        if let Some(own) = own {
            name(own, map);
        }
        *span = map.span(*span);
        mentions(names, map);
        def_kind(kind, map, module);
    }
}

fn mentions(names: &mut [Mention], map: Map<'_>) {
    for item in names {
        match item {
            Mention::Type(ty) => type_ref(ty, map),
            Mention::Field { of, name: field } => {
                *of = map.ty(*of);
                name(field, map);
            }
            Mention::Client { def, span } => {
                *def = map.def(*def);
                *span = map.span(*span);
            }
        }
    }
}

fn def_kind(kind: &mut DefKind, map: Map<'_>, module: &mut dyn FnMut(ModuleId) -> ModuleId) {
    match kind {
        DefKind::Use(UseDecl {
            path,
            module: used,
            names,
        }) => {
            name(path, map);
            match used {
                UseModule::Module(id) => *id = module(*id),
                UseModule::Library(path) => *path = map.name(*path),
                UseModule::Error => {}
            }
            for item in names.iter_mut().flatten() {
                header_ref(item, map);
            }
        }
        DefKind::Let(LetDecl {
            written,
            ty,
            order: _,
        }) => {
            if let Some(written) = written {
                type_ref(written, map);
            }
            if let Some(ty) = ty {
                *ty = map.ty(*ty);
            }
        }
        DefKind::Function(FunctionDecl {
            signature: own,
            component: _,
        }) => signature(own, map),
        DefKind::Type(TypeDecl { parts })
        | DefKind::Enum(TypeDecl { parts })
        | DefKind::Error(TypeDecl { parts })
        | DefKind::Table(TypeDecl { parts })
        | DefKind::Opaque(TypeDecl { parts }) => {
            parts.iter_mut().for_each(|item| part(item, map));
        }
        DefKind::Route(RouteDecl {
            verb: _,
            path,
            params,
            options: own,
            handler,
        }) => {
            route_path(path, map);
            params.iter_mut().for_each(|param| route_param(param, map));
            options(own, map);
            if let Some(handler) = handler {
                header_ref(handler, map);
            }
        }
        DefKind::Group(GroupDecl {
            path,
            options: own,
            members,
        }) => {
            if let Some(path) = path {
                route_path(path, map);
            }
            options(own, map);
            for member in members {
                match member {
                    GroupMember::Def(def) => *def = map.def(*def),
                    GroupMember::Guard(site) => *site = map.site(*site),
                }
            }
        }
        DefKind::Context(ContextDecl { ty }) => type_ref(ty, map),
        DefKind::Job(JobDecl {
            signature: own,
            options: given,
        }) => {
            signature(own, map);
            options(given, map);
        }
        DefKind::On(OnDecl {
            event,
            param,
            options: own,
            handler,
        }) => {
            header_ref(event, map);
            if let Some(param) = param {
                name(param, map);
            }
            options(own, map);
            if let Some(handler) = handler {
                header_ref(handler, map);
            }
        }
        DefKind::Client(ClientDecl {
            options: own,
            functions,
        }) => {
            options(own, map);
            for def in functions {
                *def = map.def(*def);
            }
        }
        DefKind::ClientFn(ClientFnDecl {
            signature: own,
            verb: _,
            path,
            origins,
            options: given,
            errors,
            effects: _,
        }) => {
            signature(own, map);
            route_path(path, map);
            origins.iter_mut().for_each(|item| origin(item, map));
            options(given, map);
            if let Some(set) = errors {
                *set = ErrorSet::of(set.errors().iter().map(|&def| map.def(def)), set.any());
            }
        }
        DefKind::Test(TestDecl { title: _ }) => {}
    }
}

fn header_ref(item: &mut HeaderRef, map: Map<'_>) {
    let HeaderRef { name: own, target } = item;
    name(own, map);
    match target {
        Target::Def(def) => *def = map.def(*def),
        Target::Entry(entry) => *entry = entry.map_ids(map),
        Target::Error => {}
    }
}

fn part(part: &mut HeaderPart, map: Map<'_>) {
    let HeaderPart {
        kind,
        name: own,
        ty,
        span,
    } = part;
    match kind {
        PartKind::TypeParam
        | PartKind::Alias
        | PartKind::Field(_)
        | PartKind::Spread
        | PartKind::Invariant
        | PartKind::Case
        | PartKind::Status
        | PartKind::Column
        | PartKind::ToMany
        | PartKind::Via
        | PartKind::Index
        | PartKind::Unique
        | PartKind::KeyColumn
        | PartKind::Policy(_)
        | PartKind::StoredName => {}
    }
    if let Some(own) = own {
        name(own, map);
    }
    if let Some(ty) = ty {
        type_ref(ty, map);
    }
    *span = map.span(*span);
}

fn route_path(path: &mut RoutePath, map: Map<'_>) {
    let RoutePath { segments, span } = path;
    for segment in segments {
        match segment {
            Segment::Literal { text: _, span } => *span = map.span(*span),
            Segment::Param { name: own, field } => {
                name(own, map);
                if let Some(field) = field {
                    name(field, map);
                }
            }
            Segment::Rest(own) => name(own, map),
        }
    }
    *span = map.span(*span);
}

fn route_param(param: &mut RouteParam, map: Map<'_>) {
    let RouteParam {
        name: own,
        ty,
        scope,
        default,
        origin: from,
    } = param;
    name(own, map);
    type_ref(ty, map);
    for site in [scope, default].into_iter().flatten() {
        *site = map.site(*site);
    }
    origin(from, map);
}

fn origin(origin: &mut Option<Origin>, map: Map<'_>) {
    match origin {
        Some(Origin::PathRow(Some(field))) => *field = map.name(*field),
        Some(
            Origin::Path
            | Origin::PathRest
            | Origin::PathRow(None)
            | Origin::QueryRow
            | Origin::Connection
            | Origin::LinkToken
            | Origin::RecordBody
            | Origin::RecordQuery
            | Origin::RawBody
            | Origin::JsonBody
            | Origin::QueryKey,
        )
        | None => {}
    }
}

fn options(options: &mut [OptionDecl], map: Map<'_>) {
    for OptionDecl { name: own, site } in options {
        name(own, map);
        *site = map.site(*site);
    }
}

fn signature(signature: &mut Signature, map: Map<'_>) {
    let Signature {
        type_params,
        params,
        result,
    } = signature;
    for TypeParamDecl {
        name: own,
        bound: _,
    } in type_params
    {
        name(own, map);
    }
    for param in params {
        let Param {
            name: own,
            form,
            type_span,
            default,
        } = param;
        name(own, map);
        match form {
            ParamForm::Value(ty) | ParamForm::Updated(ty) => *ty = map.ty(*ty),
            ParamForm::Choice(members) => tys(members, map),
            ParamForm::Type(_) | ParamForm::Job | ParamForm::JobRest | ParamForm::ContextRest => {}
        }
        *type_span = map.span(*type_span);
        match default {
            ParamDefault::Site(site) => *site = map.site(*site),
            ParamDefault::None | ParamDefault::Entry => {}
        }
    }
    match result {
        ResultType::Written(ty) => type_ref(ty, map),
        ResultType::Inferred(Some(ty)) => *ty = map.ty(*ty),
        ResultType::Inferred(None) => {}
    }
}

impl LibraryEntry {
    /// Maps every id in what is known of the entry.
    pub(super) fn map_ids(&mut self, map: &mut dyn MapIds) {
        let LibraryEntry {
            signature: own,
            implementation,
        } = self;
        signature(own, map);
        match implementation {
            Implementation::Prelude {
                function: Some(def),
            } => *def = map.def(*def),
            Implementation::Prelude { function: None } | Implementation::Native => {}
        }
    }
}

impl Site {
    /// Maps every id of the site.
    pub(super) fn map_ids(&mut self, map: &mut dyn MapIds) {
        let Site { owner, kind, span } = self;
        *owner = map.def(*owner);
        *span = map.span(*span);
        match kind {
            SiteKind::FieldDefault {
                case: _,
                field: symbol,
            }
            | SiteKind::Option(symbol) => *symbol = map.name(*symbol),
            SiteKind::ParamDefault(_)
            | SiteKind::Invariant
            | SiteKind::Policy(_)
            | SiteKind::Scope(_)
            | SiteKind::Guard => {}
        }
    }
}

/// Maps every id in the contents of a declared type.
pub(super) fn contents(contents: &mut Contents, map: &mut dyn MapIds) {
    match contents {
        Contents::Record(RecordDecl { fields, invariants }) => {
            *fields = map.ty(*fields);
            self::invariants(invariants, map);
        }
        Contents::Alias(ty) => *ty = map.ty(*ty),
        Contents::Enum(cases) => {
            for CaseDecl { name, payload } in cases {
                *name = map.name(*name);
                *payload = map.ty(*payload);
            }
        }
        Contents::Error(ErrorDecl { status: _, fields }) => *fields = map.ty(*fields),
        Contents::Opaque(OpaqueDecl {
            kind: _,
            encodable: _,
            fields,
        }) => {
            if let Some(fields) = fields {
                *fields = map.ty(*fields);
            }
        }
        Contents::Table(table) => {
            let TableDecl {
                stored_name,
                key,
                columns,
                many,
                uniques: _,
                indexes: _,
                policies,
                invariants,
            } = table;
            if let Some(name) = stored_name {
                *name = map.name(*name);
            }
            match key {
                TableKey::Generated | TableKey::Column(_) => {}
            }
            columns.iter_mut().for_each(|item| column(item, map));
            for ToMany { name, target, via } in many {
                *name = map.name(*name);
                *target = map.def(*target);
                match via {
                    Via::Field(field) => *field = map.name(*field),
                    Via::Table { table, near, far } => {
                        *table = map.def(*table);
                        *near = map.name(*near);
                        *far = map.name(*far);
                    }
                }
            }
            for Policy { action: _, site } in policies {
                *site = map.site(*site);
            }
            self::invariants(invariants, map);
        }
    }
}

fn invariants(lines: &mut [Invariant], map: Map<'_>) {
    for Invariant { site, message: _ } in lines {
        *site = map.site(*site);
    }
}

fn column(column: &mut Column, map: Map<'_>) {
    let Column {
        name,
        ty,
        kind,
        default,
        unique: _,
        stored_name,
    } = column;
    *name = map.name(*name);
    *ty = map.ty(*ty);
    match kind {
        ColumnKind::Stored => {}
        ColumnKind::ToOne { target, cascade: _ } => *target = map.def(*target),
    }
    if let Some(site) = default {
        *site = map.site(*site);
    }
    if let Some(name) = stored_name {
        *name = map.name(*name);
    }
}

fn field_pats(fields: &mut [FieldPat], map: Map<'_>) {
    for FieldPat { name: item, pat: _ } in fields {
        name(item, map);
    }
}
