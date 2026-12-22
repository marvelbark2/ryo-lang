//! The bodies of the reading room.

use super::pen::{Pen, args};
use super::{Fixture, LIBRARY};
use crate::hir::{ExprId, ProgramBuilder, RecordEntry};
use crate::ty::Ty;

pub(super) fn build(builder: ProgramBuilder) -> Fixture {
    let root = [
        ("model.ryo", include_str!("reading_room/model.ryo")),
        ("pages.ryo", include_str!("reading_room/pages.ryo")),
        ("visitors.ryo", include_str!("reading_room/visitors.ryo")),
    ];
    let prices = [(
        "prices.ryo",
        include_str!("reading_room/catalogue/prices.ryo"),
    )];
    let lending = [("lending.ryo", include_str!("reading_room/desk/lending.ryo"))];
    let modules = [
        ("", &root[..]),
        ("catalogue", &prices[..]),
        ("desk", &lending[..]),
    ];
    let pen = Pen::new(builder, LIBRARY, &[("reading_room", "1", &modules)]);
    visitors(&pen);
    card(&pen);
    model(&pen);
    pages(&pen);
    prices_of(&pen);
    lend(&pen);
    desk(&pen);
    jobs(&pen);
    test(&pen);
    let assets = &[("room.css", include_str!("reading_room/assets/room.css"))];
    pen.finish("reading_room", assets)
}

/// `sudo { … }`.
fn sudo(p: &Pen, run: impl FnOnce(&Pen) -> ExprId) -> ExprId {
    let name = p.n("sudo");
    let start = p.k("{");
    let run = run(p);
    p.f(name, vec![p.tb(start, vec![], p.b1(start, run))])
}

fn visitors(p: &Pen) {
    p.body("get /door", |p| {
        p.b1(
            p.k("{"),
            p.f(
                p.n("text"),
                args![p.s("\"Hold your card to the box beside the door.\"")],
            ),
        )
    });
    p.body("visits", |p| {
        p.f(
            p.n("auth.sessions"),
            args![p.tyarg("Reader"), p.l(p.n("ttl"), p.num("30d"))],
        )
    });
    p.body("misses", |p| {
        p.f(
            p.n("atom"),
            args![p.rec(
                p.k("{"),
                vec![
                    p.r(p.n("count"), p.num("0")),
                    p.r(p.n("door"), p.s("\"front\"")),
                ],
            )],
        )
    });
    p.body("post /door.rate_limit", |p| {
        p.f(p.n("rate"), args![p.num("10"), p.num("1m")])
    });
    p.body("post /door", knock);
    p.body("reading_room.reader", |p| {
        let start = p.k("{");
        let me = p.g("me");
        let throw = p.k("throw");
        let error = p.f(
            p.n("Unauthorized"),
            args![p.l(p.n("login"), p.s("\"/door\""))],
        );
        p.b1(start, p.bin(me, "??", p.throw(throw, error)))
    });
    p.body("reading_room.me", |p| {
        p.b1(p.k("{"), p.m(p.g("visits"), p.n("current"), args![]))
    });
}

fn knock(p: &Pen) -> ExprId {
    let given = |p: &Pen, name: &str| p.field(p.v("knock"), name);
    let holder = |p: &Pen| p.some(p.v("holder"));
    p.block(
        p.k("{"),
        vec![
            p.let_(
                p.k("let"),
                p.n("holder"),
                None,
                sudo(p, |p| {
                    let id = |p: &Pen| p.op(p.tab("Reader"), p.n("id"), args![given(p, "card")]);
                    p.op(p.tab("Reader"), p.n("find"), args![id(p)])
                }),
            ),
            p.require(
                p.k("require"),
                p.bin(p.v("holder"), "!=", p.null()),
                Some(p.f(p.n("NotFound"), args![p.s("\"card\"")])),
            ),
            p.let_(
                p.k("let"),
                p.n("opens"),
                None,
                p.m(
                    p.field(holder(p), "password"),
                    p.n("verify"),
                    args![given(p, "words")],
                ),
            ),
            p.x(p.m(p.g("misses"), p.n("update"), {
                let start = p.here();
                let m = p.lp(0, "m", p.t("{ count: int, door: str }"));
                let next = p.rec(
                    p.k("{"),
                    vec![
                        p.r_all(p.v("m")),
                        p.r(
                            p.n("count"),
                            p.if_(
                                p.k("if"),
                                p.v("opens"),
                                p.b1(p.k("{"), p.num("0")),
                                Some(p.b1(
                                    p.k("{"),
                                    p.bin(p.field(p.v("m"), "count"), "+", p.num("1")),
                                )),
                            ),
                        ),
                    ],
                );
                args![p.lam(start, vec![m], next)]
            })),
            p.require(
                p.k("require"),
                p.v("opens"),
                Some(p.f(p.n("Unauthorized"), args![])),
            ),
            p.x(p.m(p.g("visits"), p.n("login"), args![holder(p)])),
            p.x(p.f(
                p.n("cookies.set"),
                args![
                    p.s("\"lamp\""),
                    p.s("\"on\""),
                    p.l(p.n("same_site"), p.c(".strict", p.t("SameSite"))),
                ],
            )),
        ],
        Some(p.rec(
            p.k("{"),
            vec![
                p.r(p.n("name"), p.field(holder(p), "name")),
                p.r(p.n("staff"), p.field(holder(p), "staff")),
            ],
        )),
    )
}

