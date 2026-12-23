//! Every kind of fault, each in a line with a `»` at the place that the
//! reader must name, next to lines that are almost the same and are read.

use super::support::{
    PRELUDE, TYPES, accepted, accepted_with, library, native, refused, refused_with,
};
use ryo_sema::sig::{AliasEnd, SignatureErrorKind as K, Signatures, TypeForm};
use ryo_sig::ParamForm;

fn text(s: &str) -> Box<str> {
    s.into()
}

// ── The place itself ────────────────────────────────────────────────────────

#[test]
fn the_place_counts_lines_and_characters_from_one() {
    let source = format!(
        "prelude t\n\n# é\nfn mark(s: str, fill: str = \"é\", x: str|bytes) -> str\n{}",
        native("t_mark")
    );
    let library = library(&[("t.sig", &source)]);
    let read = Signatures::new(&library);
    let (_, first) = read.signatures().next().unwrap();
    let error = first.unwrap_err();
    assert_eq!((error.line(), error.column()), (4, 40));
    assert_eq!(&source[error.range().to_usize()], "|");
    assert!(error.to_string().starts_with("t.sig:4:40: "), "{error}");
}

// ── Names ───────────────────────────────────────────────────────────────────

#[test]
fn a_reserved_word_names_no_function() {
    let kind = |word| K::ReservedFunctionName { name: text(word) };
    refused("fn »match(x: str) -> str", &kind("match"));
    accepted("fn matches(x: str) -> str");
    // The owner's dot changes nothing, and a word that is reserved only at
    // the head of a declaration is a name.
    refused("fn Reel.»let(x: str) -> str", &kind("let"));
    accepted("fn Reel.get(x: str) -> str");
    accepted("fn table(x: str) -> str");
    // It is looked at before the signature, which is wrong too.
    refused("fn »in<t>(x: strr) -> str", &kind("in"));
    // Nor a function of a module.
    let source = format!("module std.t\n\nfn while(x: str) -> str\n{}", native("t_f"));
    let library = library(&[("t.sig", &source)]);
    let read = Signatures::new(&library);
    let error = read.signatures().next().unwrap().1.unwrap_err();
    assert_eq!(*error.kind(), kind("while"));
    assert_eq!((error.line(), error.column()), (3, 4));
}

#[test]
fn a_reserved_word_names_no_parameter() {
    let kind = |word| K::ReservedParameterName { name: text(word) };
    refused("fn f(x: str, »in: str) -> str", &kind("in"));
    accepted("fn f(x: str, inn: str) -> str");
    refused("fn f(var »let: [str]) -> void", &kind("let"));
    accepted("fn f(var lets: [str]) -> void");
    refused("fn f<T>(»it: type<T>) -> T", &kind("it"));
    accepted("fn f<T>(its: type<T>) -> T");
    refused("fn f(»for: job) -> void", &kind("for"));
    accepted("fn f(type: job) -> void");
}

#[test]
fn a_parameter_name_is_used_once() {
    let kind = K::DuplicateParameter { name: text("a") };
    refused("fn f(a: str, b: str, »a: int) -> str", &kind);
    accepted("fn f(a: str, b: str, c: int) -> str");
    refused("fn f<T>(a: str, »a: type<T>) -> T", &kind);
    accepted("fn f<T>(a: str, b: type<T>) -> T");
    refused("fn f(a: job, »a: str, ...job) -> void", &kind);
    accepted("fn f(a: job, b: str, ...job) -> void");
}

// ── Type parameters ─────────────────────────────────────────────────────────

#[test]
fn a_list_of_type_parameters_is_not_empty() {
    refused("fn f<»>(x: str) -> str", &K::MissingTypeParameter);
    accepted("fn f<T>(x: T) -> str");
    refused("fn f<T, »>(x: T) -> str", &K::MissingTypeParameter);
    refused("fn f<», T>(x: T) -> str", &K::MissingTypeParameter);
    refused("fn f<»: number>(x: str) -> str", &K::MissingTypeParameter);
    refused("fn f< »>(x: str) -> str", &K::MissingTypeParameter);
    refused("fn f<T,», K>(x: T, y: K) -> str", &K::MissingTypeParameter);
}

#[test]
fn type_parameters_have_one_spacing() {
    for line in [
        "fn f<T»,K>(x: T, y: K) -> str",
        "fn f<T»,  K>(x: T, y: K) -> str",
        "fn f<T»,\tK>(x: T, y: K) -> str",
        "fn f<T» , K>(x: T, y: K) -> str",
        "fn f<» T >(x: T) -> str",
        "fn f<T» >(x: T) -> str",
        "fn f<T»:number>(x: T) -> str",
        "fn f<T»:  number>(x: T) -> str",
        "fn f<T» : number>(x: T) -> str",
        "fn f<T: number» >(x: T) -> str",
    ] {
        refused(line, &K::TypeParameterSpacing);
    }
    accepted("fn f<T, K>(x: T, y: K) -> str");
    accepted("fn f<T: number>(x: T) -> str");
    accepted("fn f<T: number, K>(x: T, y: K) -> str");
}

