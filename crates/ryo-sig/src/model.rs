//! The parsed form of a manifest file: modules, entries, parameters, marks
//! and effects.
//!
//! Every string in these types borrows from the file's text, and every
//! [`TextRange`] is a byte range of that text.

use ryo_base::TextRange;
use std::fmt;

/// One effect of the closed set of §10.2.
///
/// The variants are declared in the order §10.2 lists the effects; that order
/// is the order of [`Effect::ALL`], of [`Effects::iter`] and of an `effects`
/// line in a manifest file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Effect {
    /// `db.read`
    DbRead,
    /// `db.write`
    DbWrite,
    /// `emit`
    Emit,
    /// `publish`
    Publish,
    /// `net.read`
    NetRead,
    /// `net.idem`
    NetIdem,
    /// `net.write`
    NetWrite,
    /// `state.read`
    StateRead,
    /// `state.write`
    StateWrite,
    /// `time`
    Time,
    /// `fs.read`
    FsRead,
    /// `fs.write`
    FsWrite,
    /// `sh`
    Sh,
    /// `env`
    Env,
}

impl Effect {
    /// Every effect, in the order of §10.2.
    pub const ALL: [Effect; 14] = [
        Effect::DbRead,
        Effect::DbWrite,
        Effect::Emit,
        Effect::Publish,
        Effect::NetRead,
        Effect::NetIdem,
        Effect::NetWrite,
        Effect::StateRead,
        Effect::StateWrite,
        Effect::Time,
        Effect::FsRead,
        Effect::FsWrite,
        Effect::Sh,
        Effect::Env,
    ];

    /// The effect's name as §10.2 writes it, such as `db.read`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Effect::DbRead => "db.read",
            Effect::DbWrite => "db.write",
            Effect::Emit => "emit",
            Effect::Publish => "publish",
            Effect::NetRead => "net.read",
            Effect::NetIdem => "net.idem",
            Effect::NetWrite => "net.write",
            Effect::StateRead => "state.read",
            Effect::StateWrite => "state.write",
            Effect::Time => "time",
            Effect::FsRead => "fs.read",
            Effect::FsWrite => "fs.write",
            Effect::Sh => "sh",
            Effect::Env => "env",
        }
    }

    /// The effect named `name`, or `None` if §10.2 has no such effect.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Effect> {
        Effect::ALL.into_iter().find(|e| e.name() == name)
    }

    const fn bit(self) -> u16 {
        1 << (self as u16)
    }
}

impl fmt::Display for Effect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A set of [`Effect`]s, held in two bytes.
///
/// It displays as an `effects` line writes it: `none`, or the names in the
/// order of §10.2 separated by `", "`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Effects(u16);

impl Effects {
    /// The empty set.
    pub const NONE: Effects = Effects(0);

    /// Whether the set holds `effect`.
    #[must_use]
    pub const fn contains(self, effect: Effect) -> bool {
        self.0 & effect.bit() != 0
    }

    /// The set with `effect` added.
    #[must_use]
    pub const fn with(self, effect: Effect) -> Effects {
        Effects(self.0 | effect.bit())
    }

    /// The union of two sets.
    #[must_use]
    pub const fn union(self, other: Effects) -> Effects {
        Effects(self.0 | other.0)
    }

    /// Whether the set is empty.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// How many effects the set holds.
    #[must_use]
    pub const fn len(self) -> usize {
        self.0.count_ones() as usize
    }

    /// The effects of the set, in the order of §10.2.
    pub fn iter(self) -> impl Iterator<Item = Effect> + Clone {
        Effect::ALL.into_iter().filter(move |e| self.contains(*e))
    }
}

impl FromIterator<Effect> for Effects {
    fn from_iter<I: IntoIterator<Item = Effect>>(iter: I) -> Effects {
        iter.into_iter().fold(Effects::NONE, Effects::with)
    }
}

impl fmt::Debug for Effects {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.iter()).finish()
    }
}

impl fmt::Display for Effects {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_empty() {
            return f.write_str("none");
        }
        for (i, e) in self.iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            f.write_str(e.name())?;
        }
        Ok(())
    }
}