fn card(p: &Pen) {
    p.body("group /card.require", |p| {
        p.guard(|p| (p.bin(p.g("me"), "!=", p.null()), None))
    });
    p.body("group /card.delete /visit", |p| {
        p.b1(p.k("{"), p.m(p.g("visits"), p.n("logout"), args![]))
    });
    p.body("post /words.invalid", |p| p.g("NewWords"));
    p.body("group /card.post /words", |p| {
        p.block(
            p.k("{"),
            vec![
                p.require(
                    p.k("require"),
                    p.m(
                        p.field(p.g("reader"), "password"),
                        p.n("verify"),
                        args![p.field(p.v("change"), "old")],
                    ),
                    Some(p.f(
                        p.n("invalid"),
                        args![p.s("\"These are not the words\""), p.s("\"old\"")],
                    )),
                ),
                p.let_(p.k("let"), p.n("to"), None, p.field(p.g("reader"), "email")),
                p.x(p.op_it(
                    p.on(p.g("reader")),
                    p.n("update"),
                    Some(p.stored("Reader")),
                    args![p.row(
                        p.k("{"),
                        "Reader",
                        vec![p.r(
                            p.n("password"),
                            p.f(p.n("Password.hash"), args![p.field(p.v("change"), "new")],),
                        )],
                    )],
                )),
                p.x({
                    let name = p.n("after_response");
                    let start = p.k("{");
                    let letter = p.f(
                        p.n("mail.queue"),
                        args![
                            p.v("to"),
                            p.s("\"Your card\""),
                            p.s("\"Its words have changed.\""),
                        ],
                    );
                    p.f(name, vec![p.tb(start, vec![], p.b1(start, letter))])
                }),
            ],
            Some(p.f(p.n("redirect"), args![p.s("\"/me/loans\"")])),
        )
    });
    p.body("group /card.get /words", |p| {
        p.b1(
            p.k("{"),
            p.f(
                p.n("NewWords"),
                args![p.f(p.n("Form.empty"), args![p.tyarg("Change")])],
            ),
        )
    });
    p.body("NewWords", |p| {
        let field = |p: &Pen, name: &str, label: &str, hint: Option<&str>| {
            let start = p.k("<");
            let tag = p.n("Field");
            let mut args = args![
                p.arg("name", |p| p.s(name)),
                p.arg("label", |p| p.s(label)),
                p.arg("form", |p| p.v("form")),
                p.arg("type", |p| p.s("\"password\"")),
            ];
            args.extend(hint.map(|hint| p.arg("placeholder", |p| p.v(hint))));
            let open = p.gt();
            p.mk(p.tag(start, tag, args, open, vec![]))
        };
        let words = |p: &Pen| {
            vec![
                field(p, "\"new\"", "\"New words\"", Some("hint")),
                field(p, "\"old\"", "\"The words so far\"", None),
                p.mk(p.el(
                    p.k("<"),
                    p.n("p"),
                    vec![],
                    p.gt(),
                    vec![
                        p.tx("They count from your next visit."),
                        p.mk(p.el(
                            p.k("<"),
                            p.n("button"),
                            vec![p.flag("autofocus"), p.at("disabled", |p| p.yes("false"))],
                            p.gt(),
                            vec![p.tx("Change them")],
                        )),
                    ],
                )),
            ]
        };
        p.block(
            p.k("{"),
            vec![p.let_(p.k("let"), p.n("hint"), None, p.s("\"four or more\""))],
            Some(p.tag(
                p.k("<"),
                p.n("Frame"),
                args![p.arg("title", |p| p.s("\"Your card\""))],
                p.gt(),
                vec![
                    p.mk(p.el(
                        p.k("<"),
                        p.n("h2"),
                        vec![],
                        p.gt(),
                        vec![p.tx("Choose other words")],
                    )),
                    p.mk(p.el(
                        p.k("<"),
                        p.n("form"),
                        vec![
                            p.at("id", |p| p.s("\"words\"")),
                            p.at("action", |p| p.s("\"/card/words\"")),
                            p.at("method", |p| p.s("\"post\"")),
                        ],
                        p.gt(),
                        words(p),
                    )),
                ],
            )),
        )
    });
}

fn model(p: &Pen) {
    p.body("Reader.joined", |p| p.f(p.n("now"), args![]));
    p.body("Loan.reader", |p| p.g("reader"));
    p.body("Loan.require", |p| {
        p.bin(
            p.bin(p.own("renewals"), "==", p.num("0")),
            "||",
            p.bin(p.own("returned"), "==", p.null()),
        )
    });
    let own = |p: &Pen| p.bin(p.field(p.v("it"), "reader"), "==", p.g("reader"));
    let staff = |p: &Pen| p.field(p.g("reader"), "staff");
    p.body("Loan.read", |p| p.bin(own(p), "||", staff(p)));
    p.body("Loan.write", |p| p.bin(own(p), "||", staff(p)));
    p.body("Loan.create", |p| p.bin(own(p), "||", staff(p)));
    p.body("LoanMade.require", |p| {
        p.bin(p.own("days"), "!=", p.num("13"))
    });
}

fn pages(p: &Pen) {
    p.body("Frame", |p| {
        p.b1(
            p.k("{"),
            p.el(
                p.k("<"),
                p.n("html"),
                vec![p.at("lang", |p| p.s("\"en\""))],
                p.gt(),
                vec![
                    p.mk(p.el(
                        p.k("<"),
                        p.n("head"),
                        vec![],
                        p.gt(),
                        vec![
                            p.mk(p.el(
                                p.k("<"),
                                p.n("link"),
                                vec![
                                    p.at("rel", |p| p.s("\"stylesheet\"")),
                                    p.at("href", |p| p.s("\"/assets/room.css\"")),
                                ],
                                p.gt(),
                                vec![],
                            )),
                            p.mk(p.el(p.k("<"), p.n("style"), vec![], p.gt(), vec![p.raw()])),
                            p.mk(p.el(
                                p.k("<"),
                                p.n("title"),
                                vec![],
                                p.gt(),
                                vec![p.h(p.v("title"))],
                            )),
                        ],
                    )),
                    p.mk(p.el(
                        p.k("<"),
                        p.n("body"),
                        vec![p.at("class", |p| {
                            p.if_(
                                p.k("if"),
                                p.v("wide"),
                                p.b1(p.k("{"), p.s("\"wide\"")),
                                Some(p.b1(p.k("{"), p.s("\"slim\""))),
                            )
                        })],
                        p.gt(),
                        vec![
                            p.comment(),
                            p.mk(p.el(
                                p.k("<"),
                                p.n("main"),
                                vec![],
                                p.gt(),
                                vec![p.h(p.v("children"))],
                            )),
                            p.mk(p.el(
                                p.k("<"),
                                p.n("footer"),
                                vec![],
                                p.gt(),
                                vec![p.tx("Open until six")],
                            )),
                        ],
                    )),
                ],
            ),
        )
    });
    p.body("Line", line);
    p.body("Waiting", |p| {
        p.block(
            p.k("{"),
            vec![p.let_(
                p.k("let"),
                p.n("mine"),
                None,
                sudo(p, |p| {
                    let mine = p.op(
                        p.tab("Loan"),
                        p.n("where"),
                        args![
                            p.l(p.n("reader"), p.v("card")),
                            p.l(p.n("returned"), p.null()),
                        ],
                    );
                    p.op(p.on(mine), p.n("count"), args![])
                }),
            )],
            Some(p.el(
                p.k("<"),
                p.n("p"),
                vec![],
                p.gt(),
                vec![p.h(p.v("mine")), p.tx("on loan")],
            )),
        )
    });
    p.body("Facts", |p| {
        p.b1(p.k("{"), json(p, "facts-", |p| p.v("book")))
    });
    p.body("Drawn", |p| {
        let value = |p: &Pen| {
            p.hole();
            p.rec(p.k("{"), vec![p.r(p.n("line"), a_line(p, |p| p.v("book")))])
        };
        p.b1(p.k("{"), json(p, "line-", value))
    });
    p.body("as_facts", |p| {
        p.b1(p.k("{"), p.m(p.v("book"), p.n("to_json"), args![]))
    });
    p.body("as_drawn", |p| {
        let line = |p: &Pen| a_line(p, |p| p.v("book"));
        p.b1(p.k("{"), p.f(p.n("to_json"), args![line(p)]))
    });
    p.body("get /books/{book}/forms", |p| {
        let line = |p: &Pen| p.v("line");
        p.block(
            p.k("{"),
            vec![p.let_(p.k("let"), p.n("line"), None, book_line(p, p.v("book")))],
            Some(p.list(
                p.k("["),
                vec![
                    p.f(p.n("as_facts"), args![line(p)]),
                    p.f(p.n("as_drawn"), args![line(p)]),
                ],
            )),
        )
    });
    p.body("Oops", |p| {
        p.b1(
            p.k("{"),
            p.tag(
                p.k("<"),
                p.n("Frame"),
                args![p.arg("title", |p| p.s("\"Something is wrong\""))],
                p.gt(),
                vec![p.mk(p.el(
                    p.k("<"),
                    p.n("p"),
                    vec![],
                    p.gt(),
                    vec![p.h(p.field(p.v("e"), "message"))],
                ))],
            ),
        )
    });
    p.body("timed", |p| {
        p.block(
            p.k("{"),
            vec![
                p.let_(p.k("let"), p.n("start"), None, p.f(p.n("now"), args![])),
                p.let_(
                    p.k("let"),
                    p.n("answer"),
                    None,
                    p.call_value(p.v("rest"), args![]),
                ),
                p.x(p.f(
                    p.n("log.info"),
                    args![p.tpl(
                        p.k("\""),
                        vec![
                            p.th(p.bare(p.v("asked"), p.n("method"))),
                            p.tt(" "),
                            p.th(p.bare(p.v("asked"), p.n("path"))),
                        ],
                    )],
                )),
            ],
            Some(p.m(
                p.v("answer"),
                p.n("with_header"),
                args![
                    p.s("\"x-took\""),
                    p.f(
                        p.n("str"),
                        args![p.m(
                            p.paren(p.bin(p.f(p.n("now"), args![]), "-", p.v("start"))),
                            p.n("seconds"),
                            args![],
                        )],
                    ),
                ],
            )),
        )
    });
    p.body("on_shelf", |p| {
        p.b1(
            p.k("{"),
            p.bin(
                p.is(
                    p.v("place"),
                    p.of_case(
                        p.n(".shelved"),
                        Some(vec![p.fp(p.n("shelf"), p.bound("s"))]),
                    ),
                ),
                "&&",
                p.bin(p.v("s"), "==", p.v("shelf")),
            ),
        )
    });
    p.body("get /shelves.use", |p| p.list(p.k("["), vec![p.g("timed")]));
    p.body("get /shelves", shelves);
    p.body("get /books/{book}.cache", |p| {
        p.f(p.n("cache.public"), args![p.num("5m")])
    });
    p.body("get /books/{book}", book);
    p.body("group /me.error_page", |p| p.g("Oops"));
    p.body("group /me.require", |p| {
        p.guard(|p| (p.bin(p.g("me"), "!=", p.null()), None))
    });
    p.body("get /loans.param0", |p| p.f(p.n("today"), args![]));
    p.body("get /loans.param1", |p| {
        p.m(p.v("from"), p.n("add_days"), args![p.num("30")])
    });
    p.body("get /loans", loans);
    p.body("post /loans/{loan}/renew.in0", |p| {
        p.rel(p.g("reader"), "loans")
    });
    p.body("post /loans/{loan}/renew.isolation", |p| {
        p.c(".serializable", p.t("Isolation"))
    });
    p.body("post /loans/{loan}/renew", |p| {
        p.block(
            p.k("{"),
            vec![
                p.x(p.if_(
                    p.k("if"),
                    p.bin(p.field(p.v("loan"), "renewals"), ">=", p.num("3")),
                    p.b1(
                        p.k("{"),
                        p.throw(
                            p.k("throw"),
                            p.f(p.n("invalid"), args![p.s("\"Bring it back first\"")]),
                        ),
                    ),
                    None,
                )),
                p.x(p.op_it(
                    p.on(p.v("loan")),
                    p.n("update"),
                    Some(p.stored("Loan")),
                    args![p.row(
                        p.k("{"),
                        "Loan",
                        vec![
                            p.r(
                                p.n("renewals"),
                                p.bin(p.field(p.v("it"), "renewals"), "+", p.num("1")),
                            ),
                            p.r(
                                p.n("due"),
                                p.m(
                                    p.field(p.v("loan"), "due"),
                                    p.n("add_days"),
                                    args![p.num("14")],
                                ),
                            ),
                        ],
                    )],
                )),
            ],
            Some(p.f(p.n("redirect"), args![p.s("\"/me/loans\"")])),
        )
    });
    p.body("patch /address", |p| {
        p.block(
            p.k("{"),
            vec![p.x(p.op_it(
                p.on(p.g("reader")),
                p.n("update"),
                Some(p.stored("Reader")),
                args![p.row(
                    p.k("{"),
                    "Reader",
                    vec![p.r(
                        p.n("address"),
                        p.rec_as(
                            p.k("{"),
                            p.rows("Address"),
                            vec![
                                p.r_all(p.v("change")),
                                p.r(
                                    p.n("town"),
                                    p.m(p.field(p.v("change"), "town"), p.n("trim"), args![]),
                                ),
                            ],
                        ),
                    )],
                )],
            ))],
            Some(p.f(p.n("no_content"), args![])),
        )
    });
}

