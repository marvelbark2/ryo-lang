//! The kinds against the rule registry and the specification's token lists.
//!
//! - Every `G-*` production of `spec/rules.json` has a kind, with the same
//!   section and text hash, and every kind that stands for a production
//!   stands for one of them (plan T-FE-01, Conformance; brief: "a second
//!   test reads `spec/rules.json`").
//! - Every production of §3 has an accessor type, and the accessor accepts
//!   exactly the kinds the production's alternatives can be in a tree
//!   (plan T-FE-01, Done when). The table below is written from the grammar
//!   of §3; its compilation proves the types exist.
//! - The words of §2.5, the operators of §2.8, the token classes of §3.1 and
//!   the markup delimiters of §3.7 each have exactly one token kind.
//!
//! The registry is read here independently of the crate's generator.

use std::collections::{BTreeMap, BTreeSet};

use ryo_syntax::SyntaxKind;
use ryo_syntax::SyntaxKind::*;
use ryo_syntax::ast::{self, AstElement, AstNode, AstToken};
use ryo_syntax::kinds::{KindClass, PRODUCTIONS, Realisation, TokenClass, WordClass};
use ryo_syntax::tree::{GreenBuilder, SyntaxElement, SyntaxNode};

type K = SyntaxKind;

/// A `G-*` rule as the registry records it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Rule {
    section: String,
    hash: String,
}

fn registry() -> BTreeMap<String, Rule> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../spec/rules.json");
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("reading {path}: {e}"));
    let json: serde_json::Value = serde_json::from_str(&text).expect("spec/rules.json is JSON");
    let rules = json["rules"].as_array().expect("a `rules` array");
    let mut out = BTreeMap::new();
    for r in rules {
        let id = r["id"].as_str().expect("an id");
        if !id.starts_with("G-") {
            continue;
        }
        assert_eq!(r["kind"], "production", "{id} is a production");
        let rule = Rule {
            section: r["section"].as_str().expect("a section").to_owned(),
            hash: r["text_sha256"].as_str().expect("a hash").to_owned(),
        };
        assert!(
            out.insert(id.to_owned(), rule).is_none(),
            "{id} is listed twice"
        );
    }
    assert!(!out.is_empty(), "the registry has grammar productions");
    out
}

fn section_3(section: &str) -> bool {
    section.starts_with("3.")
}

#[test]
fn every_production_of_the_registry_has_one_kind_and_back() {
    let rules = registry();
    let mut seen = BTreeSet::new();
    for p in PRODUCTIONS {
        assert!(seen.insert(p.id), "{} appears twice in PRODUCTIONS", p.id);
        let rule = rules
            .get(p.id)
            .unwrap_or_else(|| panic!("{} is not a production of spec/rules.json", p.id));
        assert_eq!(p.section, rule.section, "{}: section", p.id);
        assert_eq!(p.text_sha256, rule.hash, "{}: text hash", p.id);
        assert_eq!(p.id, format!("G-{}", p.name), "{}: its name", p.id);
        assert_eq!(
            p.kind.production().map(|q| q.id),
            Some(p.id),
            "{}: its kind maps back to it",
            p.id
        );
    }
    let missing: Vec<_> = rules
        .keys()
        .filter(|id| !seen.contains(id.as_str()))
        .collect();
    assert!(
        missing.is_empty(),
        "productions of the registry without a kind: {missing:?}"
    );
    // From the kinds' side: every kind that names a production names one of
    // the registry's, and no two kinds name the same production.
    let mut by_kind = BTreeMap::new();
    for &kind in SyntaxKind::all() {
        if let Some(p) = kind.production() {
            assert!(
                rules.contains_key(p.id),
                "{kind:?} names {} outside the registry",
                p.id
            );
            if let Some(other) = by_kind.insert(p.id, kind) {
                // A token production of §2 is the token kind itself; it is
                // named by that one kind only.
                panic!("{} is named by both {other:?} and {kind:?}", p.id);
            }
        }
    }
    assert_eq!(by_kind.len(), rules.len(), "one kind for each production");
}

