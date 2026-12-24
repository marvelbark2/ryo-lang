//! The natives of `ryo_std::bind` against the entries of the library that they
//! are for. Each one has an entry and fits it: in the number of its
//! parameters, in the way each is passed, in its type arguments and in its
//! result; and each opaque type has the class that its kind asks for.
//!
//! `ryo_driver` compares the natives of all crates in the same way, with code
//! of its own (`crates/ryo-driver/src/natives/check.rs`). This one is here so
//! that whoever writes a native of `ryo_std` finds a mistake with the tests of
//! this crate (D-53). Neither may be made to call the other, nor may they come
//! to share a module: a form that one of them reads wrongly in the entry of a
//! native of this crate is found by the other. (The natives of other crates are
//! held against their entries over there alone.) That one looks at the outermost
//! level of a text only; this one parses all of a type, and takes the slots of
//! the language's own types from a table of descriptors.
//!
//! What is not here: which natives are still to be written, and whether the
//! table has one twice. Only `ryo_driver` sees all of it.

use ryo_rt::abi::{
    Args, FormType, Native, NativeCx, NativeFn, NativeSig, OpaqueType, Param, ParamForm,
    ResultForm, ResultShape, Results, Status, TypeArg, ValueOf, check_forms,
};
use ryo_rt::desc::{BUILTIN_COUNT, DescBuilder, DescId, DescTable, OpaqueClass};
use ryo_rt::layout::{Repr, ScalarKind, Slot};
use ryo_sig::{Definition, Entry, Function, Implementation, Kind, Library, Module, Type};
use ryo_std::bind;
use std::fs;
use std::path::{Path, PathBuf};

/// The handles of the library whose natives this crate sees and whose values
/// outlast a turn: a pattern, which stands in a constant (D-86(2)), and an atom,
/// which stands in a `let` of a module (D-124(7)). No handle can be there, so
/// their class is that of a function.
const LASTING: &[&str] = &["std_text_regex", "std_turns_atom"];

// The types of an entry, parsed.

#[derive(Clone, Copy, PartialEq, Debug)]
enum Token<'a> {
    Word(&'a str),
    Text,
    Arrow,
    Sign(char),
}

fn tokens(mut text: &str) -> Vec<Token<'_>> {
    let mut all = Vec::new();
    while let Some(c) = text.chars().next() {
        let len = if c == ' ' {
            1
        } else if let Some(rest) = text.strip_prefix('"') {
            let mut len = 1;
            let mut chars = rest.chars();
            while let Some(c) = chars.next() {
                len += c.len_utf8();
                match c {
                    '"' => break,
                    '\\' => len += chars.next().map_or(0, char::len_utf8),
                    _ => {}
                }
            }
            all.push(Token::Text);
            len
        } else if text.starts_with("->") {
            all.push(Token::Arrow);
            2
        } else if c.is_alphanumeric() || c == '_' {
            let word = text
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .next();
            let word = word.expect("the first part of a split");
            all.push(Token::Word(word));
            word.len()
        } else {
            all.push(Token::Sign(c));
            c.len_utf8()
        };
        text = &text[len..];
    }
    all
}