/// `<Line book={…} />`.
fn a_line(p: &Pen, book: impl Fn(&Pen) -> ExprId) -> ExprId {
    let start = p.k("<");
    let name = p.n("Line");
    let args = args![p.arg("book", book)];
    let open = p.gt();
    p.tag(start, name, args, open, vec![])
}

/// The component with the name `of`, given `book={book.{ ...BookLine }}`.
fn shown_as(p: &Pen, of: &str) -> ExprId {
    let start = p.k("<");
    let name = p.n(of);
    let args = args![p.arg("book", |p| book_line(p, p.v("book")))];
    let open = p.gt();
    p.tag(start, name, args, open, vec![])
}

/// `<Json id="…{book.id}" value={…} />`.
fn json(p: &Pen, id: &str, value: impl Fn(&Pen) -> ExprId) -> ExprId {
    let start = p.k("<");
    let name = p.n("Json");
    let id = |p: &Pen| {
        let of = p.k("\"");
        p.tpl(of, vec![p.tt(id), p.th(p.field(p.v("book"), "id"))])
    };
    let args = args![p.arg("id", id), p.arg("value", value)];
    let open = p.gt();
    p.tag(start, name, args, open, vec![])
}

/// `book.{ ...BookLine }`.
fn book_line(p: &Pen, book: ExprId) -> ExprId {
    p.projected(p.proj(book), vec![p.p_all("BookLine")])
}

fn line(p: &Pen) -> ExprId {
    let place = |p: &Pen| p.field(p.v("book"), "place");
    p.b1(
        p.k("{"),
        p.el(
            p.k("<"),
            p.n("li"),
            vec![
                p.at("id", |p| {
                    p.tpl(
                        p.k("\""),
                        vec![p.tt("b-"), p.th(p.field(p.v("book"), "id"))],
                    )
                }),
                p.at("hidden", |p| p.is(place(p), p.of_case(p.n(".lost"), None))),
            ],
            p.gt(),
            vec![
                p.mk(p.el(
                    p.k("<"),
                    p.n("a"),
                    vec![p.at("href", |p| {
                        p.tpl(
                            p.k("\""),
                            vec![p.tt("/books/"), p.th(p.field(p.v("book"), "id"))],
                        )
                    })],
                    p.gt(),
                    vec![p.h(p.field(p.v("book"), "title"))],
                )),
                p.h(p.match_(
                    p.k("match"),
                    p.subj(place(p)),
                    vec![
                        p.arm(
                            p.pat(p.of_case(
                                p.n(".shelved"),
                                Some(vec![p.fb("shelf"), p.fp(p.n("number"), p.bound("n"))]),
                            )),
                            p.when(|p| p.bin(p.v("n"), ">", p.num("1"))),
                            p.el(
                                p.k("<"),
                                p.n("b"),
                                vec![],
                                p.gt(),
                                vec![p.h(p.v("shelf")), p.tx(","), p.h(p.v("n"))],
                            ),
                        ),
                        p.arm(
                            p.pat(p.of_case(p.n(".shelved"), None)),
                            None,
                            p.el(
                                p.k("<"),
                                p.n("b"),
                                vec![],
                                p.gt(),
                                vec![p.tx("Ask at the desk")],
                            ),
                        ),
                        p.arm(
                            p.pat(p.of_case(p.n(".lent"), Some(vec![p.fb("until")]))),
                            None,
                            p.el(
                                p.k("<"),
                                p.n("i"),
                                vec![],
                                p.gt(),
                                vec![p.tx("Back on"), p.h(p.v("until"))],
                            ),
                        ),
                        p.arm(p.pat(p.of_case(p.n(".lost"), None)), None, p.null()),
                    ],
                )),
            ],
        ),
    )
}