#[test]
fn realisations_put_each_production_where_it_can_appear() {
    for p in PRODUCTIONS {
        let class = p.kind.class();
        match p.realisation {
            Realisation::Node | Realisation::Wrap => {
                assert!(
                    p.kind.is_node(),
                    "{} ({:?}) is a node kind",
                    p.id,
                    p.realisation
                );
            }
            Realisation::Choice | Realisation::Inline | Realisation::Fragment => {
                assert!(p.kind.is_abstract(), "{} is never in a tree", p.id);
                assert_eq!(class, KindClass::Abstract, "{}", p.id);
            }
            Realisation::Token => {
                assert!(p.kind.is_token(), "{} is a token kind", p.id);
                assert_eq!(
                    p.kind.name(),
                    p.name,
                    "{}: the token kind of the same name",
                    p.id
                );
            }
        }
        // §2's productions are tokens or parts of tokens; §3's are not.
        let lexical = matches!(p.realisation, Realisation::Token | Realisation::Fragment);
        assert_eq!(lexical, !section_3(p.section), "{} in §{}", p.id, p.section);
    }
    // The three groups are disjoint and cover every kind.
    for &kind in SyntaxKind::all() {
        let groups = [kind.is_token(), kind.is_node(), kind.is_abstract()];
        assert_eq!(
            groups.iter().filter(|g| **g).count(),
            1,
            "{kind:?} is in one group"
        );
        assert_eq!(SyntaxKind::from_index(kind.index()), Some(kind));
        assert_eq!(SyntaxKind::from_name(kind.name()), Some(kind));
    }
    assert_eq!(SyntaxKind::all().len(), SyntaxKind::COUNT);
}

const RESERVED: [&str; 22] = [
    "let", "var", "fn", "return", "if", "else", "for", "in", "while", "break", "continue", "match",
    "is", "true", "false", "null", "throw", "catch", "require", "defer", "parallel", "it",
];
const HEADER: [&str; 21] = [
    "use", "pub", "private", "cached", "type", "enum", "error", "table", "group", "with",
    "context", "job", "on", "client", "test", "get", "post", "put", "patch", "delete", "ws",
];
const BODY: [&str; 8] = [
    "index", "unique", "key", "cascade", "via", "policy", "state", "as",
];
const BUILTIN: [&str; 17] = [
    "bool", "int", "decimal", "float", "str", "bytes", "time", "date", "duration", "id", "json",
    "html", "secret", "map", "stream", "query", "void",
];
/// §2.8, in its order.
const OPERATORS: [&str; 41] = [
    "+", "-", "*", "/", "%", "==", "!=", "<", "<=", ">", ">=", "&&", "||", "!", "??", "?.", "?",
    ".", "..", "..<", "...", ".{", "=", "+=", "-=", "*=", "/=", "%=", "=>", "->", ":", ",", ";",
    "|", "(", ")", "[", "]", "{", "}", "_",
];
/// The token classes §3.1 names.
const CLASSES: [&str; 21] = [
    "NEWLINE",
    "LOWER",
    "UPPER",
    "INT",
    "DECIMAL",
    "FLOAT",
    "DURATION",
    "SIZE",
    "STRING",
    "RAW_STRING",
    "SQL",
    "SH",
    "REGEX",
    "CRON",
    "PATH",
    "DOC",
    "HTML_NAME",
    "ATTR_NAME",
    "TEXT",
    "RAW_TEXT",
    "COMMENT",
];
/// The markup delimiters the grammar of §3.7 writes in quotes, each a token
/// kind of its own (approved by integrator ruling D-28).
const MARKUP: [&str; 6] = ["<", ">", "/>", "</", "<>", "</>"];
/// Kinds the grammar does not name: the pieces of a string with holes,
/// error tokens and nodes, and the end of the file. Not from the
/// specification but from the implementation's design note; integrator
/// ruling D-28 approves them as a deviation from one kind per production
/// and token of §2 and §3.1 (with the six markup delimiters, `MARKUP`).
const EXTRAS: [K; 10] = [
    STRING_START,
    SQL_START,
    SH_START,
    STRING_PART,
    STRING_END,
    ERROR_TOKEN,
    EOF,
    TEMPLATE,
    TEMPLATE_HOLE,
    ERROR,
];

#[test]
fn the_words_of_section_2_5_are_tokens_of_their_class() {
    let classes = [
        (&RESERVED[..], WordClass::Reserved),
        (&HEADER[..], WordClass::Header),
        (&BODY[..], WordClass::Body),
    ];
    let mut words = BTreeSet::new();
    for (list, class) in classes {
        for w in list {
            let kind = SyntaxKind::word(w).unwrap_or_else(|| panic!("no kind for the word {w:?}"));
            assert!(kind.is_token(), "{w}");
            assert_eq!(kind.fixed_text(), Some(*w), "{w}");
            assert_eq!(kind.word_class(), Some(class), "{w}");
            assert_eq!(
                SyntaxKind::reserved_word(w).is_some(),
                class == WordClass::Reserved,
                "{w}"
            );
            assert!(words.insert(kind), "{w} shares a kind");
        }
    }
    assert_eq!(words.len(), 51, "22 + 21 + 8 words (§2.5)");
    let all_words: BTreeSet<_> = SyntaxKind::all()
        .iter()
        .copied()
        .filter(|k| k.word_class().is_some())
        .collect();
    assert_eq!(all_words, words, "no word kinds beyond §2.5");
    // The seventeen built-in type words are LOWER tokens, not words (§3.4).
    for b in BUILTIN {
        assert_eq!(SyntaxKind::word(b), None, "{b} is not a word");
    }
}

