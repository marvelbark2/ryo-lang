//! Hand-built trees: one file for each of the fourteen kinds of declaration
//! of §3.2, and files for types (§3.4), statements and expressions shaped by
//! the precedence of §3.10, patterns (§3.8), markup (§3.7, §2.10) and
//! trivia (§2.1, §2.3).
//!
//! Each tree is written in the shapes the contract documents (realisations
//! in `kinds/syntax.desc`: a production that would only wrap a single child
//! is not a node; a binary level is one node per operator, nested by §3.10).
//! `NEWLINE` tokens are placed where §2.9 makes them: not after an opening
//! bracket or a `DOC`, before a closing `}` that ends a statement, between
//! statements and members on separate lines, and before `EOF` after the
//! last line (clause 4); inside the arms of a match or catch, a `.` first
//! on its line opens a new arm (clause 3, exception).

#![allow(dead_code)]

use ryo_syntax::SyntaxKind::*;

use super::support::{Fixture, Shape, doc, k, n, nl, r, rk, t};

/// The fourteen declaration fixtures, in the order of §3.2's `declaration`.
pub fn declarations() -> Vec<Fixture> {
    vec![
        use_decl(),
        let_decl(),
        fn_decl(),
        type_decl(),
        enum_decl(),
        error_decl(),
        table_decl(),
        route_decl(),
        group_decl(),
        context_decl(),
        job_decl(),
        on_decl(),
        client_decl(),
        test_decl(),
    ]
}

/// Every fixture.
pub fn all() -> Vec<Fixture> {
    let mut v = declarations();
    v.extend([
        types(),
        statements(),
        matching(),
        component(),
        trivia(),
        empty(),
        blank(),
        comments_only(),
        no_final_newline(),
    ]);
    v
}

fn item(decl: Shape) -> Shape {
    n(ITEM, vec![decl])
}

fn call(name: &str, args: Vec<Shape>) -> Shape {
    let mut cs = vec![k(L_PAREN)];
    cs.extend(args);
    cs.push(k(R_PAREN));
    n(POSTFIX, vec![t(LOWER, name), n(CALL_ARGS, cs)])
}

fn qual_lower(parts: &[&str]) -> Shape {
    let mut cs = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        if i > 0 {
            cs.push(k(DOT));
        }
        cs.push(t(LOWER, p));
    }
    n(QUAL_LOWER, cs)
}

fn param(name: &str, ty: Shape) -> Shape {
    n(PARAM, vec![t(LOWER, name), k(COLON), ty])
}

fn record(entries: Vec<Shape>) -> Shape {
    let mut cs = vec![k(L_BRACE)];
    cs.extend(entries);
    cs.push(k(R_BRACE));
    n(RECORD_LIT, cs)
}

fn options(entries: Vec<Shape>) -> Shape {
    n(OPTIONS, vec![k(WITH_KW), record(entries)])
}

fn entry(label: &str, value: Shape) -> Shape {
    n(REC_ENTRY, vec![t(LOWER, label), k(COLON), value])
}

pub fn use_decl() -> Fixture {
    Fixture::program(
        "use",
        "use std.http.{get, Request}\n",
        vec![
            item(n(
                USE_DECL,
                vec![
                    k(USE_KW),
                    n(MODULE_PATH, vec![t(LOWER, "std"), k(DOT), t(LOWER, "http")]),
                    k(DOT_L_BRACE),
                    t(LOWER, "get"),
                    k(COMMA),
                    t(UPPER, "Request"),
                    k(R_BRACE),
                ],
            )),
            nl(),
        ],
    )
}

pub fn let_decl() -> Fixture {
    Fixture::program(
        "let",
        "/// The largest page.\n/// Counted from one.\npub let max_page: int = 50\n",
        vec![
            n(
                ITEM,
                vec![
                    doc(),
                    doc(),
                    k(PUB_KW),
                    n(
                        LET_DECL,
                        vec![
                            k(LET_KW),
                            t(LOWER, "max_page"),
                            k(COLON),
                            t(LOWER, "int"),
                            k(EQ),
                            t(INT, "50"),
                        ],
                    ),
                ],
            ),
            nl(),
        ],
    )
}

pub fn fn_decl() -> Fixture {
    Fixture::program(
        "fn",
        "fn add(a: int, b: int = 1) -> int {\n    return a + b\n}\n\nfn front<E>(es: [E]) -> E? {\n    return es[0]\n}\n",
        vec![
            item(n(
                FN_DECL,
                vec![
                    k(FN_KW),
                    t(LOWER, "add"),
                    k(L_PAREN),
                    n(
                        PARAMS,
                        vec![
                            param("a", t(LOWER, "int")),
                            k(COMMA),
                            n(
                                PARAM,
                                vec![t(LOWER, "b"), k(COLON), t(LOWER, "int"), k(EQ), t(INT, "1")],
                            ),
                        ],
                    ),
                    k(R_PAREN),
                    k(THIN_ARROW),
                    t(LOWER, "int"),
                    n(
                        BLOCK,
                        vec![
                            k(L_BRACE),
                            n(
                                RETURN_STMT,
                                vec![
                                    k(RETURN_KW),
                                    n(ADDITIVE, vec![t(LOWER, "a"), k(PLUS), t(LOWER, "b")]),
                                ],
                            ),
                            nl(),
                            k(R_BRACE),
                        ],
                    ),
                ],
            )),
            nl(),
            item(n(
                FN_DECL,
                vec![
                    k(FN_KW),
                    t(LOWER, "front"),
                    n(TYPE_PARAMS, vec![k(LT), t(UPPER, "E"), k(GT)]),
                    k(L_PAREN),
                    n(
                        PARAMS,
                        vec![param(
                            "es",
                            n(LIST_TYPE, vec![k(L_BRACK), t(UPPER, "E"), k(R_BRACK)]),
                        )],
                    ),
                    k(R_PAREN),
                    k(THIN_ARROW),
                    n(TYPE, vec![t(UPPER, "E"), k(QUESTION)]),
                    n(
                        BLOCK,
                        vec![
                            k(L_BRACE),
                            n(
                                RETURN_STMT,
                                vec![
                                    k(RETURN_KW),
                                    n(
                                        POSTFIX,
                                        vec![t(LOWER, "es"), k(L_BRACK), t(INT, "0"), k(R_BRACK)],
                                    ),
                                ],
                            ),
                            nl(),
                            k(R_BRACE),
                        ],
                    ),
                ],
            )),
            nl(),
        ],
    )
}