fn shelves(p: &Pen) -> ExprId {
    p.block(
        p.k("{"),
        vec![
            p.let_(p.k("let"), p.n("most"), p.of(), p.v("size")),
            p.let_(p.k("let"), p.n("found"), None, {
                let books = p.op(
                    p.tab("Book"),
                    p.n("where"),
                    args![p.lam(
                        p.here(),
                        vec![p.lp(0, "b", p.rows("Book"))],
                        p.bin(
                            p.bin(p.v("words"), "==", p.s("\"\"")),
                            "||",
                            p.m(
                                p.m(p.field(p.v("b"), "title"), p.n("lower"), args![]),
                                p.n("contains"),
                                args![p.m(p.v("words"), p.n("lower"), args![])],
                            ),
                        ),
                    )],
                );
                let books = p.op(
                    p.on(books),
                    p.n("order_by"),
                    args![p.lam(
                        p.here(),
                        vec![p.lp(0, "b", p.rows("Book"))],
                        p.field(p.v("b"), "title"),
                    )],
                );
                let books = p.op(p.on(books), p.n("limit"), args![p.v("most")]);
                let books = p.projected(p.proj(books), vec![p.p_all("BookLine")]);
                p.op(p.on(books), p.n("all"), args![])
            }),
            p.let_(
                p.k("let"),
                p.n("shown"),
                None,
                p.m(p.v("found"), p.n("filter"), {
                    let start = p.k("{");
                    let line = p.item_of("found");
                    vec![p.tb(
                        start,
                        vec![p.it(line)],
                        p.b1(
                            start,
                            p.bin(
                                p.bin(p.v("shelf"), "==", p.null()),
                                "||",
                                p.f(
                                    p.n("on_shelf"),
                                    args![p.field(p.v("it"), "place"), p.some(p.v("shelf"))],
                                ),
                            ),
                        ),
                    )]
                }),
            ),
        ],
        Some(p.tag(
            p.k("<"),
            p.n("Frame"),
            args![p.arg("title", |p| p.s("\"Shelves\"")), p.arg_flag("wide")],
            p.gt(),
            vec![
                p.mk(p.el(
                    p.k("<"),
                    p.n("ul"),
                    vec![],
                    p.gt(),
                    vec![p.h(p.for_list(
                        p.k("for"),
                        vec![p.each("book")],
                        p.ov(p.v("shown")),
                        p.b1(p.k("{"), a_line(p, |p| p.v("book"))),
                    ))],
                )),
                p.h(p.if_(
                    p.k("if"),
                    p.m(p.v("shown"), p.n("is_empty"), args![]),
                    p.b1(
                        p.k("{"),
                        p.el(
                            p.k("<"),
                            p.n("p"),
                            vec![],
                            p.gt(),
                            vec![p.tx("No book like that.")],
                        ),
                    ),
                    None,
                )),
                p.h(p.if_(
                    p.k("if"),
                    p.bin(p.g("me"), "!=", p.null()),
                    p.b1(p.k("{"), {
                        let start = p.k("<");
                        let name = p.n("Deferred");
                        let args = args![
                            p.component("Waiting"),
                            p.arg("card", |p| p.field(p.some(p.g("me")), "id")),
                            p.arg("fallback", |p| {
                                p.el(p.k("<"), p.n("hr"), vec![], p.gt(), vec![])
                            }),
                        ];
                        let open = p.gt();
                        p.construct(start, name, args, open)
                    }),
                    None,
                )),
            ],
        )),
    )
}

fn book(p: &Pen) -> ExprId {
    p.block(
        p.k("{"),
        vec![p.let_(
            p.k("let"),
            p.n("shown"),
            None,
            sudo(p, |p| {
                let of = p.proj(p.v("book"));
                let entries = vec![p.p1("title"), p.p1("pages"), {
                    let (name, copies) = p.pr("copies");
                    let of = p.proj(copies);
                    let entries = vec![
                        p.p1("number"),
                        p.pv(
                            p.n("out"),
                            p.op(
                                p.on(p.op(
                                    p.on(p.rel(p.v("it"), "loans")),
                                    p.n("where"),
                                    args![p.l(p.n("returned"), p.null())],
                                )),
                                p.n("exists"),
                                args![],
                            ),
                        ),
                    ];
                    p.pv(name, p.projected(of, entries))
                }];
                p.projected(of, entries)
            }),
        )],
        Some(p.tag(
            p.k("<"),
            p.n("Frame"),
            args![p.arg("title", |p| p.field(p.v("shown"), "title"))],
            p.gt(),
            vec![
                p.mk(p.group(
                    p.open_group(),
                    vec![
                        p.mk(p.el(
                            p.k("<"),
                            p.n("h1"),
                            vec![],
                            p.gt(),
                            vec![p.h(p.field(p.v("shown"), "title"))],
                        )),
                        p.h(p.if_(
                            p.k("if"),
                            p.bin(p.field(p.v("shown"), "pages"), "!=", p.null()),
                            p.b1(
                                p.k("{"),
                                p.el(
                                    p.k("<"),
                                    p.n("small"),
                                    vec![],
                                    p.gt(),
                                    vec![
                                        p.h(p.some(p.field(p.v("shown"), "pages"))),
                                        p.tx("pages"),
                                    ],
                                ),
                            ),
                            None,
                        )),
                    ],
                )),
                p.mk(p.el(
                    p.k("<"),
                    p.n("ol"),
                    vec![],
                    p.gt(),
                    vec![p.h(p.for_list(
                        p.k("for"),
                        vec![p.each("copy")],
                        p.ov(p.field(p.v("shown"), "copies")),
                        p.b1(
                            p.k("{"),
                            p.el(
                                p.k("<"),
                                p.n("li"),
                                vec![],
                                p.gt(),
                                vec![
                                    p.h(p.field(p.v("copy"), "number")),
                                    p.tx(":"),
                                    p.h(p.if_(
                                        p.k("if"),
                                        p.field(p.v("copy"), "out"),
                                        p.b1(p.k("{"), p.s("\"out\"")),
                                        Some(p.b1(p.k("{"), p.s("\"in\""))),
                                    )),
                                ],
                            ),
                        ),
                    ))],
                )),
                p.mk(shown_as(p, "Facts")),
                p.mk(shown_as(p, "Drawn")),
                p.mk(p.el(p.k("<"), p.n("script"), vec![], p.gt(), vec![p.raw()])),
            ],
        )),
    )
}