#[test]
fn the_operators_of_section_2_8_are_tokens_with_their_text() {
    let mut kinds = BTreeSet::new();
    for op in OPERATORS {
        let found: Vec<K> = SyntaxKind::all()
            .iter()
            .copied()
            .filter(|k| {
                k.class() == KindClass::Token(TokenClass::Punct) && k.fixed_text() == Some(op)
            })
            .collect();
        assert_eq!(found.len(), 1, "one punctuation kind for {op:?}: {found:?}");
        kinds.insert(found[0]);
    }
    let all: BTreeSet<_> = SyntaxKind::all()
        .iter()
        .copied()
        .filter(|k| k.class() == KindClass::Token(TokenClass::Punct))
        .collect();
    assert_eq!(all, kinds, "no punctuation beyond §2.8");
}

#[test]
fn the_token_classes_of_section_3_1_and_the_markup_delimiters_have_kinds() {
    let mut classes = BTreeSet::new();
    for name in CLASSES {
        let kind = SyntaxKind::from_name(name).unwrap_or_else(|| panic!("no kind {name}"));
        assert!(kind.is_token(), "{name}");
        assert_eq!(kind.fixed_text(), None, "{name}'s text varies");
        assert_eq!(kind.class(), KindClass::Token(TokenClass::Class), "{name}");
        classes.insert(kind);
    }
    let all: BTreeSet<_> = SyntaxKind::all()
        .iter()
        .copied()
        .filter(|k| k.class() == KindClass::Token(TokenClass::Class))
        .collect();
    assert_eq!(all, classes, "no token classes beyond §3.1");
    let mut markup = BTreeSet::new();
    for text in MARKUP {
        let found: Vec<K> = SyntaxKind::all()
            .iter()
            .copied()
            .filter(|k| {
                k.class() == KindClass::Token(TokenClass::Markup) && k.fixed_text() == Some(text)
            })
            .collect();
        assert_eq!(found.len(), 1, "one markup kind for {text:?}: {found:?}");
        markup.insert(found[0]);
    }
    let all_markup: BTreeSet<_> = SyntaxKind::all()
        .iter()
        .copied()
        .filter(|k| k.class() == KindClass::Token(TokenClass::Markup))
        .collect();
    assert_eq!(all_markup, markup, "no markup delimiters beyond §3.7");
}

#[test]
fn every_kind_is_a_production_a_token_of_the_specification_or_a_named_extra() {
    let specified: BTreeSet<K> = SyntaxKind::all()
        .iter()
        .copied()
        .filter(|k| {
            k.production().is_some()
                || k.word_class().is_some()
                || matches!(
                    k.class(),
                    KindClass::Token(TokenClass::Punct | TokenClass::Class | TokenClass::Markup)
                )
        })
        .collect();
    let rest: Vec<K> = SyntaxKind::all()
        .iter()
        .copied()
        .filter(|k| !specified.contains(k))
        .collect();
    let extras: BTreeSet<K> = EXTRAS.into_iter().collect();
    assert_eq!(
        rest.iter().copied().collect::<BTreeSet<_>>(),
        extras,
        "kinds that are none of these"
    );
    for k in EXTRAS {
        assert!(
            k.production().is_none(),
            "{k:?} stands for no production of the grammar"
        );
    }
    assert_eq!(EOF.fixed_text(), None);
}

// ── Accessors ───────────────────────────────────────────────────────────────

/// The 22 reserved words as kinds.
fn reserved() -> Vec<K> {
    RESERVED
        .iter()
        .map(|w| SyntaxKind::word(w).expect("word"))
        .collect()
}

fn numbers() -> Vec<K> {
    vec![INT, DECIMAL, FLOAT, DURATION, SIZE]
}

/// What `literal` can be in a tree (§3.6): a number, the literal tokens,
/// and a string with holes as a `TEMPLATE` node.
fn literals() -> Vec<K> {
    let mut v = numbers();
    v.extend([
        STRING, RAW_STRING, SQL, SH, REGEX, CRON, TRUE_KW, FALSE_KW, NULL_KW, TEMPLATE,
    ]);
    v
}