/// What a manifest file declares in its header: a module of the library, or
/// a part of the prelude.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Namespace<'a> {
    /// `module std.<name>`: a module whose functions are reached through
    /// it. A module holds no type and no function of a type: those are in
    /// the prelude.
    Module {
        /// The module's path, such as `std.math`.
        path: &'a str,
    },
    /// `prelude <label>`: entries in the prelude, the functions and types a
    /// program names without a qualifier. The label names this part of the
    /// prelude for people and tools; it is not a module.
    Prelude {
        /// The part's label, such as `text`.
        label: &'a str,
    },
}

impl<'a> Namespace<'a> {
    /// The module path or the prelude label.
    #[must_use]
    pub const fn name(self) -> &'a str {
        match self {
            Namespace::Module { path } => path,
            Namespace::Prelude { label } => label,
        }
    }

    /// The name a file holding this namespace must have, without its
    /// directory and its `.sig` extension: the module path's last segment, or
    /// the prelude label.
    #[must_use]
    pub fn file_stem(self) -> &'a str {
        match self {
            Namespace::Module { path } => path.rsplit('.').next().unwrap_or(path),
            Namespace::Prelude { label } => label,
        }
    }
}

/// How a function or an opaque type is implemented. A definition has no
/// implementation: the compiler lays it out like any other of its kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Implementation<'a> {
    /// `native <symbol>`: by the native (Rust) function, or for an opaque
    /// type the runtime type, that the binding table (T-VM-03) maps `symbol`
    /// to.
    Native {
        /// The symbol, unique in the library.
        symbol: &'a str,
    },
    /// `prelude`, for a function only: a body in Ryo in the prelude's source
    /// (T-SL-05).
    Prelude,
    /// `builtin`, for an opaque type only: the compiler defines the type.
    Builtin,
}

/// What a type entry declares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Definition {
    /// `type Name<params>` and nothing after it: a type of the runtime or of
    /// the compiler, known by its kind. This form exists in the manifest
    /// only and is never given to the language's parser.
    Opaque(Kind),
    /// `type Name = …`: another name for a type.
    Alias,
    /// `type Name { … }`: a record.
    Record,
    /// `enum Name { … }`.
    Enum,
    /// `error Name(…) -> status`.
    Error,
}

/// What the values of an opaque type are, by §6.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// `data` or `data noencode`.
    Data {
        /// Whether the data can be encoded: false for `data noencode`.
        encodable: bool,
    },
    /// `handle`
    Handle,
    /// `function`
    Function,
}

impl Kind {
    /// The kind written `text` on a `kind` line, or `None` if there is none.
    pub(crate) fn from_text(text: &str) -> Option<Kind> {
        match text {
            "data" => Some(Kind::Data { encodable: true }),
            "data noencode" => Some(Kind::Data { encodable: false }),
            "handle" => Some(Kind::Handle),
            "function" => Some(Kind::Function),
            _ => None,
        }
    }
}

/// One mark of a function: something a call of it is checked for that its
/// signature does not say.
///
/// The variants are declared in the order a `marks` line lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Mark {
    /// `member`: read without a call, as `x.name` in the prelude or
    /// `module.name` in a module. The function has no owner.
    Member,
    /// `toplevel`: called only at the places the specification allows a
    /// top-level call.
    Toplevel,
    /// `test`: called only in the body of a test.
    Test,
    /// `waits`: the native may suspend on its own. It does not say that
    /// every call of the function can wait, which is the checker's answer.
    Waits,
}

impl Mark {
    const ALL: [Mark; 4] = [Mark::Member, Mark::Toplevel, Mark::Test, Mark::Waits];

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Mark::Member => "member",
            Mark::Toplevel => "toplevel",
            Mark::Test => "test",
            Mark::Waits => "waits",
        }
    }

    pub(crate) fn from_name(name: &str) -> Option<Mark> {
        Mark::ALL.into_iter().find(|m| m.name() == name)
    }

    const fn bit(self) -> u8 {
        1 << (self as u8)
    }
}

