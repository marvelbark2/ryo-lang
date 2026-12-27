//! Whether a record fits its entry of the library: the parameters and the
//! result of a function, the class of a type.
//!
//! What an entry says is text, and `ryo_sig` tells only some of the forms of a
//! parameter apart. The others are read here: a block, a choice, a bare type
//! parameter. They become the forms of `ryo_rt` ([`ParamForm`]), and
//! [`check_forms`] compares those with the signature of the native.
//!
//! `crates/ryo-std/tests/bind_structure.rs` does the same for the natives of
//! that crate, whose tests cannot reach this one (D-53). The two are written
//! apart on purpose and share no code: what one of them reads wrongly in the
//! entry of a native that both see, the other finds. The natives of all other
//! crates are seen here alone. For the forms of their entries it is the made-up
//! ones of `tests/made.rs` that show a wrong reading.
//!
//! # Slots
//!
//! An alias, a record or an enum is no more than a name here, and what slot it
//! has is known once an image has its types. So the slot of a name stays open
//! ([`FormType::Open`]) until an image is linked or loaded. The types that the
//! language itself has are the same in every program, and so are their slots:
//! `int`, `str?`, `[T]`, `stream<T>`, `(T) -> bool`. A wrong slot for one of
//! those is found here ([`own_slot`]). Only that of `id<T>` stays open, since
//! the key of the table decides.
//!
//! A type whose entry says `native` is a reference in every program too. It
//! stays open all the same: this module reads the text of one entry, and there
//! such a type is a name like any other. Linking compares it.
//!
//! # Alternatives rejected
//!
//! - **To let `ryo_sig` tell a block, a choice and a bare type parameter
//!   apart**: it splits text and knows nothing of types. The language's own
//!   parser reads them, in a crate that has no reason to know natives.
//! - **To take an unknown text for a type of an open slot**: a form that this
//!   module does not know would then pass as an ordinary parameter. A text
//!   that it cannot read is an error.

use ryo_rt::abi::{
    FormError, FormType, NativeFn, NativeSig, OpaqueType, ParamForm, ResultForm, ResultShape,
    TypeArg, ValueOf, check_forms,
};
use ryo_rt::desc::OpaqueClass;
use ryo_rt::layout::{Repr, ScalarKind, Slot};
use ryo_sig::{Definition, Function, Implementation, Kind, Type};

/// The types that the library calls handles and whose record has the class
/// [`Function`](OpaqueClass::Function) all the same. By symbol, in the order of
/// the bytes.
///
/// A value of the class [`Handle`](OpaqueClass::Handle) ends with its turn, and
/// is refused in a constant and in a `let` of a module. The values of these
/// types stand there: a pattern in a constant (D-86(2)), the others in a `let`
/// (D-124(7)). With the class of a handle such a type could be bound, and no
/// program that uses it would start.
///
/// Each type that a function with the mark `toplevel` gives belongs here, and a
/// test asks for its line. The integrator adds a line, with its reason. One
/// that names no handle of the library is an error, here and in [`VALUES`].
pub(super) const LASTING: &[&str] = &[
    // `sessions` has the mark `toplevel`.
    "std_identity_types_sessions",
    // Its text, and nothing else. A `let` of a module can hold one.
    "std_markup_types_raw",
    // `open` has the mark `toplevel`.
    "std_sql_types_database",
    // The number of a pattern that the image holds.
    "std_text_regex",
    // `broadcast` has the mark `toplevel`.
    "std_topic_types_broadcast",
    // `topic` has the mark `toplevel`.
    "std_topic_types_topic",
    // The number of an atom, whose state is elsewhere. `atom` has the mark
    // `toplevel`.
    "std_turns_atom",
];

/// The types that the library calls handles and whose record may have either
/// class. By symbol, in the order of the bytes.
///
/// A value of one of them need not name a resource, nor ever change. If its
/// owner makes it so, the class is [`Function`](OpaqueClass::Function)
/// (D-86(2)). Whoever binds the type decides, and changes nothing here.
pub(super) const VALUES: &[&str] = &[
    // A schedule.
    "std_cron_types_cron",
    // A command that nobody has run yet.
    "std_sh_types_sh",
    // A piece of a statement.
    "std_sql_types_sql",
];

/// The types with parameters that the language itself has and that are always
/// references.
const REFERENCES: [&str; 3] = ["map", "query", "stream"];

