//! The types of the library as far as the reader needs them: whether the
//! values of a type are held by reference ([`Types::held`]), and whether two
//! types are one ([`Types::same`]).
//!
//! # A type is a term
//!
//! [`Types::lower`] makes a [`Term`] of a type in a tree. Equal terms are one
//! [`Id`], and the type arguments are put in where a declaration names its
//! type parameters, so a term means the same wherever it stands. A declared
//! type is its name with its arguments; only a step that needs its contents
//! looks into the declaration. So a type that holds itself is a term like any
//! other, and one that is named twice as an argument, in declaration after
//! declaration, is one term each time.
//!
//! # A type is made plain
//!
//! [`Types::plain`] takes away what stands between a type and what it is: the
//! aliases, the parentheses, the projections (§5.8) and the spreads. What is
//! left of a record type, however it is written, is its fields in the order of
//! their names. Their own types are left as they are, so this ends for a type
//! that holds itself. Each term is made plain once, and what it came to is
//! kept: a chain of declarations costs a few steps for each of them, however
//! often each names the one before it.
//!
//! A projection has only those parts of a record type made plain that may give
//! a field it names. So a record that takes one field each from two uses of
//! the one before it, and so on, costs a way down for each field, and not one
//! for each choice between the two.
//!
//! What a type parameter holds is not known. So a projection of one is the
//! record of what it takes, each field with the type [`Term::Member`], and a
//! spread of one stays a part of the record ([`REST`]).
//!
//! # Two types are one
//!
//! Record types are structural (§5.4(1)), and a record type may hold itself.
//! Two types are one here if no way into both, from field to field
//! and from argument to argument, comes to a difference. [`Types::walk`]
//! looks at pairs of plain terms, and at no pair twice: a pair that it meets
//! again is one as far as this pair is concerned. No other rule about types
//! that hold themselves finds more of them equal: two that are one by their
//! declaration and arguments are one by this rule too.
//!
//! So equal terms are not looked into, and before two declared types are, it
//! is asked whether they are one whatever their arguments are
//! ([`Types::alike`]): each argument gets a constant, a type that is equal to
//! itself alone, and arguments that are one type get the same. If the two are
//! one type then, they are with any arguments in the place of the constants.
//! That is found out once, however many types name the two declarations. It is
//! no proof of a difference, and it is not used while it is being found out;
//! then the types are looked into.
//!
//! # Type parameters of two signatures
//!
//! They are compared by where they stand and not by their letters: two types
//! are one if a renaming makes them so, which gives no two parameters one
//! name. Where a walk comes to a parameter on both sides, each is the other's.
//! Where it comes to a record type that spreads some on both sides, those of
//! the one are those of the other, and no more is known than that: a record
//! type has no order. A [`Renaming`] holds what is known, as classes of
//! parameters that nothing tells apart yet.
//!
//! Once there is one renaming left, or a few, [`Types::same_renamed`] writes
//! the later type with the letters of the earlier one. From there on a
//! parameter is equal to itself alone, and what the two types share is one
//! term again.
//!
//! # Every walk ends
//!
//! None recurses from declaration to declaration, so a long chain of them needs
//! no stack.
//!
//! Following the aliases of a member takes at most a step for each name that
//! the aliases' texts hold, since [`Types::alias_end`] knows which alias
//! leads nowhere and which one only passes its argument on. A comparison
//! ends when no new pair is left. There may always be one, for two types that
//! name themselves with ever larger arguments. So a comparison takes
//! [`LONGEST_COMPARISON`] steps at most and is then given up
//! ([`Answer::GivenUp`]), which is an answer of its own.
//!
//! Comparisons that lie in one another do use the stack, and they are
//! [`DEEPEST_ASIDE`] at most. So types without an end are not the only ones
//! that may be given up: [`Signatures::check_overloads`] says which others.

use super::error::{AliasEnd, SignatureErrorKind as K, TypeForm};
use super::library::Signatures;
use super::signature::{DefinitionNode, TypeParam};
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_sig::{NameList, Type};
use ryo_syntax::ast::{self, AstElement, AstNode, AstToken, TypeMember, TypeName};
use std::collections::VecDeque;
use std::rc::Rc;

/// The built-in words whose values are held by reference. The others are
/// scalars, `void`, and `id`: what an id is depends on its table.
const HELD: [&str; 8] = [
    "str", "bytes", "json", "html", "secret", "map", "stream", "query",
];

/// How many steps a comparison takes: a pair of types, a type that is made
/// plain, an alias that is followed, a declaration that is looked into, and a
/// field of a record are a step each.
const LONGEST_COMPARISON: usize = 1 << 17;

/// How many of them may go into one pair of types. Where that is too few,
/// another pair may still show a difference.
const LONGEST_LOOK: usize = LONGEST_COMPARISON / 4;

/// How many steps go into a comparison on the way, of two arguments or of two
/// declarations ([`Types::alike`]); and how many into all of these.
const LONGEST_ASIDE: usize = 1 << 10;
const LONGEST_ASIDES: usize = LONGEST_COMPARISON / 4;

/// How many of them may lie in one another. They use the stack, and each
/// keeps its share of the steps while others lie in it.
const DEEPEST_ASIDE: usize = 32;

/// How many renamings of type parameters are tried one by one, and after how
/// many steps that do not leave a single one.
const MOST_RENAMINGS: usize = 24;
const LONGEST_SEARCH: usize = 1 << 10;

/// The label of a part of a record type that is no field: a spread of a type
/// of which the fields are not known. No field can have it.
const REST: &str = "...";

/// A [`Term`], by its place in [`Types::terms`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Id(u32);

/// A type without its refinements.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Term<'l> {
    /// A type parameter of the signature.
    Param(&'l str),
    /// What a comparison writes for a type that is none of the others, by a
    /// number.
    Constant(usize),
    /// A type of the library with its arguments.
    Declared(&'l str, Rc<[Id]>),
    Builtin(Box<str>, Rc<[Id]>),
    /// A name that nothing declares, or that of a type parameter for which no
    /// argument is written: the checker reports it.
    Unknown(Box<str>, Rc<[Id]>),
    Nullable(Id),
    Parenthesised(Id),
    List(Id),
    Function(Rc<[Id]>, Id),
    /// A record type written in place.
    Record(Rc<[Field]>),
    /// `T.{ … }` (§5.8).
    Projection(Id, Rc<[Taken]>),
    /// The type of the field of this name in a type whose fields are not
    /// known, such as a type parameter; in [`Term::Missing`] if a projection
    /// names a field that the record does not have.
    Member(Id, Rc<str>),
    /// A projection of a [`Term::Member`], and the record type of what it
    /// takes. The field may be a record, a list of them or nullable, so this
    /// is no record type itself.
    Within(Id, Id),
    /// No type stands where one should.
    Missing,
}

impl Term<'_> {
    /// Calls `each` with every type that this one is made of, in the order in
    /// which they are written.
    fn parts(&self, each: &mut impl FnMut(Id)) {
        fn taken_parts(taken: &[Taken], each: &mut impl FnMut(Id)) {
            for entry in taken {
                match entry {
                    Taken::Spread(ty) => each(*ty),
                    Taken::Field { through, .. } => {
                        taken_parts(through.as_deref().unwrap_or_default(), each);
                    }
                }
            }
        }
        match self {
            Term::Param(_) | Term::Constant(_) | Term::Missing => {}
            Term::Declared(_, args) | Term::Builtin(_, args) | Term::Unknown(_, args) => {
                args.iter().copied().for_each(each);
            }
            Term::Nullable(ty) | Term::Parenthesised(ty) | Term::List(ty) => each(*ty),
            Term::Function(params, ret) => {
                params.iter().copied().for_each(&mut *each);
                each(*ret);
            }
            Term::Record(fields) => fields.iter().for_each(|field| each(field.ty)),
            Term::Projection(ty, taken) => {
                each(*ty);
                taken_parts(taken, each);
            }
            Term::Member(ty, _) => each(*ty),
            Term::Within(ty, record) => {
                each(*ty);
                each(*record);
            }
        }
    }
}