#[test]
fn a_type_parameter_is_an_upper_name() {
    let kind = |found| K::TypeParameterName { found: text(found) };
    refused("fn f<»t>(x: str) -> str", &kind("t"));
    refused("fn f<T, »key>(x: T) -> str", &kind("key"));
    refused("fn f<»T_1>(x: str) -> str", &kind("T_1"));
    refused("fn f<»T K>(x: T) -> str", &kind("T K"));
    refused("fn f<»[T]>(x: T) -> str", &kind("[T]"));
    refused("fn f<»T<K>>(x: T) -> str", &kind("T<K>"));
    refused("fn f<»1T>(x: str) -> str", &kind("1T"));
    refused("fn f<»else>(x: str) -> str", &kind("else"));
    // Letters are those of ASCII (§2.4).
    refused("fn f<T, »Ö>(x: T) -> str", &kind("Ö"));
    refused("fn f<T, »Tö>(x: T) -> str", &kind("Tö"));
    // A second word is a second parameter, not a second bound.
    refused("fn f<T: data, »number>(x: T) -> str", &kind("number"));
    accepted("fn f<T1>(x: T1) -> str");
    accepted("fn f<Key>(x: Key) -> str");
}

#[test]
fn a_bound_is_one_of_seven_words() {
    let kind = |found| K::UnknownBound { found: text(found) };
    refused("fn f<T: »shiny>(x: T) -> str", &kind("shiny"));
    refused("fn f<T: »Number>(x: T) -> str", &kind("Number"));
    refused("fn f<T: »numbers>(x: T) -> str", &kind("numbers"));
    refused("fn f<K, T: »[int]>(x: T, y: K) -> str", &kind("[int]"));
    refused("fn f<T:» >(x: T) -> str", &K::TypeParameterSpacing);
    refused("fn f<T:»>(x: T) -> str", &kind(""));
    for word in [
        "number",
        "ordered",
        "encodable",
        "data",
        "record",
        "table",
        "error",
    ] {
        accepted(&format!("fn f<T: {word}>(x: T) -> str"));
    }
}

#[test]
fn a_type_parameter_has_one_bound() {
    refused("fn f<T: number»: ordered>(x: T) -> str", &K::SecondBound);
    refused("fn f<T: number» + ordered>(x: T) -> str", &K::SecondBound);
    refused("fn f<T: number» ordered>(x: T) -> str", &K::SecondBound);
    // What follows need not be a bound.
    refused("fn f<T: ordered»?>(x: T) -> str", &K::SecondBound);
    refused("fn f<T: ordered» = int>(x: T) -> str", &K::SecondBound);
    assert_eq!(
        K::SecondBound.to_string(),
        "a bound is one word, and only a `,` or the `>` follows it"
    );
    accepted("fn f<T: number, K: ordered>(x: T, y: K) -> str");
}

#[test]
fn a_type_parameter_is_used_once() {
    let kind = K::DuplicateTypeParameter { name: text("T") };
    refused("fn f<T, »T>(x: T) -> str", &kind);
    refused("fn f<T: number, K, »T: ordered>(x: T, y: K) -> str", &kind);
    accepted("fn f<T, U>(x: T, y: U) -> str");
}

// ── Type arguments, jobs and contexts ───────────────────────────────────────

#[test]
fn a_type_argument_names_a_type_parameter() {
    let kind = |found| K::UnknownTypeArgument { found: text(found) };
    refused("fn f<T>(x: T, t: type<»K>) -> str", &kind("K"));
    accepted("fn f<T, K>(x: T, t: type<K>) -> str");
    refused("fn f(t: type<»T>) -> str", &kind("T"));
    // A type of the library is none either.
    refused("fn f(t: type<»Reel>) -> str", &kind("Reel"));
    refused("fn f<T>(t: type<»int>) -> T", &kind("int"));
    refused("fn f<T>(t: type<»[T]>) -> T", &kind("[T]"));
    refused("fn f<T, K>(t: type<»T, K>) -> T", &kind("T, K"));
    refused("fn f<T, K>(n: str, t: type<»K | T>) -> T", &kind("K | T"));
    accepted("fn f<T>(t: type<T>) -> T");
}

#[test]
fn a_type_argument_stands_alone() {
    refused("fn f<T>(t: »type<T>?) -> T", &K::TypeArgumentNotAlone);
    refused("fn f<T>(t: »type<T> = int) -> T", &K::TypeArgumentNotAlone);
    refused(
        "fn f<T>(t: »type<T>? = null) -> T",
        &K::TypeArgumentNotAlone,
    );
    refused(
        "fn f<T>(x: str, t: »type<T> | str) -> T",
        &K::TypeArgumentNotAlone,
    );
    accepted("fn f<T>(t: type<T>) -> T");
}

#[test]
fn a_job_stands_alone() {
    refused("fn f(j: »job?) -> void", &K::JobNotAlone);
    refused("fn f(j: »job = null) -> void", &K::JobNotAlone);
    refused("fn f(j: »job? = null) -> void", &K::JobNotAlone);
    refused("fn f(j: »job?, ...job) -> void", &K::JobNotAlone);
    accepted("fn f(j: job) -> void");
}

#[test]
fn the_arguments_of_a_job_follow_exactly_one_job() {
    refused(
        "fn f(d: duration, »...job) -> void",
        &K::JobArguments { jobs: 0 },
    );
    refused(
        "fn f(j: job, k: job, »...job) -> void",
        &K::JobArguments { jobs: 2 },
    );
    accepted("fn f(j: job, d: duration, ...job) -> void");
    accepted("fn f(j: job, k: job) -> void");
    refused(
        "fn f(»...job, body: () -> void) -> void",
        &K::JobArguments { jobs: 0 },
    );
    // A parameter with that name has another type.
    refused(
        "fn f(job: str, »...job) -> void",
        &K::JobArguments { jobs: 0 },
    );
}