/// What `expr` can be in a tree (§3.6): each level written with its
/// operator, and every alternative of `primary` (a parenthesised expression
/// and `.name` are `PRIMARY` nodes).
fn exprs() -> Vec<K> {
    let mut v = vec![
        LAMBDA, CATCH_EXPR, COALESCE, OR_EXPR, AND_EXPR, COMPARE, RANGE, ADDITIVE, TERM, UNARY,
        POSTFIX, PRIMARY, LOWER, UPPER, IT_KW, LIST_LIT, MAP_LIT, RECORD_LIT, BLOCK, IF_EXPR,
        MATCH_EXPR, ELEMENT, FRAGMENT,
    ];
    v.extend(literals());
    v
}

fn labels() -> Vec<K> {
    let mut v = vec![LOWER];
    v.extend(reserved());
    v
}

fn with(mut v: Vec<K>, more: &[K]) -> Vec<K> {
    v.extend_from_slice(more);
    v
}

/// A kind test of an accessor type.
type KindTest = fn(K) -> bool;

/// The accessor of one production.
struct Acc {
    id: &'static str,
    /// A node struct's kind test, and the one node kind it accepts.
    node: Option<(KindTest, K)>,
    /// An enum's or token wrapper's kind test, and the exact kinds it
    /// accepts.
    choice: Option<(KindTest, Vec<K>)>,
    /// A hand-written accessor, named.
    manual: Option<&'static str>,
}

fn node(id: &'static str, test: fn(K) -> bool, kind: K) -> Acc {
    Acc {
        id,
        node: Some((test, kind)),
        choice: None,
        manual: None,
    }
}

fn wrap(id: &'static str, test: fn(K) -> bool, kind: K, any: fn(K) -> bool, kinds: Vec<K>) -> Acc {
    Acc {
        id,
        node: Some((test, kind)),
        choice: Some((any, kinds)),
        manual: None,
    }
}

fn choice(id: &'static str, any: fn(K) -> bool, kinds: Vec<K>) -> Acc {
    Acc {
        id,
        node: None,
        choice: Some((any, kinds)),
        manual: None,
    }
}

fn manual(id: &'static str, what: &'static str) -> Acc {
    Acc {
        id,
        node: None,
        choice: None,
        manual: Some(what),
    }
}

macro_rules! n_ {
    ($t:ty) => {
        <$t as AstNode>::can_cast
    };
}
macro_rules! e_ {
    ($t:ty) => {
        <$t as AstElement>::can_cast_kind
    };
}

/// The productions of §3 that have no accessor type of their own: `seps`,
/// an inline repetition of `sep`, whose tokens are read as `Sep` through the
/// `separators` field of the node that holds them (checked by signature in
/// `accessors`). `sep` and `isep` have token wrappers (`Sep`, `Isep`). This
/// exemption, and those of `content` and `suffix` below, are approved by
/// integrator ruling D-28.
const SEPARATORS: [&str; 1] = ["G-seps"];