fn loans(p: &Pen) -> ExprId {
    p.block(
        p.k("{"),
        vec![
            p.let_(
                p.k("let"),
                p.n("mine"),
                None,
                p.op(
                    p.tab("Loan"),
                    p.n("where"),
                    args![p.lam(p.here(), vec![p.lp(0, "l", p.rows("Loan"))], {
                        p.bin(
                            p.bin(
                                p.bin(p.field(p.v("l"), "reader"), "==", p.g("reader")),
                                "&&",
                                p.bin(p.v("from"), "<=", p.field(p.v("l"), "due")),
                            ),
                            "&&",
                            p.bin(p.field(p.v("l"), "due"), "<=", p.v("until")),
                        )
                    })],
                ),
            ),
            p.let_(p.k("let"), p.n("lines"), p.of(), {
                let mine = p.op(
                    p.on(p.v("mine")),
                    p.n("order_by"),
                    args![
                        p.lam(
                            p.here(),
                            vec![p.lp(0, "l", p.rows("Loan"))],
                            p.field(p.v("l"), "due"),
                        ),
                        p.c(".desc", p.t("Sort")),
                    ],
                );
                let of = p.proj(mine);
                let entries = vec![p.p1("id"), p.p1("due"), p.p1("renewals"), {
                    let (name, copy) = p.pr("copy");
                    let of = p.proj(copy);
                    let entries = vec![p.p1("number"), {
                        let (name, book) = p.pr("book");
                        let of = p.proj(book);
                        let entries = vec![p.p1("title")];
                        p.pv(name, p.projected(of, entries))
                    }];
                    p.pv(name, p.projected(of, entries))
                }];
                p.op(p.on(p.projected(of, entries)), p.n("all"), args![])
            }),
        ],
        Some(p.tag(
            p.k("<"),
            p.n("Frame"),
            args![p.arg("title", |p| p.s("\"Loans\""))],
            p.gt(),
            vec![p.mk(p.el(
                p.k("<"),
                p.n("table"),
                vec![],
                p.gt(),
                vec![p.h(p.for_list(
                    p.k("for"),
                    vec![p.each("i"), p.each("line")],
                    p.ov(p.v("lines")),
                    p.b1(
                        p.k("{"),
                        p.el(
                            p.k("<"),
                            p.n("tr"),
                            vec![p.at("data-row", |p| p.v("i"))],
                            p.gt(),
                            vec![
                                p.mk(p.el(
                                    p.k("<"),
                                    p.n("td"),
                                    vec![],
                                    p.gt(),
                                    vec![p.h(p.field(
                                        p.field(p.field(p.v("line"), "copy"), "book"),
                                        "title",
                                    ))],
                                )),
                                p.mk(p.el(
                                    p.k("<"),
                                    p.n("td"),
                                    vec![],
                                    p.gt(),
                                    vec![p.h(p.field(p.v("line"), "due"))],
                                )),
                            ],
                        ),
                    ),
                ))],
            ))],
        )),
    )
}

fn prices_of(p: &Pen) {
    p.body("price_of", |p| {
        p.block(
            p.k("{"),
            vec![
                p.var(p.k("var"), p.n("total"), p.of(), p.num("0")),
                p.x(p.for_(
                    p.k("for"),
                    vec![p.each("n")],
                    p.ov_range(
                        p.range(p.field(p.v("span"), "from"), p.field(p.v("span"), "until")),
                    ),
                    p.block(
                        p.k("{"),
                        vec![p.set(p.place_("total"), "+=", p.v("n"))],
                        None,
                    ),
                )),
            ],
            Some(p.if_(
                p.k("if"),
                p.field(p.v("span"), "open"),
                p.b1(p.k("{"), p.bin(p.v("total"), "*", p.num("1.5"))),
                Some(p.b1(p.k("{"), p.v("total"))),
            )),
        )
    });
    for of in [Ty::INT, Ty::DATE] {
        p.body_for("widest", &[of], |p| {
            p.block(
                p.k("{"),
                vec![p.let_(
                    p.k("let"),
                    p.n("sorted"),
                    None,
                    p.m(
                        p.v("ranges"),
                        p.n("sorted_by"),
                        args![p.v("size"), p.c(".desc", p.t("Sort"))],
                    ),
                )],
                Some(p.m(p.v("sorted"), p.n("first"), args![])),
            )
        });
    }
    p.body("names", |p| {
        p.block(
            p.k("{"),
            vec![
                p.var(
                    p.k("var"),
                    p.n("found"),
                    p.of(),
                    p.empty("[:]", p.t("map<str, [str]>")),
                ),
                p.x(p.for_(
                    p.k("for"),
                    vec![p.each("row")],
                    p.ov(p.v("rows")),
                    p.block(
                        p.k("{"),
                        vec![p.set(
                            p.step_at(p.place_("found"), p.field(p.v("row"), "name")),
                            "=",
                            p.list(
                                p.k("["),
                                vec![p.bin(
                                    p.safe(p.field(p.v("row"), "address"), |address| {
                                        p.field(address, "street")
                                    }),
                                    "??",
                                    p.s("\"nowhere\""),
                                )],
                            ),
                        )],
                        None,
                    ),
                )),
            ],
            Some(p.v("found")),
        )
    });
}

fn lend(p: &Pen) {
    p.body("longest", |p| p.num("60"));
    p.body("tell", |p| {
        p.block(
            p.k("{"),
            vec![],
            Some(p.f(
                p.n("queue"),
                args![p.v("address"), p.s("\"The reading room\""), p.v("words")],
            )),
        )
    });
    p.body("charge", |p| {
        p.b1(
            p.k("{"),
            p.op(
                p.tab("Fine"),
                p.n("insert"),
                args![p.row(p.k("{"), "Fine", vec![p.r1("loan"), p.r1("amount")])],
            ),
        )
    });
    p.body("due_of", |p| {
        p.b1(p.k("{"), {
            let of = p.proj(p.v("fine"));
            let due = p.pv(p.n("due"), p.field(p.rel(p.v("it"), "loan"), "due"));
            p.field(p.projected(of, vec![due]), "due")
        })
    });
    p.body("lend", |p| {
        p.block(
            p.k("{"),
            vec![
                p.let_(
                    p.k("let"),
                    p.n("out"),
                    None,
                    p.op(
                        p.on(p.op(
                            p.tab("Loan"),
                            p.n("where"),
                            args![
                                p.l(p.n("copy"), p.v("copy")),
                                p.l(p.n("returned"), p.null()),
                            ],
                        )),
                        p.n("first"),
                        args![],
                    ),
                ),
                p.x(p.if_(
                    p.k("if"),
                    p.bin(p.v("out"), "!=", p.null()),
                    p.block(
                        p.k("{"),
                        vec![p.let_(
                            p.k("let"),
                            p.n("until"),
                            None,
                            p.field(p.some(p.v("out")), "due"),
                        )],
                        Some(p.throw(
                            p.k("throw"),
                            p.f(
                                p.n("CardBlocked"),
                                args![
                                    p.l(p.n("card"), p.field(p.v("to"), "card")),
                                    p.l(p.n("since"), p.v("until")),
                                ],
                            ),
                        )),
                    ),
                    None,
                )),
                p.let_(
                    p.k("let"),
                    p.n("due"),
                    None,
                    p.m(
                        p.f(p.n("today"), args![]),
                        p.n("add_days"),
                        args![p.f(p.n("min"), args![p.v("days"), p.g("longest")])],
                    ),
                ),
                p.let_(
                    p.k("let"),
                    p.n("loan"),
                    None,
                    p.op(
                        p.tab("Loan"),
                        p.n("insert"),
                        args![p.row(
                            p.k("{"),
                            "Loan",
                            vec![p.r1("copy"), p.r(p.n("reader"), p.v("to")), p.r1("due")],
                        )],
                    ),
                ),
                p.x(p.f(
                    p.n("emit"),
                    args![p.f(
                        p.n("LoanMade"),
                        args![
                            p.l(p.n("loan"), p.v("loan")),
                            p.l(p.n("reader"), p.v("to")),
                            p.l(p.n("days"), p.v("days")),
                        ],
                    )],
                )),
                p.x(p.f(p.n("after_commit"), {
                    let start = p.k("{");
                    let words = p.f(
                        p.n("tell"),
                        args![
                            p.field(p.v("to"), "email"),
                            p.tpl(p.k("\""), vec![p.tt("Due on "), p.th(p.v("due"))]),
                        ],
                    );
                    vec![p.tb(start, vec![], p.b1(start, words))]
                })),
            ],
            Some(p.v("loan")),
        )
    });
}