pub fn type_decl() -> Fixture {
    Fixture::program(
        "type",
        "type User<T> {\n    name: str\n    age?: int = 0\n    ...Base\n    require age >= 0 else \"age must not be negative\"\n}\n\ntype Score = int(0..100)?\n",
        vec![
            item(n(
                TYPE_DECL,
                vec![
                    k(TYPE_KW),
                    t(UPPER, "User"),
                    n(TYPE_PARAMS, vec![k(LT), t(UPPER, "T"), k(GT)]),
                    n(
                        RECORD_BODY,
                        vec![
                            k(L_BRACE),
                            n(FIELD, vec![t(LOWER, "name"), k(COLON), t(LOWER, "str")]),
                            nl(),
                            n(
                                FIELD,
                                vec![
                                    t(LOWER, "age"),
                                    k(QUESTION),
                                    k(COLON),
                                    t(LOWER, "int"),
                                    k(EQ),
                                    t(INT, "0"),
                                ],
                            ),
                            nl(),
                            n(SPREAD, vec![k(DOT_DOT_DOT), t(UPPER, "Base")]),
                            nl(),
                            n(
                                INVARIANT,
                                vec![
                                    k(REQUIRE_KW),
                                    n(COMPARE, vec![t(LOWER, "age"), k(GT_EQ), t(INT, "0")]),
                                    k(ELSE_KW),
                                    t(STRING, "\"age must not be negative\""),
                                ],
                            ),
                            nl(),
                            k(R_BRACE),
                        ],
                    ),
                ],
            )),
            nl(),
            item(n(
                TYPE_DECL,
                vec![
                    k(TYPE_KW),
                    t(UPPER, "Score"),
                    k(EQ),
                    n(
                        TYPE,
                        vec![
                            n(
                                NAMED_TYPE,
                                vec![
                                    t(LOWER, "int"),
                                    n(
                                        REFINEMENT,
                                        vec![
                                            k(L_PAREN),
                                            n(
                                                RANGE_SPEC,
                                                vec![t(INT, "0"), k(DOT_DOT), t(INT, "100")],
                                            ),
                                            k(R_PAREN),
                                        ],
                                    ),
                                ],
                            ),
                            k(QUESTION),
                        ],
                    ),
                ],
            )),
            nl(),
        ],
    )
}

pub fn enum_decl() -> Fixture {
    Fixture::program(
        "enum",
        "enum Status {\n    draft\n    published(at: time)\n}\nenum Maybe<T> { none, some(value: T) }\n",
        vec![
            item(n(
                ENUM_DECL,
                vec![
                    k(ENUM_KW),
                    t(UPPER, "Status"),
                    k(L_BRACE),
                    n(CASE, vec![t(LOWER, "draft")]),
                    nl(),
                    n(
                        CASE,
                        vec![
                            t(LOWER, "published"),
                            k(L_PAREN),
                            n(PARAMS, vec![param("at", t(LOWER, "time"))]),
                            k(R_PAREN),
                        ],
                    ),
                    nl(),
                    k(R_BRACE),
                ],
            )),
            nl(),
            item(n(
                ENUM_DECL,
                vec![
                    k(ENUM_KW),
                    t(UPPER, "Maybe"),
                    n(TYPE_PARAMS, vec![k(LT), t(UPPER, "T"), k(GT)]),
                    k(L_BRACE),
                    n(CASE, vec![t(LOWER, "none")]),
                    k(COMMA),
                    n(
                        CASE,
                        vec![
                            t(LOWER, "some"),
                            k(L_PAREN),
                            n(PARAMS, vec![param("value", t(UPPER, "T"))]),
                            k(R_PAREN),
                        ],
                    ),
                    k(R_BRACE),
                ],
            )),
            nl(),
        ],
    )
}

pub fn error_decl() -> Fixture {
    Fixture::program(
        "error",
        "error NotFound(what: str) -> 404\nerror Gone -> 410\n",
        vec![
            item(n(
                ERROR_DECL,
                vec![
                    k(ERROR_KW),
                    t(UPPER, "NotFound"),
                    k(L_PAREN),
                    n(PARAMS, vec![param("what", t(LOWER, "str"))]),
                    k(R_PAREN),
                    k(THIN_ARROW),
                    t(INT, "404"),
                ],
            )),
            nl(),
            item(n(
                ERROR_DECL,
                vec![k(ERROR_KW), t(UPPER, "Gone"), k(THIN_ARROW), t(INT, "410")],
            )),
            nl(),
        ],
    )
}

pub fn table_decl() -> Fixture {
    Fixture::program(
        "table",
        "table Post as \"posts\" {\n    id: id key\n    title: str unique\n    author: User via author_id cascade\n    slug: str = \"\" as \"post_slug\"\n    index(title, slug)\n    unique(author, slug)\n    policy read = true\n    require title != \"\" else \"title must not be empty\"\n}\n",
        vec![
            item(n(
                TABLE_DECL,
                vec![
                    k(TABLE_KW),
                    t(UPPER, "Post"),
                    k(AS_KW),
                    t(STRING, "\"posts\""),
                    k(L_BRACE),
                    n(
                        COLUMN,
                        vec![t(LOWER, "id"), k(COLON), t(LOWER, "id"), k(KEY_KW)],
                    ),
                    nl(),
                    n(
                        COLUMN,
                        vec![t(LOWER, "title"), k(COLON), t(LOWER, "str"), k(UNIQUE_KW)],
                    ),
                    nl(),
                    n(
                        COLUMN,
                        vec![
                            t(LOWER, "author"),
                            k(COLON),
                            t(UPPER, "User"),
                            n(COLUMN_MOD, vec![k(VIA_KW), t(LOWER, "author_id")]),
                            k(CASCADE_KW),
                        ],
                    ),
                    nl(),
                    n(
                        COLUMN,
                        vec![
                            t(LOWER, "slug"),
                            k(COLON),
                            t(LOWER, "str"),
                            k(EQ),
                            t(STRING, "\"\""),
                            n(COLUMN_MOD, vec![k(AS_KW), t(STRING, "\"post_slug\"")]),
                        ],
                    ),
                    nl(),
                    n(
                        INDEX_DECL,
                        vec![
                            k(INDEX_KW),
                            k(L_PAREN),
                            t(LOWER, "title"),
                            k(COMMA),
                            t(LOWER, "slug"),
                            k(R_PAREN),
                        ],
                    ),
                    nl(),
                    n(
                        UNIQUE_DECL,
                        vec![
                            k(UNIQUE_KW),
                            k(L_PAREN),
                            t(LOWER, "author"),
                            k(COMMA),
                            t(LOWER, "slug"),
                            k(R_PAREN),
                        ],
                    ),
                    nl(),
                    n(
                        POLICY_DECL,
                        vec![k(POLICY_KW), t(LOWER, "read"), k(EQ), k(TRUE_KW)],
                    ),
                    nl(),
                    n(
                        INVARIANT,
                        vec![
                            k(REQUIRE_KW),
                            n(
                                COMPARE,
                                vec![t(LOWER, "title"), k(BANG_EQ), t(STRING, "\"\"")],
                            ),
                            k(ELSE_KW),
                            t(STRING, "\"title must not be empty\""),
                        ],
                    ),
                    nl(),
                    k(R_BRACE),
                ],
            )),
            nl(),
        ],
    )
}