/// A field of a record type.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Field {
    label: Rc<str>,
    optional: bool,
    ty: Id,
}

/// An entry of a projection.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Taken {
    Field {
        label: Rc<str>,
        optional: bool,
        through: Option<Rc<[Taken]>>,
    },
    Spread(Id),
}

/// Whose type parameters a type may name.
#[derive(Clone, Copy)]
pub(super) enum Scope<'s, 'l> {
    Signature(&'s [TypeParam<'l>]),
    /// Those of a signature, and what is written for each.
    Renamed(&'s [TypeParam<'l>], &'s [Id]),
    /// Those of a declaration, and what they stand for.
    Declaration(NameList<'l>, &'s [Id]),
    /// The same for a comparison. What makes no other type is left out inside
    /// a type: parentheses, an alias that only passes its argument on, and a
    /// second `?`. If a type that holds itself wraps its argument in one of
    /// them each time, it is one type each time.
    Compared(NameList<'l>, &'s [Id]),
}

/// A type of a signature, with what it takes to write it again with other
/// type parameters.
pub(super) struct Written<'s, 'l> {
    id: Id,
    ty: ast::Type,
    params: &'s [TypeParam<'l>],
}

/// What a comparison found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Answer {
    Same,
    Different,
    /// No difference in as many steps as it may take.
    GivenUp,
}

/// Which type parameters of one signature may be those of another.
struct Renaming {
    /// Those of the earlier type and of the later one, in the order in which
    /// each first names them, with their classes. Those of one class are the
    /// ones of the other side's, in any order. In class 0 are those that were
    /// not met yet. They may be more on one side: a declaration need not use
    /// its arguments.
    ours: Vec<(Id, usize)>,
    theirs: Vec<(Id, usize)>,
    /// How many each class has on either side; 0 for class 0.
    sizes: Vec<usize>,
    /// How many renamings there are.
    ways: usize,
}

impl Renaming {
    fn new(ours: Vec<Id>, theirs: Vec<Id>) -> Self {
        let unmet = |params: Vec<Id>| params.into_iter().map(|param| (param, 0)).collect();
        let mut renaming = Renaming {
            ours: unmet(ours),
            theirs: unmet(theirs),
            sizes: vec![0],
            ways: 0,
        };
        renaming.count();
        renaming
    }

    /// Notes that the parameters `one` of the earlier type are `other` of the
    /// later one; neither has one twice. `false` if they cannot be.
    fn meet(&mut self, one: &[Id], other: &[Id]) -> bool {
        let classes = |side: &[(Id, usize)], met: &[Id]| {
            let of_met = side.iter().filter(|(param, _)| met.contains(param));
            let mut classes: Vec<usize> = of_met.map(|(_, class)| *class).collect();
            classes.sort_unstable();
            classes
        };
        let met = classes(&self.ours, one);
        if one.len() != other.len() || met != classes(&self.theirs, other) {
            return false;
        }
        // Those that were met are now told from the others of their class.
        for run in met.chunk_by(|a, b| a == b) {
            let (class, size) = (run[0], run.len());
            if size == self.sizes[class] {
                continue;
            }
            self.sizes[class] = self.sizes[class].saturating_sub(size);
            let new = self.sizes.len();
            self.sizes.push(size);
            for (side, met) in [(&mut self.ours, one), (&mut self.theirs, other)] {
                for (param, of) in side {
                    if *of == class && met.contains(param) {
                        *of = new;
                    }
                }
            }
        }
        self.count();
        true
    }

    /// The parameters of each class, on both sides.
    fn classes(&self) -> impl Iterator<Item = [Vec<Id>; 2]> {
        (0..self.sizes.len()).map(|class| {
            [&self.ours, &self.theirs].map(|side| {
                let of_class = side.iter().filter(|(_, of)| *of == class);
                of_class.map(|(param, _)| *param).collect()
            })
        })
    }

    fn count(&mut self) {
        let ways = |[ours, theirs]: [Vec<Id>; 2]| {
            let (few, many) = (ours.len().min(theirs.len()), ours.len().max(theirs.len()));
            (many - few + 1..=many).fold(1, usize::saturating_mul)
        };
        self.ways = self.classes().map(ways).fold(1, usize::saturating_mul);
    }

    /// The renaming `nth`, below `ways`: the parameters of the later type that
    /// have one of the earlier one, with it. The first follows the order in
    /// which the types name them.
    fn pairs(&self, mut nth: usize) -> Vec<(Id, Id)> {
        let mut pairs = Vec::new();
        for [ours, theirs] in self.classes() {
            let turned = ours.len() > theirs.len();
            let (few, mut many) = if turned {
                (theirs, ours)
            } else {
                (ours, theirs)
            };
            for one in few {
                let choices = many.len();
                let other = many.remove(nth % choices);
                nth /= choices;
                pairs.push(if turned { (one, other) } else { (other, one) });
            }
        }
        pairs
    }
}

/// Where the type that an alias stands for leads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// To a type that is no alias, whatever the arguments are.
    Type,
    /// To its own type parameter of this index.
    Argument { index: usize, through: Through },
    /// Back to an alias on the way.
    Nowhere,
}

/// What stands around the type parameter that an alias leads to. A later one
/// weighs more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Through {
    Nothing,
    Parentheses,
    Projection,
}

/// A type that is being made plain.
struct Work<'l> {
    ty: Id,
    make: Make<'l>,
    /// The types that have to be plain before.
    needs: Vec<Id>,
    /// What the first of them came to. `None` for one that is being made
    /// plain itself: it leads back to itself, and adds nothing here.
    found: Vec<Option<Id>>,
    /// The lowest place, among the types being made plain, of one that this
    /// one led back to.
    back: usize,
}

/// What a type is made of.
enum Make<'l> {
    /// It is plain as it is.
    Plain,
    /// It is the type that it needs.
    Same,
    /// An alias that projects its argument of this index, which it needs. If
    /// an alias passes its argument through another one twice, it is the same
    /// argument the second time, once it is plain.
    Passed(&'l str, Rc<[Id]>, usize),
    /// It needs the type that is projected, and then those that the entries
    /// spread.
    Projection(Rc<[Taken]>),
    /// It needs a type for each [`Part::Spread`]. If these are the parts of
    /// a type that is projected, as many as the projection needs, it needs the
    /// types that the entries spread after them.
    Record(Vec<Part>, Option<Rc<[Taken]>>),
}

enum Part {
    Field(Field),
    /// The fields of a type.
    Spread,
}