fn desk(p: &Pen) {
    p.body("group /desk.require", |p| {
        p.guard(|p| (p.field(p.g("reader"), "staff"), None))
    });
    p.body("desk.group /desk.post /loans", |p| {
        let get = |p: &Pen, table: &str, key: &dyn Fn(&Pen) -> ExprId| {
            p.op(p.tab(table), p.n("get"), args![key(p)])
        };
        p.block(
            p.k("{"),
            vec![
                p.let_(
                    p.k("let"),
                    p.n("copy"),
                    None,
                    get(p, "Copy", &|p| p.field(p.v("wanted"), "copy")),
                ),
                p.let_(
                    p.k("let"),
                    p.n("who"),
                    None,
                    get(p, "Reader", &|p| {
                        p.op(
                            p.tab("Reader"),
                            p.n("id"),
                            args![p.field(p.v("wanted"), "card")],
                        )
                    }),
                ),
                p.let_(
                    p.k("let"),
                    p.n("loan"),
                    None,
                    p.f(
                        p.n("lend"),
                        args![
                            p.v("copy"),
                            p.v("who"),
                            p.l(p.n("days"), p.field(p.v("wanted"), "days")),
                        ],
                    ),
                ),
            ],
            Some(p.f(
                p.n("created"),
                args![
                    p.projected(p.proj(p.v("loan")), vec![p.p1("id"), p.p1("due")]),
                    p.l(
                        p.n("location"),
                        p.tpl(
                            p.k("\""),
                            vec![p.tt("/desk/loans/"), p.th(p.field(p.v("loan"), "id"))],
                        ),
                    ),
                ],
            )),
        )
    });
    p.body("desk.group /desk.get /loans/{loan}", |p| {
        p.b1(
            p.k("{"),
            p.if_apart(
                p.k("if"),
                p.bin(p.field(p.v("loan"), "returned"), "!=", p.null()),
                p.b1(
                    p.k("{"),
                    p.f(p.n("redirect"), args![p.s("\"/desk/money\"")]),
                ),
                p.b1(p.k("{"), {
                    let of = p.proj(p.v("loan"));
                    let entries = vec![p.p1("id"), p.p1("due"), {
                        let (name, reader) = p.pr("reader");
                        let whose = p.proj(reader);
                        let entries = vec![p.p1("name"), p.p1("email")];
                        p.pv(name, p.projected(whose, entries))
                    }];
                    p.projected(of, entries)
                }),
            ),
        )
    });
    p.body("desk.group /desk.post /loans/{loan}/fines", |p| {
        p.block(
            p.k("{"),
            vec![p.let_(
                p.k("let"),
                p.n("made"),
                None,
                p.f(
                    p.n("charge"),
                    args![p.v("loan"), p.bin(p.v("days"), "*", p.num("0.25"))],
                ),
            )],
            Some(p.rec(
                p.k("{"),
                vec![
                    p.r(p.n("fine"), p.field(p.v("made"), "id")),
                    p.r(p.n("due"), p.f(p.n("due_of"), args![p.v("made")])),
                ],
            )),
        )
    });
    p.body("put /books/{book.isbn}", |p| {
        p.block(
            p.k("{"),
            vec![
                p.let_(
                    p.k("let"),
                    p.n("stored"),
                    None,
                    p.op(
                        p.tab("Book"),
                        p.n("upsert"),
                        args![
                            p.row(
                                p.k("{"),
                                "Book",
                                vec![
                                    p.r_all(p.v("value")),
                                    p.r(
                                        p.n("title"),
                                        p.m(p.field(p.v("value"), "title"), p.n("trim"), args![]),
                                    ),
                                ],
                            ),
                            p.l(
                                p.n("key"),
                                p.lam(
                                    p.here(),
                                    vec![p.lp(0, "b", p.rows("Book"))],
                                    p.field(p.v("b"), "isbn"),
                                ),
                            ),
                        ],
                    ),
                ),
                p.require(
                    p.k("require"),
                    p.bin(p.v("stored"), "==", p.v("book")),
                    Some(p.f(p.n("Conflict"), args![p.s("\"isbn\"")])),
                ),
            ],
            None,
        )
    });
    remarks(p);
    p.body("desk.group /desk.delete /books/{book}", |p| {
        p.block(
            p.k("{"),
            vec![
                p.let_pat(
                    p.k("let"),
                    p.of_record(
                        p.k("{"),
                        vec![p.fb("title"), p.fp(p.n("copies"), p.bound("n"))],
                    ),
                    {
                        let of = p.proj(p.v("book"));
                        let entries = vec![
                            p.p1("title"),
                            p.pv(
                                p.n("copies"),
                                p.op(p.on(p.rel(p.v("it"), "copies")), p.n("count"), args![]),
                            ),
                        ];
                        p.projected(of, entries)
                    },
                ),
                p.require(
                    p.k("require"),
                    p.bin(p.v("n"), "==", p.num("0")),
                    Some(p.f(
                        p.n("Conflict"),
                        args![
                            p.s("\"copies\""),
                            p.tpl(
                                p.k("\""),
                                vec![p.tt("There are copies of "), p.th(p.v("title"))],
                            ),
                        ],
                    )),
                ),
            ],
            Some(p.op(p.on(p.v("book")), p.n("delete"), args![])),
        )
    });
    p.body("get /money", money);
}

/// A relation that may lead nowhere, in a condition and in a projection.
fn remarks(p: &Pen) {
    p.body("post /remarks", |p| {
        p.b1(
            p.k("{"),
            p.f(p.n("created"), {
                let row = p.op(p.tab("Remark"), p.n("insert"), args![p.v("remark")]);
                args![p.projected(p.proj(row), vec![p.p1("id")])]
            }),
        )
    });
    p.body("get /remarks", |p| {
        p.b1(p.k("{"), {
            let rows = p.op(
                p.tab("Remark"),
                p.n("where"),
                args![p.lam(
                    p.here(),
                    vec![p.lp(0, "r", p.rows("Remark"))],
                    p.bin(p.field(p.rel(p.v("r"), "loan"), "due"), "==", p.v("due"),),
                )],
            );
            let of = p.proj(rows);
            let loan = |p: &Pen| p.rel(p.v("it"), "loan");
            let entries = vec![
                p.p1("words"),
                p.pv(p.n("back"), p.field(loan(p), "returned")),
                p.pv(p.n("card"), p.field(p.rel(loan(p), "reader"), "card")),
            ];
            p.projected(of, entries)
        })
    });
}