/// A type as far as a native can tell it from others.
#[derive(Clone, PartialEq, Debug)]
enum Ty<'a> {
    /// A word by itself: a type parameter, a type of the language, another
    /// name.
    Name(&'a str),
    /// A list or a record, written out, or a map, a query or a stream with what
    /// it is of.
    Built,
    /// A name with arguments, with a refinement, or behind another name.
    Other,
    Function,
    Choice(Vec<Ty<'a>>),
    OrNull(Box<Ty<'a>>),
}

/// The tokens that are left. A method gives `None` for what is no type.
struct Parser<'a, 't>(&'t [Token<'a>]);

impl<'a> Parser<'a, '_> {
    fn next(&mut self) -> Option<Token<'a>> {
        let (first, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(*first)
    }

    fn eat(&mut self, token: Token<'_>) -> bool {
        let there = self.0.first() == Some(&token);
        if there {
            self.0 = &self.0[1..];
        }
        there
    }

    /// `A`, or `A | B`, of which none is a function.
    fn ty(&mut self) -> Option<Ty<'a>> {
        let first = self.member()?;
        if !self.eat(Token::Sign('|')) {
            return Some(first);
        }
        let mut members = vec![first, self.member()?];
        while self.eat(Token::Sign('|')) {
            members.push(self.member()?);
        }
        (!members.contains(&Ty::Function)).then_some(Ty::Choice(members))
    }

    /// One type, with its `?`.
    fn member(&mut self) -> Option<Ty<'a>> {
        let ty = match self.next()? {
            Token::Sign('(') => {
                let mut inside = Vec::new();
                while !self.eat(Token::Sign(')')) {
                    inside.push(self.ty()?);
                    if !self.eat(Token::Sign(',')) && self.0.first() != Some(&Token::Sign(')')) {
                        return None;
                    }
                }
                if self.eat(Token::Arrow) {
                    // A `?` behind it is one of the function's result.
                    self.ty()?;
                    return Some(Ty::Function);
                }
                match (inside.pop(), inside.len()) {
                    // A choice belongs to the parameter, and is part of no type.
                    (Some(Ty::Choice(_)), _) => return None,
                    (Some(ty), 0) => ty,
                    _ => return None,
                }
            }
            Token::Sign('[') => {
                self.ty()?;
                if !self.eat(Token::Sign(']')) {
                    return None;
                }
                Ty::Built
            }
            Token::Sign('{') => {
                self.skip_to('}')?;
                Ty::Built
            }
            Token::Word(name) if !name.starts_with(|c: char| c.is_ascii_digit()) => {
                self.name(name)?
            }
            _ => return None,
        };
        Some(if self.eat(Token::Sign('?')) {
            Ty::OrNull(Box::new(ty))
        } else {
            ty
        })
    }

    /// What can stand behind the name of a type.
    fn name(&mut self, name: &'a str) -> Option<Ty<'a>> {
        let mut ty = Ty::Name(name);
        loop {
            if self.eat(Token::Sign('<')) {
                self.ty()?;
                while self.eat(Token::Sign(',')) {
                    self.ty()?;
                }
                if !self.eat(Token::Sign('>')) {
                    return None;
                }
                ty = match ty {
                    Ty::Name("map" | "query" | "stream") => Ty::Built,
                    _ => Ty::Other,
                };
            } else if self.eat(Token::Sign('(')) {
                self.skip_to(')')?;
                ty = Ty::Other;
            } else if self.eat(Token::Sign('.')) {
                match self.next()? {
                    Token::Word(_) => {}
                    Token::Sign('{') => self.skip_to('}')?,
                    _ => return None,
                }
                ty = Ty::Other;
            } else {
                return Some(ty);
            }
        }
    }

    /// Passes over what is left of a group, `close` included. A `<` in it can
    /// be a part of `..<`, and is no bracket.
    fn skip_to(&mut self, close: char) -> Option<()> {
        loop {
            match self.next()? {
                Token::Sign('(') => self.skip_to(')')?,
                Token::Sign('[') => self.skip_to(']')?,
                Token::Sign('{') => self.skip_to('}')?,
                Token::Sign(c) if c == close => return Some(()),
                _ => {}
            }
        }
    }
}

/// The names that a signature declares in `<…>` before its parameters.
fn declared(signature: &str) -> Vec<&str> {
    let all = tokens(signature);
    let mut names = Vec::new();
    if all.first() != Some(&Token::Sign('<')) {
        return names;
    }
    let mut before = Token::Sign(',');
    for token in &all[1..] {
        match (before, token) {
            (_, Token::Sign('>')) => break,
            (Token::Sign(','), Token::Word(name)) => names.push(*name),
            _ => {}
        }
        before = *token;
    }
    names
}

/// The types of one entry, for whoever asks what a native has in their place.
struct Reader<'a> {
    names: Vec<&'a str>,
    descs: DescTable,
}