/// What the text of an ordinary type says of a parameter or a result.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Written {
    /// `(A) -> B`.
    Function,
    /// `A | B`.
    Choice,
    /// `T` or `T?`, a type parameter of the function, or another type.
    Type(FormType),
}

/// A piece of a text, as the outermost level shows it: a name or a number, a
/// string, a group in brackets with all that is in it, `->`, `..<`, or any
/// other character by itself. Blanks are none.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Piece<'a> {
    at: usize,
    text: &'a str,
}

impl<'a> Piece<'a> {
    /// What stands between the brackets, if this is a group that `open` begins.
    fn inside(self, open: char) -> Option<&'a str> {
        let inner = self.text.strip_prefix(open)?;
        Some(&inner[..inner.len() - 1])
    }

    fn is_name(self) -> bool {
        self.text
            .starts_with(|c: char| word(c) && !c.is_ascii_digit())
    }

    fn end(self) -> usize {
        self.at + self.text.len()
    }
}

fn word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The offset just after the string that `text` begins with.
fn string_end(text: &str) -> Option<usize> {
    let mut escaped = false;
    for (at, c) in text.char_indices().skip(1) {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return Some(at + 1),
            _ => {}
        }
    }
    None
}

/// The offset just after the bracket that closes the one `text` begins with.
fn group_end(text: &str) -> Option<usize> {
    let mut open = Vec::new();
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        let rest = &text[at..];
        if rest.starts_with("->") {
            at += 2;
            continue;
        }
        if rest.starts_with("..<") {
            at += 3;
            continue;
        }
        match c {
            '(' => open.push(')'),
            '[' => open.push(']'),
            '{' => open.push('}'),
            '<' => open.push('>'),
            ')' | ']' | '}' | '>' if open.pop() != Some(c) => return None,
            '"' => {
                at += string_end(rest)?;
                continue;
            }
            _ => {}
        }
        at += c.len_utf8();
        if open.is_empty() {
            return Some(at);
        }
    }
    None
}

/// The pieces of `text`, or an error if a bracket or a string in it has no end.
fn pieces(text: &str) -> Result<Vec<Piece<'_>>, String> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        let rest = &text[at..];
        let len = match c {
            ' ' | '\t' => {
                at += 1;
                continue;
            }
            '(' | '[' | '{' | '<' => group_end(rest),
            ')' | ']' | '}' | '>' => None,
            '"' => string_end(rest),
            _ if rest.starts_with("->") => Some(2),
            _ if rest.starts_with("..<") => Some(3),
            _ if word(c) => Some(rest.find(|c| !word(c)).unwrap_or(rest.len())),
            _ => Some(c.len_utf8()),
        };
        let len = len.ok_or_else(|| format!("`{text}`: the bracket or string at {at} is open"))?;
        found.push(Piece {
            at,
            text: &rest[..len],
        });
        at += len;
    }
    Ok(found)
}

/// The type parameters of a signature, in the order in which they are
/// declared, without their bounds. The place of one here is the number of its
/// type argument (D-56).
pub(super) fn type_params(signature: &str) -> Result<Vec<&str>, String> {
    let list = pieces(signature)?.first().and_then(|p| p.inside('<'));
    let Some(list) = list else {
        return Ok(Vec::new());
    };
    let list = pieces(list)?;
    list.split(|p| p.text == ",")
        .map(|param| match param {
            [name] if name.is_name() => Ok(name.text),
            [name, colon, _bound] if name.is_name() && colon.text == ":" => Ok(name.text),
            _ => Err(format!("`{signature}`: a type parameter cannot be read")),
        })
        .collect()
}

/// The type in the text of an ordinary parameter: what stands behind its name,
/// without the default.
pub(super) fn type_text(param: &str) -> Result<&str, String> {
    let pieces = pieces(param)?;
    let (first, end) = match &pieces[..] {
        [name, colon, first, ..] if name.is_name() && colon.text == ":" => {
            let equals = pieces.iter().find(|p| p.text == "=");
            (first.at, equals.map_or(param.len(), |p| p.at))
        }
        _ => return Err(format!("`{param}`: no name and type")),
    };
    match param.get(first..end).map(str::trim_end) {
        Some(ty) if !ty.is_empty() => Ok(ty),
        _ => Err(format!("`{param}`: no type")),
    }
}