/// The marks of a function: a set of [`Mark`]s, held in one byte.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Marks(u8);

impl Marks {
    /// Whether the set holds `mark`.
    #[must_use]
    pub const fn contains(self, mark: Mark) -> bool {
        self.0 & mark.bit() != 0
    }

    /// The set with `mark` added.
    pub(crate) const fn with(self, mark: Mark) -> Marks {
        Marks(self.0 | mark.bit())
    }

    /// Whether the set is empty: the function has no `marks` line.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The marks of the set, in the order of [`Mark`]'s variants.
    pub fn iter(self) -> impl Iterator<Item = Mark> {
        Mark::ALL.into_iter().filter(move |m| self.contains(*m))
    }
}

impl fmt::Debug for Marks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.iter()).finish()
    }
}

/// One parameter of a function, as the split of its signature finds it.
///
/// Only the parser makes one, so that a later fact of the split (the place
/// of a parameter's name, say) can become a field without breaking a reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Param {
    /// The parameter's text, from its first character (`var` included) to
    /// the last of its type or its default.
    pub range: TextRange,
    /// Which form the text has.
    pub form: ParamForm,
}

/// The form of a parameter. All but the first exist in manifest signatures
/// only (README section 5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ParamForm {
    /// `name: Type` or `name: Type = default`. This crate looks no further
    /// into the type: what else a type may hold in a manifest is the
    /// signature reader's (T-SL-07).
    Ordinary,
    /// `var name: Type` on the first parameter: the function updates its
    /// receiver.
    UpdatedReceiver,
    /// `name: type<X>`: the argument is a type's name.
    TypeArgument,
    /// `name: job`: the argument is a job's name.
    Job,
    /// `...job`: the arguments of the job.
    JobRest,
    /// `...context`: any number of contexts, each with its value.
    ContextRest,
}

/// The stable id of an entry: the same for as long as the entry keeps its
/// file, its name and its place among the overloads of that name there. A
/// later version of the library may order overloads otherwise, so an id is
/// not kept from one version to the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EntryId<'a> {
    /// The module, or the part of the prelude, that the entry stands in.
    pub part: Namespace<'a>,
    /// The name as the entry line writes it, such as `len` or
    /// `Password.hash`.
    pub name: &'a str,
    /// The entry's place, from 0, among the entries of `part` with that
    /// name, in the order of the file.
    pub overload: u32,
}

/// A list of names written `A, B, C` on one line, already validated:
/// iterating it allocates nothing.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct NameList<'a>(&'a str);

impl<'a> NameList<'a> {
    pub(crate) const fn new(text: &'a str) -> NameList<'a> {
        NameList(text)
    }

    /// The names, in the order written.
    pub fn iter(self) -> impl Iterator<Item = &'a str> + Clone {
        self.0.split(", ").filter(|s| !s.is_empty())
    }

    /// Whether the list is empty.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0.is_empty()
    }

    /// How many names the list holds.
    #[must_use]
    pub fn len(self) -> usize {
        self.iter().count()
    }

    /// Whether the list holds `name`.
    #[must_use]
    pub fn contains(self, name: &str) -> bool {
        self.iter().any(|n| n == name)
    }
}

impl fmt::Debug for NameList<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

/// A function of the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Function<'a> {
    pub(crate) leading: &'a str,
    pub(crate) doc: Option<&'a str>,
    pub(crate) range: TextRange,
    pub(crate) declaration: &'a str,
    pub(crate) owner: Option<&'a str>,
    pub(crate) name: &'a str,
    pub(crate) full_name: &'a str,
    pub(crate) name_range: TextRange,
    pub(crate) signature: &'a str,
    pub(crate) signature_range: TextRange,
    pub(crate) params: Vec<Param>,
    pub(crate) result_range: TextRange,
    pub(crate) effects: Effects,
    pub(crate) effects_range: TextRange,
    pub(crate) errors: NameList<'a>,
    pub(crate) errors_range: TextRange,
    pub(crate) marks: Marks,
    pub(crate) implementation: Implementation<'a>,
    pub(crate) implementation_range: TextRange,
}