#[test]
fn an_entry_written_in_the_prelude_takes_no_special_parameter() {
    for (line, form) in [
        ("fn f(»var xs: [str]) -> void", ParamForm::UpdatedReceiver),
        ("fn f<T>(x: str, »t: type<T>) -> T", ParamForm::TypeArgument),
        ("fn f(x: str, »j: job) -> void", ParamForm::Job),
        (
            "fn f(»...context, body: () -> void) -> void",
            ParamForm::ContextRest,
        ),
    ] {
        refused_with(line, PRELUDE, &K::FormInPrelude { form });
        accepted(&line.replace('»', ""));
    }
    // The first of two is reported.
    let job = ParamForm::Job;
    refused_with(
        "fn f(»j: job, ...job) -> void",
        PRELUDE,
        &K::FormInPrelude { form: job },
    );
    // Blocks, bounds and choices are ordinary there.
    accepted_with(
        "fn f<T: number>(x: T, y: bytes | str, body: () -> T) -> T",
        PRELUDE,
    );
}

#[test]
fn the_arguments_of_a_job_are_refused_in_the_prelude_before_their_count() {
    let form = ParamForm::JobRest;
    refused_with(
        "fn f(x: str, »...job) -> void",
        PRELUDE,
        &K::FormInPrelude { form },
    );
}

// ── Choices ─────────────────────────────────────────────────────────────────

#[test]
fn a_choice_is_not_the_first_parameter() {
    refused("fn f(x: bytes »| str) -> str", &K::ChoiceAtFirstParameter);
    accepted("fn f(y: str, x: bytes | str) -> str");
    refused(
        "fn f(var x: bytes »| str) -> str",
        &K::ChoiceAtFirstParameter,
    );
    // What its members are is not looked at.
    refused("fn f(x: int »| str) -> str", &K::ChoiceAtFirstParameter);
    refused("fn f(x: bytes»|str) -> str", &K::ChoiceAtFirstParameter);
    // A type argument before it makes it the second.
    accepted("fn f<T>(t: type<T>, x: bytes | str) -> T");
    // The same in a module.
    let source = format!(
        "module std.t\n\nfn f(x: html | str, n: int) -> str\n{}",
        native("t_f")
    );
    let library = library(&[("t.sig", &source)]);
    let read = Signatures::new(&library);
    let error = read.signatures().next().unwrap().1.unwrap_err();
    assert_eq!(*error.kind(), K::ChoiceAtFirstParameter);
    assert_eq!((error.line(), error.column()), (3, 14));
}

#[test]
fn a_choice_is_the_whole_type() {
    for line in [
        "fn f(y: str, x: [bytes »| str]) -> str",
        "fn f(y: str, x: (bytes »| str)) -> str",
        "fn f(y: str, x: (bytes »| str)?) -> str",
        "fn f(y: str, x: map<str, bytes »| str>) -> str",
        "fn f(y: str, x: { a: bytes »| str }) -> str",
        "fn f(y: str, x: (bytes »| str) -> str) -> str",
        "fn f(y: [bytes »| str]) -> str",
        "fn f(y: str, x: str | [bytes »| str]) -> str",
        "fn f(y: str) -> bytes »| str",
        "fn f(y: str) -> [bytes »| str]",
        // Beside a default that has a bar of its own, before and after it.
        "fn f(y: str, x: { a: bool = b || c, d: bytes »| str }) -> str",
        "fn f(y: str, x: { d: bytes »| str, a: bool = b || c }) -> str",
        // Two bars that touch, and one with nothing beside it.
        "fn f(y: str, x: [bytes »|| str]) -> str",
        "fn f(y: str, x: [»| str]) -> str",
        "fn f(y: str, x: [str »|]) -> str",
        "fn f(y: str, x: { a: »| str }) -> str",
        "fn f(y: str, x: Yarn.{ ...Yarn »| Dyed }) -> str",
        "fn f(y: str, x: Bobbin<bytes »| str> | str) -> str",
        "fn f(y: str) -> »| str",
        "fn f(y: str) -> { a: bytes »| str }",
    ] {
        refused(line, &K::ChoiceInsideType);
    }
    accepted("fn f(y: str, x: bytes | str) -> str");
}

#[test]
fn a_bar_in_a_default_makes_no_choice() {
    // A record type's field may have a default (§3.4), and `||` and patterns
    // are expressions.
    for ty in [
        "{ a: bool = b || c }",
        "{ a: bool = 1 is 1 | 2 }",
        "{ a: bool = (b || c) || d, e: int }",
        "[{ a: bool = b || c }]",
        "({ a: bool = 1 is 1 | 2 }) -> int",
        "Bobbin<{ a: bool = b || c }>",
    ] {
        accepted(&format!("fn f(x: {ty}) -> str"));
        accepted(&format!("fn f(y: str, x: {ty}) -> str"));
        accepted(&format!("fn f(y: str, x: {ty}, z: bytes | str) -> str"));
        accepted(&format!("fn f(y: str) -> {ty}"));
    }
    accepted("fn f(y: str, x: [{ a: bool = b || c }] = []) -> str");
    accepted("fn f(y: str, x: bool = 1 is 1 | 2) -> str");
    accepted("fn f(y: str, x: bytes | Bobbin<{ a: bool = b || c }> | str) -> str");
}