/// The accessor of every production of §3 but the separators, from the
/// grammar.
fn accessors() -> Vec<Acc> {
    use ast::*;
    // The hand-written accessors of the two inline productions are checked
    // by their signatures here, and by their results in `accessors.rs`.
    let _: fn(&PostfixNode) -> Option<Suffix> = PostfixNode::suffix;
    let _: fn(&ProjEntryNode) -> Vec<Suffix> = ProjEntryNode::suffixes;
    let _: fn(&Element) -> AstChildren<Child> = Element::children;
    let _: fn(&Element) -> Option<ryo_syntax::tree::SyntaxToken> = Element::raw_text;
    // `seps` is inline: its separators are read through the holder's field.
    let _: fn(&Program) -> AstChildren<Sep> = Program::separators;
    let _: fn(&Block) -> AstChildren<Sep> = Block::separators;
    let _: fn(&MatchExpr) -> AstChildren<Isep> = MatchExpr::separators;
    vec![
        // §3.2 and §3.3: the separators between items, statements and members.
        choice("G-sep", e_!(Sep), vec![NEWLINE, SEMICOLON]),
        choice("G-isep", e_!(Isep), vec![COMMA, NEWLINE]),
        // §3.2
        node("G-program", n_!(Program), PROGRAM),
        node("G-item", n_!(Item), ITEM),
        choice(
            "G-declaration",
            e_!(Declaration),
            vec![
                USE_DECL,
                LET_DECL,
                FN_DECL,
                TYPE_DECL,
                ENUM_DECL,
                ERROR_DECL,
                TABLE_DECL,
                ROUTE_DECL,
                GROUP_DECL,
                CONTEXT_DECL,
                JOB_DECL,
                ON_DECL,
                CLIENT_DECL,
                TEST_DECL,
            ],
        ),
        // §3.3
        node("G-use_decl", n_!(UseDecl), USE_DECL),
        node("G-module_path", n_!(ModulePath), MODULE_PATH),
        choice("G-use_name", e_!(UseName), vec![LOWER, UPPER]),
        node("G-let_decl", n_!(LetDecl), LET_DECL),
        node("G-fn_decl", n_!(FnDecl), FN_DECL),
        node("G-type_params", n_!(TypeParams), TYPE_PARAMS),
        node("G-params", n_!(Params), PARAMS),
        node("G-param", n_!(Param), PARAM),
        node("G-type_decl", n_!(TypeDecl), TYPE_DECL),
        node("G-record_body", n_!(RecordBody), RECORD_BODY),
        choice(
            "G-type_member",
            e_!(TypeMember),
            vec![FIELD, SPREAD, INVARIANT],
        ),
        node("G-field", n_!(Field), FIELD),
        node("G-spread", n_!(Spread), SPREAD),
        node("G-invariant", n_!(Invariant), INVARIANT),
        node("G-enum_decl", n_!(EnumDecl), ENUM_DECL),
        node("G-case", n_!(Case), CASE),
        node("G-error_decl", n_!(ErrorDecl), ERROR_DECL),
        node("G-table_decl", n_!(TableDecl), TABLE_DECL),
        choice(
            "G-table_member",
            e_!(TableMember),
            vec![COLUMN, INDEX_DECL, UNIQUE_DECL, POLICY_DECL, INVARIANT],
        ),
        node("G-column", n_!(Column), COLUMN),
        wrap(
            "G-column_mod",
            n_!(ColumnModNode),
            COLUMN_MOD,
            e_!(ColumnMod),
            vec![COLUMN_MOD, KEY_KW, UNIQUE_KW, CASCADE_KW],
        ),
        node("G-index_decl", n_!(IndexDecl), INDEX_DECL),
        node("G-unique_decl", n_!(UniqueDecl), UNIQUE_DECL),
        node("G-policy_decl", n_!(PolicyDecl), POLICY_DECL),
        node("G-route_decl", n_!(RouteDecl), ROUTE_DECL),
        choice(
            "G-verb",
            e_!(Verb),
            vec![GET_KW, POST_KW, PUT_KW, PATCH_KW, DELETE_KW, WS_KW],
        ),
        choice(
            "G-http_verb",
            e_!(HttpVerb),
            vec![GET_KW, POST_KW, PUT_KW, PATCH_KW, DELETE_KW],
        ),
        node("G-route_params", n_!(RouteParams), ROUTE_PARAMS),
        node("G-route_param", n_!(RouteParam), ROUTE_PARAM),
        node("G-options", n_!(Options), OPTIONS),
        node("G-group_decl", n_!(GroupDecl), GROUP_DECL),
        choice(
            "G-group_member",
            e_!(GroupMember),
            vec![ROUTE_DECL, GROUP_DECL, REQUIRE_STMT],
        ),
        node("G-context_decl", n_!(ContextDecl), CONTEXT_DECL),
        node("G-job_decl", n_!(JobDecl), JOB_DECL),
        node("G-on_decl", n_!(OnDecl), ON_DECL),
        node("G-client_decl", n_!(ClientDecl), CLIENT_DECL),
        node("G-client_fn", n_!(ClientFn), CLIENT_FN),
        node("G-test_decl", n_!(TestDecl), TEST_DECL),
        node("G-qual_lower", n_!(QualLower), QUAL_LOWER),
        wrap(
            "G-qual_upper",
            n_!(QualUpperNode),
            QUAL_UPPER,
            e_!(QualUpper),
            vec![QUAL_UPPER, UPPER],
        ),
        choice("G-label", e_!(Label), labels()),
        choice("G-word", e_!(Word), reserved()),
        // §3.4
        wrap(
            "G-type",
            n_!(TypeNode),
            TYPE,
            e_!(Type),
            vec![
                TYPE,
                TYPE_ATOM,
                NAMED_TYPE,
                QUAL_UPPER,
                UPPER,
                LOWER,
                LIST_TYPE,
                RECORD_TYPE,
                FN_TYPE,
            ],
        ),
        node("G-type_atom", n_!(TypeAtomNode), TYPE_ATOM),
        node("G-named_type", n_!(NamedTypeNode), NAMED_TYPE),
        choice("G-type_name", e_!(TypeName), vec![QUAL_UPPER, UPPER, LOWER]),
        choice("G-builtin", e_!(Builtin), vec![LOWER]),
        node("G-type_args", n_!(TypeArgs), TYPE_ARGS),
        node("G-refinement", n_!(Refinement), REFINEMENT),
        wrap(
            "G-refine_arg",
            n_!(RefineArgNode),
            REFINE_ARG,
            e_!(RefineArg),
            vec![REFINE_ARG, RANGE_SPEC, REGEX],
        ),
        node("G-range_spec", n_!(RangeSpec), RANGE_SPEC),
        wrap(
            "G-bound",
            n_!(BoundNode),
            BOUND,
            e_!(Bound),
            with(numbers(), &[BOUND]),
        ),
        choice("G-number", e_!(Number), numbers()),
        node("G-list_type", n_!(ListType), LIST_TYPE),
        node("G-record_type", n_!(RecordType), RECORD_TYPE),
        node("G-fn_type", n_!(FnType), FN_TYPE),
        node("G-type_proj", n_!(TypeProj), TYPE_PROJ),
        wrap(
            "G-tproj",
            n_!(TprojNode),
            TPROJ,
            e_!(Tproj),
            with(labels(), &[TPROJ]),
        ),
        // §3.5
        node("G-block", n_!(Block), BLOCK),
        choice(
            "G-statement",
            e_!(Statement),
            with(
                exprs(),
                &[
                    LET_STMT,
                    VAR_STMT,
                    ASSIGN_STMT,
                    FOR_STMT,
                    WHILE_STMT,
                    RETURN_STMT,
                    BREAK_KW,
                    CONTINUE_KW,
                    REQUIRE_STMT,
                    DEFER_STMT,
                    PARALLEL_STMT,
                ],
            ),
        ),
        node("G-let_stmt", n_!(LetStmt), LET_STMT),
        node("G-var_stmt", n_!(VarStmt), VAR_STMT),
        wrap(
            "G-binding",
            n_!(BindingNode),
            BINDING,
            e_!(Binding),
            vec![BINDING, LOWER],
        ),
        node("G-bind_field", n_!(BindField), BIND_FIELD),
        node("G-assign_stmt", n_!(AssignStmt), ASSIGN_STMT),
        wrap(
            "G-place",
            n_!(PlaceNode),
            PLACE,
            e_!(Place),
            vec![PLACE, LOWER],
        ),
        choice(
            "G-assign_op",
            e_!(AssignOp),
            vec![EQ, PLUS_EQ, MINUS_EQ, STAR_EQ, SLASH_EQ, PERCENT_EQ],
        ),
        node("G-for_stmt", n_!(ForStmt), FOR_STMT),
        node("G-while_stmt", n_!(WhileStmt), WHILE_STMT),
        node("G-return_stmt", n_!(ReturnStmt), RETURN_STMT),
        node("G-require_stmt", n_!(RequireStmt), REQUIRE_STMT),
        node("G-defer_stmt", n_!(DeferStmt), DEFER_STMT),
        node("G-parallel_stmt", n_!(ParallelStmt), PARALLEL_STMT),
        // §3.6
        choice("G-expr", e_!(Expr), exprs()),
        node("G-lambda", n_!(Lambda), LAMBDA),
        wrap(
            "G-lambda_head",
            n_!(LambdaHeadNode),
            LAMBDA_HEAD,
            e_!(LambdaHead),
            vec![LAMBDA_HEAD, LOWER, UNDERSCORE],
        ),
        wrap(
            "G-lambda_param",
            n_!(LambdaParamNode),
            LAMBDA_PARAM,
            e_!(LambdaParam),
            vec![LAMBDA_PARAM, LOWER],
        ),
        node("G-catch_expr", n_!(CatchExprNode), CATCH_EXPR),
        node("G-handler", n_!(Handler), HANDLER),
        node("G-coalesce", n_!(CoalesceNode), COALESCE),
        node("G-or_expr", n_!(OrExprNode), OR_EXPR),
        node("G-and_expr", n_!(AndExprNode), AND_EXPR),
        node("G-compare", n_!(CompareNode), COMPARE),
        choice(
            "G-compare_op",
            e_!(CompareOp),
            vec![EQ_EQ, BANG_EQ, LT, LT_EQ, GT, GT_EQ],
        ),
        node("G-range", n_!(RangeNode), RANGE),
        node("G-additive", n_!(AdditiveNode), ADDITIVE),
        node("G-term", n_!(TermNode), TERM),
        node("G-unary", n_!(UnaryNode), UNARY),
        node("G-postfix", n_!(PostfixNode), POSTFIX),
        // Exempt from a node accessor of its own (ruling D-28).
        manual(
            "G-suffix",
            "ast::Suffix, through PostfixNode::suffix and ProjEntryNode::suffixes",
        ),
        choice("G-member", e_!(Member), with(labels(), &[UPPER])),
        node("G-call_args", n_!(CallArgs), CALL_ARGS),
        wrap("G-arg", n_!(ArgNode), ARG, e_!(Arg), with(exprs(), &[ARG])),
        node("G-trailing_block", n_!(TrailingBlock), TRAILING_BLOCK),
        node("G-block_params", n_!(BlockParams), BLOCK_PARAMS),
        node("G-projection", n_!(Projection), PROJECTION),
        wrap(
            "G-proj_entry",
            n_!(ProjEntryNode),
            PROJ_ENTRY,
            e_!(ProjEntry),
            with(labels(), &[PROJ_ENTRY]),
        ),
        node("G-primary", n_!(PrimaryNode), PRIMARY),
        choice("G-literal", e_!(Literal), literals()),
        node("G-list_lit", n_!(ListLit), LIST_LIT),
        node("G-map_lit", n_!(MapLit), MAP_LIT),
        node("G-map_entry", n_!(MapEntry), MAP_ENTRY),
        node("G-record_lit", n_!(RecordLit), RECORD_LIT),
        wrap(
            "G-rec_entry",
            n_!(RecEntryNode),
            REC_ENTRY,
            e_!(RecEntry),
            vec![REC_ENTRY, LOWER],
        ),
        node("G-if_expr", n_!(IfExpr), IF_EXPR),
        node("G-match_expr", n_!(MatchExpr), MATCH_EXPR),
        node("G-arm", n_!(Arm), ARM),
        node("G-head_expr", n_!(HeadExpr), HEAD_EXPR),
        // §3.7
        choice("G-markup", e_!(Markup), vec![ELEMENT, FRAGMENT]),
        node("G-fragment", n_!(Fragment), FRAGMENT),
        node("G-element", n_!(Element), ELEMENT),
        wrap(
            "G-tag_name",
            n_!(TagNameNode),
            TAG_NAME,
            e_!(TagName),
            vec![TAG_NAME, HTML_NAME, UPPER],
        ),
        wrap(
            "G-attribute",
            n_!(AttributeNode),
            ATTRIBUTE,
            e_!(Attribute),
            vec![ATTRIBUTE, ATTR_NAME],
        ),
        // Exempt from a node accessor of its own (ruling D-28).
        manual("G-content", "Element::children and Element::raw_text"),
        choice(
            "G-child",
            e_!(Child),
            vec![TEXT, HOLE, ELEMENT, FRAGMENT, COMMENT],
        ),
        node("G-hole", n_!(Hole), HOLE),
        // §3.8
        node("G-pattern", n_!(Pattern), PATTERN),
        wrap(
            "G-alt",
            n_!(AltNode),
            ALT,
            e_!(Alt),
            with(
                numbers(),
                &[
                    ALT,
                    UNDERSCORE,
                    LOWER,
                    PAT_LITERAL,
                    STRING,
                    RAW_STRING,
                    TRUE_KW,
                    FALSE_KW,
                    NULL_KW,
                    PAT_RANGE,
                ],
            ),
        ),
        node("G-pat_fields", n_!(PatFields), PAT_FIELDS),
        wrap(
            "G-field_pat",
            n_!(FieldPatNode),
            FIELD_PAT,
            e_!(FieldPat),
            with(labels(), &[FIELD_PAT]),
        ),
        node("G-list_pats", n_!(ListPats), LIST_PATS),
        node("G-rest", n_!(Rest), REST),
        node("G-pat_literal", n_!(PatLiteralNode), PAT_LITERAL),
        node("G-pat_range", n_!(PatRange), PAT_RANGE),
    ]
}