impl<'a> Function<'a> {
    /// The whole entry line, from `fn` to its last character, without the
    /// line break.
    #[must_use]
    pub const fn declaration(&self) -> &'a str {
        self.declaration
    }

    /// The range of [`Function::declaration`].
    #[must_use]
    pub const fn declaration_range(&self) -> TextRange {
        line_range(self.range, self.declaration)
    }

    /// The function's name without its owner, such as `hash` for
    /// `Password.hash`. It is upper case for a component of the prelude.
    #[must_use]
    pub const fn name(&self) -> &'a str {
        self.name
    }

    /// The type a type-qualified function belongs to, such as `Password` for
    /// `Password.hash`; `None` for any other function.
    #[must_use]
    pub const fn owner(&self) -> Option<&'a str> {
        self.owner
    }

    /// The name as written after `fn`: `len`, or `Password.hash`.
    #[must_use]
    pub const fn full_name(&self) -> &'a str {
        self.full_name
    }

    /// The range of [`Function::full_name`].
    #[must_use]
    pub const fn name_range(&self) -> TextRange {
        self.name_range
    }

    /// The signature: the text after the name, up to the end of the line.
    /// This crate splits it into [`Function::params`] and
    /// [`Function::result_range`], and parses no type and no default in it
    /// (see the crate documentation).
    #[must_use]
    pub const fn signature(&self) -> &'a str {
        self.signature
    }

    /// The range of [`Function::signature`], for reporting a fault found in
    /// it at its place in the file.
    #[must_use]
    pub const fn signature_range(&self) -> TextRange {
        self.signature_range
    }

    /// The parameters, in the order written. Their text is that of
    /// [`Module::text`] at each [`Param::range`].
    #[must_use]
    pub fn params(&self) -> &[Param] {
        &self.params
    }

    /// Whether the function updates its receiver: its first parameter is
    /// written with `var`.
    #[must_use]
    pub fn updates_receiver(&self) -> bool {
        self.params
            .first()
            .is_some_and(|p| p.form == ParamForm::UpdatedReceiver)
    }

    /// The range of the result type: the text after the ` -> ` that follows
    /// the parameter list. Every signature has one, `void` included.
    #[must_use]
    pub const fn result_range(&self) -> TextRange {
        self.result_range
    }

    /// The function's effects.
    #[must_use]
    pub const fn effects(&self) -> Effects {
        self.effects
    }

    /// The range of the `effects` line's value (`none` or the list).
    #[must_use]
    pub const fn effects_range(&self) -> TextRange {
        self.effects_range
    }

    /// The names of the errors the function throws, in ascending order.
    #[must_use]
    pub const fn errors(&self) -> NameList<'a> {
        self.errors
    }

    /// The range of the `errors` line's value (`none` or the list).
    #[must_use]
    pub const fn errors_range(&self) -> TextRange {
        self.errors_range
    }

    /// The function's marks; empty for a function without a `marks` line.
    #[must_use]
    pub const fn marks(&self) -> Marks {
        self.marks
    }

    /// How the function is implemented: `native` or `prelude`.
    #[must_use]
    pub const fn implementation(&self) -> Implementation<'a> {
        self.implementation
    }

    /// The range of the implementation line's value (`native <symbol>` or
    /// `prelude`).
    #[must_use]
    pub const fn implementation_range(&self) -> TextRange {
        self.implementation_range
    }

    /// The comment, doc and blank lines before the entry, exactly as
    /// written.
    #[must_use]
    pub const fn leading(&self) -> &'a str {
        self.leading
    }

    /// The doc block directly above the entry (see [`Entry::doc`]).
    #[must_use]
    pub const fn doc(&self) -> Option<&'a str> {
        self.doc
    }

    /// The range of the entry's lines, from `fn` to the end of its last
    /// detail line (without the final line break).
    #[must_use]
    pub const fn range(&self) -> TextRange {
        self.range
    }
}