#[test]
fn a_bar_that_no_expression_can_have_is_the_parsers_to_report() {
    syntax("fn f(y: str, x: int = 1 »| 2) -> str", PROGRAM);
    syntax("fn f(y: str, x: { a: int = 1 »| 2 }) -> str", PROGRAM);
    syntax("fn f(y: str, x: { a: int = »| 2 }) -> str", PROGRAM);
    syntax("fn f(y: str, x: { a: int = (1 »| 2) }) -> str", PROGRAM);
    syntax("fn f(y: str, x: { a »| b: int }) -> str", PROGRAM);
    syntax("fn f(y: str, x: decimal(scale: 1 »| 2)) -> str", PROGRAM);
    syntax("fn f(y: str) -> { a: int = 1 »| 2 }", PROGRAM);
}

#[test]
fn a_bar_in_a_literal_makes_no_choice() {
    accepted("fn f(x: str(re\"a|b\")) -> str");
    accepted("fn f(x: str(re\"a\\\"|b\")) -> str");
    accepted("fn f(y: str, x: str = \"a|b\") -> str");
    accepted("fn f(y: str, x: bytes | str(re\"a|b\") = \"a|b\") -> str");
    accepted("fn f(y: str, x: str = 'a | b') -> str");
    // Between single quotes a bracket is none either.
    accepted("fn f(y: str, x: { a: str = '}|{' }) -> str");
}

#[test]
fn one_space_stands_on_each_side_of_a_bar() {
    for line in [
        "fn f(y: str, x: bytes»|str) -> str",
        "fn f(y: str, x: bytes »|str) -> str",
        "fn f(y: str, x: bytes»| str) -> str",
        "fn f(y: str, x: bytes  »| str) -> str",
        "fn f(y: str, x: bytes »|  str) -> str",
        "fn f(y: str, x: bytes\t»| str) -> str",
        "fn f(y: str, x: bytes | str»|html) -> str",
        "fn f(y: str, x: bytes »|\tstr) -> str",
        // Each side of each of two bars.
        "fn f(y: str, x: bytes»| str | html) -> str",
        "fn f(y: str, x: bytes »|str | html) -> str",
        "fn f(y: str, x: bytes | str»| html) -> str",
        "fn f(y: str, x: bytes | str »|html) -> str",
    ] {
        refused(line, &K::ChoiceSpacing);
    }
    accepted("fn f(y: str, x: bytes | str) -> str");
    accepted("fn f(y: str, x: bytes | str | html) -> str");
}

#[test]
fn a_choice_has_a_member_on_each_side_of_a_bar() {
    refused("fn f(y: str, x: »| str) -> str", &K::MissingMember);
    refused("fn f(y: str, x: bytes »|) -> str", &K::MissingMember);
    refused("fn f(y: str, x: bytes »| = null) -> str", &K::MissingMember);
    refused("fn f(y: str, x: bytes | »| str) -> str", &K::MissingMember);
    refused("fn f(y: str, x: bytes |»| str) -> str", &K::MissingMember);
}

#[test]
fn every_member_is_judged_wherever_it_stands() {
    let form = |form| K::MemberForm { form };
    let alias = |name, end| K::AliasMember {
        name: text(name),
        end,
    };
    let scalar = |word| K::ScalarMember { word: text(word) };
    let plain = |name| K::PlainEnumMember { name: text(name) };
    for (member, kind) in [
        ("[str]", form(TypeForm::List)),
        ("str?", form(TypeForm::Nullable)),
        ("{ a: str }", form(TypeForm::Record)),
        ("Yarn.{ colour }", form(TypeForm::Projection)),
        ("(str)", form(TypeForm::Parenthesised)),
        ("bool", scalar("bool")),
        ("int", scalar("int")),
        ("Fibre", plain("Fibre")),
        ("Fibre<int>", plain("Fibre")),
        ("Weave", plain("Fibre")),
        ("Count", alias("Count", AliasEnd::Scalar)),
        ("Same<Count>", alias("Same", AliasEnd::Scalar)),
        ("Skeins", alias("Skeins", AliasEnd::Form(TypeForm::List))),
        ("Dye", alias("Dye", AliasEnd::Form(TypeForm::Function))),
        ("Ring", K::AliasCycle { name: text("Ring") }),
        (
            "Reels",
            K::UnknownMember {
                name: text("Reels"),
            },
        ),
        ("T", K::TypeParameterMember { name: text("T") }),
    ] {
        for line in [
            format!("fn f<T>(y: T, x: »{member} | html | json) -> str"),
            format!("fn f<T>(y: T, x: html | »{member} | json) -> str"),
            format!("fn f<T>(y: T, x: html | json | »{member}) -> str"),
        ] {
            refused(&line, &kind);
        }
    }
    // A function type takes the bars after it, so it ends the choice. The
    // first of two wrong members is reported.
    refused(
        "fn f(y: str, x: html | »(int) -> str | json) -> str",
        &form(TypeForm::Function),
    );
    refused(
        "fn f(y: str, x: html | »int | [str]) -> str",
        &scalar("int"),
    );
}