impl<'a> Reader<'a> {
    fn new(signature: &'a str) -> Reader<'a> {
        Reader {
            names: declared(signature),
            descs: DescBuilder::new().build().expect("a table"),
        }
    }

    /// The type of a parameter, whose text is `name: type`, with or without a
    /// default behind it.
    fn param(&self, text: &'a str) -> Result<Ty<'a>, String> {
        let all = tokens(text);
        let mut parser = match &all[..] {
            [Token::Word(_), Token::Sign(':'), rest @ ..] => Parser(rest),
            _ => return Err(format!("`{text}` has no name with a type")),
        };
        match (parser.ty(), parser.0) {
            (Some(ty), [] | [Token::Sign('='), _, ..]) => Ok(ty),
            _ => Err(format!("the type of `{text}` cannot be read")),
        }
    }

    /// The type of a result.
    fn whole(&self, text: &'a str) -> Result<Ty<'a>, String> {
        let all = tokens(text);
        let mut parser = Parser(&all);
        match (parser.ty(), parser.0) {
            (Some(ty), []) => Ok(ty),
            _ => Err(format!("the type `{text}` cannot be read")),
        }
    }

    /// What a value of the type is at the boundary; `None` for a choice, which
    /// is no type that a value has.
    fn form(&self, ty: &Ty<'_>) -> Option<FormType> {
        Some(match ty {
            Ty::Name(name) => match self.names.iter().position(|n| n == name) {
                Some(i) => FormType::Arg(TypeArg::new(u8::try_from(i).ok()?)),
                None => {
                    let mut own = (0..BUILTIN_COUNT).filter_map(|i| self.descs.get(DescId(i)));
                    let own = own.find(|desc| desc.name() == *name);
                    own.map_or(FormType::Open, |desc| FormType::Slot(desc.slot(false)))
                }
            },
            Ty::Built | Ty::Function => FormType::Slot(Slot::REF),
            Ty::Other => FormType::Open,
            Ty::Choice(_) => return None,
            Ty::OrNull(ty) => match self.form(ty)? {
                FormType::Open => FormType::Open,
                FormType::Slot(slot) => FormType::Slot(Slot::new(slot.repr, true)),
                FormType::Arg(arg) => {
                    FormType::Arg(TypeArg::nullable(u8::try_from(arg.index()).ok()?))
                }
            },
        })
    }
}

/// The bytes of a module from `start` to `end`.
fn part(text: &str, start: u32, end: u32) -> &str {
    &text[start as usize..end as usize]
}

/// The forms that `function`, an entry of the module with the text `text`, has
/// for `ryo_rt`. One `match` over the forms of `ryo_sig`, with an arm for each.
fn forms(text: &str, function: &Function<'_>) -> Result<(Vec<ParamForm>, ResultForm), String> {
    let reader = Reader::new(function.signature());
    let mut forms = Vec::new();
    let mut params = function.params().iter().peekable();
    while let Some(param) = params.next() {
        let form = match param.form {
            ryo_sig::ParamForm::Ordinary => {
                let written = part(text, param.range.start(), param.range.end());
                match reader.param(written)? {
                    Ty::Function if params.peek().is_none() => ParamForm::Block,
                    Ty::Choice(_) => ParamForm::Choice,
                    ty => {
                        let form = reader.form(&ty);
                        let form = form.ok_or_else(|| format!("`{written}`: a type of no slot"))?;
                        ParamForm::Ordinary(form)
                    }
                }
            }
            ryo_sig::ParamForm::UpdatedReceiver => ParamForm::Receiver,
            ryo_sig::ParamForm::TypeArgument => ParamForm::TypeArg,
            ryo_sig::ParamForm::Job => ParamForm::Job,
            ryo_sig::ParamForm::JobRest => ParamForm::JobArgs,
            ryo_sig::ParamForm::ContextRest => ParamForm::Contexts,
        };
        forms.push(form);
    }
    let result = function.result_range();
    let written = part(text, result.start(), result.end());
    let result = match reader.whole(written)? {
        Ty::Name("void") => ResultForm::Void,
        Ty::Name("never") => ResultForm::Never,
        ty => {
            let form = reader.form(&ty);
            ResultForm::Value(form.ok_or_else(|| format!("`{written}`: a result of two types"))?)
        }
    };
    Ok((forms, result))
}

// The records.

/// What is wrong with a native of the signature `sig` for `function`; nothing
/// if it fits.
fn misfit(text: &str, function: &Function<'_>, sig: &NativeSig<'_>) -> Option<String> {
    let (forms, result) = match forms(text, function) {
        Ok(forms) => forms,
        Err(unreadable) => return Some(unreadable),
    };
    let error = check_forms(&forms, result, sig).err()?;
    Some(format!(
        "{error}. The forms of the entry are {forms:?}, and its result is {result:?}; \
         `ryo_rt::abi::ParamForm` says for each what a native has for it"
    ))
}

/// What is wrong with a record of the class `class` for `ty`.
fn wrong_class(ty: &Type<'_>, symbol: &str, class: OpaqueClass) -> Option<String> {
    let Definition::Opaque(kind) = ty.definition() else {
        return Some("the entry is no opaque type".to_owned());
    };
    let fits = match (kind, class) {
        (Kind::Function, OpaqueClass::Function) => true,
        (Kind::Handle, OpaqueClass::Handle) => !LASTING.contains(&symbol),
        (Kind::Handle, OpaqueClass::Function) => LASTING.contains(&symbol),
        (Kind::Data { encodable: asked }, OpaqueClass::Data { encodable, .. }) => {
            asked == encodable
        }
        _ => false,
    };
    (!fits).then(|| {
        format!(
            "the record has the class {class:?} for {kind:?}. The class is the kind of the entry, \
             but `Function` for a handle whose values stand in a constant or in a `let` of a \
             module. `LASTING` names those, here and in crates/ryo-driver/src/natives/check.rs, \
             and the integrator adds the line"
        )
    })
}

/// Everything that is wrong with the records of `functions` and `types`, each
/// with its symbol and its entry in `library`.
fn wrong(library: &Library<'_>, functions: &[NativeFn], types: &[OpaqueType]) -> Vec<String> {
    let entry = |symbol: &str| -> Option<(&Module<'_>, &Entry<'_>)> {
        let modules = library.modules().iter();
        let mut entries = modules.flat_map(|m| m.entries().iter().map(move |e| (m, e)));
        entries.find(|(_, e)| e.implementation() == Some(Implementation::Native { symbol }))
    };
    let missing = |symbol: &str, what: &str| {
        format!(
            "`{symbol}`{}: no {what} of std/sig has `native {symbol}`. Write the symbol as the \
             entry has it, or delete the record",
            home(symbol)
        )
    };
    let misfit_of = |symbol: &str, module: &Module<'_>, entry: &Entry<'_>, error: String| {
        let (line, _) = module.line_column(entry.range().start());
        format!(
            "`{symbol}`{} does not fit its entry (std/sig/{}:{line}, `{}`): {error}",
            home(symbol),
            module.file(),
            entry.declaration()
        )
    };
    let mut all = Vec::new();
    for native in functions {
        let symbol = native.symbol();
        let Some((module, of @ Entry::Function(function))) = entry(symbol) else {
            all.push(missing(symbol, "function"));
            continue;
        };
        if let Some(error) = misfit(module.text(), function, native.sig()) {
            all.push(misfit_of(symbol, module, of, error));
        }
    }
    for native in types {
        let symbol = native.symbol();
        let Some((module, of @ Entry::Type(ty))) = entry(symbol) else {
            all.push(missing(symbol, "type"));
            continue;
        };
        if let Some(error) = wrong_class(ty, symbol, native.class()) {
            all.push(misfit_of(symbol, module, of, error));
        }
    }
    all
}

/// ` (path)` of the `natives.rs` whose text has `symbol`, for a message;
/// nothing if there is none. The natives of `ryo_std::bind` are this crate's
/// own and some of `ryo_rt`.
fn home(symbol: &str) -> String {
    fn find(dir: &Path, quoted: &str) -> Option<PathBuf> {
        fs::read_dir(dir).ok()?.flatten().find_map(|entry| {
            let path = entry.path();
            if path.is_dir() {
                return find(&path, quoted);
            }
            let text = path
                .ends_with("natives.rs")
                .then(|| fs::read_to_string(&path));
            text?.ok()?.contains(quoted).then_some(path)
        })
    }
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let quoted = format!("{symbol:?}");
    let mut homes = ["ryo-std", "ryo-rt"].iter().filter_map(|krate| {
        let path = find(&crates.join(krate).join("src"), &quoted)?;
        let path = path.strip_prefix(&crates).ok()?;
        Some(format!(" (crates/{})", path.display()))
    });
    homes.next().unwrap_or_default()
}

#[test]
fn the_natives_of_this_crate_fit_their_entries() {
    let library = ryo_sig::std_library().expect("the library can be read");
    let functions = bind::FUNCTIONS.concat();
    let types = bind::TYPES.concat();
    let wrong = wrong(library, &functions, &types);
    assert!(wrong.is_empty(), "\n\n- {}\n", wrong.join("\n- "));
    // Those that were there before the first native of this crate.
    assert!(functions.len() >= 5 && !types.is_empty());
}

// Natives and entries that are made up.

const REF: Param = Param::new(Slot::REF);
const T: TypeArg = TypeArg::new(0);
const INT: Slot = Slot::scalar(ScalarKind::Int);
const VALUE: ResultShape = ResultShape::Value(Slot::REF);

/// Declares a native that nobody calls, with its signature.
macro_rules! native {
    ($name:ident, [$($param:expr),*], $result:expr) => {
        #[derive(Debug)]
        struct $name;

        impl Native for $name {
            const SIG: NativeSig<'static> = NativeSig::new(&[$($param),*], $result);

            fn run<'r>(
                _: &mut NativeCx<'_, 'r>,
                _: &Args<'_, 'r>,
                _: &mut Results<'_, 'r>,
            ) -> Status {
                unreachable!("a native that is only compared")
            }
        }
    };
}

native!(
    Knead,
    [Param::receiver(), Param::of(T)],
    ResultShape::Receiver
);
native!(KneadLent, [REF, Param::of(T)], ResultShape::Receiver);
native!(
    KneadLost,
    [Param::receiver(), Param::of(T)],
    ResultShape::Void
);
native!(
    Tear,
    [Param::receiver()],
    ResultShape::ReceiverAnd(ValueOf::Arg(TypeArg::nullable(0)))
);
native!(Weigh, [REF, REF], ResultShape::Value(INT));
native!(WeighOne, [REF], ResultShape::Value(INT));

/// An entry for each form of a parameter.
const BAKERY: &str = r#"prelude bakery

type Oven<T>
    kind handle
    native bakery_oven

type Recipe
    kind data noencode
    native bakery_recipe

type Loaf
    kind data
    native bakery_loaf

type Bell
    kind function
    native bakery_bell

fn knead<T: data>(var dough: [T], x: T) -> void
    effects none
    errors none
    native bakery_knead

fn tear<T>(var dough: [T]) -> T?
    effects none
    errors none
    native bakery_tear

fn weigh(loaf: Loaf, unit: bytes | str = "g | kg") -> int
    effects none
    errors none
    native bakery_weigh

fn bake<A, B: ordered>(b: B, a: A?, rows: [B], o: Oven<A>, minutes: int? = null) -> Oven<A>
    effects none
    errors none
    native bakery_bake

fn proof<T>(name: str = "a = (b", body: () -> T) -> T
    effects none
    errors none
    native bakery_proof

fn sort<T, K>(xs: [T], by: (T) -> K, down: bool) -> [{ key: K, value: [T] }]
    effects none
    errors none
    native bakery_sort

fn each(steps: [(int) -> str], last: (() -> str)? = null) -> void
    effects none
    errors none
    native bakery_each

fn scale<T>(t: type<T>, by: float) -> T
    effects none
    errors none
    native bakery_scale

fn order(j: job, wait: duration, ...job) -> void
    effects emit
    errors none
    native bakery_order

fn shift<T>(...context, body: () -> T) -> T
    effects none
    errors none
    native bakery_shift

fn burn(at: time) -> never
    effects none
    errors none
    native bakery_burn

fn mould<T>(crumbs: stream<T>) -> (T) -> bool
    effects none
    errors none
    native bakery_mould

fn taste<T>(crumbs: stream<T>?) -> ((T) -> bool)?
    effects none
    errors none
    native bakery_taste
"#;

fn bakery() -> Library<'static> {
    Library::parse([("bakery.sig", BAKERY)]).expect("a library")
}

fn entry<'l>(library: &'l Library<'l>, symbol: &str) -> (&'l str, &'l Function<'l>) {
    let modules = library.modules().iter();
    let mut functions = modules.flat_map(|m| m.functions().map(move |f| (m.text(), f)));
    functions
        .find(|(_, f)| f.implementation() == Implementation::Native { symbol })
        .unwrap_or_else(|| panic!("no entry {symbol}"))
}