/// The kinds that can be in a tree.
fn concrete() -> Vec<K> {
    SyntaxKind::all()
        .iter()
        .copied()
        .filter(|k| !k.is_abstract())
        .collect()
}

#[test]
fn every_production_of_section_3_has_an_accessor_and_each_accessor_a_production() {
    let rules = registry();
    let accs = accessors();
    let mut ids = BTreeSet::new();
    for a in &accs {
        assert!(ids.insert(a.id), "{} has two accessors in the table", a.id);
        let rule = rules
            .get(a.id)
            .unwrap_or_else(|| panic!("{} is not in the registry", a.id));
        assert!(section_3(&rule.section), "{} is a production of §3", a.id);
    }
    let want: BTreeSet<&str> = rules
        .iter()
        .filter(|(_, r)| section_3(&r.section))
        .map(|(id, _)| id.as_str())
        .filter(|id| !SEPARATORS.contains(id))
        .collect();
    assert_eq!(ids, want, "the productions of §3 with an accessor");
    // The separators without a type of their own are inline repetitions.
    for id in SEPARATORS {
        let p = PRODUCTIONS
            .iter()
            .find(|p| p.id == id)
            .expect("a separator production");
        assert!(p.kind.is_abstract(), "{id} is never a node");
    }
    for k in [NEWLINE, SEMICOLON, COMMA] {
        assert!(k.is_token());
    }
}