fn money(p: &Pen) -> ExprId {
    let by = |p: &Pen, name: &str, table: &str, key: &dyn Fn(&Pen) -> ExprId| {
        p.lam(p.here(), vec![p.lp(0, name, p.rows(table))], key(p))
    };
    let price = |p: &Pen| by(p, "b", "Book", &|p| p.field(p.v("b"), "price"));
    let range = |p: &Pen, of: Ty, from: &str, until: &str| {
        let bound = |p: &Pen, text: &str| {
            if of == Ty::INT {
                p.num(text)
            } else {
                p.v(text)
            }
        };
        p.f_with(
            p.n("Range"),
            &[of],
            args![
                p.l(p.n("from"), bound(p, from)),
                p.l(p.n("until"), bound(p, until)),
            ],
        )
    };
    p.block(
        p.k("{"),
        vec![
            p.let_(p.k("let"), p.n("day"), None, p.f(p.n("today"), args![])),
            p.let_(
                p.k("let"),
                p.n("totals"),
                None,
                p.rec(
                    p.k("{"),
                    vec![
                        p.r(
                            p.n("dearest"),
                            p.op(p.tab("Book"), p.n("max"), args![price(p)]),
                        ),
                        p.r(
                            p.n("mean"),
                            p.op(
                                p.on(p.op(
                                    p.tab("Book"),
                                    p.n("where"),
                                    args![by(p, "b", "Book", &|p| {
                                        p.bin(p.field(p.v("b"), "price"), ">", p.num("0"))
                                    })],
                                )),
                                p.n("avg"),
                                args![price(p)],
                            ),
                        ),
                        p.r(
                            p.n("worth"),
                            p.op(
                                p.tab("Copy"),
                                p.n("sum"),
                                args![by(p, "c", "Copy", &|p| {
                                    p.field(p.rel(p.v("c"), "book"), "price")
                                })],
                            ),
                        ),
                        p.r(
                            p.n("extra"),
                            p.f(p.n("price_of"), args![range(p, Ty::INT, "1", "2")]),
                        ),
                        p.r(
                            p.n("spread"),
                            p.safe(
                                p.f(
                                    p.n("widest"),
                                    args![
                                        p.list(p.k("["), vec![range(p, Ty::INT, "1", "9")]),
                                        p.lam(
                                            p.here(),
                                            vec![p.lp(0, "r", p.t("Range<int>"))],
                                            p.bin(
                                                p.field(p.v("r"), "until"),
                                                "-",
                                                p.field(p.v("r"), "from"),
                                            ),
                                        ),
                                    ],
                                ),
                                |range| p.field(range, "until"),
                            ),
                        ),
                        p.r(
                            p.n("span"),
                            p.f(
                                p.n("widest"),
                                args![
                                    p.list(p.k("["), vec![range(p, Ty::DATE, "day", "day")]),
                                    p.lam(
                                        p.here(),
                                        vec![p.lp(0, "r", p.t("Range<date>"))],
                                        p.m(
                                            p.field(p.v("r"), "from"),
                                            p.n("days_until"),
                                            args![p.field(p.v("r"), "until")],
                                        ),
                                    ),
                                ],
                            ),
                        ),
                    ],
                ),
            ),
        ],
        Some(p.v("totals")),
    )
}

fn jobs(p: &Pen) {
    p.body("remind", |p| {
        p.block(
            p.k("{"),
            vec![
                p.let_(p.k("let"), p.n("row"), None, {
                    let name = p.n("sudo");
                    let start = p.k("{");
                    let row = p.op(p.tab("Loan"), p.n("find"), args![p.v("loan")]);
                    p.f(name, vec![p.tb(start, vec![], p.b1(start, row))])
                }),
                p.x(p.if_(
                    p.k("if"),
                    p.bin(p.v("row"), "==", p.null()),
                    p.block(p.k("{"), vec![p.ret(p.k("return"), None)], None),
                    None,
                )),
                p.let_(p.k("let"), p.n("to"), None, {
                    let name = p.n("sudo");
                    let start = p.k("{");
                    let of = p.proj(p.some(p.v("row")));
                    let (own, reader) = p.pr("reader");
                    let reader = p.projected(p.proj(reader), vec![p.p1("name"), p.p1("email")]);
                    let shown = p.projected(of, vec![p.pv(own, reader)]);
                    p.f(name, vec![p.tb(start, vec![], p.b1(start, shown))])
                }),
                p.let_(
                    p.k("let"),
                    p.n("subject"),
                    None,
                    p.if_(
                        p.k("if"),
                        p.v("urgent"),
                        p.b1(p.k("{"), p.s("\"Now, please\"")),
                        Some(p.b1(p.k("{"), p.s("\"Soon\""))),
                    ),
                ),
            ],
            Some(p.f(
                p.n("queue"),
                args![
                    p.field(p.field(p.v("to"), "reader"), "email"),
                    p.v("subject"),
                    p.el(
                        p.k("<"),
                        p.n("p"),
                        vec![],
                        p.gt(),
                        vec![
                            p.tx("Dear"),
                            p.h(p.field(p.field(p.v("to"), "reader"), "name")),
                            p.tx(", it is due on"),
                            p.h(p.field(p.some(p.v("row")), "due")),
                            p.tx("."),
                        ],
                    ),
                ],
            )),
        )
    });
    p.body("sweep", sweep);
    p.body("on LoanMade", |p| {
        p.block(
            p.k("{"),
            vec![p.let_(p.k("let"), p.n("who"), None, {
                let name = p.n("sudo");
                let start = p.k("{");
                let who = p.op(
                    p.tab("Reader"),
                    p.n("get"),
                    args![p.field(p.v("made"), "reader")],
                );
                p.f(name, vec![p.tb(start, vec![], p.b1(start, who))])
            })],
            Some({
                let name = p.n("with_context");
                let me = p.l(p.n("me"), p.v("who"));
                let start = p.k("{");
                let run = p.if_(
                    p.k("if"),
                    p.bin(
                        p.op(
                            p.on(p.op(
                                p.tab("Loan"),
                                p.n("where"),
                                args![p.l(p.n("returned"), p.null())],
                            )),
                            p.n("count"),
                            args![],
                        ),
                        ">",
                        p.num("1"),
                    ),
                    p.b1(
                        p.k("{"),
                        p.f(
                            p.n("remind"),
                            args![
                                p.field(p.v("made"), "loan"),
                                p.l(p.n("urgent"), p.yes("true")),
                            ],
                        ),
                    ),
                    None,
                );
                p.f(name, args![me, p.tb(start, vec![], p.b1(start, run))])
            }),
        )
    });
    p.body("noted", |p| {
        p.block(
            p.k("{"),
            vec![p.let_(p.k("let"), p.n("ran"), None, {
                let name = p.n("once");
                let key = p.tpl(
                    p.k("\""),
                    vec![p.tt("loan-"), p.th(p.field(p.v("made"), "loan"))],
                );
                let ttl = p.num("7d");
                let start = p.k("{");
                let info = p.f(
                    p.n("log.info"),
                    args![
                        p.s("\"lent\""),
                        p.rec(
                            p.k("{"),
                            vec![p.r(p.n("days"), p.field(p.v("made"), "days"))],
                        ),
                    ],
                );
                p.f(
                    name,
                    args![key, ttl, p.tb(start, vec![], p.b1(start, info))],
                )
            })],
            Some(p.if_(
                p.k("if"),
                p.not(p.v("ran")),
                p.b1(
                    p.k("{"),
                    p.f(p.n("log.info"), args![p.s("\"counted before\"")]),
                ),
                None,
            )),
        )
    });
}