/// The entry `symbol` takes a native of the first signature and of none of the
/// others.
#[track_caller]
fn takes(symbol: &str, right: (&[Param], ResultShape), others: &[(&[Param], ResultShape)]) {
    let library = bakery();
    let (text, function) = entry(&library, symbol);
    let error = misfit(text, function, &NativeSig::new(right.0, right.1));
    assert_eq!(error, None, "{symbol}");
    for (params, result) in others {
        let error = misfit(text, function, &NativeSig::new(params, *result));
        assert!(error.is_some(), "{symbol}: {params:?} -> {result:?}");
    }
}

const fn scalar(kind: ScalarKind) -> Param {
    Param::new(Slot::scalar(kind))
}

/// `var`: moved to the native, and given back with the result.
#[test]
fn an_updated_receiver_is_moved() {
    let receiver = Param::receiver();
    let x = Param::of(T);
    assert_eq!(receiver.pass, ryo_rt::abi::Pass::Move);
    takes(
        "bakery_knead",
        (&[receiver, x], ResultShape::Receiver),
        &[
            (&[REF, x], ResultShape::Receiver),
            (&[receiver, x], ResultShape::Void),
            (&[receiver, x], VALUE),
            (&[receiver, Param::moved_of(T)], ResultShape::Receiver),
            (&[receiver, REF], ResultShape::Receiver),
            (&[x, receiver], ResultShape::Receiver),
            (&[receiver], ResultShape::Receiver),
        ],
    );
    let gives = |of| ResultShape::ReceiverAnd(of);
    takes(
        "bakery_tear",
        (&[receiver], gives(ValueOf::Arg(TypeArg::nullable(0)))),
        &[
            (&[REF], gives(ValueOf::Arg(TypeArg::nullable(0)))),
            (&[receiver], gives(ValueOf::Arg(T))),
            (&[receiver], gives(ValueOf::Slot(Slot::NULLABLE_REF))),
            (&[receiver], ResultShape::Arg(TypeArg::nullable(0))),
            (&[receiver], ResultShape::Receiver),
        ],
    );
}