/// Terms, and what was found out about them and about the library's aliases.
pub(super) struct Types<'a, 'l> {
    library: &'a Signatures<'l>,
    terms: Vec<Term<'l>>,
    ids: FxHashMap<Term<'l>, Id>,
    /// For each term, whether a type parameter of a signature is in it.
    open: Vec<bool>,
    /// For each term, what it is made plain, once that is known.
    plain: Vec<Option<Id>>,
    ends: FxHashMap<&'l str, End>,
    /// Whether two types of the library are one, whatever stands for the
    /// constants in them ([`Types::alike`]).
    alike: FxHashMap<(Id, Id), bool>,
    /// The steps that are left for the pair of types being looked at.
    left: usize,
    /// Those that are left for comparing arguments on the way.
    aside: usize,
}

impl<'a, 'l> Types<'a, 'l> {
    pub(super) fn new(library: &'a Signatures<'l>) -> Self {
        Types {
            library,
            terms: Vec::new(),
            ids: FxHashMap::default(),
            open: Vec::new(),
            plain: Vec::new(),
            ends: FxHashMap::default(),
            alike: FxHashMap::default(),
            left: 0,
            aside: 0,
        }
    }

    // ── Terms ───────────────────────────────────────────────────────────────

    fn intern(&mut self, term: Term<'l>) -> Id {
        if let Some(&id) = self.ids.get(&term) {
            return id;
        }
        let open = self.has_param(&term);
        // Fewer than the bytes of the library and the steps of a comparison.
        let id = Id(self.terms.len() as u32);
        self.terms.push(term.clone());
        self.open.push(open);
        self.plain.push(None);
        self.ids.insert(term, id);
        id
    }

    fn has_param(&self, term: &Term<'l>) -> bool {
        let mut found = matches!(term, Term::Param(_));
        term.parts(&mut |ty| found |= self.is_open(ty));
        found
    }

    fn is_open(&self, ty: Id) -> bool {
        self.open[ty.0 as usize]
    }

    /// The type parameters that `ty` names, in the order in which it first
    /// does.
    fn params_of(&self, ty: Id) -> Vec<Id> {
        let mut found = Vec::new();
        let mut seen = FxHashSet::default();
        let mut waiting = vec![ty];
        while let Some(ty) = waiting.pop() {
            if !self.is_open(ty) || !seen.insert(ty) {
                continue;
            }
            let term = &self.terms[ty.0 as usize];
            if let Term::Param(_) = term {
                found.push(ty);
            }
            let next = waiting.len();
            term.parts(&mut |part| waiting.push(part));
            waiting[next..].reverse();
        }
        found
    }