#[test]
fn a_member_is_a_named_type() {
    for (line, form) in [
        ("fn f(y: str, x: bytes | »[str]) -> str", TypeForm::List),
        ("fn f(y: str, x: »[str] | bytes) -> str", TypeForm::List),
        (
            "fn f(y: str, x: bytes | »(int) -> str) -> str",
            TypeForm::Function,
        ),
        (
            "fn f(y: str, x: »(int) -> bytes | str) -> str",
            TypeForm::Function,
        ),
        ("fn f(y: str, x: bytes | »str?) -> str", TypeForm::Nullable),
        ("fn f(y: str, x: »bytes? | str) -> str", TypeForm::Nullable),
        (
            "fn f(y: str, x: bytes | »{ a: str }) -> str",
            TypeForm::Record,
        ),
        (
            "fn f(y: str, x: bytes | »Yarn.{ colour }) -> str",
            TypeForm::Projection,
        ),
        (
            "fn f(y: str, x: bytes | »(str)) -> str",
            TypeForm::Parenthesised,
        ),
    ] {
        refused(line, &K::MemberForm { form });
    }
    accepted("fn f(y: str, x: bytes | str) -> str");
}

#[test]
fn a_member_is_held_by_reference() {
    for word in [
        "bool", "int", "decimal", "float", "time", "date", "duration", "id", "void",
    ] {
        let kind = K::ScalarMember { word: text(word) };
        refused(&format!("fn f(y: str, x: str | »{word}) -> str"), &kind);
        refused(&format!("fn f(y: str, x: »{word} | str) -> str"), &kind);
    }
    let int = K::ScalarMember { word: text("int") };
    refused("fn f(y: str, x: str | »int(1..5)) -> str", &int);
    // In the second choice of a signature.
    refused("fn f(a: str, x: bytes | str, y: html | »int) -> str", &int);
    refused("fn f(a: str, x: bytes | str, y: »int | html) -> str", &int);
    accepted("fn f(a: str, x: bytes | str, y: html | Reel) -> str");
    let id = K::ScalarMember { word: text("id") };
    refused("fn f(y: str, x: str | »id<Yarn>) -> str", &id);
    accepted(
        "fn f<K, V>(y: K, x: str | bytes | json | html | secret | map<K, V> | stream<V> | query<V>) -> str",
    );
    accepted("fn f(y: str, x: bytes(1..5) | str(re\"[a-z]+\")) -> str");
}

#[test]
fn a_member_with_an_upper_name_is_a_type_held_by_reference() {
    // One of each sort: record, error, opaque type, enum with fields in a case,
    // and aliases that end at one.
    accepted("fn f(y: str, x: str | Yarn | Snapped | Reel | Knot) -> str");
    accepted("fn f(y: str, x: Pattern | Spares) -> str");
    accepted("fn f(y: str, x: Bobbin<int> | Pair<int, str>) -> str");
    accepted("fn f(y: str, x: Same<str> | bytes) -> str");
    accepted("fn f(y: str, x: Same<Same<Reel>> | bytes) -> str");
    accepted("fn f(y: str, x: Pattern(1..5) | bytes) -> str");
}

#[test]
fn a_member_is_no_plain_enum() {
    let kind = K::PlainEnumMember {
        name: text("Fibre"),
    };
    refused("fn f(y: str, x: str | »Fibre) -> str", &kind);
    accepted("fn f(y: str, x: str | Knot) -> str");
    // Nor an alias of one.
    refused("fn f(y: str, x: str | »Weave) -> str", &kind);
    // One case with fields is enough, wherever it stands.
    let more = "
enum Load { full(n: int), none }

enum Haul { none, half(n: int), full }
";
    let details = format!("{}{more}", native("t_entry"));
    accepted_with("fn f(y: str, x: str | Load) -> str", &details);
    accepted_with("fn f(y: str, x: Haul | str) -> str", &details);
}

#[test]
fn an_alias_ends_at_a_type_held_by_reference() {
    let kind = |name, end| K::AliasMember {
        name: text(name),
        end,
    };
    for (name, end) in [
        ("Count", AliasEnd::Scalar),
        ("Skeins", AliasEnd::Form(TypeForm::List)),
        ("Lost", AliasEnd::Form(TypeForm::Nullable)),
        ("Dye", AliasEnd::Form(TypeForm::Function)),
        ("Ply", AliasEnd::Form(TypeForm::Record)),
        ("Wound", AliasEnd::Form(TypeForm::Parenthesised)),
    ] {
        refused(
            &format!("fn f(y: str, x: str | »{name}) -> str"),
            &kind(name, end),
        );
    }
    refused(
        "fn f(y: str, x: str | »Same<int>) -> str",
        &kind("Same", AliasEnd::Scalar),
    );
    refused(
        "fn f(y: str, x: str | »Same<[str]>) -> str",
        &kind("Same", AliasEnd::Form(TypeForm::List)),
    );
    accepted("fn f(y: str, x: str | Spare) -> str");
}

#[test]
fn a_cycle_of_aliases_ends() {
    let kind = |name| K::AliasCycle { name: text(name) };
    refused("fn f(y: str, x: str | »Ring) -> str", &kind("Ring"));
    refused("fn f(y: str, x: str | »Rung) -> str", &kind("Rung"));
    refused("fn f(y: str, x: str | »Coil<int>) -> str", &kind("Coil"));
    refused("fn f(y: str, x: str | »Same<Ring>) -> str", &kind("Ring"));
    // Elsewhere an alias is only text to the reader.
    accepted("fn f(y: str, x: Ring) -> str");
    accepted("fn f(y: str, x: map<str, Ring> | str) -> str");
}