#[test]
fn a_choice_is_one_reference() {
    let int = ResultShape::Value(INT);
    takes(
        "bakery_weigh",
        (&[REF, Param::choice()], int),
        &[
            (&[REF, Param::new(Slot::NULLABLE_REF)], int),
            (&[REF, Param::of(T)], int),
            (&[REF, REF, REF], int),
            (&[REF], int),
            (&[REF, REF], VALUE),
        ],
    );
}

/// `b: B` comes first and is the second type argument.
#[test]
fn ordinary_parameters_and_the_numbers_of_type_arguments() {
    let [a, b] = [TypeArg::nullable(0), TypeArg::new(1)].map(Param::of);
    let minutes = Param::new(Slot::new(Repr::Scalar(ScalarKind::Int), true));
    takes(
        "bakery_bake",
        (&[b, a, REF, REF, minutes], VALUE),
        &[
            (&[Param::of(T), a, REF, REF, minutes], VALUE),
            (&[b, Param::of(T), REF, REF, minutes], VALUE),
            (&[b, a, b, REF, minutes], VALUE),
            (&[b, a, REF, a, minutes], VALUE),
            (&[b, a, REF, REF, Param::new(INT)], VALUE),
            (&[b, a, REF, REF, minutes], ResultShape::Arg(T)),
        ],
    );
    // What slot a name has is not known here.
    let library = bakery();
    let (text, bake) = entry(&library, "bakery_bake");
    let params = [b, a, REF, Param::new(INT), minutes];
    assert_eq!(misfit(text, bake, &NativeSig::new(&params, VALUE)), None);
}