/// The slot of the type `word`, if it is one of the language's own without
/// parameters, which every table of descriptors begins with. (`id` is none of
/// them: the key of its table decides.)
pub(super) fn own_slot(word: &str) -> Option<Slot> {
    Some(match word {
        "bool" => Slot::scalar(ScalarKind::Bool),
        "date" => Slot::scalar(ScalarKind::Date),
        "decimal" => Slot::scalar(ScalarKind::Decimal),
        "duration" => Slot::scalar(ScalarKind::Duration),
        "float" => Slot::scalar(ScalarKind::Float),
        "int" => Slot::scalar(ScalarKind::Int),
        "time" => Slot::scalar(ScalarKind::Time),
        "Error" | "bytes" | "html" | "json" | "secret" | "str" => Slot::REF,
        _ => return None,
    })
}

/// What `text`, a type, says to a function with the type parameters
/// `type_params`.
pub(super) fn written(text: &str, type_params: &[&str]) -> Result<Written, String> {
    let unreadable = || format!("`{text}`: a type that cannot be read");
    let pieces = pieces(text)?;

    // `(A) -> B`, where `B` can be anything.
    if let [params, arrow, _, ..] = &pieces[..]
        && params.inside('(').is_some()
        && arrow.text == "->"
    {
        return Ok(Written::Function);
    }
    if pieces.iter().any(|p| p.text == "|") {
        for member in pieces.split(|p| p.text == "|") {
            let (Some(first), Some(last)) = (member.first(), member.last()) else {
                return Err(unreadable());
            };
            // A member is a type by itself, and no choice or function.
            let member = &text[first.at..last.end()];
            if !matches!(written(member, type_params)?, Written::Type(_)) {
                return Err(unreadable());
            }
        }
        return Ok(Written::Choice);
    }

    let (atom, nullable) = match &pieces[..] {
        [atom @ .., mark] if mark.text == "?" => (atom, true),
        atom => (atom, false),
    };
    let ty = match atom {
        [group] if group.inside('(').is_some() => {
            match written(group.inside('(').unwrap_or_default(), type_params)? {
                Written::Function if nullable => FormType::Slot(Slot::REF),
                Written::Function => return Ok(Written::Function),
                Written::Choice => return Err(unreadable()),
                Written::Type(ty) => ty,
            }
        }
        [name] if name.is_name() => {
            if let Some(n) = type_params.iter().position(|t| *t == name.text) {
                let n = u8::try_from(n).map_err(|_| unreadable())?;
                FormType::Arg(TypeArg::new(n))
            } else {
                own_slot(name.text).map_or(FormType::Open, FormType::Slot)
            }
        }
        // A list, a record, a map.
        [group] if group.inside('[').is_some() || group.inside('{').is_some() => {
            FormType::Slot(Slot::REF)
        }
        [name, of] if REFERENCES.contains(&name.text) && of.inside('<').is_some() => {
            FormType::Slot(Slot::REF)
        }
        // A type parameter takes no arguments and no refinement.
        [name, next, ..] if type_params.contains(&name.text) && next.text != "." => {
            return Err(unreadable());
        }
        [first, rest @ ..] => {
            let begins =
                first.is_name() || first.inside('[').is_some() || first.inside('{').is_some();
            // Arguments, a refinement, a projection, the name behind a module's.
            let mut after_dot = false;
            let goes_on = rest.iter().all(|p| {
                let fits = match after_dot {
                    true => p.is_name() || p.inside('{').is_some(),
                    false => p.text == "." || p.inside('<').is_some() || p.inside('(').is_some(),
                };
                after_dot = p.text == ".";
                fits
            });
            if !begins || !goes_on || after_dot {
                return Err(unreadable());
            }
            FormType::Open
        }
        [] => return Err(unreadable()),
    };
    Ok(Written::Type(if nullable { or_null(ty) } else { ty }))
}

/// The same type with `null` among its values.
fn or_null(ty: FormType) -> FormType {
    match ty {
        FormType::Open => FormType::Open,
        FormType::Slot(slot) => FormType::Slot(Slot::new(slot.repr, true)),
        FormType::Arg(arg) => FormType::Arg(TypeArg::nullable(arg.index() as u8)),
    }
}

/// The text of each parameter of `function`, an entry of the module with the
/// text `text`.
fn param_texts<'a>(text: &'a str, function: &Function<'_>) -> Vec<&'a str> {
    let params = function.params().iter();
    params.map(|p| cut(text, p.range)).collect()
}

fn cut(text: &str, range: ryo_base::TextRange) -> &str {
    &text[range.start() as usize..range.end() as usize]
}