#[test]
fn a_cycle_of_aliases_that_is_entered_from_outside_ends() {
    let more = "
type Way = Ring

type Path = Same<Same<Way>>

type Own = Own

type First = Second

type Second = Third

type Third = First

type Round<T> = Same<Round<T>>

type Back<T> = T

type Forth = Back<Forth>
";
    let details = format!("{}{more}", native("t_entry"));
    let cycle = |member: &str, name| {
        let line = format!("fn f(y: str, x: str | »{member}) -> str");
        refused_with(&line, &details, &K::AliasCycle { name: text(name) });
        let line = format!("fn f(y: str, x: »{member} | str | html) -> str");
        refused_with(&line, &details, &K::AliasCycle { name: text(name) });
    };
    // The alias that is met twice is named, not the one that led to it.
    cycle("Way", "Ring");
    cycle("Path", "Ring");
    cycle("Same<Way>", "Ring");
    cycle("Own", "Own");
    cycle("First", "First");
    cycle("Third", "Third");
    cycle("Round<int>", "Round");
    cycle("Forth", "Forth");
    // An alias that is named twice on the way out of it is no cycle.
    accepted_with("fn f(y: str, x: str | Back<Back<Reel>>) -> str", &details);
    accepted_with(
        "fn f(y: str, x: str | Same<Back<Same<Reel>>>) -> str",
        &details,
    );
}

#[test]
fn an_alias_may_pass_an_argument_on() {
    let more = "
type Held<T> = (T)

type Slim<T> = T.{ colour }

type Again<T> = Same<Held<T>>

type Slimmer<T> = Same<Slim<Same<T>>>

type Last<A, B> = B

type Safe<T> = Last<Safe<T>, T>
";
    let details = format!("{}{more}", native("t_entry"));
    for (member, name, form) in [
        ("Held<str>", "Held", TypeForm::Parenthesised),
        ("Again<str>", "Again", TypeForm::Parenthesised),
        ("Same<Held<str>>", "Same", TypeForm::Parenthesised),
        ("Slim<Yarn>", "Slim", TypeForm::Projection),
        ("Slimmer<Yarn>", "Slimmer", TypeForm::Projection),
    ] {
        let kind = K::AliasMember {
            name: text(name),
            end: AliasEnd::Form(form),
        };
        let line = format!("fn f(y: str, x: html | »{member}) -> str");
        refused_with(&line, &details, &kind);
    }
    accepted_with("fn f(y: str, x: html | Last<int, str>) -> str", &details);
    // Its first argument leads back to it, and is not the one passed on.
    accepted_with("fn f(y: str, x: html | Safe<str>) -> str", &details);
    refused_with(
        "fn f(y: str, x: str | »Safe<str>) -> str",
        &details,
        &K::RepeatedMember,
    );
    refused_with(
        "fn f(y: str, x: html | »Last<str, int>) -> str",
        &details,
        &K::AliasMember {
            name: text("Last"),
            end: AliasEnd::Scalar,
        },
    );
}

#[test]
fn a_member_is_no_type_parameter() {
    let kind = |name| K::TypeParameterMember { name: text(name) };
    refused("fn f<T>(y: T, x: str | »T) -> str", &kind("T"));
    refused("fn f<T>(y: T, x: str | »Same<T>) -> str", &kind("T"));
    accepted("fn f<T>(y: T, x: str | Bobbin<T>) -> str");
    // It hides a type of the library with its name.
    refused("fn f<Reel>(y: Reel, x: str | »Reel) -> str", &kind("Reel"));
}

#[test]
fn a_member_is_declared() {
    let kind = |name| K::UnknownMember { name: text(name) };
    refused("fn f(y: str, x: str | »Reels) -> str", &kind("Reels"));
    refused("fn f(y: str, x: str | »Nowhere) -> str", &kind("Missing"));
    refused(
        "fn f(y: str, x: str | »loom.Reel) -> str",
        &kind("loom.Reel"),
    );
    refused("fn f(y: str, x: str | »Same) -> str", &kind("T"));
    accepted("fn f(y: str, x: str | Reel) -> str");
}

#[test]
fn a_member_is_written_once() {
    for line in [
        "fn f(y: str, x: str | »str) -> str",
        "fn f(y: str, x: bytes | str | »bytes) -> str",
        "fn f(y: str, x: Reel | »Spares) -> str",
        "fn f(y: str, x: str | »Pattern) -> str",
        "fn f(y: str, x: str(1..5) | »str) -> str",
        // Two names of one record type (§5.4(1)).
        "fn f(y: str, x: Yarn | »Dyed) -> str",
        "fn f<K, V>(y: K, x: map<K, V> | »map<K, V>) -> str",
        "fn f(y: str, x: Pair<int, str> | »Pair<Count, str>) -> str",
        "fn f(y: str, x: map<str, int> | »map<str,int>) -> str",
        "fn f(y: str, x: Pair<int, str> | html | »Same<Pair<int, str>>) -> str",
        "fn f<T>(y: T, x: Bobbin<[T]> | »Same<Bobbin<[T]>>) -> str",
        // The first member is not the only one that may come again.
        "fn f(y: str, x: str | bytes | »bytes) -> str",
        "fn f(y: str, x: str | bytes | html | »bytes) -> str",
        "fn f(y: str, x: str | bytes | html | »html) -> str",
    ] {
        refused(line, &K::RepeatedMember);
    }
    accepted("fn f<K, V>(y: K, x: map<K, V> | map<V, K>) -> str");
    accepted("fn f(y: str, x: Pair<int, str> | Pair<str, int>) -> str");
    // Type parameters of one signature are not renamed.
    accepted("fn f<K, V>(y: K, z: V, x: Bobbin<K> | Bobbin<V>) -> str");
}