#[test]
fn a_block_is_the_last_function() {
    let result = ResultShape::Arg(T);
    takes(
        "bakery_proof",
        (&[REF, Param::block()], result),
        &[
            (&[REF, Param::new(Slot::NULLABLE_REF)], result),
            (&[REF, Param::of(T)], result),
            (&[REF], result),
            (&[REF, REF], VALUE),
        ],
    );
    let library = bakery();
    let forms_of = |symbol| {
        let (text, function) = entry(&library, symbol);
        forms(text, function).expect("an entry that can be read").0
    };
    let fixed = |slot| ParamForm::Ordinary(FormType::Slot(slot));
    let reference = fixed(Slot::REF);
    assert_eq!(forms_of("bakery_proof"), [reference, ParamForm::Block]);
    // One that is not the last, one inside a list, and one that can be null.
    let down = fixed(Slot::scalar(ScalarKind::Bool));
    assert_eq!(forms_of("bakery_sort"), [reference, reference, down]);
    assert_eq!(
        forms_of("bakery_each"),
        [reference, fixed(Slot::NULLABLE_REF)]
    );
    takes(
        "bakery_each",
        (&[REF, Param::new(Slot::NULLABLE_REF)], ResultShape::Void),
        &[(&[REF, Param::block()], ResultShape::Void)],
    );
    takes(
        "bakery_sort",
        (&[REF, REF, scalar(ScalarKind::Bool)], VALUE),
        &[(&[REF, REF, REF], VALUE)],
    );
}

/// A function as the result is a reference, and null only if the entry says so;
/// and so is a stream.
#[test]
fn a_function_and_a_stream_are_references() {
    let null = Param::new(Slot::NULLABLE_REF);
    let null_value = ResultShape::Value(Slot::NULLABLE_REF);
    takes(
        "bakery_mould",
        (&[REF], VALUE),
        &[
            (&[REF], null_value),
            (&[REF], ResultShape::Arg(T)),
            (&[null], VALUE),
            (&[Param::new(INT)], VALUE),
        ],
    );
    takes(
        "bakery_taste",
        (&[null], null_value),
        &[(&[null], VALUE), (&[REF], null_value)],
    );
}

#[test]
fn a_type_argument_is_no_parameter() {
    let by = scalar(ScalarKind::Float);
    let result = ResultShape::Arg(T);
    takes(
        "bakery_scale",
        (&[by], result),
        &[(&[REF, by], result), (&[], result), (&[by], VALUE)],
    );
}