fn sweep(p: &Pen) -> ExprId {
    let loans = |p: &Pen, cond: &dyn Fn(&Pen) -> ExprId| {
        p.op(
            p.tab("Loan"),
            p.n("where"),
            args![p.lam(p.here(), vec![p.lp(0, "l", p.rows("Loan"))], cond(p))],
        )
    };
    p.b1(p.k("{"), {
        let name = p.n("sudo");
        let start = p.k("{");
        let late = p.x(p.for_(
            p.k("for"),
            vec![p.each("loan")],
            p.ov(loans(p, &|p| {
                p.bin(
                    p.bin(p.field(p.v("l"), "returned"), "==", p.null()),
                    "&&",
                    p.bin(p.field(p.v("l"), "due"), "<", p.f(p.n("today"), args![])),
                )
            })),
            p.b1(
                p.k("{"),
                p.enqueue(
                    p.job("remind"),
                    p.n("enqueue"),
                    args![
                        p.field(p.v("loan"), "id"),
                        p.l(p.n("urgent"), p.yes("true")),
                    ],
                ),
            ),
        ));
        let over = p.for_(
            p.k("for"),
            vec![p.each("batch")],
            p.ov(p.op(
                p.on(loans(p, &|p| {
                    p.bin(p.field(p.v("l"), "returned"), "!=", p.null())
                })),
                p.n("batches"),
                args![p.num("100")],
            )),
            p.block(
                p.k("{"),
                vec![
                    p.let_(
                        p.k("let"),
                        p.n("first"),
                        None,
                        p.m(p.v("batch"), p.n("first"), args![]),
                    ),
                    p.x(p.if_(
                        p.k("if"),
                        p.bin(p.v("first"), "==", p.null()),
                        p.block(p.k("{"), vec![p.continue_()], None),
                        None,
                    )),
                ],
                Some(p.enqueue(
                    p.job("remind"),
                    p.n("enqueue_in"),
                    args![p.num("1h"), p.field(p.some(p.v("first")), "id")],
                )),
            ),
        );
        let block = p.block(start, vec![late], Some(over));
        p.f(name, vec![p.tb(start, vec![], block)])
    })
}

fn test(p: &Pen) {
    let as_mia = |p: &Pen, run: &dyn Fn(&Pen) -> ExprId| {
        let name = p.n("with_context");
        let me = p.l(p.n("me"), p.v("mia"));
        let start = p.k("{");
        let run = run(p);
        p.f(name, args![me, p.tb(start, vec![], p.b1(start, run))])
    };
    let insert = |p: &Pen, table: &str, fields: &dyn Fn(&Pen) -> Vec<RecordEntry>| {
        p.op(
            p.tab(table),
            p.n("insert"),
            args![p.row(p.k("{"), table, fields(p))],
        )
    };
    let science = |p: &Pen| {
        let place = p.n("Place.shelved");
        let shelf = p.l(p.n("shelf"), p.c(".science", p.rows("Shelf")));
        let number = p.l(p.n("number"), p.num("4"));
        p.case(place, p.rows("Place"), args![shelf, number])
    };
    p.body("test a copy is lent to one reader", |p| {
        p.block(
            p.k("{"),
            vec![
                p.x(p.f(
                    p.n("freeze_time"),
                    args![p.m(
                        p.f(
                            p.n("make_date"),
                            args![p.num("2026"), p.num("3"), p.num("1")],
                        ),
                        p.n("at"),
                        args![p.l(p.n("hour"), p.num("9"))],
                    )],
                )),
                p.let_(
                    p.k("let"),
                    p.n("tides"),
                    None,
                    insert(p, "Book", &|p| {
                        vec![
                            p.r(p.n("title"), p.s("\"Tides\"")),
                            p.r(p.n("isbn"), p.s("\"9780000000002\"")),
                            p.r(p.n("place"), science(p)),
                        ]
                    }),
                ),
                p.let_(
                    p.k("let"),
                    p.n("copy"),
                    None,
                    insert(p, "Copy", &|p| {
                        vec![
                            p.r(p.n("book"), p.v("tides")),
                            p.r(p.n("number"), p.num("1")),
                        ]
                    }),
                ),
                p.let_(
                    p.k("let"),
                    p.n("words"),
                    None,
                    p.f(
                        p.n("Password.hash"),
                        args![p.f(p.n("secret"), args![p.s("\"four words are enough\"")])],
                    ),
                ),
                p.let_(
                    p.k("let"),
                    p.n("mia"),
                    None,
                    insert(p, "Reader", &|p| {
                        vec![
                            p.r(p.n("card"), p.s("\"0042\"")),
                            p.r(p.n("name"), p.s("\"Mia\"")),
                            p.r(p.n("password"), p.v("words")),
                            p.r(p.n("email"), p.s("\"mia@room.test\"")),
                        ]
                    }),
                ),
                p.let_(
                    p.k("let"),
                    p.n("loan"),
                    None,
                    as_mia(p, &|p| p.f(p.n("lend"), args![p.v("copy"), p.v("mia")])),
                ),
                p.x(p.f(
                    p.n("expect_eq"),
                    args![p.field(p.v("loan"), "renewals"), p.num("0")],
                )),
                p.let_(
                    p.k("let"),
                    p.n("refused"),
                    None,
                    as_mia(p, &|p| {
                        let name = p.n("expect_throws");
                        let error = p.tyarg("CardBlocked");
                        let start = p.k("()");
                        let again = p.f(
                            p.n("lend"),
                            args![p.v("copy"), p.v("mia"), p.l(p.n("days"), p.num("3"))],
                        );
                        p.f(name, args![error, p.lam(start, vec![], again)])
                    }),
                ),
                p.x(p.f(
                    p.n("expect"),
                    args![p.bin(p.field(p.v("refused"), "card"), "==", p.s("\"0042\""))],
                )),
                p.x(p.f(p.n("jobs.run_all"), args![])),
                p.x(p.f(
                    p.n("expect_eq"),
                    args![p.f(p.n("jobs.waiting"), args![p.job("remind")]), p.num("0"),],
                )),
                p.let_(
                    p.k("let"),
                    p.n("page"),
                    None,
                    p.f(
                        p.n("request.get"),
                        args![p.tpl(
                            p.k("\""),
                            vec![p.tt("/books/"), p.th(p.field(p.v("tides"), "id"))],
                        )],
                    ),
                ),
            ],
            Some(p.f(
                p.n("expect_eq"),
                args![p.bare(p.v("page"), p.n("status")), p.num("200")],
            )),
        )
    });
    queue(p);
}

/// The library's own function, for the values that are sent: a text and
/// markup.
fn queue(p: &Pen) {
    for body in [Ty::STR, Ty::HTML] {
        p.body_for("std.mail.queue", &[body], |p| {
            let start = p.k("{");
            let emit = p.n("emit");
            let letter = p.n("Letter");
            let fields = args![
                p.l(p.n("to"), p.list(p.k("["), vec![p.v("to")])),
                p.l(p.n("copies"), p.v("cc")),
                p.l(p.n("hidden"), p.v("bcc")),
                p.l(p.n("answers"), p.v("reply_to")),
                p.l(p.n("subject"), p.v("subject")),
                p.l(p.n("body"), p.f(p.n("to_json"), args![p.v("body")]),),
            ];
            let letter = p.f(letter, fields);
            p.b1(start, p.f(emit, args![letter]))
        });
    }
}