pub fn route_decl() -> Fixture {
    Fixture::program(
        "route",
        "get \"/posts/{id}\" (id: int, page: int in query = 1) with { auth: true } => posts.show\n\npost \"/posts\" {\n    let post = create(form)\n    return post\n}\n\nws \"/live\" {\n    serve(socket)\n}\n",
        vec![
            item(n(
                ROUTE_DECL,
                vec![
                    k(GET_KW),
                    t(PATH, "\"/posts/{id}\""),
                    k(L_PAREN),
                    n(
                        ROUTE_PARAMS,
                        vec![
                            n(ROUTE_PARAM, vec![t(LOWER, "id"), k(COLON), t(LOWER, "int")]),
                            k(COMMA),
                            n(
                                ROUTE_PARAM,
                                vec![
                                    t(LOWER, "page"),
                                    k(COLON),
                                    t(LOWER, "int"),
                                    k(IN_KW),
                                    t(LOWER, "query"),
                                    k(EQ),
                                    t(INT, "1"),
                                ],
                            ),
                        ],
                    ),
                    k(R_PAREN),
                    options(vec![entry("auth", k(TRUE_KW))]),
                    k(FAT_ARROW),
                    qual_lower(&["posts", "show"]),
                ],
            )),
            nl(),
            item(n(
                ROUTE_DECL,
                vec![
                    k(POST_KW),
                    t(PATH, "\"/posts\""),
                    n(
                        BLOCK,
                        vec![
                            k(L_BRACE),
                            n(
                                LET_STMT,
                                vec![
                                    k(LET_KW),
                                    t(LOWER, "post"),
                                    k(EQ),
                                    call("create", vec![t(LOWER, "form")]),
                                ],
                            ),
                            nl(),
                            n(RETURN_STMT, vec![k(RETURN_KW), t(LOWER, "post")]),
                            nl(),
                            k(R_BRACE),
                        ],
                    ),
                ],
            )),
            nl(),
            item(n(
                ROUTE_DECL,
                vec![
                    k(WS_KW),
                    t(PATH, "\"/live\""),
                    n(
                        BLOCK,
                        vec![
                            k(L_BRACE),
                            call("serve", vec![t(LOWER, "socket")]),
                            nl(),
                            k(R_BRACE),
                        ],
                    ),
                ],
            )),
            nl(),
        ],
    )
}

pub fn group_decl() -> Fixture {
    Fixture::program(
        "group",
        "group \"/admin\" with { role: \"admin\" } {\n    require is_admin(user)\n    get \"/\" => admin.home\n    group \"/users\" {\n        delete \"/{id}\" => admin.remove_user\n    }\n}\n",
        vec![
            item(n(
                GROUP_DECL,
                vec![
                    k(GROUP_KW),
                    t(PATH, "\"/admin\""),
                    options(vec![entry("role", t(STRING, "\"admin\""))]),
                    k(L_BRACE),
                    n(
                        REQUIRE_STMT,
                        vec![k(REQUIRE_KW), call("is_admin", vec![t(LOWER, "user")])],
                    ),
                    nl(),
                    n(
                        ROUTE_DECL,
                        vec![
                            k(GET_KW),
                            t(PATH, "\"/\""),
                            k(FAT_ARROW),
                            qual_lower(&["admin", "home"]),
                        ],
                    ),
                    nl(),
                    n(
                        GROUP_DECL,
                        vec![
                            k(GROUP_KW),
                            t(PATH, "\"/users\""),
                            k(L_BRACE),
                            n(
                                ROUTE_DECL,
                                vec![
                                    k(DELETE_KW),
                                    t(PATH, "\"/{id}\""),
                                    k(FAT_ARROW),
                                    qual_lower(&["admin", "remove_user"]),
                                ],
                            ),
                            nl(),
                            k(R_BRACE),
                        ],
                    ),
                    nl(),
                    k(R_BRACE),
                ],
            )),
            nl(),
        ],
    )
}

pub fn context_decl() -> Fixture {
    Fixture::program(
        "context",
        "context user: User? {\n    return session.user\n}\n",
        vec![
            item(n(
                CONTEXT_DECL,
                vec![
                    k(CONTEXT_KW),
                    t(LOWER, "user"),
                    k(COLON),
                    n(TYPE, vec![t(UPPER, "User"), k(QUESTION)]),
                    n(
                        BLOCK,
                        vec![
                            k(L_BRACE),
                            n(
                                RETURN_STMT,
                                vec![
                                    k(RETURN_KW),
                                    n(POSTFIX, vec![t(LOWER, "session"), k(DOT), t(LOWER, "user")]),
                                ],
                            ),
                            nl(),
                            k(R_BRACE),
                        ],
                    ),
                ],
            )),
            nl(),
        ],
    )
}

pub fn job_decl() -> Fixture {
    Fixture::program(
        "job",
        "job send_digest(user: id, day: date) with { retries: 3, every: 1h } {\n    defer log(\"sent\")\n    parallel {\n        notify(user)\n    }\n}\n",
        vec![
            item(n(
                JOB_DECL,
                vec![
                    k(JOB_KW),
                    t(LOWER, "send_digest"),
                    k(L_PAREN),
                    n(
                        PARAMS,
                        vec![
                            param("user", t(LOWER, "id")),
                            k(COMMA),
                            param("day", t(LOWER, "date")),
                        ],
                    ),
                    k(R_PAREN),
                    options(vec![
                        entry("retries", t(INT, "3")),
                        k(COMMA),
                        entry("every", t(DURATION, "1h")),
                    ]),
                    n(
                        BLOCK,
                        vec![
                            k(L_BRACE),
                            n(
                                DEFER_STMT,
                                vec![k(DEFER_KW), call("log", vec![t(STRING, "\"sent\"")])],
                            ),
                            nl(),
                            n(
                                PARALLEL_STMT,
                                vec![
                                    k(PARALLEL_KW),
                                    n(
                                        BLOCK,
                                        vec![
                                            k(L_BRACE),
                                            call("notify", vec![t(LOWER, "user")]),
                                            nl(),
                                            k(R_BRACE),
                                        ],
                                    ),
                                ],
                            ),
                            nl(),
                            k(R_BRACE),
                        ],
                    ),
                ],
            )),
            nl(),
        ],
    )
}

pub fn on_decl() -> Fixture {
    Fixture::program(
        "on",
        "on billing.Paid(event) {\n    mark_paid(event.order)\n}\non Refunded => billing.refund\n",
        vec![
            item(n(
                ON_DECL,
                vec![
                    k(ON_KW),
                    n(
                        QUAL_UPPER,
                        vec![t(LOWER, "billing"), k(DOT), t(UPPER, "Paid")],
                    ),
                    k(L_PAREN),
                    t(LOWER, "event"),
                    k(R_PAREN),
                    n(
                        BLOCK,
                        vec![
                            k(L_BRACE),
                            call(
                                "mark_paid",
                                vec![n(
                                    POSTFIX,
                                    vec![t(LOWER, "event"), k(DOT), t(LOWER, "order")],
                                )],
                            ),
                            nl(),
                            k(R_BRACE),
                        ],
                    ),
                ],
            )),
            nl(),
            item(n(
                ON_DECL,
                vec![
                    k(ON_KW),
                    t(UPPER, "Refunded"),
                    k(FAT_ARROW),
                    qual_lower(&["billing", "refund"]),
                ],
            )),
            nl(),
        ],
    )
}