#[test]
fn a_job_with_its_arguments_and_contexts() {
    let wait = scalar(ScalarKind::Duration);
    let void = ResultShape::Void;
    takes(
        "bakery_order",
        (&[Param::job(), wait, Param::job_args()], void),
        &[
            (&[REF, wait], void),
            (&[REF, REF, REF], void),
            (&[REF, wait, Param::new(Slot::NULLABLE_REF)], void),
            (&[Param::moved(Slot::REF), wait, REF], void),
        ],
    );
    let result = ResultShape::Arg(T);
    takes(
        "bakery_shift",
        (&[Param::contexts(), Param::block()], result),
        &[(&[Param::block()], result), (&[REF, REF, REF], result)],
    );
    takes(
        "bakery_burn",
        (&[scalar(ScalarKind::Time)], ResultShape::Never),
        &[
            (&[scalar(ScalarKind::Time)], void),
            (&[REF], ResultShape::Never),
        ],
    );
}

/// The records of a table: what is right says nothing, and each mistake is
/// named with its symbol and its entry.
#[test]
fn a_wrong_record_is_named_with_its_entry() {
    let library = bakery();
    let right = [
        NativeFn::new::<Knead>("bakery_knead"),
        NativeFn::new::<Tear>("bakery_tear"),
        NativeFn::new::<Weigh>("bakery_weigh"),
    ];
    let recipe = OpaqueClass::Data {
        encodable: false,
        constant_time: true,
    };
    let types = [
        OpaqueType::new("bakery_oven", OpaqueClass::Handle),
        OpaqueType::new("bakery_recipe", recipe),
        OpaqueType::new("bakery_bell", OpaqueClass::Function),
    ];
    assert_eq!(wrong(&library, &right, &types), [""; 0]);

    let one = |functions: &[NativeFn], types: &[OpaqueType], parts: &[&str]| {
        let wrong = wrong(&library, functions, types);
        assert_eq!(wrong.len(), 1, "{wrong:#?}");
        for part in parts {
            assert!(wrong[0].contains(part), "{part:?} is not in: {}", wrong[0]);
        }
    };
    let knead = "std/sig/bakery.sig:19, `fn knead<T: data>(var dough: [T], x: T) -> void`";
    one(
        &[NativeFn::new::<KneadLent>("bakery_knead")],
        &[],
        &["`bakery_knead`", knead, "parameter 0 is not moved"],
    );
    one(
        &[NativeFn::new::<KneadLost>("bakery_knead")],
        &[],
        &["`bakery_knead`", knead, "result"],
    );
    one(
        &[NativeFn::new::<WeighOne>("bakery_weigh")],
        &[],
        &["`bakery_weigh`", "1 native parameters for 2"],
    );
    one(
        &[NativeFn::new::<Weigh>("bakery_wiegh")],
        &[],
        &[
            "`bakery_wiegh`",
            "no function of std/sig",
            "delete the record",
        ],
    );
    // The entry of a type is none for a function, nor the other way round.
    one(
        &[NativeFn::new::<Weigh>("bakery_oven")],
        &[],
        &["`bakery_oven`", "no function of std/sig"],
    );
    one(
        &[],
        &[OpaqueType::new("bakery_weigh", OpaqueClass::Handle)],
        &["`bakery_weigh`", "no type of std/sig"],
    );
    one(
        &[],
        &[OpaqueType::new("bakery_oven", OpaqueClass::Function)],
        &[
            "`bakery_oven`",
            "std/sig/bakery.sig:3, `type Oven<T>`",
            "`LASTING`",
            "the integrator adds the line",
        ],
    );
}

#[test]
fn a_class_is_the_kind_of_the_entry() {
    let library = bakery();
    let data = |encodable| OpaqueClass::Data {
        encodable,
        constant_time: false,
    };
    let classes = [
        OpaqueClass::Handle,
        OpaqueClass::Function,
        data(true),
        data(false),
    ];
    let types: Vec<&Type<'_>> = library.modules()[0].types().collect();
    for (name, right) in [("Oven", 0), ("Bell", 1), ("Loaf", 2), ("Recipe", 3)] {
        let ty = types.iter().find(|ty| ty.name() == name).expect("a type");
        for (i, class) in classes.into_iter().enumerate() {
            let error = wrong_class(ty, "bakery_any", class);
            assert_eq!(error.is_none(), i == right, "{name}: {class:?}");
        }
    }
    // The handles whose values last are such in the real library.
    let library = ryo_sig::std_library().expect("the library can be read");
    let all: Vec<&Type<'_>> = library.modules().iter().flat_map(Module::types).collect();
    for symbol in LASTING {
        let native = Some(Implementation::Native { symbol });
        let ty = all.iter().find(|ty| ty.implementation() == native);
        let ty = ty.unwrap_or_else(|| panic!("`LASTING` names {symbol}, which is no type"));
        assert_eq!(
            ty.definition(),
            Definition::Opaque(Kind::Handle),
            "{symbol}"
        );
        assert_eq!(wrong_class(ty, symbol, OpaqueClass::Function), None);
        assert!(
            wrong_class(ty, symbol, OpaqueClass::Handle).is_some(),
            "{symbol}"
        );
        assert!(wrong_class(ty, symbol, data(true)).is_some());
    }
}