#[test]
fn each_accessor_accepts_exactly_the_kinds_of_its_production() {
    let concrete = concrete();
    let mut problems = Vec::new();
    for a in accessors() {
        let p = PRODUCTIONS
            .iter()
            .find(|p| p.id == a.id)
            .expect("a production");
        if let Some((test, kind)) = &a.node {
            if p.kind != *kind {
                problems.push(format!(
                    "{}: the production's kind is {:?}, not {kind:?}",
                    a.id, p.kind
                ));
            }
            let accepted: Vec<K> = concrete
                .iter()
                .copied()
                .filter(|k| k.is_node() && test(*k))
                .collect();
            if accepted != vec![*kind] {
                problems.push(format!(
                    "{}: its node type accepts {accepted:?}, not [{kind:?}]",
                    a.id
                ));
            }
        }
        if let Some((test, kinds)) = &a.choice {
            let want: BTreeSet<K> = kinds.iter().copied().collect();
            let got: BTreeSet<K> = concrete.iter().copied().filter(|k| test(*k)).collect();
            if got != want {
                let extra: Vec<_> = got.difference(&want).collect();
                let missing: Vec<_> = want.difference(&got).collect();
                problems.push(format!(
                    "{}: accepts {extra:?} too and misses {missing:?}",
                    a.id
                ));
            }
        }
        if a.node.is_none() && a.choice.is_none() && a.manual.is_none() {
            problems.push(format!("{}: no accessor", a.id));
        }
        if a.node.is_none() && a.choice.is_some() && p.kind.is_node() {
            problems.push(format!("{}: a node kind without a node type", a.id));
        }
    }
    assert!(problems.is_empty(), "accessors:\n{}", problems.join("\n"));
}