/// The forms of the parameters and of the result of `function`, an entry of the
/// module with the text `text`. One `match` over the forms of `ryo_sig`, with
/// an arm for each: a new one does not compile before it is written here.
pub(super) fn forms_of(
    text: &str,
    function: &Function<'_>,
) -> Result<(Vec<ParamForm>, ResultForm), String> {
    let type_params = type_params(function.signature())?;
    let texts = param_texts(text, function);
    let mut forms = Vec::with_capacity(texts.len());
    for (i, (param, written_as)) in function.params().iter().zip(&texts).enumerate() {
        forms.push(match param.form {
            ryo_sig::ParamForm::Ordinary => match written(type_text(written_as)?, &type_params)? {
                // Only a last one can be written behind the call.
                Written::Function if i + 1 == texts.len() => ParamForm::Block,
                Written::Function => ParamForm::Ordinary(FormType::Slot(Slot::REF)),
                Written::Choice => ParamForm::Choice,
                Written::Type(ty) => ParamForm::Ordinary(ty),
            },
            ryo_sig::ParamForm::UpdatedReceiver => ParamForm::Receiver,
            ryo_sig::ParamForm::TypeArgument => ParamForm::TypeArg,
            ryo_sig::ParamForm::Job => ParamForm::Job,
            ryo_sig::ParamForm::JobRest => ParamForm::JobArgs,
            ryo_sig::ParamForm::ContextRest => ParamForm::Contexts,
        });
    }
    let result = match cut(text, function.result_range()) {
        "void" => ResultForm::Void,
        "never" => ResultForm::Never,
        ty => match written(ty, &type_params)? {
            Written::Function => ResultForm::Value(FormType::Slot(Slot::REF)),
            Written::Choice => return Err(format!("`{ty}`: a result that is a choice")),
            Written::Type(ty) => ResultForm::Value(ty),
        },
    };
    Ok((forms, result))
}

/// Whether the record `native` is what `function` asks for. An error says what
/// is not.
pub(super) fn function(
    text: &str,
    function: &Function<'_>,
    native: &NativeFn,
) -> Result<(), String> {
    let symbol = native.symbol();
    if function.implementation() != (Implementation::Native { symbol }) {
        let name = function.full_name();
        return Err(format!("`{name}` is not implemented by `{symbol}`"));
    }
    signature(text, function, native.sig())
}

/// Whether a native with the signature `sig` is what `function` asks for.
pub(super) fn signature(
    text: &str,
    function: &Function<'_>,
    sig: &NativeSig<'_>,
) -> Result<(), String> {
    let (forms, result) = forms_of(text, function)?;
    let Err(error) = check_forms(&forms, result, sig) else {
        return Ok(());
    };
    // The parameters of the native are those of the entry without its type
    // arguments, so the numbers of the two can differ.
    let texts = param_texts(text, function);
    let taken: Vec<&str> = (texts.iter().zip(&forms))
        .filter_map(|(text, form)| (*form != ParamForm::TypeArg).then_some(*text))
        .collect();
    let of = match error {
        FormError::Pass { param, .. }
        | FormError::Slot { param, .. }
        | FormError::TypeArg { param, .. } => taken.get(param).copied(),
        FormError::Order { form } => texts.get(form).copied(),
        _ => None,
    };
    let of = of.map(|p| format!(" (`{p}`)")).unwrap_or_default();
    let asked = asked(&forms, result, &texts, cut(text, function.result_range()));
    Err(format!("{error}{of}. The entry asks for {asked}"))
}