/// The message of a wrong record says where it is.
#[test]
fn a_record_is_found_in_its_file() {
    assert_eq!(
        home("std_turns_sleep"),
        " (crates/ryo-rt/src/atom/natives.rs)"
    );
    assert_eq!(home("std_turns"), "");
}

#[test]
fn texts_that_are_no_types() {
    let reader = Reader::new("<T, Long: ordered, U>(…)");
    assert_eq!(reader.names, ["T", "Long", "U"]);
    for text in [
        "",
        "T T",
        "T??",
        "[T",
        "(T, U)",
        "()",
        "-> T",
        "T |",
        "map<T",
        "{ a: T",
        "a.",
        "1",
        "T = 1",
        "[]",
        "= 1",
        "T]",
        "a..b",
        "\"T\"",
        "(bytes | str)",
        "(bytes | str)?",
        "(bytes | str) | json",
        "bytes | (T) -> U",
        "((T) -> U) | str",
    ] {
        assert!(reader.whole(text).is_err(), "{text:?}");
    }
    for text in [
        "", "x", "x:", "x: = 1", "x: T =", "x T", "x: T U", ": T", "...job",
    ] {
        assert!(reader.param(text).is_err(), "{text:?}");
    }
    let form = |text| reader.whole(text).ok().and_then(|ty| reader.form(&ty));
    let arg = |arg| Some(FormType::Arg(arg));
    assert_eq!(form("U"), arg(TypeArg::new(2)));
    assert_eq!(form("(Long)?"), arg(TypeArg::nullable(1)));
    assert_eq!(form("int(0..<10)"), Some(FormType::Open));
    assert_eq!(
        form("map<str, (T) -> U>?"),
        Some(FormType::Slot(Slot::NULLABLE_REF))
    );
    for (text, slot) in [
        ("stream<T>", Slot::REF),
        ("query<Row>?", Slot::NULLABLE_REF),
    ] {
        assert_eq!(form(text), Some(FormType::Slot(slot)), "{text}");
    }
    for text in ["id<Row>", "streams<T>"] {
        assert_eq!(form(text), Some(FormType::Open), "{text}");
    }
    assert_eq!(form("bytes | str"), None);
    assert_eq!(form("(T) -> bytes | str"), Some(FormType::Slot(Slot::REF)));
}

/// This reader can read every native entry, not only those of this crate, and
/// finds a parameter more and one less.
#[test]
fn every_entry_of_the_library_can_be_read() {
    let library = ryo_sig::std_library().expect("the library can be read");
    let mut count = 0;
    for module in library.modules() {
        for function in module.functions() {
            let Implementation::Native { symbol } = function.implementation() else {
                continue;
            };
            count += 1;
            let (forms, result) =
                forms(module.text(), function).unwrap_or_else(|e| panic!("`{symbol}`: {e}"));
            let taken = forms.iter().filter(|f| **f != ParamForm::TypeArg);
            let mut params: Vec<Param> = taken.map(|f| f.param().unwrap_or(REF)).collect();
            let updating = forms.first() == Some(&ParamForm::Receiver);
            let shape = result.shape(updating).unwrap_or(match updating {
                true => ResultShape::ReceiverAnd(ValueOf::Slot(Slot::REF)),
                false => VALUE,
            });
            let error =
                |params: &[Param]| misfit(module.text(), function, &NativeSig::new(params, shape));
            assert_eq!(error(&params), None, "`{symbol}`");
            params.push(REF);
            assert!(error(&params).is_some(), "`{symbol}`: one parameter more");
            params.pop();
            if params.pop().is_some() {
                assert!(error(&params).is_some(), "`{symbol}`: one parameter less");
            }
        }
    }
    assert!(count >= 250, "{count} native functions");
    // The one function of the library that is last and can be null.
    let (text, rate) = entry(library, "std_web_limits_rate");
    let key = forms(text, rate)
        .expect("an entry that can be read")
        .0
        .pop();
    let nullable = ParamForm::Ordinary(FormType::Slot(Slot::NULLABLE_REF));
    assert_eq!(key, Some(nullable));
}