#[test]
fn a_member_that_cannot_be_compared_is_refused() {
    // Each holds itself with ever larger arguments, and the two are alike.
    let more = "
type Hank<T> { next: Hank<[T]>?, end: T }

type Coils<T> { next: Coils<[T]>?, end: T }
";
    let details = format!("{}{more}", native("t_entry"));
    refused_with(
        "fn f(y: str, x: Hank<int> | str | »Coils<int>) -> str",
        &details,
        &K::UndecidedMember,
    );
    accepted_with(
        "fn f(y: str, x: Hank<int> | str | Coils<str>) -> str",
        &details,
    );
    let message = K::UndecidedMember.to_string();
    assert!(message.contains("too large to compare"), "{message}");
}

#[test]
fn a_member_whose_declaration_is_broken_is_refused() {
    let types = "prelude types\n\ntype Frayed = strr\n";
    let source = format!(
        "prelude t\n\nfn f(y: str, x: str | Frayed) -> str\n{}",
        native("t_f")
    );
    let library = library(&[("t.sig", &source), ("types.sig", types)]);
    let read = Signatures::new(&library);
    let error = read.signatures().next().unwrap().1.unwrap_err();
    assert_eq!(
        *error.kind(),
        K::UnreadableMember {
            name: text("Frayed")
        }
    );
    assert_eq!((error.line(), error.column()), (3, 23));
}

// ── The parser's faults, and what a wrapper could hide ──────────────────────

/// The rule of a lower-case name that stands for a type and is none.
const LOWER: &str = "R-2.4-3";

/// The rule of text that the grammar has no place for.
const PROGRAM: &str = "G-program";

/// Asserts a [`K::Syntax`] of this rule at the `»`.
#[track_caller]
fn syntax(line: &str, expected: &str) {
    let column = line.split_once('»').unwrap().0.chars().count() + 1;
    let source = format!("prelude t\n\n{}\n{}", line.replace('»', ""), native("t_f"));
    let library = library(&[("t.sig", &source), ("types.sig", TYPES)]);
    let read = Signatures::new(&library);
    let error = read.signatures().next().unwrap().1.unwrap_err();
    let K::Syntax { rule, message } = error.kind() else {
        panic!("{line}: {error}");
    };
    assert_eq!(
        (*rule, error.line() as usize, error.column() as usize),
        (expected, 3, column),
        "{error}"
    );
    assert!(!message.is_empty());
    assert!(error.to_string().contains(&**message), "{error}");
}

#[test]
fn a_fault_of_the_parser_keeps_its_rule_and_its_place() {
    syntax("fn f(x: »strr) -> str", LOWER);
    syntax("fn f(x: str, y: [»strr]) -> str", LOWER);
    syntax("fn f(x: str) -> »strr", LOWER);
    accepted("fn f(x: str, y: [str]) -> str");
    syntax("fn f(x: int = 2 *») -> str", PROGRAM);
    syntax("fn f(x: int = 2 »3, y: str) -> str", PROGRAM);
    syntax("fn f(x: str »int, y: str) -> str", PROGRAM);
    syntax("fn f(x: str »y: str) -> str", PROGRAM);
    syntax("fn f(x: str, y: int»??) -> str", PROGRAM);
    syntax("fn f(x: str) -> str »str", PROGRAM);
    // The first of two that the parser finds in one text.
    syntax("fn f(a: int, b: {x»}, c: {x}) -> int", PROGRAM);
    syntax("fn f(a: int, b: [»strr], c: {x}) -> int", LOWER);
    // The special forms are parameters, not types.
    syntax("fn f<T>(x: str, t: [»type<T>]) -> T", LOWER);
    syntax("fn f<T>(x: T) -> »type<T>", LOWER);
    syntax("fn f(x: str, j: [»job]) -> void", LOWER);
    syntax("fn f(x: str) -> »job", LOWER);
}

#[test]
fn a_place_is_right_after_wide_characters_and_with_returns() {
    // `🪡` has four bytes and is one character.
    refused(
        "fn f(a: str, b: str = \"🪡🪡\", »a: int) -> str",
        &K::DuplicateParameter { name: text("a") },
    );
    syntax("fn f(a: str, b: str = \"🪡🪡\", c: »strr) -> str", LOWER);
    refused(
        "fn f(a: str = \"🪡|\", b: bytes»|str) -> str",
        &K::ChoiceSpacing,
    );

    // Lines that end with `\r\n`; the last fault is at the line's own end.
    for (line, column) in [
        ("fn f<T: numbers>(x: T) -> str", 9),
        ("fn f(x: str, y: bytes|str) -> str", 22),
        ("fn f(x: str) -> [strr]", 18),
        ("fn f(x: str) -> str //", 21),
    ] {
        let source = format!("prelude t\n\n{line}\n{}", native("t_f")).replace('\n', "\r\n");
        let library = library(&[("t.sig", &source)]);
        let read = Signatures::new(&library);
        let error = read.signatures().next().unwrap().1.unwrap_err();
        assert_eq!((error.line(), error.column()), (3, column), "{error}");
        let end = source.find(line).unwrap() + line.len();
        assert!(error.range().end() as usize <= end, "{error:?}");
    }
}

#[test]
fn a_fault_in_a_later_member_keeps_its_place() {
    syntax("fn f(y: str, x: str | »strr) -> str", LOWER);
    syntax("fn f(y: str, x: str | bytes | »job) -> str", LOWER);
    accepted("fn f(y: str, x: str | bytes | html) -> str");
}