/// A type of the library: an opaque type, or the definition of an alias, a
/// record, an enum or an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Type<'a> {
    pub(crate) leading: &'a str,
    pub(crate) doc: Option<&'a str>,
    pub(crate) range: TextRange,
    pub(crate) declaration: &'a str,
    pub(crate) name: &'a str,
    pub(crate) name_range: TextRange,
    pub(crate) params: NameList<'a>,
    pub(crate) params_range: Option<TextRange>,
    pub(crate) definition: Definition,
    pub(crate) implementation: Option<(Implementation<'a>, TextRange)>,
}

impl<'a> Type<'a> {
    /// The whole entry line, from `type`, `enum` or `error` to its last
    /// character, without the line break. For a definition it is a
    /// declaration of §3.3, which the language's parser reads as it stands.
    #[must_use]
    pub const fn declaration(&self) -> &'a str {
        self.declaration
    }

    /// The range of [`Type::declaration`].
    #[must_use]
    pub const fn declaration_range(&self) -> TextRange {
        line_range(self.range, self.declaration)
    }

    /// The type's name, such as `Topic`.
    #[must_use]
    pub const fn name(&self) -> &'a str {
        self.name
    }

    /// The range of [`Type::name`].
    #[must_use]
    pub const fn name_range(&self) -> TextRange {
        self.name_range
    }

    /// The names of the type's parameters, such as `T` and `K` for
    /// `Topic<T, K>`; empty for a type without parameters.
    #[must_use]
    pub const fn params(&self) -> NameList<'a> {
        self.params
    }

    /// The range of the parameter list, from `<` to `>`, if there is one.
    #[must_use]
    pub const fn params_range(&self) -> Option<TextRange> {
        self.params_range
    }

    /// What the entry declares: an opaque type of some kind, or which sort
    /// of definition. The definition's text is in [`Type::declaration`].
    #[must_use]
    pub const fn definition(&self) -> Definition {
        self.definition
    }

    /// How an opaque type is implemented, `native` or `builtin`; `None` for
    /// a definition.
    #[must_use]
    pub const fn implementation(&self) -> Option<Implementation<'a>> {
        match self.implementation {
            Some((implementation, _)) => Some(implementation),
            None => None,
        }
    }

    /// The range of the implementation line's value; `None` for a
    /// definition.
    #[must_use]
    pub const fn implementation_range(&self) -> Option<TextRange> {
        match self.implementation {
            Some((_, range)) => Some(range),
            None => None,
        }
    }

    /// The comment, doc and blank lines before the entry, exactly as
    /// written.
    #[must_use]
    pub const fn leading(&self) -> &'a str {
        self.leading
    }

    /// The doc block directly above the entry (see [`Entry::doc`]).
    #[must_use]
    pub const fn doc(&self) -> Option<&'a str> {
        self.doc
    }

    /// The range of the entry's lines, from `type`, `enum` or `error` to the
    /// end of its last line (without the final line break).
    #[must_use]
    pub const fn range(&self) -> TextRange {
        self.range
    }
}

/// The range of an entry's first line, whose text is `line`.
const fn line_range(entry: TextRange, line: &str) -> TextRange {
    let start = entry.start();
    // The file's length fits in a u32 (the parser checks it first).
    TextRange::new(start, start + line.len() as u32)
}