#[test]
fn every_node_kind_has_exactly_one_node_type() {
    let accs = accessors();
    let mut extra_types: Vec<(KindTest, K)> = vec![
        (n_!(ast::Template), TEMPLATE),
        (n_!(ast::TemplateHole), TEMPLATE_HOLE),
        (n_!(ast::ErrorNode), ERROR),
    ];
    extra_types.extend(accs.iter().filter_map(|a| a.node));
    for &kind in SyntaxKind::all().iter().filter(|k| k.is_node()) {
        let owners: Vec<K> = extra_types
            .iter()
            .filter(|(test, _)| test(kind))
            .map(|(_, k)| *k)
            .collect();
        assert_eq!(owners, vec![kind], "{kind:?} is viewed by one node type");
    }
}

/// Builds `PROGRAM[ERROR[LOWER(text) …] EOF]` and returns its tokens.
fn lower_tokens(texts: &[&str]) -> Vec<ryo_syntax::tree::SyntaxToken> {
    let mut b = GreenBuilder::new();
    b.start_node(PROGRAM);
    b.start_node(ERROR);
    for (i, t) in texts.iter().enumerate() {
        b.token(LOWER, if i == 0 { "" } else { " " }, t);
    }
    b.finish_node();
    b.token(EOF, "", "");
    b.finish_node();
    SyntaxNode::new_root(b.finish())
        .tokens()
        .filter(|t| t.kind() == LOWER)
        .collect()
}

#[test]
fn a_built_in_type_word_is_a_type_only_with_its_text() {
    let mut texts: Vec<&str> = BUILTIN.to_vec();
    texts.extend(["foo", "intx", "Int", "maps"]);
    for tok in lower_tokens(&texts) {
        let builtin = BUILTIN.contains(&tok.text());
        assert_eq!(
            <ast::Builtin as AstToken>::cast(tok.clone()).is_some(),
            builtin,
            "{tok:?}"
        );
        let ty = ast::Type::cast_element(SyntaxElement::Token(tok.clone()));
        assert_eq!(
            matches!(ty, Some(ast::Type::Builtin(_))),
            builtin,
            "{tok:?} as a type"
        );
        let name = ast::TypeName::cast_element(SyntaxElement::Token(tok.clone()));
        assert_eq!(name.is_some(), builtin, "{tok:?} as a type name");
        // Anywhere else it is an ordinary name (§3.4).
        assert!(matches!(
            ast::Expr::cast_element(SyntaxElement::Token(tok.clone())),
            Some(ast::Expr::Lower(_))
        ));
    }
}