#[test]
fn the_first_fault_in_the_text_is_reported() {
    // The parser's before the reader's, and the other way round.
    syntax("fn f(x: »strr, y: bytes|str) -> str", LOWER);
    refused(
        "fn f(x: str, y: bytes»|str, z: strr) -> str",
        &K::ChoiceSpacing,
    );
    refused(
        "fn f<T»,K>(x: strr, y: bytes|str) -> strr",
        &K::TypeParameterSpacing,
    );
    let member = K::ScalarMember { word: text("int") };
    refused("fn f(x: str, y: str | »int, z: strr) -> strr", &member);
    syntax("fn f(x: str, y: str | »strr, z: str | int) -> str", LOWER);
    // What the grammar reads otherwise, before what it cannot read.
    refused(
        "fn f(x: str, »a: bool = 1 < 2, b: bool = 3 > 2, z: strr) -> str",
        &K::OtherSplit,
    );
    let name = K::DuplicateParameter { name: text("x") };
    refused("fn f(x: str, »x: str | int) -> str", &name);
}

#[test]
fn nothing_stands_after_the_result() {
    refused("fn f(x: str) -> str »{}", &K::TextAfterEntry);
    refused(
        "fn f(x: str) -> str »{}; fn g(y: str) -> str",
        &K::TextAfterEntry,
    );
    refused(
        "fn f(x: str) -> str »{ return x }; fn g(y: str) -> str",
        &K::TextAfterEntry,
    );
    // The parser's first fault may lie behind it.
    refused(
        "fn f(x: str) -> str »{} fn g(y: str) -> str",
        &K::TextAfterEntry,
    );
    refused("fn f(x: str) -> str »{} x", &K::TextAfterEntry);
    refused("fn f(x: str) -> str »{ x } + 1", &K::TextAfterEntry);
    // At one place with it, the parser says what it expected.
    syntax("fn f(x: str) -> str »+ 1", PROGRAM);
    accepted("fn f(x: str) -> str");
    accepted("fn f(x: str) -> {}");
}

#[test]
fn a_signature_holds_no_comment() {
    refused("fn f(x: str) -> str »// text", &K::Comment);
    refused("fn f(x: str»// text) -> str", &K::Comment);
    accepted("fn f(x: str, y: str = \"// text\") -> str");
    accepted("fn f(x: str, y: str = '// text') -> str");
}

#[test]
fn the_parser_must_find_the_parameters_that_were_split() {
    // To the split, `<` and `>` are brackets, so it finds two parameters
    // here; the grammar finds three.
    refused(
        "fn f(x: str, »a: bool = 1 < 2, b: bool = 3 > 2) -> str",
        &K::OtherSplit,
    );
    accepted("fn f(x: str, a: bool = true, b: bool = false) -> str");
    // To the split, a `"` in a string of the other kind begins a string, and
    // hides the `=` between these two: it finds a longer type and no default.
    refused(
        "fn f(y: str, »x: { a: str = '\"' } = { a: '\"' }) -> str",
        &K::OtherSplit,
    );
    accepted("fn f(y: str, x: { a: str = 'b' } = { a: 'c' }) -> str");
}

// ── Definitions ─────────────────────────────────────────────────────────────

/// The error of the definition `line`, as its kind and its place.
#[track_caller]
fn definition_error(line: &str) -> (K, u32, u32) {
    let source = format!("prelude t\n\n{line}\n");
    let library = library(&[("t.sig", &source)]);
    let read = Signatures::new(&library);
    let (_, definition) = read.definitions().next().expect("a definition");
    let error = definition.expect_err(line);
    (error.kind().clone(), error.line(), error.column())
}

#[test]
fn a_broken_definition_is_refused_at_its_place() {
    let (kind, line, column) = definition_error("type Thread = strr");
    assert!(
        matches!(
            kind,
            K::Syntax {
                rule: "R-2.4-3",
                ..
            }
        ),
        "{kind:?}"
    );
    assert_eq!((line, column), (3, 15));
    let (kind, line, column) = definition_error("enum Mood {}");
    assert!(matches!(kind, K::Syntax { .. }), "{kind:?}");
    assert_eq!((line, column), (3, 12));
}

#[test]
fn a_definition_is_one_declaration() {
    assert_eq!(
        definition_error("type Thread = str; type Wire = str"),
        (K::TextAfterEntry, 3, 18)
    );
    assert_eq!(
        definition_error("type Thread = str;"),
        (K::TextAfterEntry, 3, 18)
    );
    // The parser's first fault may lie behind the end.
    assert_eq!(
        definition_error("type Thread = str; type Wire = strr"),
        (K::TextAfterEntry, 3, 18)
    );
}

#[test]
fn a_fault_of_a_definition_keeps_its_rule_and_its_place() {
    for (line, expected) in [
        ("type Thread { a: int, b »}", PROGRAM),
        ("type Thread = bytes »| str", PROGRAM),
        ("type Thread = str »str", PROGRAM),
        ("enum Mood { »Glad, sad }", LOWER),
        ("enum Mood { glad, »match }", "R-2.5-1"),
        ("enum Mood { glad, sad(») }", PROGRAM),
        ("error Torn(at: int, by: »text) -> 422", LOWER),
    ] {
        let column = line.split_once('»').unwrap().0.chars().count() + 1;
        let (kind, row, found) = definition_error(&line.replace('»', ""));
        let K::Syntax { rule, .. } = kind else {
            panic!("{line}: {kind:?}");
        };
        assert_eq!((rule, row, found as usize), (expected, 3, column), "{line}");
    }
}