pub fn client_decl() -> Fixture {
    Fixture::program(
        "client",
        "client github with { base: \"https://api.github.com\" } {\n    fn user(name: str) -> GitUser = get \"/users/{name}\"\n    fn star(repo: str) = put \"/user/starred/{repo}\" with { auth: true }\n}\n",
        vec![
            item(n(
                CLIENT_DECL,
                vec![
                    k(CLIENT_KW),
                    t(LOWER, "github"),
                    options(vec![entry("base", t(STRING, "\"https://api.github.com\""))]),
                    k(L_BRACE),
                    n(
                        CLIENT_FN,
                        vec![
                            k(FN_KW),
                            t(LOWER, "user"),
                            k(L_PAREN),
                            n(PARAMS, vec![param("name", t(LOWER, "str"))]),
                            k(R_PAREN),
                            k(THIN_ARROW),
                            t(UPPER, "GitUser"),
                            k(EQ),
                            k(GET_KW),
                            t(PATH, "\"/users/{name}\""),
                        ],
                    ),
                    nl(),
                    n(
                        CLIENT_FN,
                        vec![
                            k(FN_KW),
                            t(LOWER, "star"),
                            k(L_PAREN),
                            n(PARAMS, vec![param("repo", t(LOWER, "str"))]),
                            k(R_PAREN),
                            k(EQ),
                            k(PUT_KW),
                            t(PATH, "\"/user/starred/{repo}\""),
                            options(vec![entry("auth", k(TRUE_KW))]),
                        ],
                    ),
                    nl(),
                    k(R_BRACE),
                ],
            )),
            nl(),
        ],
    )
}

pub fn test_decl() -> Fixture {
    Fixture::program(
        "test",
        "test \"adds two numbers\" {\n    require add(1, 2) == 3\n}\n",
        vec![
            item(n(
                TEST_DECL,
                vec![
                    k(TEST_KW),
                    t(STRING, "\"adds two numbers\""),
                    n(
                        BLOCK,
                        vec![
                            k(L_BRACE),
                            n(
                                REQUIRE_STMT,
                                vec![
                                    k(REQUIRE_KW),
                                    n(
                                        COMPARE,
                                        vec![
                                            call("add", vec![t(INT, "1"), k(COMMA), t(INT, "2")]),
                                            k(EQ_EQ),
                                            t(INT, "3"),
                                        ],
                                    ),
                                ],
                            ),
                            nl(),
                            k(R_BRACE),
                        ],
                    ),
                ],
            )),
            nl(),
        ],
    )
}

/// Types of every form of §3.4, as the fields of a record type.
pub fn types() -> Fixture {
    let field = |name: &str, ty: Shape| n(FIELD, vec![t(LOWER, name), k(COLON), ty]);
    Fixture::program(
        "types",
        "type Shapes = {\n    a: map<str, [int]>?\n    b: (int, str) -> bool\n    c: User.{ name, address?.{ city }, ...Base }\n    d: [str](1..10)\n    e: str(re\"^[a-z]+$\", max: 3)\n    f: (int)\n    g: decimal(-1.5..)\n}\n",
        vec![
            item(n(
                TYPE_DECL,
                vec![
                    k(TYPE_KW),
                    t(UPPER, "Shapes"),
                    k(EQ),
                    n(
                        RECORD_TYPE,
                        vec![
                            k(L_BRACE),
                            field(
                                "a",
                                n(
                                    TYPE,
                                    vec![
                                        n(
                                            NAMED_TYPE,
                                            vec![
                                                t(LOWER, "map"),
                                                n(
                                                    TYPE_ARGS,
                                                    vec![
                                                        k(LT),
                                                        t(LOWER, "str"),
                                                        k(COMMA),
                                                        n(
                                                            LIST_TYPE,
                                                            vec![
                                                                k(L_BRACK),
                                                                t(LOWER, "int"),
                                                                k(R_BRACK),
                                                            ],
                                                        ),
                                                        k(GT),
                                                    ],
                                                ),
                                            ],
                                        ),
                                        k(QUESTION),
                                    ],
                                ),
                            ),
                            nl(),
                            field(
                                "b",
                                n(
                                    FN_TYPE,
                                    vec![
                                        k(L_PAREN),
                                        t(LOWER, "int"),
                                        k(COMMA),
                                        t(LOWER, "str"),
                                        k(R_PAREN),
                                        k(THIN_ARROW),
                                        t(LOWER, "bool"),
                                    ],
                                ),
                            ),
                            nl(),
                            field(
                                "c",
                                n(
                                    NAMED_TYPE,
                                    vec![
                                        t(UPPER, "User"),
                                        n(
                                            TYPE_PROJ,
                                            vec![
                                                k(DOT_L_BRACE),
                                                t(LOWER, "name"),
                                                k(COMMA),
                                                n(
                                                    TPROJ,
                                                    vec![
                                                        t(LOWER, "address"),
                                                        k(QUESTION),
                                                        n(
                                                            TYPE_PROJ,
                                                            vec![
                                                                k(DOT_L_BRACE),
                                                                t(LOWER, "city"),
                                                                k(R_BRACE),
                                                            ],
                                                        ),
                                                    ],
                                                ),
                                                k(COMMA),
                                                n(TPROJ, vec![k(DOT_DOT_DOT), t(UPPER, "Base")]),
                                                k(R_BRACE),
                                            ],
                                        ),
                                    ],
                                ),
                            ),
                            nl(),
                            field(
                                "d",
                                n(
                                    LIST_TYPE,
                                    vec![
                                        k(L_BRACK),
                                        t(LOWER, "str"),
                                        k(R_BRACK),
                                        n(
                                            REFINEMENT,
                                            vec![
                                                k(L_PAREN),
                                                n(
                                                    RANGE_SPEC,
                                                    vec![t(INT, "1"), k(DOT_DOT), t(INT, "10")],
                                                ),
                                                k(R_PAREN),
                                            ],
                                        ),
                                    ],
                                ),
                            ),
                            nl(),
                            field(
                                "e",
                                n(
                                    NAMED_TYPE,
                                    vec![
                                        t(LOWER, "str"),
                                        n(
                                            REFINEMENT,
                                            vec![
                                                k(L_PAREN),
                                                t(REGEX, "re\"^[a-z]+$\""),
                                                k(COMMA),
                                                n(
                                                    REFINE_ARG,
                                                    vec![t(LOWER, "max"), k(COLON), t(INT, "3")],
                                                ),
                                                k(R_PAREN),
                                            ],
                                        ),
                                    ],
                                ),
                            ),
                            nl(),
                            field(
                                "f",
                                n(TYPE_ATOM, vec![k(L_PAREN), t(LOWER, "int"), k(R_PAREN)]),
                            ),
                            nl(),
                            field(
                                "g",
                                n(
                                    NAMED_TYPE,
                                    vec![
                                        t(LOWER, "decimal"),
                                        n(
                                            REFINEMENT,
                                            vec![
                                                k(L_PAREN),
                                                n(
                                                    RANGE_SPEC,
                                                    vec![
                                                        n(BOUND, vec![k(MINUS), t(DECIMAL, "1.5")]),
                                                        k(DOT_DOT),
                                                    ],
                                                ),
                                                k(R_PAREN),
                                            ],
                                        ),
                                    ],
                                ),
                            ),
                            nl(),
                            k(R_BRACE),
                        ],
                    ),
                ],
            )),
            nl(),
        ],
    )
}