/// One entry of a manifest file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry<'a> {
    /// A `fn` entry.
    Function(Function<'a>),
    /// A `type`, `enum` or `error` entry.
    Type(Type<'a>),
}

impl<'a> Entry<'a> {
    /// The whole entry line, from its keyword to its last character,
    /// without the line break.
    #[must_use]
    pub const fn declaration(&self) -> &'a str {
        match self {
            Entry::Function(f) => f.declaration(),
            Entry::Type(t) => t.declaration(),
        }
    }

    /// The range of [`Entry::declaration`].
    #[must_use]
    pub const fn declaration_range(&self) -> TextRange {
        match self {
            Entry::Function(f) => f.declaration_range(),
            Entry::Type(t) => t.declaration_range(),
        }
    }

    /// The name as written after the entry's keyword.
    #[must_use]
    pub const fn full_name(&self) -> &'a str {
        match self {
            Entry::Function(f) => f.full_name,
            Entry::Type(t) => t.name,
        }
    }

    /// The range of [`Entry::full_name`].
    #[must_use]
    pub const fn name_range(&self) -> TextRange {
        match self {
            Entry::Function(f) => f.name_range,
            Entry::Type(t) => t.name_range,
        }
    }

    /// How the entry is implemented; `None` for a definition.
    #[must_use]
    pub const fn implementation(&self) -> Option<Implementation<'a>> {
        match self {
            Entry::Function(f) => Some(f.implementation),
            Entry::Type(t) => t.implementation(),
        }
    }

    /// The range of the implementation line's value; `None` for a
    /// definition.
    #[must_use]
    pub const fn implementation_range(&self) -> Option<TextRange> {
        match self {
            Entry::Function(f) => Some(f.implementation_range),
            Entry::Type(t) => t.implementation_range(),
        }
    }

    /// The comment, doc and blank lines before the entry, exactly as
    /// written.
    #[must_use]
    pub const fn leading(&self) -> &'a str {
        match self {
            Entry::Function(f) => f.leading,
            Entry::Type(t) => t.leading,
        }
    }

    /// The entry's documentation: the run of `///` lines that ends directly
    /// above the entry line, exactly as written, from its first `///` to the
    /// end of its last line without that line's break. `None` if the line
    /// above is anything else.
    #[must_use]
    pub const fn doc(&self) -> Option<&'a str> {
        match self {
            Entry::Function(f) => f.doc,
            Entry::Type(t) => t.doc,
        }
    }

    /// The range of the entry's lines.
    #[must_use]
    pub const fn range(&self) -> TextRange {
        match self {
            Entry::Function(f) => f.range,
            Entry::Type(t) => t.range,
        }
    }
}

/// One parsed manifest file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Module<'a> {
    pub(crate) file: &'a str,
    pub(crate) text: &'a str,
    pub(crate) leading: &'a str,
    pub(crate) namespace: Namespace<'a>,
    pub(crate) namespace_range: TextRange,
    pub(crate) entries: Vec<Entry<'a>>,
    pub(crate) trailing: &'a str,
}

impl<'a> Module<'a> {
    /// The file's name as given to [`parse`](super::parse), such as
    /// `core/math.sig`.
    #[must_use]
    pub const fn file(&self) -> &'a str {
        self.file
    }

    /// The file's text.
    #[must_use]
    pub const fn text(&self) -> &'a str {
        self.text
    }

    /// The namespace the file's header declares.
    #[must_use]
    pub const fn namespace(&self) -> Namespace<'a> {
        self.namespace
    }

    /// The range of the module path or prelude label in the header.
    #[must_use]
    pub const fn namespace_range(&self) -> TextRange {
        self.namespace_range
    }

    /// The entries, in the order written.
    #[must_use]
    pub fn entries(&self) -> &[Entry<'a>] {
        &self.entries
    }

    /// The function entries, in the order written.
    pub fn functions(&self) -> impl Iterator<Item = &Function<'a>> {
        self.entries.iter().filter_map(|e| match e {
            Entry::Function(f) => Some(f),
            Entry::Type(_) => None,
        })
    }

    /// The type, enum and error entries, in the order written.
    pub fn types(&self) -> impl Iterator<Item = &Type<'a>> {
        self.entries.iter().filter_map(|e| match e {
            Entry::Type(t) => Some(t),
            Entry::Function(_) => None,
        })
    }

    /// The comment, doc and blank lines before the header, exactly as
    /// written.
    #[must_use]
    pub const fn leading(&self) -> &'a str {
        self.leading
    }

    /// The comment, doc and blank lines after the last entry (after the
    /// header if there is no entry), exactly as written.
    #[must_use]
    pub const fn trailing(&self) -> &'a str {
        self.trailing
    }

    /// The line and column, both from 1, of byte `offset` of the text; the
    /// column counts characters. An offset past the end gives the position
    /// just after the text; one inside a character gives that character's.
    #[must_use]
    pub fn line_column(&self, offset: u32) -> (u32, u32) {
        super::error::line_column(self.text, offset)
    }
}