    fn term(&self, id: Id) -> Term<'l> {
        self.terms[id.0 as usize].clone()
    }

    /// `ty`, a type of a signature with these type parameters.
    pub(super) fn written<'s>(
        &mut self,
        ty: ast::Type,
        params: &'s [TypeParam<'l>],
    ) -> Written<'s, 'l> {
        let id = self.lower(&ty, Scope::Signature(params));
        Written { id, ty, params }
    }

    /// `later` with the type parameters of an earlier type, by the renaming
    /// `nth`.
    fn renamed(&mut self, later: &Written<'_, 'l>, renaming: &Renaming, nth: usize) -> Id {
        let pairs = renaming.pairs(nth);
        let mut written = Vec::with_capacity(later.params.len());
        for (at, param) in later.params.iter().enumerate() {
            let own = self.intern(Term::Param(param.name));
            let ours = pairs.iter().find(|(theirs, _)| *theirs == own);
            written.push(match ours {
                Some((_, ours)) => *ours,
                None => self.intern(Term::Constant(at)),
            });
        }
        self.lower(&later.ty, Scope::Renamed(later.params, &written))
    }

    /// The term of `ty`, a type written in `scope`.
    ///
    /// It recurses as deep as types lie in one another in one line, which the
    /// parser bounds. So the frames are kept small: a function for each form
    /// that has several parts, and loops where the parts are lowered.
    pub(super) fn lower(&mut self, ty: &ast::Type, scope: Scope<'_, 'l>) -> Id {
        match ty {
            ast::Type::Node(nullable) => {
                let inner = self.part(nullable.inner(), scope);
                match (scope, self.term(inner)) {
                    (Scope::Compared(..), Term::Nullable(_)) => inner,
                    _ => self.intern(Term::Nullable(inner)),
                }
            }
            ast::Type::TypeAtom(inner) => {
                let inner = self.part(inner.inner(), scope);
                self.intern(Term::Parenthesised(inner))
            }
            ast::Type::ListType(list) => {
                let element = self.part(list.element(), scope);
                self.intern(Term::List(element))
            }
            ast::Type::RecordType(record) => self.record(record, scope),
            ast::Type::FnType(function) => {
                let params = self.all(function.params(), scope);
                let ret = self.part(function.ret(), scope);
                self.intern(Term::Function(params, ret))
            }
            ast::Type::NamedType(named) => self.named(named, scope),
            ast::Type::QualUpper(_) | ast::Type::Upper(_) | ast::Type::Builtin(_) => {
                let name = TypeName::cast_element(ty.syntax_element());
                self.name(name, Rc::default(), scope)
            }
        }
    }

    /// The term of a type that a text should have here.
    fn part(&mut self, ty: Option<ast::Type>, scope: Scope<'_, 'l>) -> Id {
        match ty {
            Some(ty) => self.inside(&ty, scope),
            None => self.intern(Term::Missing),
        }
    }

    /// The term of `ty`, which stands inside another type. When no steps are
    /// left, what is still around it stays: it is the same type.
    fn inside(&mut self, ty: &ast::Type, scope: Scope<'_, 'l>) -> Id {
        let mut at = self.lower(ty, scope);
        if let Scope::Compared(..) = scope {
            while self.left > 0
                && let Some(inner) = self.wrapped(at)
            {
                at = inner;
            }
        }
        at
    }

    fn all(&mut self, types: impl Iterator<Item = ast::Type>, scope: Scope<'_, 'l>) -> Rc<[Id]> {
        let mut found = Vec::new();
        for ty in types {
            found.push(self.inside(&ty, scope));
        }
        found.into()
    }

    fn record(&mut self, record: &ast::RecordType, scope: Scope<'_, 'l>) -> Id {
        let mut fields = Vec::new();
        for field in record.fields() {
            fields.push(self.field(&field, scope));
        }
        self.intern(Term::Record(fields.into()))
    }

    fn named(&mut self, named: &ast::NamedTypeNode, scope: Scope<'_, 'l>) -> Id {
        let args = match named.args() {
            Some(args) => self.all(args.args(), scope),
            None => Rc::default(),
        };
        let name = self.name(named.name(), args, scope);
        match named.projection() {
            Some(projection) => {
                let taken = self.taken(&projection, scope);
                self.projection(name, taken)
            }
            None => name,
        }
    }

    fn name(&mut self, name: Option<TypeName>, args: Rc<[Id]>, scope: Scope<'_, 'l>) -> Id {
        let term = match name {
            Some(TypeName::Upper(name)) => match self.parameter(name.text(), scope) {
                Some(id) => return id,
                None => match self.library.type_named(name.text()) {
                    Some((entry, _)) => Term::Declared(entry.name(), args),
                    None => Term::Unknown(name.text().into(), args),
                },
            },
            Some(TypeName::Builtin(word)) => Term::Builtin(word.text().into(), args),
            // A type of the library has no module before its name.
            Some(TypeName::QualUpper(name)) => {
                let tokens = name.syntax().tokens();
                let name = tokens.map(|t| t.text().to_owned()).collect::<String>();
                Term::Unknown(name.into(), args)
            }
            None => Term::Missing,
        };
        self.intern(term)
    }

    /// What `name` stands for if it is a type parameter in `scope`.
    fn parameter(&mut self, name: &str, scope: Scope<'_, 'l>) -> Option<Id> {
        match scope {
            Scope::Signature(params) => {
                let name = params.iter().find(|t| t.name == name)?.name;
                Some(self.intern(Term::Param(name)))
            }
            Scope::Renamed(params, written) => {
                let index = params.iter().position(|t| t.name == name)?;
                written.get(index).copied()
            }
            Scope::Declaration(names, args) | Scope::Compared(names, args) => {
                let index = names.iter().position(|n| n == name)?;
                Some(self.argument(names, args, index))
            }
        }
    }

    /// The argument that stands for the parameter `index` of a declaration.
    fn argument(&mut self, names: NameList<'l>, args: &[Id], index: usize) -> Id {
        args.get(index).copied().unwrap_or_else(|| {
            let name = names.iter().nth(index).unwrap_or_default();
            self.intern(Term::Unknown(name.into(), Rc::default()))
        })
    }

    fn field(&mut self, field: &ast::Field, scope: Scope<'_, 'l>) -> Field {
        Field {
            label: field.label().map_or_else(|| "".into(), |l| l.text().into()),
            optional: field.question().is_some(),
            ty: self.part(field.ty(), scope),
        }
    }

    fn taken(&mut self, projection: &ast::TypeProj, scope: Scope<'_, 'l>) -> Rc<[Taken]> {
        let mut entries = Vec::new();
        for entry in projection.entries() {
            entries.push(match entry {
                ast::Tproj::Label(label) => Taken::Field {
                    label: label.text().into(),
                    optional: false,
                    through: None,
                },
                ast::Tproj::Node(node) => match node.spread() {
                    Some(ty) => Taken::Spread(self.lower(&ty, scope)),
                    None => Taken::Field {
                        label: node.label().map_or_else(|| "".into(), |l| l.text().into()),
                        optional: node.question().is_some(),
                        through: node.projection().map(|p| self.taken(&p, scope)),
                    },
                },
            });
        }
        entries.into()
    }

    /// `ty.{ taken }`. That of a projection is one of what this projects, if
    /// it names no other fields: so a projection of a projection, again and
    /// again, comes to one term.
    fn projection(&mut self, ty: Id, taken: Rc<[Taken]>) -> Id {
        /// What `outer` takes of what `inner` takes, unless `inner` does not
        /// name it.
        fn composed(inner: &[Taken], outer: &[Taken]) -> Option<Rc<[Taken]>> {
            let compose = |entry: &Taken| {
                let Taken::Field {
                    label,
                    optional,
                    through,
                } = entry
                else {
                    return Some(entry.clone());
                };
                inner.iter().find_map(|first| match first {
                    Taken::Field {
                        label: first,
                        optional: was,
                        through: before,
                    } if first == label => Some(Taken::Field {
                        label: label.clone(),
                        optional: *was || *optional,
                        through: match (before, through) {
                            (Some(before), Some(through)) => Some(composed(before, through)?),
                            (before, through) => before.clone().or_else(|| through.clone()),
                        },
                    }),
                    _ => None,
                })
            };
            outer.iter().map(compose).collect()
        }
        let of = match self.term(ty) {
            Term::Projection(of, inner) => composed(&inner, &taken).map(|taken| (of, taken)),
            _ => None,
        };
        let (of, taken) = of.unwrap_or((ty, taken));
        self.intern(Term::Projection(of, taken))
    }

    // ── Declarations ────────────────────────────────────────────────────────

    /// The alias or the record type of this name that the library declares.
    fn declaration(&self, name: &str) -> Option<(&'l Type<'l>, &'a ast::TypeDecl)> {
        let (entry, definition) = self.library.type_named(name)?;
        match definition?.ok()?.node() {
            DefinitionNode::Type(declaration) => Some((entry, declaration)),
            DefinitionNode::Enum(_) | DefinitionNode::Error(_) => None,
        }
    }

    /// The alias of this name, and what stands after its `=`.
    fn alias(&self, name: &str) -> Option<(&'l Type<'l>, ast::Type)> {
        let (entry, declaration) = self.declaration(name)?;
        Some((entry, declaration.aliased()?))
    }

    /// What the alias `name` stands for with these arguments, for a
    /// comparison.
    fn aliased(&mut self, name: &str, args: &[Id]) -> Id {
        match self.alias(name) {
            Some((entry, ty)) => self.lower(&ty, Scope::Compared(entry.params(), args)),
            None => self.intern(Term::Missing),
        }
    }

    /// The same as it is written.
    fn aliased_as_written(&mut self, name: &str, args: &[Id]) -> Id {
        match self.alias(name) {
            Some((entry, ty)) => self.lower(&ty, Scope::Declaration(entry.params(), args)),
            None => self.intern(Term::Missing),
        }
    }

    /// Where the alias `name` leads; `None` if no alias has the name. It is
    /// found out for each alias once.
    fn alias_end(&mut self, name: &str) -> Option<End> {
        /// An alias, and what is left to follow of the type it stands for.
        struct Followed<'l> {
            entry: &'l Type<'l>,
            ty: Option<ast::Type>,
            through: Through,
        }
        let (entry, ty) = self.alias(name)?;
        if let Some(end) = self.ends.get(entry.name()) {
            return Some(*end);
        }
        // An alias that is met again while it is followed leads nowhere. If
        // it is not, its end takes the place of this one.
        let follow = |ends: &mut FxHashMap<_, _>, entry: &'l Type<'l>, ty| {
            ends.insert(entry.name(), End::Nowhere);
            Followed {
                entry,
                ty: Some(ty),
                through: Through::Nothing,
            }
        };
        let mut followed = vec![follow(&mut self.ends, entry, ty)];
        while let Some(alias) = followed.last_mut() {
            let (name, args) = match &alias.ty {
                Some(ast::Type::TypeAtom(inner)) => {
                    alias.through = alias.through.max(Through::Parentheses);
                    alias.ty = inner.inner();
                    continue;
                }
                Some(ast::Type::NamedType(named)) => {
                    if named.projection().is_some() {
                        alias.through = Through::Projection;
                    }
                    (named.name(), named.args())
                }
                Some(ty @ ast::Type::Upper(_)) => {
                    (TypeName::cast_element(ty.syntax_element()), None)
                }
                _ => (None, None),
            };
            let mut end = End::Type;
            if let Some(TypeName::Upper(name)) = name {
                let name = name.text();
                if let Some(index) = alias.entry.params().iter().position(|n| n == name) {
                    let through = alias.through;
                    end = End::Argument { index, through };
                } else if let Some((entry, ty)) = self.alias(name) {
                    match self.ends.get(entry.name()) {
                        None => {
                            followed.push(follow(&mut self.ends, entry, ty));
                            continue;
                        }
                        Some(End::Argument { index, through }) => {
                            alias.through = alias.through.max(*through);
                            alias.ty = args.and_then(|a| a.args().nth(*index));
                            continue;
                        }
                        Some(other) => end = *other,
                    }
                }
            }
            self.ends.insert(alias.entry.name(), end);
            followed.pop();
        }
        self.ends.get(entry.name()).copied()
    }

    // ── Held by reference ───────────────────────────────────────────────────

    /// Whether the values of `member`, a member of a choice, are held by
    /// reference, and it is a named type.
    pub(super) fn held(&mut self, member: Id) -> Result<(), K> {
        let mut at = member;
        // The member's own name, if it is an alias.
        let mut alias: Option<&'l str> = None;
        // The aliases met of those that lead nowhere.
        let mut met: FxHashSet<&'l str> = FxHashSet::default();
        let form = loop {
            match self.term(at) {
                Term::Param(name) => return Err(K::TypeParameterMember { name: name.into() }),
                Term::Unknown(name, _) => return Err(K::UnknownMember { name }),
                Term::Missing => return Err(K::UnknownMember { name: "".into() }),
                Term::Builtin(word, _) if HELD.contains(&&*word) => return Ok(()),
                Term::Builtin(word, _) => {
                    return Err(match alias {
                        Some(name) => K::AliasMember {
                            name: name.into(),
                            end: AliasEnd::Scalar,
                        },
                        None => K::ScalarMember { word },
                    });
                }
                Term::Declared(name, args) => {
                    let Some(end) = self.alias_end(name) else {
                        return self.declared_held(name);
                    };
                    if end == End::Nowhere && !met.insert(name) {
                        return Err(K::AliasCycle { name: name.into() });
                    }
                    alias = alias.or(Some(name));
                    at = match end {
                        End::Argument {
                            index,
                            through: Through::Nothing,
                        } => self.passed_on(name, &args, index),
                        _ => self.aliased_as_written(name, &args),
                    };
                }
                Term::Nullable(_) => break TypeForm::Nullable,
                Term::Parenthesised(_) => break TypeForm::Parenthesised,
                Term::List(_) => break TypeForm::List,
                Term::Function(..) => break TypeForm::Function,
                Term::Record(_) => break TypeForm::Record,
                // Only a type that was made plain, or is being compared, has
                // the others.
                Term::Projection(..) | Term::Member(..) | Term::Within(..) | Term::Constant(_) => {
                    break TypeForm::Projection;
                }
            }
        };
        Err(match alias {
            Some(name) => K::AliasMember {
                name: name.into(),
                end: AliasEnd::Form(form),
            },
            None => K::MemberForm { form },
        })
    }

    /// The same for the type `name` of the library, which is no alias.
    fn declared_held(&self, name: &str) -> Result<(), K> {
        let definition = self.library.type_named(name).and_then(|(_, read)| read);
        match definition.map(|read| read.map(|definition| definition.node())) {
            // Opaque.
            None => Ok(()),
            Some(Err(_)) => Err(K::UnreadableMember { name: name.into() }),
            Some(Ok(DefinitionNode::Type(_) | DefinitionNode::Error(_))) => Ok(()),
            Some(Ok(DefinitionNode::Enum(declaration))) => {
                let has_fields =
                    |case: ast::Case| case.params().is_some_and(|p| p.params().next().is_some());
                if declaration.cases().any(has_fields) {
                    Ok(())
                } else {
                    Err(K::PlainEnumMember { name: name.into() })
                }
            }
        }
    }

    /// The argument that the alias `name` passes on.
    fn passed_on(&mut self, name: &str, args: &[Id], index: usize) -> Id {
        let names = self.alias(name).map(|(entry, _)| entry.params());
        self.argument(names.unwrap_or_default(), args, index)
    }

    // ── Plain types ─────────────────────────────────────────────────────────

    /// `ty` without the aliases and the parentheses around it, down to a
    /// projection or an alias that projects its argument. An alias that leads
    /// nowhere is left as it is. Each alias is a step; the walk ends without
    /// a limit, so it goes on when none is left.
    fn followed(&mut self, ty: Id) -> Id {
        let mut at = ty;
        loop {
            at = match (self.wrapped(at), self.term(at)) {
                (Some(inner), _) => inner,
                (None, Term::Declared(name, args)) if self.alias_end(name) == Some(End::Type) => {
                    self.left = self.left.saturating_sub(1);
                    self.aliased(name, &args)
                }
                _ => return at,
            };
        }
    }

    /// The type in parentheses, or that which an alias only passes on. It is
    /// a step.
    fn wrapped(&mut self, ty: Id) -> Option<Id> {
        let inner = match self.term(ty) {
            Term::Parenthesised(inner) => inner,
            Term::Declared(name, args) => match self.alias_end(name)? {
                End::Argument { index, through } if through < Through::Projection => {
                    self.passed_on(name, &args, index)
                }
                _ => return None,
            },
            _ => return None,
        };
        self.left = self.left.saturating_sub(1);
        Some(inner)
    }

    /// Whether `ty` is a record type; `None` if that takes a closer look. It
    /// looks at no field, so it has an answer for types that are too large to
    /// be made plain.
    fn is_record(&mut self, ty: Id) -> Option<bool> {
        let mut at = ty;
        let mut projected = false;
        loop {
            at = self.followed(at);
            at = match self.term(at) {
                Term::Projection(of, _) => {
                    projected = true;
                    of
                }
                Term::Declared(name, args) => match self.alias_end(name) {
                    Some(End::Argument { index, .. }) => {
                        projected = true;
                        self.passed_on(name, &args, index)
                    }
                    _ => return Some(projected || self.has_body(name)),
                },
                Term::Record(_) => return Some(true),
                Term::Nullable(_) | Term::Member(..) | Term::Within(..) => return None,
                Term::List(_) => return Some(false),
                _ => return Some(projected),
            };
        }
    }

    /// Whether `name` is declared as a record type.
    fn has_body(&self, name: &str) -> bool {
        self.declaration(name)
            .is_some_and(|(_, declaration)| declaration.body().is_some())
    }

    /// Takes this many steps; `None` if there are not so many left.
    fn step(&mut self, steps: usize) -> Option<()> {
        let left = self.left.checked_sub(steps);
        self.left = left.unwrap_or(0);
        left.map(|_| ())
    }

    /// `ty` made plain, or `None` if that takes more steps than are left.
    ///
    /// A type may need others first, and those others again. They wait in a
    /// list and not on the stack, for a library may have a long chain of them.
    /// One that needs itself, which is an error in a program (§5.4(5)), gets
    /// nothing from itself.
    fn plain(&mut self, ty: Id) -> Option<Id> {
        let mut works: Vec<Work<'l>> = Vec::new();
        let mut places: FxHashMap<Id, usize> = FxHashMap::default();
        let mut next = self.plain[ty.0 as usize].is_none().then_some(ty);
        loop {
            if let Some(ty) = next.take() {
                self.step(1)?;
                let (make, needs) = self.make(ty)?;
                places.insert(ty, works.len());
                works.push(Work {
                    ty,
                    make,
                    needs,
                    found: Vec::new(),
                    back: usize::MAX,
                });
            }
            let at = works.len();
            let Some(work) = works.last_mut() else {
                return self.plain[ty.0 as usize];
            };
            if let Some(&need) = work.needs.get(work.found.len()) {
                if let Some(plain) = self.plain[need.0 as usize] {
                    work.found.push(Some(plain));
                } else if let Some(&place) = places.get(&need) {
                    work.back = work.back.min(place);
                    work.found.push(None);
                } else {
                    next = Some(need);
                }
                continue;
            }
            // Everything that it needs was found. An alias may go on from
            // there.
            let made = match (&work.make, work.found.first()) {
                (Make::Plain, _) => Some(work.ty),
                (Make::Same, found) => found.copied().flatten(),
                (Make::Passed(name, args, index), found) => {
                    if let Some(argument) = found.copied().flatten() {
                        let mut args = args.to_vec();
                        args[*index] = argument;
                        work.needs = vec![self.aliased(name, &args)];
                        work.found.clear();
                        work.make = Make::Same;
                        continue;
                    }
                    None
                }
                (Make::Projection(taken), found) => match found.copied().flatten() {
                    Some(of) => Some(self.projected(of, taken, &work.found[1..])?),
                    None => None,
                },
                (Make::Record(parts, taken), _) => {
                    let mut spread = work.found.iter();
                    let mut fields = Vec::new();
                    for part in parts {
                        match part {
                            Part::Field(field) => fields.push(field.clone()),
                            Part::Spread => {
                                self.spread(spread.next().copied().flatten(), &mut fields)?;
                            }
                        }
                    }
                    let record = self.record_of(fields);
                    Some(match taken {
                        Some(taken) => self.selected(record, taken, spread.as_slice())?,
                        None => record,
                    })
                }
            };
            if let Some(made) = made {
                self.plain[made.0 as usize] = Some(made);
            }
            // One that led back to a type that is still being made plain may
            // be another when it is asked for from elsewhere.
            let (ty, back) = (work.ty, work.back);
            if back.saturating_add(1) >= at {
                self.plain[ty.0 as usize] = Some(made.unwrap_or(ty));
            }
            places.remove(&ty);
            works.pop();
            if let Some(work) = works.last_mut() {
                work.found.push(made);
                if back.saturating_add(1) < at {
                    work.back = work.back.min(back);
                }
            }
        }
    }

    /// What `ty` is made of, and the types that it needs for that; `None` if
    /// there are too few steps left.
    fn make(&mut self, ty: Id) -> Option<(Make<'l>, Vec<Id>)> {
        let at = self.followed(ty);
        if at != ty {
            return Some((Make::Same, vec![at]));
        }
        match self.term(ty) {
            Term::Projection(of, taken) => {
                let spread = taken.iter().filter_map(|entry| match entry {
                    Taken::Spread(ty) => Some(*ty),
                    Taken::Field { .. } => None,
                });
                let of = self.followed(of);
                if self.plain[of.0 as usize].is_none() && self.has_parts(of) {
                    let (parts, mut needs) = self.parts(of, Some(&taken))?;
                    needs.extend(spread);
                    return Some((Make::Record(parts, Some(taken)), needs));
                }
                let needs = [of].into_iter().chain(spread).collect();
                return Some((Make::Projection(taken), needs));
            }
            Term::Record(_) => {
                let (parts, needs) = self.parts(ty, None)?;
                return Some((Make::Record(parts, None), needs));
            }
            Term::Declared(name, _) if self.has_body(name) => {
                let (parts, needs) = self.parts(ty, None)?;
                return Some((Make::Record(parts, None), needs));
            }
            Term::Declared(name, args) => {
                if let Some(End::Argument { index, .. }) = self.alias_end(name) {
                    return Some(match args.get(index) {
                        Some(&argument) => (Make::Passed(name, args, index), vec![argument]),
                        None => (Make::Same, vec![self.aliased(name, &args)]),
                    });
                }
            }
            _ => {}
        }
        Some((Make::Plain, Vec::new()))
    }

    /// Whether a projection of `ty` looks at the parts of `ty` that it needs,
    /// and not at all of it. A record type with type arguments may spread two
    /// projections of another one, that two of a third, and so on, each with
    /// arguments of its own: then every field is near, and all of them are
    /// not. Without arguments there is one type for each declaration, which is
    /// made plain once.
    fn has_parts(&mut self, ty: Id) -> bool {
        match self.term(ty) {
            Term::Declared(name, args) => !args.is_empty() && self.has_body(name),
            Term::Projection(of, taken) => {
                let spreads = |entry: &Taken| matches!(entry, Taken::Spread(_));
                taken.iter().any(spreads) && self.is_record(of) == Some(true)
            }
            _ => false,
        }
    }

    /// The parts of `record`, a record type, and of the record types that it
    /// spreads by their names, each of these once; and the other types that
    /// they spread. With `wanted`, a projection of the record, only what may
    /// give a field that it names.
    fn parts(&mut self, record: Id, wanted: Option<&[Taken]>) -> Option<(Vec<Part>, Vec<Id>)> {
        let named = |entry: &Taken| match entry {
            Taken::Field { label, .. } => Some(label.clone()),
            Taken::Spread(_) => None,
        };
        let labels: Option<FxHashSet<Rc<str>>> =
            wanted.map(|taken| taken.iter().filter_map(named).collect());
        let wanted = |label: &str| labels.as_ref().is_none_or(|l| l.contains(label));
        let mut parts = Vec::new();
        let mut needs = Vec::new();
        let mut waiting = VecDeque::from([record]);
        let mut seen = FxHashSet::from_iter([record]);
        while let Some(next) = waiting.pop_front() {
            let mut steps = 1;
            let mut spread = Vec::new();
            match self.term(next) {
                Term::Record(fields) => {
                    steps += fields.len();
                    let given = |f: &&Field| &*f.label == REST || wanted(&f.label);
                    let fields = fields.iter().filter(given);
                    parts.extend(fields.cloned().map(Part::Field));
                }
                Term::Declared(name, args) if self.has_body(name) => {
                    let Some((entry, declaration)) = self.declaration(name) else {
                        continue;
                    };
                    let scope = Scope::Compared(entry.params(), &args);
                    for member in declaration.body().into_iter().flat_map(|b| b.members()) {
                        steps += 1;
                        match member {
                            TypeMember::Field(field) => {
                                if field.label().is_none_or(|label| wanted(label.text())) {
                                    parts.push(Part::Field(self.field(&field, scope)));
                                }
                            }
                            TypeMember::Spread(ty) => spread.push(self.part(ty.ty(), scope)),
                            // It refines the record (§5.4(6)).
                            TypeMember::Invariant(_) => {}
                        }
                    }
                }
                Term::Projection(of, taken)
                    if labels.is_some() && self.is_record(of) == Some(true) =>
                {
                    steps += taken.len();
                    let mut fields = Vec::new();
                    for entry in &*taken {
                        match entry {
                            Taken::Spread(ty) => spread.push(*ty),
                            Taken::Field { label, .. } if wanted(label) => {
                                fields.push(entry.clone());
                            }
                            Taken::Field { .. } => {}
                        }
                    }
                    if !fields.is_empty() {
                        needs.push(self.projection(of, fields.into()));
                        parts.push(Part::Spread);
                    }
                }
                _ => {
                    needs.push(next);
                    parts.push(Part::Spread);
                }
            }
            for ty in spread {
                let ty = self.followed(ty);
                if seen.insert(ty) {
                    waiting.push_back(ty);
                }
            }
            self.step(steps)?;
        }
        Some((parts, needs))
    }

    /// Adds to `fields` those of `ty`, a plain type that is spread. If it is
    /// no record type it is added itself: a type parameter may have any field,
    /// and any other type is the checker's to report.
    fn spread(&mut self, ty: Option<Id>, fields: &mut Vec<Field>) -> Option<()> {
        let Some(ty) = ty else { return Some(()) };
        match self.term(ty) {
            Term::Record(spread) => {
                fields.extend(spread.iter().cloned());
                self.step(spread.len())
            }
            _ => {
                fields.push(Field {
                    label: REST.into(),
                    optional: false,
                    ty,
                });
                Some(())
            }
        }
    }

    /// The plain record type with these fields. A label counts once: the
    /// checker reports a second one. So does a type that is spread. Several of
    /// them stay in the order in which they are written, which is none:
    /// whoever compares two records looks for each in the other.
    fn record_of(&mut self, mut fields: Vec<Field>) -> Id {
        let mut spread = FxHashSet::default();
        fields.retain(|field| &*field.label != REST || spread.insert(field.ty));
        fields.sort_by(|a, b| a.label.cmp(&b.label));
        fields.dedup_by(|later, first| later.label == first.label && &*later.label != REST);
        self.intern(Term::Record(fields.into()))
    }

    /// The projection `taken` of `of`, a plain type; `spread` is what its
    /// entries spread. That of a list or a nullable type belongs inside it
    /// (§5.8).
    fn projected(&mut self, of: Id, taken: &Rc<[Taken]>, spread: &[Option<Id>]) -> Option<Id> {
        let term = match self.term(of) {
            Term::List(element) => Term::List(self.projection(element, taken.clone())),
            Term::Nullable(inner) => Term::Nullable(self.projection(inner, taken.clone())),
            Term::Within(member, record) => {
                Term::Within(member, self.selected(record, taken, spread)?)
            }
            Term::Member(..) => Term::Within(of, self.selected(of, taken, spread)?),
            _ => return self.selected(of, taken, spread),
        };
        Some(self.intern(term))
    }

    /// The record type of what `taken` takes of `of`, a plain type.
    fn selected(&mut self, of: Id, taken: &[Taken], spread: &[Option<Id>]) -> Option<Id> {
        // Its fields, and the type that has those which are not among them.
        let (fields, rest) = match self.term(of) {
            Term::Record(fields) => {
                let rest: Vec<_> = fields.iter().filter(|f| &*f.label == REST).collect();
                let rest = match rest[..] {
                    [] => self.intern(Term::Missing),
                    [rest] => rest.ty,
                    _ => {
                        let rest = rest.into_iter().cloned().collect();
                        self.intern(Term::Record(rest))
                    }
                };
                (fields, rest)
            }
            _ => (Rc::default(), of),
        };
        self.step(taken.len())?;
        let mut spread = spread.iter();
        let mut left = Vec::new();
        for entry in taken {
            match entry {
                Taken::Spread(_) => self.spread(spread.next().copied().flatten(), &mut left)?,
                Taken::Field {
                    label,
                    optional,
                    through,
                } => {
                    let (was, ty) = match fields.binary_search_by(|f| f.label.cmp(label)) {
                        Ok(at) => (fields[at].optional, fields[at].ty),
                        // The checker reports it if no type can have it. It is
                        // kept, so that it makes a difference.
                        Err(_) => (false, self.intern(Term::Member(rest, label.clone()))),
                    };
                    let ty = match through {
                        Some(taken) => self.projection(ty, taken.clone()),
                        None => ty,
                    };
                    left.push(Field {
                        label: label.clone(),
                        optional: was || *optional,
                        ty,
                    });
                }
            }
        }
        Some(self.record_of(left))
    }

    // ── Two types are one ───────────────────────────────────────────────────

    /// Whether `one` and `other`, types of one signature, are one type to the
    /// reader:
    ///
    /// - an alias is what it stands for;
    /// - a record type is its fields in any order (§5.4(1)), with their types
    ///   and whether each may be absent, whether it is written in place,
    ///   declared, or a projection (§5.8), of a type parameter too; a default
    ///   makes no other type;
    /// - two types that hold themselves are one if they are one however far
    ///   they are written out;
    /// - a refinement is its base, a record's `require` lines included, and
    ///   `T??` is `T?`;
    /// - any other type of the library is its name and its arguments;
    /// - a type parameter is itself.
    ///
    /// A name that nothing declares is itself: the checker reports it, and
    /// what else is wrong with a type, such as a second field of one name.
    pub(super) fn same(&mut self, one: Id, other: Id) -> Answer {
        self.aside = LONGEST_ASIDES;
        let mut left = LONGEST_COMPARISON;
        self.compare(one, other, &mut left, 0)
    }

    /// The same for types of two signatures: `earlier` and `later` are one
    /// type if the type parameters of the second can be renamed, no two to one
    /// name, so that it is the first.
    pub(super) fn same_renamed(
        &mut self,
        earlier: &Written<'_, 'l>,
        later: &Written<'_, 'l>,
    ) -> Answer {
        let [ours, theirs] = [earlier, later].map(|ty| self.params_of(ty.id));
        let mut renaming = Renaming::new(ours, theirs);
        // Two that are the same text but for the letters may be so for reasons
        // that no walk comes to the end of.
        if self.renamed(later, &renaming, 0) == earlier.id {
            return Answer::Same;
        }
        let mut left = LONGEST_COMPARISON;
        self.aside = LONGEST_ASIDES;
        if let Some(answer) = self.walk(earlier.id, later.id, Some(&mut renaming), &mut left, 0) {
            return answer;
        }
        // Whatever makes the two one type is among the renamings that are left.
        let mut found = Answer::Different;
        for nth in 0..renaming.ways {
            let later = self.renamed(later, &renaming, nth);
            let mut share = left / (renaming.ways - nth);
            left -= share;
            match self.compare(earlier.id, later, &mut share, 0) {
                Answer::Same => return Answer::Same,
                Answer::Different => {}
                Answer::GivenUp => found = Answer::GivenUp,
            }
            left += share;
        }
        found
    }

    /// Whether two types are one if each type parameter is itself, in as many
    /// steps as are `left`.
    fn compare(&mut self, one: Id, other: Id, left: &mut usize, depth: usize) -> Answer {
        let answer = self.walk(one, other, None, left, depth);
        answer.unwrap_or(Answer::GivenUp)
    }

    /// Looks for a difference between two types. With a `renaming`, the type
    /// parameters are those of two signatures, and it takes in what the walk
    /// finds out about them; `None` says that so few renamings are left that
    /// they can be tried.
    fn walk(
        &mut self,
        one: Id,
        other: Id,
        mut renaming: Option<&mut Renaming>,
        left: &mut usize,
        depth: usize,
    ) -> Option<Answer> {
        // The pairs to look at, each with whether both types are inside a `?`
        // already, and those that were. They are looked at by turns the
        // nearest first, and on one way in to its end: a difference may be
        // near in types without end, or far in one of very many places.
        let mut near = VecDeque::from([(one, other, false)]);
        let mut far = Vec::new();
        let mut seen = FxHashSet::default();
        let mut given_up = false;
        let mut nearest = false;
        let enough = left.saturating_sub(LONGEST_SEARCH);
        loop {
            if let Some(renaming) = &renaming
                && (renaming.ways == 1 || *left <= enough && renaming.ways <= MOST_RENAMINGS)
            {
                return None;
            }
            nearest = !nearest;
            let next = if nearest {
                near.pop_front().or_else(|| far.pop())
            } else {
                far.pop().or_else(|| near.pop_back())
            };
            let Some((one, other, nullable)) = next else {
                break;
            };
            // Whatever comes of the pair: comparisons lie in one another, and
            // only the steps bound how many there are.
            if *left == 0 {
                return Some(Answer::GivenUp);
            }
            *left -= 1;
            // Whether the types mean the same on both sides if they are one
            // term: a type parameter may be renamed.
            let fixed = renaming.is_none() || !self.is_open(one) && !self.is_open(other);
            if fixed && (one == other || self.alike(one, other, left, depth)) {
                continue;
            }
            if *left == 0 {
                return Some(Answer::GivenUp);
            }
            self.left = (*left).min(LONGEST_LOOK);
            *left -= self.left;
            let records = [one, other].map(|ty| self.is_record(ty));
            let differ = matches!(records, [Some(one), Some(other)] if one != other);
            let plain = if differ {
                None
            } else {
                self.plain(one).zip(self.plain(other))
            };
            *left += self.left;
            if differ {
                return Some(Answer::Different);
            }
            let Some((one, other)) = plain else {
                given_up = true;
                continue;
            };
            if fixed && one == other || !seen.insert((one, other, nullable)) {
                continue;
            }
            let mut found = Vec::new();
            let mut add = |one: &[Id], other: &[Id]| {
                let pairs = one.iter().zip(other);
                found.extend(pairs.map(|(one, other)| (*one, *other, false)));
                one.len() == other.len()
            };
            // Whether these type parameters are the same, in any order.
            let mut meet = |one: &[Id], other: &[Id]| match &mut renaming {
                Some(renaming) => renaming.meet(one, other),
                None => one.len() == other.len() && one.iter().all(|ty| other.contains(ty)),
            };
            let same = match (self.term(one), self.term(other)) {
                (Term::Nullable(one), Term::Nullable(other)) => {
                    found.push((one, other, true));
                    true
                }
                (Term::Nullable(one), _) if nullable => {
                    found.push((one, other, true));
                    true
                }
                (_, Term::Nullable(other)) if nullable => {
                    found.push((one, other, true));
                    true
                }
                (Term::List(one), Term::List(other)) => add(&[one], &[other]),
                (Term::Function(one, ret), Term::Function(other, other_ret)) => {
                    add(&[ret], &[other_ret]) && add(&one, &other)
                }
                (Term::Param(_), Term::Param(_)) => meet(&[one], &[other]),
                (Term::Builtin(one, args), Term::Builtin(other, others))
                | (Term::Unknown(one, args), Term::Unknown(other, others)) => {
                    one == other && add(&args, &others)
                }
                (Term::Declared(one, args), Term::Declared(other, others)) => {
                    one == other && add(&args, &others)
                }
                (Term::Record(one), Term::Record(other)) => {
                    let [one, other] = [one, other].map(|fields| self.divided(&fields));
                    let alike =
                        |(a, b): (&Field, &Field)| a.label == b.label && a.optional == b.optional;
                    one.fields.iter().zip(&other.fields).all(alike)
                        && add(&one.types(), &other.types())
                        && add(&one.others, &other.others)
                        && meet(&one.params, &other.params)
                }
                (Term::Member(one, label), Term::Member(other, other_label)) => {
                    label == other_label && add(&[one], &[other])
                }
                (Term::Within(one, record), Term::Within(other, other_record)) => {
                    add(&[one, record], &[other, other_record])
                }
                (Term::Missing, Term::Missing) => true,
                _ => false,
            };
            if !same {
                return Some(Answer::Different);
            }
            if nearest {
                near.extend(found);
            } else {
                far.extend(found);
            }
        }
        Some(if given_up {
            Answer::GivenUp
        } else {
            Answer::Same
        })
    }

    /// Whether a few steps show that `one` and `other` are one type by their
    /// declarations, whatever stands for their arguments. If not, they may be
    /// one type all the same.
    ///
    /// Take two chains of declarations, each of which names the one before it
    /// with several arguments. There is a pair of types for every way from the
    /// last to the first, and few pairs of declarations. So what is found out
    /// about these is kept.
    fn alike(&mut self, one: Id, other: Id, left: &mut usize, depth: usize) -> bool {
        self.left = *left;
        let written = [one, other];
        let followed = written.map(|ty| self.followed(ty));
        *left = self.left;
        let [one, other] = followed;
        one == other
            || self.alike_as(written, depth)
            || followed != written && self.alike_as(followed, depth)
    }

    /// The same for the declarations that the two name themselves. One may be
    /// an alias where the other is a record type.
    fn alike_as(&mut self, types: [Id; 2], depth: usize) -> bool {
        if depth == DEEPEST_ASIDE || self.aside == 0 {
            return false;
        }
        let mut args = Vec::new();
        let [Some(one), Some(other)] = types.map(|ty| self.general(ty, &mut args, depth)) else {
            return false;
        };
        if one == other {
            return true;
        }
        if let Some(&known) = self.alike.get(&(one, other)) {
            return known;
        }
        // While it is not known, it is no reason for itself.
        self.alike.insert((one, other), false);
        let answer = self.aside(one, other, depth);
        if answer == Answer::GivenUp {
            self.alike.remove(&(one, other));
        } else {
            self.alike.insert((one, other), answer == Answer::Same);
        }
        answer == Answer::Same
    }

    /// `ty`, an alias or a record type of the library, with a constant for
    /// each of its arguments; `args` are those that have one already. A name
    /// alone stays: the other type may have it without an argument.
    fn general(&mut self, ty: Id, args: &mut Vec<Id>, depth: usize) -> Option<Id> {
        let Term::Declared(name, own) = self.term(ty) else {
            return None;
        };
        self.declaration(name)?;
        let mut general = Vec::with_capacity(own.len());
        for &arg in &*own {
            self.left = self.aside;
            let arg = self.followed(arg);
            self.aside = self.left;
            if self.aside == 0 {
                return None;
            }
            if let Term::Declared(_, args) | Term::Builtin(_, args) = self.term(arg)
                && args.is_empty()
            {
                general.push(arg);
                continue;
            }
            let same =
                |&at: &usize| args[at] == arg || self.aside(args[at], arg, depth) == Answer::Same;
            let at = (0..args.len()).find(same).unwrap_or(args.len());
            if at == args.len() {
                args.push(arg);
            }
            general.push(self.intern(Term::Constant(at)));
        }
        Some(self.intern(Term::Declared(name, general.into())))
    }

    /// Compares two types on the way, in a few steps.
    fn aside(&mut self, one: Id, other: Id, depth: usize) -> Answer {
        let mut few = self.aside.min(LONGEST_ASIDE);
        self.aside -= few;
        let answer = self.compare(one, other, &mut few, depth + 1);
        self.aside += few;
        answer
    }

    /// The parts of a plain record type, by what they are.
    fn divided(&self, record: &[Field]) -> Divided {
        let mut divided = Divided::default();
        for field in record {
            if &*field.label != REST {
                divided.fields.push(field.clone());
            } else if let Term::Param(_) | Term::Constant(_) = self.terms[field.ty.0 as usize] {
                divided.params.push(field.ty);
            } else {
                divided.others.push(field.ty);
            }
        }
        divided
    }
}

/// A plain record type.
#[derive(Default)]
struct Divided {
    fields: Vec<Field>,
    /// The type parameters that it spreads, in no order.
    params: Vec<Id>,
    /// What else it spreads, as it is written: the checker reports it.
    others: Vec<Id>,
}

impl Divided {
    /// The types of the fields.
    fn types(&self) -> Vec<Id> {
        self.fields.iter().map(|field| field.ty).collect()
    }
}