/// The source of [`statements`], one statement per line.
pub const STATEMENTS_SRC: &str = "fn calc(a: int, b: int, c: int, xs: [int]) -> bool {
    let total = a + b * c - -a % 2
    var ok = !ok && a < b || c in xs
    total += (a + b) * c
    let r = a..<b
    let f = (sku, qty) => quote(sku, qty) catch err => qty * list_price
    let u = store.carts.find(owner) ?? throw Denied(\"cart\", owner)
    let v = a ?? b ?? c
    let w = xs?.first.{ name, total: a }
    let g = (x: int, y) => x * y
    send(to: user, \"hi\")
    let p = { ...base, name, age: 3 }
    let q = load() catch {
        NotFound => null
        .timeout => retry()
    }
    for i, x in xs {
        if x is .some { continue } else if x == 0 { break } else { r.count = 0 }
    }
    while ok { ok = false }
    let m = [:]
    let l = [1, 2.5, 3f, 1kb, 10s]
    let n = [\"a\": 1, \"b\": 2]
    let {name, age: years} = user
    let [head, ...tail] = xs
    return xs[0] == items.map { x => x + 1 }.len
}
";

fn let_stmt(name: &str, value: Shape) -> Shape {
    n(LET_STMT, vec![k(LET_KW), t(LOWER, name), k(EQ), value])
}

/// Statements of every form of §3.5 and expressions shaped by §3.10,
/// including the two constructs its examples show, in code shaped
/// differently from them (ruling D-25).
pub fn statements() -> Fixture {
    let lo = |s: &str| t(LOWER, s);
    let stmts = vec![
        // a + b * c - -a % 2  ==  ((a + (b * c)) - ((-a) % 2))
        let_stmt(
            "total",
            n(
                ADDITIVE,
                vec![
                    n(
                        ADDITIVE,
                        vec![lo("a"), k(PLUS), n(TERM, vec![lo("b"), k(STAR), lo("c")])],
                    ),
                    k(MINUS),
                    n(
                        TERM,
                        vec![n(UNARY, vec![k(MINUS), lo("a")]), k(PERCENT), t(INT, "2")],
                    ),
                ],
            ),
        ),
        // !ok && a < b || c in xs  ==  ((!ok && (a < b)) || (c in xs))
        n(
            VAR_STMT,
            vec![
                k(VAR_KW),
                lo("ok"),
                k(EQ),
                n(
                    OR_EXPR,
                    vec![
                        n(
                            AND_EXPR,
                            vec![
                                n(UNARY, vec![k(BANG), lo("ok")]),
                                k(AMP_AMP),
                                n(COMPARE, vec![lo("a"), k(LT), lo("b")]),
                            ],
                        ),
                        k(PIPE_PIPE),
                        n(COMPARE, vec![lo("c"), k(IN_KW), lo("xs")]),
                    ],
                ),
            ],
        ),
        n(
            ASSIGN_STMT,
            vec![
                lo("total"),
                k(PLUS_EQ),
                n(
                    TERM,
                    vec![
                        n(
                            PRIMARY,
                            vec![
                                k(L_PAREN),
                                n(ADDITIVE, vec![lo("a"), k(PLUS), lo("b")]),
                                k(R_PAREN),
                            ],
                        ),
                        k(STAR),
                        lo("c"),
                    ],
                ),
            ],
        ),
        let_stmt("r", n(RANGE, vec![lo("a"), k(DOT_DOT_LT), lo("b")])),
        // §3.10, levels 0 and 1: nothing ends a lambda's body before the
        // catch, which is therefore part of it.
        let_stmt(
            "f",
            n(
                LAMBDA,
                vec![
                    n(
                        LAMBDA_HEAD,
                        vec![k(L_PAREN), lo("sku"), k(COMMA), lo("qty"), k(R_PAREN)],
                    ),
                    k(FAT_ARROW),
                    n(
                        CATCH_EXPR,
                        vec![
                            call("quote", vec![lo("sku"), k(COMMA), lo("qty")]),
                            k(CATCH_KW),
                            n(
                                HANDLER,
                                vec![
                                    lo("err"),
                                    k(FAT_ARROW),
                                    n(TERM, vec![lo("qty"), k(STAR), lo("list_price")]),
                                ],
                            ),
                        ],
                    ),
                ],
            ),
        ),
        // §3.10, level 2 and the prefixes: a member call on the left of `??`,
        // a `throw` of a call on its right.
        let_stmt(
            "u",
            n(
                COALESCE,
                vec![
                    n(
                        POSTFIX,
                        vec![
                            n(
                                POSTFIX,
                                vec![
                                    n(POSTFIX, vec![lo("store"), k(DOT), lo("carts")]),
                                    k(DOT),
                                    lo("find"),
                                ],
                            ),
                            n(CALL_ARGS, vec![k(L_PAREN), lo("owner"), k(R_PAREN)]),
                        ],
                    ),
                    k(QUESTION_QUESTION),
                    n(
                        UNARY,
                        vec![
                            k(THROW_KW),
                            n(
                                POSTFIX,
                                vec![
                                    t(UPPER, "Denied"),
                                    n(
                                        CALL_ARGS,
                                        vec![
                                            k(L_PAREN),
                                            t(STRING, "\"cart\""),
                                            k(COMMA),
                                            lo("owner"),
                                            k(R_PAREN),
                                        ],
                                    ),
                                ],
                            ),
                        ],
                    ),
                ],
            ),
        ),
        // `??` associates to the right.
        let_stmt(
            "v",
            n(
                COALESCE,
                vec![
                    lo("a"),
                    k(QUESTION_QUESTION),
                    n(COALESCE, vec![lo("b"), k(QUESTION_QUESTION), lo("c")]),
                ],
            ),
        ),
        let_stmt(
            "w",
            n(
                POSTFIX,
                vec![
                    n(POSTFIX, vec![lo("xs"), k(QUESTION_DOT), lo("first")]),
                    n(
                        PROJECTION,
                        vec![
                            k(DOT_L_BRACE),
                            lo("name"),
                            k(COMMA),
                            n(PROJ_ENTRY, vec![lo("total"), k(COLON), lo("a")]),
                            k(R_BRACE),
                        ],
                    ),
                ],
            ),
        ),
        let_stmt(
            "g",
            n(
                LAMBDA,
                vec![
                    n(
                        LAMBDA_HEAD,
                        vec![
                            k(L_PAREN),
                            n(LAMBDA_PARAM, vec![lo("x"), k(COLON), lo("int")]),
                            k(COMMA),
                            lo("y"),
                            k(R_PAREN),
                        ],
                    ),
                    k(FAT_ARROW),
                    n(TERM, vec![lo("x"), k(STAR), lo("y")]),
                ],
            ),
        ),
        n(
            POSTFIX,
            vec![
                lo("send"),
                n(
                    CALL_ARGS,
                    vec![
                        k(L_PAREN),
                        n(ARG, vec![lo("to"), k(COLON), lo("user")]),
                        k(COMMA),
                        t(STRING, "\"hi\""),
                        k(R_PAREN),
                    ],
                ),
            ],
        ),
        let_stmt(
            "p",
            record(vec![
                n(REC_ENTRY, vec![k(DOT_DOT_DOT), lo("base")]),
                k(COMMA),
                lo("name"),
                k(COMMA),
                entry("age", t(INT, "3")),
            ]),
        ),
        let_stmt(
            "q",
            n(
                CATCH_EXPR,
                vec![
                    call("load", vec![]),
                    k(CATCH_KW),
                    n(
                        HANDLER,
                        vec![
                            k(L_BRACE),
                            n(
                                ARM,
                                vec![
                                    n(PATTERN, vec![n(ALT, vec![t(UPPER, "NotFound")])]),
                                    k(FAT_ARROW),
                                    k(NULL_KW),
                                ],
                            ),
                            nl(),
                            n(
                                ARM,
                                vec![
                                    n(PATTERN, vec![n(ALT, vec![k(DOT), lo("timeout")])]),
                                    k(FAT_ARROW),
                                    call("retry", vec![]),
                                ],
                            ),
                            nl(),
                            k(R_BRACE),
                        ],
                    ),
                ],
            ),
        ),
        n(
            FOR_STMT,
            vec![
                k(FOR_KW),
                lo("i"),
                k(COMMA),
                lo("x"),
                k(IN_KW),
                n(HEAD_EXPR, vec![lo("xs")]),
                n(
                    BLOCK,
                    vec![
                        k(L_BRACE),
                        n(
                            IF_EXPR,
                            vec![
                                k(IF_KW),
                                n(
                                    HEAD_EXPR,
                                    vec![n(
                                        COMPARE,
                                        vec![
                                            lo("x"),
                                            k(IS_KW),
                                            n(PATTERN, vec![n(ALT, vec![k(DOT), lo("some")])]),
                                        ],
                                    )],
                                ),
                                n(BLOCK, vec![k(L_BRACE), k(CONTINUE_KW), k(R_BRACE)]),
                                k(ELSE_KW),
                                k(IF_KW),
                                n(
                                    HEAD_EXPR,
                                    vec![n(COMPARE, vec![lo("x"), k(EQ_EQ), t(INT, "0")])],
                                ),
                                n(BLOCK, vec![k(L_BRACE), k(BREAK_KW), k(R_BRACE)]),
                                k(ELSE_KW),
                                n(
                                    BLOCK,
                                    vec![
                                        k(L_BRACE),
                                        n(
                                            ASSIGN_STMT,
                                            vec![
                                                n(PLACE, vec![lo("r"), k(DOT), lo("count")]),
                                                k(EQ),
                                                t(INT, "0"),
                                            ],
                                        ),
                                        k(R_BRACE),
                                    ],
                                ),
                            ],
                        ),
                        nl(),
                        k(R_BRACE),
                    ],
                ),
            ],
        ),
        n(
            WHILE_STMT,
            vec![
                k(WHILE_KW),
                n(HEAD_EXPR, vec![lo("ok")]),
                n(
                    BLOCK,
                    vec![
                        k(L_BRACE),
                        n(ASSIGN_STMT, vec![lo("ok"), k(EQ), k(FALSE_KW)]),
                        k(R_BRACE),
                    ],
                ),
            ],
        ),
        let_stmt("m", n(MAP_LIT, vec![k(L_BRACK), k(COLON), k(R_BRACK)])),
        let_stmt(
            "l",
            n(
                LIST_LIT,
                vec![
                    k(L_BRACK),
                    t(INT, "1"),
                    k(COMMA),
                    t(DECIMAL, "2.5"),
                    k(COMMA),
                    t(FLOAT, "3f"),
                    k(COMMA),
                    t(SIZE, "1kb"),
                    k(COMMA),
                    t(DURATION, "10s"),
                    k(R_BRACK),
                ],
            ),
        ),
        let_stmt(
            "n",
            n(
                MAP_LIT,
                vec![
                    k(L_BRACK),
                    n(MAP_ENTRY, vec![t(STRING, "\"a\""), k(COLON), t(INT, "1")]),
                    k(COMMA),
                    n(MAP_ENTRY, vec![t(STRING, "\"b\""), k(COLON), t(INT, "2")]),
                    k(R_BRACK),
                ],
            ),
        ),
        n(
            LET_STMT,
            vec![
                k(LET_KW),
                n(
                    BINDING,
                    vec![
                        k(L_BRACE),
                        n(BIND_FIELD, vec![lo("name")]),
                        k(COMMA),
                        n(BIND_FIELD, vec![lo("age"), k(COLON), lo("years")]),
                        k(R_BRACE),
                    ],
                ),
                k(EQ),
                lo("user"),
            ],
        ),
        n(
            LET_STMT,
            vec![
                k(LET_KW),
                n(
                    BINDING,
                    vec![
                        k(L_BRACK),
                        lo("head"),
                        k(COMMA),
                        k(DOT_DOT_DOT),
                        lo("tail"),
                        k(R_BRACK),
                    ],
                ),
                k(EQ),
                lo("xs"),
            ],
        ),
        n(
            RETURN_STMT,
            vec![
                k(RETURN_KW),
                n(
                    COMPARE,
                    vec![
                        n(POSTFIX, vec![lo("xs"), k(L_BRACK), t(INT, "0"), k(R_BRACK)]),
                        k(EQ_EQ),
                        n(
                            POSTFIX,
                            vec![
                                n(
                                    POSTFIX,
                                    vec![
                                        n(POSTFIX, vec![lo("items"), k(DOT), lo("map")]),
                                        n(
                                            TRAILING_BLOCK,
                                            vec![
                                                k(L_BRACE),
                                                n(BLOCK_PARAMS, vec![lo("x")]),
                                                k(FAT_ARROW),
                                                n(ADDITIVE, vec![lo("x"), k(PLUS), t(INT, "1")]),
                                                k(R_BRACE),
                                            ],
                                        ),
                                    ],
                                ),
                                k(DOT),
                                lo("len"),
                            ],
                        ),
                    ],
                ),
            ],
        ),
    ];
    let mut body = vec![k(L_BRACE)];
    for s in stmts {
        body.push(s);
        body.push(nl());
    }
    body.push(k(R_BRACE));
    Fixture::program(
        "statements",
        STATEMENTS_SRC,
        vec![
            item(n(
                FN_DECL,
                vec![
                    k(FN_KW),
                    lo("calc"),
                    k(L_PAREN),
                    n(
                        PARAMS,
                        vec![
                            param("a", lo("int")),
                            k(COMMA),
                            param("b", lo("int")),
                            k(COMMA),
                            param("c", lo("int")),
                            k(COMMA),
                            param("xs", n(LIST_TYPE, vec![k(L_BRACK), lo("int"), k(R_BRACK)])),
                        ],
                    ),
                    k(R_PAREN),
                    k(THIN_ARROW),
                    lo("bool"),
                    n(BLOCK, body),
                ],
            )),
            nl(),
        ],
    )
}

/// A `match` with patterns of every form of §3.8, a guard and a string with
/// a hole.
pub fn matching() -> Fixture {
    let lo = |s: &str| t(LOWER, s);
    let arm = |pattern: Shape, body: Shape| n(ARM, vec![pattern, k(FAT_ARROW), body]);
    let arms = vec![
        n(
            ARM,
            vec![
                n(
                    PATTERN,
                    vec![n(
                        ALT,
                        vec![
                            k(DOT),
                            lo("circle"),
                            n(PAT_FIELDS, vec![k(L_PAREN), lo("r"), k(R_PAREN)]),
                        ],
                    )],
                ),
                k(IF_KW),
                n(COMPARE, vec![lo("r"), k(GT), t(DECIMAL, "10.0")]),
                k(FAT_ARROW),
                t(STRING, "\"big circle\""),
            ],
        ),
        arm(
            n(
                PATTERN,
                vec![
                    n(
                        ALT,
                        vec![
                            n(QUAL_UPPER, vec![lo("geo"), k(DOT), t(UPPER, "Square")]),
                            n(
                                PAT_FIELDS,
                                vec![
                                    k(L_PAREN),
                                    n(
                                        FIELD_PAT,
                                        vec![lo("side"), k(COLON), n(PATTERN, vec![t(INT, "0")])],
                                    ),
                                    k(R_PAREN),
                                ],
                            ),
                        ],
                    ),
                    k(PIPE),
                    n(ALT, vec![k(DOT), lo("point")]),
                ],
            ),
            t(STRING, "\"dot\""),
        ),
        arm(
            n(
                PATTERN,
                vec![n(
                    ALT,
                    vec![
                        k(L_BRACK),
                        n(
                            LIST_PATS,
                            vec![
                                n(PATTERN, vec![lo("first")]),
                                k(COMMA),
                                n(REST, vec![k(DOT_DOT_DOT), lo("rest")]),
                            ],
                        ),
                        k(R_BRACK),
                    ],
                )],
            ),
            n(
                TEMPLATE,
                vec![
                    t(STRING_START, "\""),
                    r(STRING_PART, "list of "),
                    n(
                        TEMPLATE_HOLE,
                        vec![
                            rk(L_BRACE),
                            n(
                                POSTFIX,
                                vec![
                                    n(POSTFIX, vec![r(LOWER, "rest"), rk(DOT), r(LOWER, "count")]),
                                    n(CALL_ARGS, vec![rk(L_PAREN), rk(R_PAREN)]),
                                ],
                            ),
                            rk(R_BRACE),
                        ],
                    ),
                    r(STRING_END, "\""),
                ],
            ),
        ),
        arm(
            n(
                PATTERN,
                vec![n(
                    ALT,
                    vec![
                        k(L_BRACE),
                        lo("x"),
                        k(COMMA),
                        n(
                            FIELD_PAT,
                            vec![lo("y"), k(COLON), n(PATTERN, vec![t(INT, "0")])],
                        ),
                        k(R_BRACE),
                    ],
                )],
            ),
            t(RAW_STRING, "'on axis'"),
        ),
        arm(
            n(
                PATTERN,
                vec![n(
                    PAT_RANGE,
                    vec![k(MINUS), t(INT, "5"), k(DOT_DOT_LT), t(INT, "0")],
                )],
            ),
            t(STRING, "\"negative\""),
        ),
        arm(n(PATTERN, vec![k(UNDERSCORE)]), t(STRING, "\"other\"")),
    ];
    let mut body = vec![k(MATCH_KW), n(HEAD_EXPR, vec![lo("s")]), k(L_BRACE)];
    for a in arms {
        body.push(a);
        body.push(nl());
    }
    body.push(k(R_BRACE));
    Fixture::program(
        "match",
        "fn describe(s: Shape) -> str {\n    return match s {\n        .circle(r) if r > 10.0 => \"big circle\"\n        geo.Square(side: 0) | .point => \"dot\"\n        [first, ...rest] => \"list of {rest.count()}\"\n        {x, y: 0} => 'on axis'\n        -5..<0 => \"negative\"\n        _ => \"other\"\n    }\n}\n",
        vec![
            item(n(
                FN_DECL,
                vec![
                    k(FN_KW),
                    lo("describe"),
                    k(L_PAREN),
                    n(PARAMS, vec![param("s", t(UPPER, "Shape"))]),
                    k(R_PAREN),
                    k(THIN_ARROW),
                    lo("str"),
                    n(
                        BLOCK,
                        vec![
                            k(L_BRACE),
                            n(RETURN_STMT, vec![k(RETURN_KW), n(MATCH_EXPR, body)]),
                            nl(),
                            k(R_BRACE),
                        ],
                    ),
                ],
            )),
            nl(),
        ],
    )
}

fn text_hole(name: &str) -> Shape {
    n(HOLE, vec![rk(L_BRACE), r(LOWER, name), rk(R_BRACE)])
}

/// A component (an `fn` named by an `UPPER`, §3.3 rule 2) whose
/// body is markup with every child form of §3.7.
pub fn component() -> Fixture {
    let ws = |s: &str| r(TEXT, s);
    let section = n(
        ELEMENT,
        vec![
            k(TAG_START),
            r(HTML_NAME, "section"),
            n(
                ATTRIBUTE,
                vec![t(ATTR_NAME, "class"), rk(EQ), r(STRING, "\"card\"")],
            ),
            n(
                ATTRIBUTE,
                vec![
                    t(ATTR_NAME, "title"),
                    rk(EQ),
                    n(
                        TEMPLATE,
                        vec![
                            r(STRING_START, "\""),
                            r(STRING_PART, "Hi "),
                            n(
                                TEMPLATE_HOLE,
                                vec![rk(L_BRACE), r(LOWER, "title"), rk(R_BRACE)],
                            ),
                            r(STRING_PART, "!"),
                            r(STRING_END, "\""),
                        ],
                    ),
                ],
            ),
            n(
                ATTRIBUTE,
                vec![t(ATTR_NAME, "data-id"), rk(EQ), text_hole("title")],
            ),
            rk(TAG_END),
            ws("\n        "),
            n(
                ELEMENT,
                vec![
                    rk(TAG_START),
                    r(HTML_NAME, "h2"),
                    rk(TAG_END),
                    text_hole("title"),
                    rk(END_TAG_START),
                    r(HTML_NAME, "h2"),
                    rk(TAG_END),
                ],
            ),
            ws("\n        "),
            n(
                ELEMENT,
                vec![
                    rk(TAG_START),
                    r(HTML_NAME, "ul"),
                    rk(TAG_END),
                    n(
                        HOLE,
                        vec![
                            rk(L_BRACE),
                            n(
                                FOR_STMT,
                                vec![
                                    k(FOR_KW),
                                    t(LOWER, "item"),
                                    k(IN_KW),
                                    n(HEAD_EXPR, vec![t(LOWER, "items")]),
                                    n(
                                        BLOCK,
                                        vec![
                                            k(L_BRACE),
                                            n(
                                                ELEMENT,
                                                vec![
                                                    k(TAG_START),
                                                    r(HTML_NAME, "li"),
                                                    rk(TAG_END),
                                                    text_hole("item"),
                                                    rk(END_TAG_START),
                                                    r(HTML_NAME, "li"),
                                                    rk(TAG_END),
                                                ],
                                            ),
                                            k(R_BRACE),
                                        ],
                                    ),
                                ],
                            ),
                            k(R_BRACE),
                        ],
                    ),
                    rk(END_TAG_START),
                    r(HTML_NAME, "ul"),
                    rk(TAG_END),
                ],
            ),
            ws("\n        "),
            n(
                ELEMENT,
                vec![rk(TAG_START), r(HTML_NAME, "br"), rk(TAG_END)],
            ),
            ws("\n        "),
            n(
                ELEMENT,
                vec![
                    rk(TAG_START),
                    n(TAG_NAME, vec![r(LOWER, "ui"), rk(DOT), r(UPPER, "Icon")]),
                    n(
                        ATTRIBUTE,
                        vec![t(ATTR_NAME, "name"), rk(EQ), r(RAW_STRING, "'star'")],
                    ),
                    k(TAG_SELF_CLOSE),
                ],
            ),
            ws("\n        "),
            n(
                FRAGMENT,
                vec![
                    rk(FRAGMENT_START),
                    r(TEXT, "Grüße &amp; 世界 👋"),
                    rk(FRAGMENT_END),
                ],
            ),
            ws("\n        "),
            n(
                ELEMENT,
                vec![
                    rk(TAG_START),
                    r(HTML_NAME, "script"),
                    rk(TAG_END),
                    r(RAW_TEXT, "if (a < b) { go() }"),
                    rk(END_TAG_START),
                    r(HTML_NAME, "script"),
                    rk(TAG_END),
                ],
            ),
            ws("\n        "),
            r(COMMENT, "<!-- note -->"),
            ws("\n    "),
            rk(END_TAG_START),
            r(HTML_NAME, "section"),
            rk(TAG_END),
        ],
    );
    Fixture::program(
        "component",
        "fn Card(title: str, items: [str]) -> html {
    <section class=\"card\" title=\"Hi {title}!\" data-id={title}>
        <h2>{title}</h2>
        <ul>{for item in items { <li>{item}</li> }}</ul>
        <br>
        <ui.Icon name='star' />
        <>Grüße &amp; 世界 👋</>
        <script>if (a < b) { go() }</script>
        <!-- note -->
    </section>
}
",
        vec![
            item(n(
                FN_DECL,
                vec![
                    k(FN_KW),
                    t(UPPER, "Card"),
                    k(L_PAREN),
                    n(
                        PARAMS,
                        vec![
                            param("title", t(LOWER, "str")),
                            k(COMMA),
                            param(
                                "items",
                                n(LIST_TYPE, vec![k(L_BRACK), t(LOWER, "str"), k(R_BRACK)]),
                            ),
                        ],
                    ),
                    k(R_PAREN),
                    k(THIN_ARROW),
                    t(LOWER, "html"),
                    n(BLOCK, vec![k(L_BRACE), section, nl(), k(R_BRACE)]),
                ],
            )),
            nl(),
        ],
    )
}

/// The source of [`trivia`]: CRLF line ends, tabs, blank lines, comments
/// on their own lines and after tokens, `///` comments, text in other
/// scripts (in comments, in a string, and as bytes that are no name, since
/// names are ASCII by §2.4(4)), and a final comment with no line end.
pub const TRIVIA_SRC: &str = "// Fichier d’exemple — 例 ✓\r\n\r\n/// Größte Seite.\r\n/// 二行目\r\npub let größe = \"naïve ☕\" // trailing ünïcode\r\n#!? oops\r\n\r\n\r\nfn\tf() {\t// tab before\r\n\t\treturn  1\t\r\n\t}\r\n// the end, no newline: 終";

pub fn trivia() -> Fixture {
    Fixture::program(
        "trivia",
        TRIVIA_SRC,
        vec![
            n(
                ITEM,
                vec![
                    doc(),
                    doc(),
                    k(PUB_KW),
                    n(
                        LET_DECL,
                        vec![
                            k(LET_KW),
                            t(ERROR_TOKEN, "größe"),
                            k(EQ),
                            t(STRING, "\"naïve ☕\""),
                        ],
                    ),
                ],
            ),
            nl(),
            // Bytes that begin no token, consumed by the parser core where it
            // meets them (protocol item 8 of `ryo_syntax::token`), then a
            // statement the grammar could not read.
            t(ERROR_TOKEN, "#!?"),
            n(ERROR, vec![t(LOWER, "oops")]),
            nl(),
            item(n(
                FN_DECL,
                vec![
                    k(FN_KW),
                    t(LOWER, "f"),
                    k(L_PAREN),
                    k(R_PAREN),
                    n(
                        BLOCK,
                        vec![
                            k(L_BRACE),
                            n(RETURN_STMT, vec![k(RETURN_KW), t(INT, "1")]),
                            nl(),
                            k(R_BRACE),
                        ],
                    ),
                ],
            )),
            nl(),
        ],
    )
}

/// An empty file: a `PROGRAM` holding only `EOF`.
pub fn empty() -> Fixture {
    Fixture::program("empty", "", vec![])
}

/// A file of white space and line ends only.
pub fn blank() -> Fixture {
    Fixture::program("blank", "  \n\t\n\r\n   ", vec![])
}

/// A file of comments only, `///` ones included, with no item to document.
pub fn comments_only() -> Fixture {
    Fixture::program("comments-only", "// a\n/// b\r\n//\n// c", vec![])
}

/// One declaration and no line end at the end of the file.
pub fn no_final_newline() -> Fixture {
    Fixture::program(
        "no-final-newline",
        "use a",
        vec![item(n(
            USE_DECL,
            vec![k(USE_KW), n(MODULE_PATH, vec![t(LOWER, "a")])],
        ))],
    )
}
