//! The fixtures together have each case of the enums that the model makes
//! public.
//!
//! No match has a wildcard, so a new case does not compile until it is listed;
//! once listed, it needs a program that has it. The cases of the
//! error enums have a refused tree each instead, in `src/hir/refused.rs`.

use rustc_hash::FxHashSet;
use ryo_base::SourceDb;
use ryo_sema::hir::*;
use ryo_sema::ty::*;
use std::collections::{BTreeMap, BTreeSet};

/// The name of an enum with those of its cases.
type Cases = (&'static str, &'static [&'static str]);

trait Case {
    /// The enum and the case that this value is of.
    fn case(&self) -> (&'static str, &'static str);
}

macro_rules! enums {
    ($($name:ident $(<$life:lifetime>)?: $($case:ident)+;)+) => {
        const ENUMS: &[Cases] = &[$((stringify!($name), &[$(stringify!($case)),+])),+];
        $(impl $(<$life>)? Case for $name $(<$life>)? {
            fn case(&self) -> (&'static str, &'static str) {
                (stringify!($name), match self {
                    $($name::$case { .. } => stringify!($case),)+
                })
            }
        })+
    };
}

enums! {
    Scalar: Bool Int Decimal Float Str Bytes Time Date Duration Json Html Secret;
    TyKind<'a>: Scalar Void Id List Map Stream Query Nullable Record Function Refined Declared
    Recursive Param Never Null Error Placeholder;
    Presence: Required Optional Default;
    ParamOwner: Def Entry;
    Number: Int Decimal Float Duration;
    Condition: Range Count Scale Pattern Invariant;
    DeclKind: Record Alias Enum Error Table Opaque;
    Contents: Record Alias Enum Error Table Opaque;
    TableKey: Generated Column;
    ColumnKind: Stored ToOne;
    Via: Field Table;
    PolicyAction: Read Write Create;
    Kind: Data Function Handle NoValue Open;
    Encoding: Yes NotData Secret Row Opaque MapKey Open;
    LibraryPart: Module Prelude;
    Bound: Number Ordered Encodable Data Record Table Error;
    ParamDefault: None Site Entry;
    ParamForm: Value Choice Updated Type Job JobRest ContextRest;
    ResultType: Written Inferred;
    BodyOwner: Def Site EntryDefault;
    BodyKind: Function Route Job Handler Context Test Let Guard Scope Option Policy Default
    Invariant;
    LocalOrigin: Param Earlier Let Var For Pattern Catch Lambda It Receiver;
    ItRole: Param Subject StoredRow PolicyRow;
    ContextRef: Request Def;
    UseTarget: Def Entry;
    UseKind: Called Passed Read JobArgument;
    Parent: Library Module Def;
    Visibility: File Module Public;
    DefKind: Use Let Function Type Enum Error Table Opaque Route Group Context Job On Client
    ClientFn Test;
    Target: Def Entry Error;
    UseModule: Module Library Error;
    PartKind: TypeParam Alias Field Spread Invariant Case Status Column ToMany Via Index
    Unique KeyColumn Policy StoredName;
    Mention: Type Field Client;
    Verb: Get Post Put Patch Delete Ws;
    Segment: Literal Param Rest;
    Origin: Path PathRest PathRow QueryRow Connection LinkToken RecordBody RecordQuery
    RawBody JsonBody QueryKey;
    GroupMember: Def Guard;
    SiteKind: ParamDefault FieldDefault Invariant Policy Option Scope Guard;
    Implementation: Native Prelude;
    ExprKind: Literal Template Local Name OwnField Unary Binary Logic In Is Throw Field Safe
    Index Call Update Operation Relation Project Record List Map Block If Match Catch For
    Lambda Element Fragment Convert Narrow ResultConversion Link Error;
    NameRef: Function Entry ClientFn Let Context Table Case;
    LiteralKind: Int Decimal Float Duration Size Str RawStr Sql Sh Regex Cron True False
    Null;
    Value: Bool Int Decimal Float Duration Text Null;
    TemplateKind: Str Sql Sh;
    TemplatePart: Text Hole;
    UnaryOp: Neg Not;
    BinaryOp: Add Sub Mul Div Rem Eq Ne Lt Le Gt Ge;
    LogicOp: And Or Coalesce;
    Within: Values Range;
    At: One Range;
    CallForm: Plain Dot Bare Tag;
    Callee: Function Job Library ClientFn Value Record Case Error Convert Parse Cases;
    ArgParam: Param JobParam Context Position Label;
    ArgValue: Expr Type Job;
    Subject: Table Value Markup;
    ProjectEntry: Field Spread;
    RecordEntry: Field Spread;
    Handler: All Arms;
    Over: List Map Range Stream Query;
    Child: Text Raw Comment Hole Markup;
    Conversion: Nullable IntToDecimal RowToId Unrefine Refine Record ToError Discard;
    ResultRow: Response Void Html Stream Query Data;
    LinkTarget: Route Asset;
    PlaceRoot: Local Error;
    StepKind: Field Index Error;
    StmtKind: Let Var Assign While Return Break Continue Require Defer Parallel Expr;
    Otherwise: Bare Error Message;
    PatKind: Wildcard Bind Literal Range Case ErrorType Record List Or Error;
    ValueSlot<'a>: Literal Template Text;
    TextIn: Markup Raw Comment;
    Node: Expr Stmt Pat Lambda;
    WalkEvent: Enter Leave;
    Meaning: Global Local Case Field Param TypeParam Request;
}

/// The cases that only a program with an error has: `leftovers`.
const APART: &[&str] = &[
    "TyKind::Error",
    "Target::Error",
    "UseModule::Error",
    "ExprKind::Error",
    "PlaceRoot::Error",
    "StepKind::Error",
    "PatKind::Error",
];

/// What the programs have.
#[derive(Default)]
struct Seen {
    /// The programs that have each case.
    cases: BTreeMap<(&'static str, &'static str), BTreeSet<&'static str>>,
    /// The program in hand.
    name: &'static str,
    /// The types of the program in hand, and those still to be looked at.
    types: FxHashSet<Ty>,
    pending: Vec<Ty>,
}

impl Seen {
    fn see(&mut self, value: &impl Case) {
        self.cases
            .entry(value.case())
            .or_default()
            .insert(self.name);
    }

    fn ty(&mut self, ty: Ty) {
        if self.types.insert(ty) {
            self.pending.push(ty);
        }
    }

    fn program(&mut self, program: &Program, sources: &SourceDb) {
        self.types.clear();
        for (id, def) in program.defs().iter() {
            self.see(&def.parent);
            self.see(&def.visibility);
            self.see(&def.kind);
            self.def(&def.kind);
            self.mentions(&def.mentions);
            if let Some(kind) = program.types.decl_kind(id) {
                self.see(&kind);
            }
            if let Some(contents) = program.types.contents(id) {
                self.see(contents);
                self.contents(contents);
            }
        }
        for (_, site) in program.sites().iter() {
            self.see(&site.kind);
            if let SiteKind::Policy(action) = site.kind {
                self.see(&action);
            }
        }
        for (entry, known) in program.library() {
            self.see(&entry.part);
            self.see(&known.implementation);
            self.signature(&known.signature);
        }
        for (_, body) in program.bodies().iter() {
            self.body(body);
        }
        self.all_types(&program.types);
        for (_, module) in program.modules().iter() {
            for file in &module.files {
                let text = sources.file(file.file).text();
                for offset in 0..u32::try_from(text.len()).unwrap() {
                    if let Some(meaning) = program.at(file.file, offset).and_then(|f| f.meaning) {
                        self.see(&meaning);
                    }
                }
            }
        }
    }

    fn all_types(&mut self, types: &Types) {
        while let Some(ty) = self.pending.pop() {
            let kind = types.kind(ty);
            self.see(&kind);
            self.see(&types.value_kind(ty).answer);
            self.see(&types.encoding(ty).answer);
            // Some kinds and conditions are only in identities.
            self.ty(types.identity(ty).as_ty());
            match kind {
                TyKind::Scalar(scalar) => self.see(&scalar),
                TyKind::Record(fields) => {
                    for field in fields {
                        self.see(&field.presence());
                    }
                }
                TyKind::Refined(_, conditions) => {
                    for &condition in conditions {
                        let condition = types.condition(condition);
                        self.see(condition);
                        if let Condition::Range { low, high, .. } = condition {
                            for end in [low, high].into_iter().flatten() {
                                self.see(end);
                            }
                        }
                    }
                }
                TyKind::Param(param) => self.see(&param.owner),
                _ => {}
            }
            let mut parts = Vec::new();
            types.each_part(ty, &mut |part| parts.push(part));
            for part in parts {
                self.ty(part);
            }
        }
    }

    fn contents(&mut self, contents: &Contents) {
        match contents {
            Contents::Record(record) => self.ty(record.fields),
            Contents::Alias(ty) => self.ty(*ty),
            Contents::Enum(cases) => {
                for case in cases {
                    self.ty(case.payload);
                }
            }
            Contents::Error(error) => self.ty(error.fields),
            Contents::Table(table) => {
                self.see(&table.key);
                for column in &table.columns {
                    self.ty(column.ty);
                    self.see(&column.kind);
                }
                for many in &table.many {
                    self.see(&many.via);
                }
            }
            Contents::Opaque(opaque) => self.see(&opaque.kind),
        }
    }

    fn signature(&mut self, signature: &Signature) {
        for param in &signature.type_params {
            if let Some(bound) = &param.bound {
                self.see(bound);
            }
        }
        for param in &signature.params {
            self.see(&param.form);
            self.see(&param.default);
            match &param.form {
                ParamForm::Value(ty) | ParamForm::Updated(ty) => self.ty(*ty),
                ParamForm::Choice(types) => {
                    for &ty in types {
                        self.ty(ty);
                    }
                }
                ParamForm::Type(_)
                | ParamForm::Job
                | ParamForm::JobRest
                | ParamForm::ContextRest => {}
            }
        }
        self.see(&signature.result);
        if let Some(ty) = signature.result.ty() {
            self.ty(ty);
        }
    }

    fn header_ref(&mut self, name: Option<&HeaderRef>) {
        if let Some(name) = name {
            self.see(&name.target);
        }
    }

    fn mentions(&mut self, names: &[Mention]) {
        for name in names {
            self.see(name);
            match name {
                Mention::Type(ty) => self.ty(ty.ty),
                Mention::Field { of, name: _ } => self.ty(*of),
                Mention::Client { .. } => {}
            }
        }
    }

    fn path(&mut self, path: &RoutePath) {
        for segment in &path.segments {
            self.see(segment);
        }
    }

    fn def(&mut self, kind: &DefKind) {
        if let Some(signature) = kind.signature() {
            self.signature(signature);
        }
        match kind {
            DefKind::Use(decl) => {
                self.see(&decl.module);
                for name in decl.names.iter().flatten() {
                    self.see(&name.target);
                }
            }
            DefKind::Let(decl) => {
                for ty in decl
                    .written
                    .map(|written| written.ty)
                    .into_iter()
                    .chain(decl.ty)
                {
                    self.ty(ty);
                }
            }
            DefKind::Type(decl)
            | DefKind::Enum(decl)
            | DefKind::Error(decl)
            | DefKind::Table(decl)
            | DefKind::Opaque(decl) => {
                for part in &decl.parts {
                    self.see(&part.kind);
                    if let Some(written) = part.ty {
                        self.ty(written.ty);
                    }
                }
            }
            DefKind::Route(route) => {
                self.see(&route.verb);
                self.path(&route.path);
                for param in &route.params {
                    self.ty(param.ty.ty);
                    if let Some(origin) = &param.origin {
                        self.see(origin);
                    }
                }
                self.header_ref(route.handler.as_ref());
            }
            DefKind::Group(group) => {
                if let Some(path) = &group.path {
                    self.path(path);
                }
                for member in &group.members {
                    self.see(member);
                }
            }
            DefKind::Context(context) => self.ty(context.ty.ty),
            DefKind::On(on) => {
                self.header_ref(Some(&on.event));
                self.header_ref(on.handler.as_ref());
            }
            DefKind::ClientFn(client) => {
                self.see(&client.verb);
                self.path(&client.path);
                for origin in client.origins.iter().flatten() {
                    self.see(origin);
                }
            }
            DefKind::Function(_) | DefKind::Job(_) | DefKind::Client(_) | DefKind::Test(_) => {}
        }
    }

    fn body(&mut self, body: &Body) {
        self.see(&body.owner);
        self.see(&body.kind);
        self.ty(body.result);
        self.mentions(body.mentions());
        for (_, local) in body.locals().iter() {
            self.ty(local.ty);
            self.see(&local.origin);
            if let LocalOrigin::It(role) = &local.origin {
                self.see(role);
            }
        }
        for used in body.uses() {
            self.see(&used.target);
            self.see(&used.how);
        }
        for slots in [&body.slots]
            .into_iter()
            .chain(body.lambdas().iter().map(|(_, l)| &l.slots))
        {
            for context in slots
                .contexts
                .iter()
                .chain(&slots.policy_contexts)
                .flatten()
            {
                self.see(context);
            }
        }
        // Only what is walked counts, not what an edit has cut off.
        for event in body.walk() {
            self.see(&event);
            let WalkEvent::Enter(node) = event else {
                continue;
            };
            self.see(&node);
            match node {
                Node::Expr(id) => {
                    let expr = body.expr(id);
                    self.ty(expr.ty);
                    self.see(&expr.kind);
                    self.expr(&expr.kind);
                }
                Node::Stmt(id) => {
                    let kind = &body.stmt(id).kind;
                    self.see(kind);
                    match kind {
                        StmtKind::Assign {
                            place,
                            op,
                            value: _,
                        } => {
                            self.place(place);
                            if let Some(op) = op {
                                self.see(op);
                            }
                        }
                        StmtKind::Require { cond: _, otherwise } => self.see(otherwise),
                        _ => {}
                    }
                }
                Node::Pat(id) => {
                    let pat = body.pat(id);
                    self.ty(pat.ty);
                    self.see(&pat.kind);
                    match &pat.kind {
                        PatKind::Literal(literal) => self.literal(&literal.literal),
                        PatKind::Range {
                            low,
                            high,
                            inclusive: _,
                        } => {
                            self.literal(&low.literal);
                            self.literal(&high.literal);
                        }
                        _ => {}
                    }
                }
                Node::Lambda(id) => self.ty(body.lambda(id).result),
            }
        }
    }

    fn literal(&mut self, literal: &Literal) {
        self.see(&literal.kind);
        if let Some(value) = &literal.value {
            self.see(value);
        }
    }

    fn place(&mut self, place: &Place) {
        self.see(&place.root);
        for step in &place.steps {
            self.see(&step.kind);
        }
    }

    fn args(&mut self, args: &[Arg]) {
        for arg in args {
            self.see(&arg.param);
            self.see(&arg.value);
        }
    }

    fn children(&mut self, children: &[Child]) {
        for child in children {
            self.see(child);
        }
    }

    fn call(&mut self, call: &Call) {
        self.see(&call.callee);
        self.see(&call.form);
        self.args(&call.args);
        if let Callee::Library { type_args, .. } | Callee::Function { type_args, .. } = &call.callee
        {
            for &ty in type_args {
                self.ty(ty);
            }
        }
    }

    fn expr(&mut self, kind: &ExprKind) {
        match kind {
            ExprKind::Literal(literal) => self.literal(literal),
            ExprKind::Template(template) => {
                self.see(&template.kind);
                for part in &template.parts {
                    self.see(part);
                }
            }
            ExprKind::Name(name) => {
                self.see(name);
                if let NameRef::Context(context) = name {
                    self.see(context);
                }
            }
            ExprKind::Unary { op, .. } => self.see(op),
            ExprKind::Binary { op, .. } => self.see(op),
            ExprKind::Logic { op, .. } => self.see(op),
            ExprKind::In { within, .. } => self.see(within),
            ExprKind::Index { at, .. } => self.see(at),
            ExprKind::Call(call) => self.call(call),
            ExprKind::Update { place, call } => {
                self.place(place);
                self.call(call);
            }
            ExprKind::Operation { subject, args, .. } => {
                self.see(subject);
                self.args(args);
            }
            ExprKind::Project { entries, .. } => {
                for entry in entries {
                    self.see(entry);
                }
            }
            ExprKind::Record { entries, .. } => {
                for entry in entries {
                    self.see(entry);
                }
            }
            ExprKind::Catch { handler, .. } => self.see(handler),
            ExprKind::For { over, .. } => self.see(over),
            ExprKind::Element(element) => self.children(&element.children),
            ExprKind::Fragment(children) => self.children(children),
            ExprKind::Convert { conversion, .. } => self.see(conversion),
            ExprKind::ResultConversion(result) => self.see(&result.row),
            ExprKind::Link { target, .. } => self.see(target),
            ExprKind::Local(_)
            | ExprKind::OwnField(_)
            | ExprKind::Throw(_)
            | ExprKind::Field { .. }
            | ExprKind::Is { .. }
            | ExprKind::Safe { .. }
            | ExprKind::Relation { .. }
            | ExprKind::List(_)
            | ExprKind::Map(_)
            | ExprKind::Block(_)
            | ExprKind::If { .. }
            | ExprKind::Match { .. }
            | ExprKind::Lambda(_)
            | ExprKind::Narrow(_)
            | ExprKind::Error(_) => {}
        }
    }
}

#[test]
fn every_case_is_in_a_program() {
    let mut seen = Seen::default();
    for mut fixture in fixtures::all() {
        seen.name = fixture.name;
        for id in fixture.program.bodies().ids() {
            let edited = fixture.program.edit(id, |edit, types| {
                edit.each_value(types, &mut |slot| {
                    seen.see(&slot);
                    if let ValueSlot::Text { space, .. } = &slot {
                        seen.see(space);
                    }
                });
            });
            edited.unwrap();
        }
        let fixture = fixtures::complete(fixture);
        seen.program(&fixture.program, &fixture.sources);
    }
    let (mut missing, mut apart) = (Vec::new(), Vec::new());
    for (name, cases) in ENUMS {
        for case in *cases {
            let programs = seen.cases.get(&(*name, *case)).cloned().unwrap_or_default();
            println!("{name}::{case}: {programs:?}");
            let case = format!("{name}::{case}");
            if programs.is_empty() {
                missing.push(case);
            } else if programs.iter().eq(["leftovers"].iter()) {
                apart.push(case);
            }
        }
    }
    assert!(missing.is_empty(), "in no program: {}", missing.join(", "));
    assert_eq!(apart, APART);
}

/// No enum that the model makes public is missing from the list above.
#[test]
fn every_enum_is_listed() {
    const REFUSED: [&str; 3] = ["TreeError", "ForeignId", "HirError"];
    let listed: BTreeSet<&str> = ENUMS.iter().map(|(name, _)| *name).chain(REFUSED).collect();
    let mut found = BTreeSet::new();
    for dir in ["ty", "hir"] {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join(dir);
        for file in std::fs::read_dir(dir).unwrap() {
            let path = file.unwrap().path();
            if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(path).unwrap();
                for line in text.lines() {
                    if let Some(name) = line.strip_prefix("pub enum ") {
                        let end = name.find(|c: char| !c.is_alphanumeric()).unwrap();
                        found.insert(name[..end].to_owned());
                    }
                }
            }
        }
    }
    assert_eq!(
        found.iter().map(String::as_str).collect::<BTreeSet<_>>(),
        listed
    );
}