/// The signature that the forms ask for, as a native writes it. `texts` are the
/// parameters of the entry, and `result_text` is its result.
fn asked(forms: &[ParamForm], result: ResultForm, texts: &[&str], result_text: &str) -> String {
    let mut params = Vec::new();
    for (form, text) in forms.iter().zip(texts) {
        params.push(match form {
            ParamForm::Ordinary(FormType::Open) => {
                let ty = type_text(text).unwrap_or(text);
                format!("Param::new(/* the slot of `{ty}` */)")
            }
            ParamForm::Ordinary(FormType::Slot(slot)) => format!("Param::new({})", spelled(*slot)),
            ParamForm::Ordinary(FormType::Arg(arg)) => format!("Param::of({})", numbered(*arg)),
            ParamForm::Block => "Param::block()".to_owned(),
            ParamForm::Receiver => "Param::receiver()".to_owned(),
            ParamForm::TypeArg => continue,
            ParamForm::Job => "Param::job()".to_owned(),
            ParamForm::JobArgs => "Param::job_args()".to_owned(),
            ParamForm::Contexts => "Param::contexts()".to_owned(),
            ParamForm::Choice => "Param::choice()".to_owned(),
        });
    }
    let updating = forms.first() == Some(&ParamForm::Receiver);
    let open = format!("/* the slot of `{result_text}` */");
    let result = match result.shape(updating) {
        None if updating => format!("ReceiverAnd(ValueOf::Slot({open}))"),
        None => format!("Value({open})"),
        Some(ResultShape::Void) => "Void".to_owned(),
        Some(ResultShape::Never) => "Never".to_owned(),
        Some(ResultShape::Receiver) => "Receiver".to_owned(),
        Some(ResultShape::Value(slot)) => format!("Value({})", spelled(slot)),
        Some(ResultShape::Arg(arg)) => format!("Arg({})", numbered(arg)),
        Some(ResultShape::ReceiverAnd(ValueOf::Slot(slot))) => {
            format!("ReceiverAnd(ValueOf::Slot({}))", spelled(slot))
        }
        Some(ResultShape::ReceiverAnd(ValueOf::Arg(arg))) => {
            format!("ReceiverAnd(ValueOf::Arg({}))", numbered(arg))
        }
    };
    format!(
        "`NativeSig::new(&[{}], ResultShape::{result})`",
        params.join(", ")
    )
}

fn spelled(slot: Slot) -> String {
    match (slot.repr, slot.nullable) {
        (Repr::Ref, false) => "Slot::REF".to_owned(),
        (Repr::Ref, true) => "Slot::NULLABLE_REF".to_owned(),
        (Repr::Scalar(kind), false) => format!("Slot::scalar(ScalarKind::{kind:?})"),
        (Repr::Scalar(kind), true) => {
            format!("Slot::new(Repr::Scalar(ScalarKind::{kind:?}), true)")
        }
    }
}

fn numbered(arg: TypeArg) -> String {
    let form = if arg.is_nullable() { "nullable" } else { "new" };
    format!("TypeArg::{form}({})", arg.index())
}

/// Whether the record `native` has the class that the kind of `ty` asks for:
/// the same one, but `Function` for a handle of [`LASTING`], and either of the
/// two for one of [`VALUES`]. Whether data is compared in constant time is not
/// compared, since no entry says it.
pub(super) fn opaque(ty: &Type<'_>, native: &OpaqueType) -> Result<(), String> {
    let symbol = native.symbol();
    if ty.implementation() != Some(Implementation::Native { symbol }) {
        let name = ty.name();
        return Err(format!("`{name}` is not implemented by `{symbol}`"));
    }
    let Definition::Opaque(kind) = ty.definition() else {
        return Err(format!("`{}` is no opaque type", ty.name()));
    };
    let class = native.class();
    let (fits, kind, asked) = match kind {
        Kind::Data { encodable } => (
            matches!(class, OpaqueClass::Data { encodable: e, .. } if e == encodable),
            if encodable { "data" } else { "data noencode" },
            format!("OpaqueClass::Data {{ encodable: {encodable}, .. }}"),
        ),
        Kind::Function => (
            class == OpaqueClass::Function,
            "function",
            "OpaqueClass::Function".to_owned(),
        ),
        Kind::Handle if LASTING.contains(&symbol) => (
            class == OpaqueClass::Function,
            "handle",
            "OpaqueClass::Function for this type: its values stand in a constant or in a `let` of \
             a module, where no handle can be (`LASTING`, in \
             crates/ryo-driver/src/natives/check.rs)"
                .to_owned(),
        ),
        Kind::Handle if VALUES.contains(&symbol) => (
            matches!(class, OpaqueClass::Handle | OpaqueClass::Function),
            "handle",
            "OpaqueClass::Handle, or OpaqueClass::Function if a value names no resource and never \
             changes"
                .to_owned(),
        ),
        Kind::Handle => (
            class == OpaqueClass::Handle,
            "handle",
            "OpaqueClass::Handle (OpaqueClass::Function only for a type that `LASTING` or \
             `VALUES` names, in crates/ryo-driver/src/natives/check.rs)"
                .to_owned(),
        ),
    };
    if fits {
        return Ok(());
    }
    Err(format!(
        "its class is {class:?}, and the entry says `kind {kind}`, which asks for {asked}"
    ))
}
