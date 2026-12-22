//! The bodies of the harbour.

use super::pen::{Pen, args};
use super::{Fixture, LIBRARY};
use crate::hir::{Arm, ExprId, FieldPat, ProgramBuilder};
use crate::ty::Ty;

pub(super) fn build(builder: ProgramBuilder) -> Fixture {
    let root = [
        ("api.ryo", include_str!("harbour/api.ryo")),
        ("model.ryo", include_str!("harbour/model.ryo")),
        ("reports.ryo", include_str!("harbour/reports.ryo")),
    ];
    let live = [("live.ryo", include_str!("harbour/watch/live.ryo"))];
    let modules = [("", &root[..]), ("watch", &live[..])];
    let pen = Pen::new(builder, LIBRARY, &[("harbour", "1", &modules)]);
    values(&pen);
    helpers(&pen);
    reading(&pen);
    writing(&pen);
    pen.body("group /live.require", |p| {
        p.guard(|p| (p.g("office"), None))
    });
    pen.body("group /live.ws /berths/{berth}", radio);
    reports(&pen);
    pen.finish("harbour", &[])
}

/// `x.where(name => cond)`.
fn kept(p: &Pen, query: ExprId, name: &str, table: &str, cond: impl Fn(&Pen) -> ExprId) -> ExprId {
    p.op(
        p.on(query),
        p.n("where"),
        args![p.lam(p.here(), vec![p.lp(0, name, p.rows(table))], cond(p))],
    )
}

/// `env("NAME")` where a `ty` is expected.
fn from_env(p: &Pen, name: &str, ty: Ty) -> ExprId {
    p.f_with(p.n("env"), &[ty], args![p.s(name)])
}

fn values(p: &Pen) {
    p.body("berths", |p| {
        p.f(
            p.n("topic"),
            args![p.tyarg("Answer"), p.l(p.n("key"), p.key_type("Berth"))],
        )
    });
    p.body("Answer.case1.at", |p| p.f(p.n("now"), args![]));
    p.body("tide", |p| p.f(p.n("broadcast"), args![p.tyarg("Tide")]));
    p.body("office_key", |p| from_env(p, "\"OFFICE_KEY\"", Ty::STR));
    p.body("archive_url", |p| {
        from_env(p, "\"ARCHIVE_URL\"", Ty::SECRET)
    });
    p.body("archive", |p| {
        let engine = |p: &Pen| p.c(".postgres", p.t("Engine"));
        p.f(
            p.n("db.open"),
            args![p.g("archive_url"), p.l(p.n("engine"), engine(p))],
        )
    });
    p.body("office", |p| {
        p.b1(
            p.k("{"),
            p.bin(
                p.m(p.g("req"), p.n("header"), args![p.s("\"x-office\"")]),
                "==",
                p.g("office_key"),
            ),
        )
    });
    p.body("tides.auth", |p| {
        p.f(
            p.n("bearer"),
            args![from_env(p, "\"TIDES_KEY\"", Ty::SECRET)],
        )
    });
    p.body("tides.base", |p| {
        p.to(p.s("\"https://tides.test/v2\""), p.t("Url"))
    });
    p.body("Plan.require", |p| {
        p.bin(p.own("ship"), "!=", p.s("\"ghost\""))
    });
    p.body("group /api.cors", |p| {
        p.f(
            p.n("cors.allow"),
            args![
                p.list(p.k("["), vec![p.s("\"https://harbour.test\"")]),
                p.l(
                    p.n("methods"),
                    p.list(p.k("["), vec![p.s("\"GET\""), p.s("\"POST\"")]),
                ),
            ],
        )
    });
    p.body("group /api.require", |p| p.guard(|p| (p.g("office"), None)));
    p.body("group /papers.require", |p| {
        p.guard(|p| {
            let puts = p.bin(p.bare(p.g("req"), p.n("method")), "!=", p.s("\"PUT\""));
            let cond = p.bin(puts, "||", p.g("office"));
            let refuse = p.f(p.n("Forbidden"), args![p.s("\"Papers go to the office\"")]);
            (cond, Some(refuse))
        })
    });
}

fn helpers(p: &Pen) {
    p.body("words", |p| {
        let text = |p: &Pen, case: &str, first: bool| {
            let case = p.n(case);
            let field = match first {
                true => p.fb("text"),
                false => p.fb_again("text"),
            };
            p.of_case(case, Some(vec![field]))
        };
        p.b1(
            p.k("{"),
            p.match_(
                p.k("match"),
                p.subj(p.v("answer")),
                vec![
                    p.arm(
                        p.pat(p.any_of(vec![text(p, ".told", true), text(p, ".warned", false)])),
                        None,
                        p.v("text"),
                    ),
                    p.arm(
                        p.pat(p.of_case(p.n(".came"), Some(vec![p.fb("at")]))),
                        p.when(|p| p.bin(p.v("at"), ">", p.f(p.n("now"), args![]))),
                        p.s("\"soon\""),
                    ),
                    p.arm(p.pat(p.wild()), None, p.null()),
                ],
            ),
        )
    });
    p.body("no_storm", |p| {
        p.block(
            p.k("{"),
            vec![
                p.let_(p.k("let"), p.n("found"), None, {
                    let asked = p.f(
                        p.n("tides.at"),
                        args![p.s("\"rive\""), p.m(p.v("at"), p.n("date"), args![])],
                    );
                    p.k("catch");
                    p.k("_");
                    p.catch(asked, None, p.empty("[]", p.ty_of(asked)))
                }),
                p.x(p.for_(
                    p.k("for"),
                    vec![p.each("i"), p.each("t")],
                    p.ov(p.v("found")),
                    p.block(
                        p.k("{"),
                        vec![p.x(p.if_(
                            p.k("if"),
                            p.bin(p.bin(p.v("i"), "%", p.num("2")), "==", p.num("1")),
                            p.block(p.k("{"), vec![p.continue_()], None),
                            None,
                        ))],
                        Some(p.if_(
                            p.k("if"),
                            p.bin(
                                p.bin(p.field(p.v("t"), "height"), ">", p.v("limit")),
                                "||",
                                p.bin(p.field(p.v("t"), "height"), "<", p.neg(p.v("limit"))),
                            ),
                            p.block(
                                p.k("{"),
                                vec![p.ret(p.k("return"), Some(p.yes("false")))],
                                None,
                            ),
                            None,
                        )),
                    ),
                )),
            ],
            Some(p.yes("true")),
        )
    });
    p.body("brief_of", |p| p.b1(p.k("{"), p.v("plan")));
    p.body("plan_of", |p| p.b1(p.k("{"), p.v("brief")));
    p.body("manned", |p| {
        p.block(
            p.k("{"),
            vec![
                p.var(p.k("var"), p.n("known"), None, p.v("plan")),
                p.set(p.step(p.place_("known"), "crew"), "=", p.v("crew")),
            ],
            Some(p.v("known")),
        )
    });
    p.body("later_visits", |p| {
        p.b1(p.k("{"), {
            let all = p.op(
                p.tab("Visit"),
                p.n("order_by"),
                args![p.lam(
                    p.here(),
                    vec![p.lp(0, "v", p.rows("Visit"))],
                    p.field(p.v("v"), "eta"),
                )],
            );
            let all = p.projected(p.proj(all), vec![p.p1("id"), p.p1("ship")]);
            p.op(
                p.on(all),
                p.n("page"),
                args![p.l(p.n("after"), p.v("last"))],
            )
        })
    });
    p.body("report_of", |p| {
        p.b1(
            p.k("{"),
            p.rec_as(
                p.k("{"),
                p.t("Report"),
                vec![
                    p.r_all(p.v("brief")),
                    p.r(p.n("ship"), p.v("name")),
                    p.r1("nights"),
                ],
            ),
        )
    });
}

fn reading(p: &Pen) {
    p.body("get /berths", |p| {
        let wanted = |p: &Pen, name: &str| p.field(p.v("wanted"), name);
        p.b1(p.k("{"), {
            let all = p.op(
                p.tab("Berth"),
                p.n("where"),
                args![p.lam(
                    p.here(),
                    vec![p.lp(0, "b", p.rows("Berth"))],
                    p.bin(
                        p.bin(wanted(p, "mode"), "==", p.null()),
                        "||",
                        p.bin(p.field(p.v("b"), "mode"), "==", p.some(wanted(p, "mode"))),
                    ),
                )],
            );
            let all = kept(p, all, "b", "Berth", |p| {
                p.bin(
                    p.not(wanted(p, "deep")),
                    "||",
                    p.bin(p.field(p.v("b"), "depth"), ">", p.num("9.5")),
                )
            });
            let all = p.op(
                p.on(all),
                p.n("order_by"),
                args![p.lam(
                    p.here(),
                    vec![p.lp(0, "b", p.rows("Berth"))],
                    p.field(p.v("b"), "name"),
                )],
            );
            let all = p.projected(p.proj(all), vec![p.p1("id"), p.p1("name"), p.p1("depth")]);
            p.op(
                p.on(all),
                p.n("page"),
                args![
                    p.l(p.n("after"), wanted(p, "after")),
                    p.l(p.n("size"), wanted(p, "size")),
                ],
            )
        })
    });
    p.body("get /visits", |p| {
        p.b1(p.k("{"), {
            let visits = kept(p, p.rel(p.v("berth"), "visits"), "v", "Visit", |p| {
                p.bin(
                    p.bin(p.field(p.v("v"), "left"), "==", p.null()),
                    "&&",
                    p.in_values(p.field(p.v("v"), "nights"), p.v("days")),
                )
            });
            p.projected(p.proj(visits), vec![p.p1("id"), p.p1("ship"), p.p1("eta")])
        })
    });
    p.body("get /papers/{path...}", |p| {
        p.b1(
            p.k("{"),
            p.f(
                p.n("download"),
                args![
                    p.f(p.n("storage.open"), args![p.v("path")]),
                    p.s("\"application/pdf\""),
                ],
            ),
        )
    });
    p.body("get /open/{berth}", |p| {
        p.b1(
            p.k("{"),
            p.f(p.n("redirect"), args![p.s("\"https://harbour.test/map\"")]),
        )
    });
    p.body("get /tides", |p| {
        p.b1(p.k("{"), p.m(p.g("tide"), p.n("subscribe"), args![]))
    });
    p.body("get /tides/{day}", |p| {
        p.b1(p.k("{"), {
            let name = p.n("stream");
            let of = p.tyarg("Tide");
            let start = p.k("{");
            let out = p.lp(0, "out", p.t("Sink<Tide>"));
            let send = p.for_(
                p.k("for"),
                vec![p.each("t")],
                p.ov(p.f(p.n("tides.at"), args![p.s("\"rive\""), p.v("day")])),
                p.b1(p.k("{"), p.m(p.v("out"), p.n("send"), args![p.v("t")])),
            );
            let block = p.b1(start, send);
            p.f(name, args![of, p.tb(start, vec![out], block)])
        })
    });
}

fn writing(p: &Pen) {
    p.body("post /berths/{berth}/visits", visit);
    p.body("put /{visit}", |p| {
        p.block(
            p.k("{"),
            vec![
                p.var(p.k("var"), p.n("size"), None, p.num("0")),
                p.x(p.for_(
                    p.k("for"),
                    vec![p.each("part")],
                    p.ov(p.v("data")),
                    p.block(
                        p.k("{"),
                        vec![p.set(
                            p.place_("size"),
                            "+=",
                            p.m(p.v("part"), p.n("len"), args![]),
                        )],
                        None,
                    ),
                )),
            ],
            Some(p.f(p.n("log.info"), args![p.s("\"papers\""), p.v("size")])),
        )
    });
    p.body("patch /berths/{berth}", |p| {
        p.block(
            p.k("{"),
            vec![
                p.let_(
                    p.k("let"),
                    p.n("given"),
                    None,
                    p.m(p.v("change"), p.n("decode"), args![p.tyarg("Notes")]),
                ),
                p.let_pat(
                    p.k("let"),
                    p.of_record(p.k("{"), vec![p.fb("tags"), p.fb("sizes")]),
                    p.v("given"),
                ),
                p.x(p.if_(
                    p.k("if"),
                    p.bin(p.v("sizes"), "!=", p.null()),
                    p.b1(
                        p.k("{"),
                        p.f(p.n("log.info"), {
                            let what = p.s("\"fenders\"");
                            args![what, p.m(p.some(p.v("sizes")), p.n("len"), args![])]
                        }),
                    ),
                    None,
                )),
                p.let_(p.k("let"), p.n("more"), p.of(), p.f(p.n("Storm"), args![])),
                p.x(p.f(p.n("log.info"), args![p.field(p.v("more"), "message")])),
                p.x(p.op_it(
                    p.on(p.v("berth")),
                    p.n("update"),
                    Some(p.stored("Berth")),
                    args![p.row(p.k("{"), "Berth", vec![p.r1("tags")],)],
                )),
            ],
            Some(p.f(
                p.n("respond"),
                args![p.v("given"), p.l(p.n("status"), p.num("202"))],
            )),
        )
    });
    p.body("delete /visits/{visit}", |p| {
        p.b1(p.k("{"), p.op(p.on(p.v("visit")), p.n("delete"), args![]))
    });
}

fn visit(p: &Pen) -> ExprId {
    let storm = |p: &Pen| p.throw(p.k("throw"), p.f(p.n("Storm"), args![]));
    p.block(
        p.k("{"),
        vec![
            p.x(p.if_(
                p.k("if"),
                p.not(p.f(p.n("no_storm"), args![p.field(p.v("plan"), "eta")])),
                p.b1(p.k("{"), storm(p)),
                None,
            )),
            p.let_(p.k("let"), p.n("visit"), None, {
                let name = p.n("transaction");
                let isolation = p.c(".serializable", p.t("Isolation"));
                let start = p.k("{");
                let there = p.let_(
                    p.k("let"),
                    p.n("there"),
                    None,
                    p.op(
                        p.on(p.op(
                            p.on(p.rel(p.v("berth"), "visits")),
                            p.n("where"),
                            args![p.l(p.n("left"), p.null())],
                        )),
                        p.n("count"),
                        args![],
                    ),
                );
                let full = p.x(p.if_(
                    p.k("if"),
                    p.in_range(p.v("there"), p.range(p.num("1"), p.num("9"))),
                    p.b1(
                        p.k("{"),
                        p.throw(
                            p.k("throw"),
                            p.f(
                                p.n("Full"),
                                args![
                                    p.l(p.n("berth"), p.field(p.v("berth"), "name")),
                                    p.l(p.n("there"), p.v("there")),
                                ],
                            ),
                        ),
                    ),
                    None,
                ));
                let stored = p.op(
                    p.tab("Visit"),
                    p.n("insert"),
                    args![p.row(
                        p.k("{"),
                        "Visit",
                        vec![
                            p.r1("berth"),
                            p.r(p.n("ship"), p.field(p.v("plan"), "ship")),
                            p.r(p.n("eta"), p.field(p.v("plan"), "eta")),
                            p.r(p.n("stay"), p.field(p.v("plan"), "stay")),
                        ],
                    )],
                );
                let block = p.block(start, vec![there, full], Some(stored));
                let tried = p.f(name, args![isolation, p.tb(start, vec![], block)]);
                p.catch_arms(
                    p.catches(tried),
                    vec![
                        p.arm(
                            p.pat(p.of_case(p.n("Full"), Some(vec![p.fb("there")]))),
                            p.when(|p| p.bin(p.v("there"), "<", p.num("2"))),
                            p.throw(p.k("throw"), p.f(p.n("Unavailable"), args![p.num("1h")])),
                        ),
                        p.arm(p.pat(p.of_case(p.n("Storm"), None)), None, storm(p)),
                    ],
                )
            }),
            p.x(p.m(
                p.g("berths"),
                p.n("publish"),
                args![
                    p.v("berth"),
                    p.case(
                        p.n(".came"),
                        p.t("Answer"),
                        args![p.f(p.n("brief_of"), args![p.v("plan")])],
                    ),
                ],
            )),
        ],
        Some(p.projected(p.proj(p.v("visit")), vec![p.p1("id"), p.p1("eta")])),
    )
}

fn radio(p: &Pen) -> ExprId {
    let conn = |p: &Pen| p.v("conn");
    p.block(
        p.k("{"),
        vec![
            p.defer(
                p.k("defer"),
                p.b1(
                    p.k("{"),
                    p.f(p.n("log.info"), args![p.s("\"the radio is off\"")]),
                ),
            ),
            p.x(p.m(
                conn(p),
                p.n("forward"),
                args![p.m(p.g("berths"), p.n("subscribe"), args![p.v("berth")])],
            )),
        ],
        Some(p.m(conn(p), p.n("each"), {
            let start = p.k("{");
            let said = p.lp(0, "said", p.t("Call"));
            let answer = p.match_(p.k("match"), p.subj(p.v("said")), said_arms(p));
            vec![p.tb(start, vec![said], p.b1(start, answer))]
        })),
    )
}

fn said_arms(p: &Pen) -> Vec<Arm> {
    let send =
        |p: &Pen, answer: &dyn Fn(&Pen) -> ExprId| p.m(p.v("conn"), p.n("send"), args![answer(p)]);
    let nothing = |p: &Pen| send(p, &|p| p.c(".nothing", p.t("Answer")));
    let told = |p: &Pen, text: &dyn Fn(&Pen) -> ExprId| {
        p.case(p.n(".told"), p.t("Answer"), args![text(p)])
    };
    let of = |p: &Pen, case: &str, field: &dyn Fn(&Pen) -> FieldPat| {
        p.of_case(p.n(case), Some(vec![field(p)]))
    };
    vec![
        p.arm(
            p.pat(p.any_of(vec![
                of(p, ".ask", &|p| {
                    p.fp(p.n("text"), p.any_of(vec![p.lit("\"\""), p.lit("\"?\"")]))
                }),
                p.of_case(p.n(".ping"), None),
            ])),
            None,
            nothing(p),
        ),
        p.arm(
            p.pat(of(p, ".ask", &|p| p.fb("text"))),
            None,
            p.m(
                p.g("berths"),
                p.n("publish"),
                args![
                    p.v("berth"),
                    told(p, &|p| p.m(p.v("text"), p.n("trim"), args![])),
                ],
            ),
        ),
        p.arm(
            p.pat(of(p, ".count", &|p| p.fp(p.n("n"), p.lit("-1")))),
            None,
            p.m(
                p.v("conn"),
                p.n("close"),
                args![p.l(p.n("code"), p.num("1000"))],
            ),
        ),
        p.arm(
            p.pat(of(p, ".count", &|p| {
                p.fp(p.n("n"), p.between_lits("1", "..<", "10"))
            })),
            None,
            nothing(p),
        ),
        p.arm(
            p.pat(of(p, ".count", &|p| p.fp(p.n("n"), p.wild()))),
            None,
            send(p, &|p| told(p, &|p| p.s("\"many\""))),
        ),
        p.arm(
            p.pat(of(p, ".list", &|p| {
                p.fp(p.n("words"), p.of_list(p.k("["), vec![], None))
            })),
            None,
            nothing(p),
        ),
        p.arm(
            p.pat(of(p, ".list", &|p| {
                p.fp(
                    p.n("words"),
                    p.of_list(
                        p.k("["),
                        vec![p.bound("first"), p.lit("\"stop\"")],
                        p.rest(Some("rest")),
                    ),
                )
            })),
            None,
            send(p, &|p| {
                told(p, &|p| {
                    p.tpl(
                        p.k("\""),
                        vec![
                            p.th(p.v("first")),
                            p.tt(" and "),
                            p.th(p.m(p.v("rest"), p.n("len"), args![])),
                        ],
                    )
                })
            }),
        ),
        p.arm(
            p.pat(of(p, ".list", &|p| {
                p.fp(
                    p.n("words"),
                    p.of_list(p.k("["), vec![p.wild()], p.rest(None)),
                )
            })),
            None,
            send(p, &|p| told(p, &|p| p.s("\"some\""))),
        ),
        p.arm(
            p.pat(of(p, ".at", &|p| {
                p.fp(
                    p.n("brief"),
                    p.of_record(p.k("{"), vec![p.fb("ship"), p.fp(p.n("eta"), p.wild())]),
                )
            })),
            None,
            send(p, &|p| told(p, &|p| p.v("ship"))),
        ),
        p.arm(
            p.pat(p.wild()),
            None,
            p.m(p.v("conn"), p.n("close"), args![]),
        ),
    ]
}

fn reports(p: &Pen) {
    p.body("recent", |p| {
        p.block(
            p.k("{"),
            vec![p.let_(
                p.k("let"),
                p.n("part"),
                None,
                p.if_(
                    p.k("if"),
                    p.bin(p.v("only"), "!=", p.null()),
                    p.b1(
                        p.k("{"),
                        p.tpl(
                            p.k("sql\""),
                            vec![p.tt("and ship = "), p.th(p.some(p.v("only")))],
                        ),
                    ),
                    Some(p.b1(p.k("{"), p.s("sql\"\""))),
                ),
            )],
            Some({
                let days = p.tpl(
                    p.k("sql\""),
                    vec![
                        p.tt("select eta::date as day, count(*) as ships from visit where eta::date > "),
                        p.th(p.v("since")),
                        p.tt(" "),
                        p.th(p.v("part")),
                        p.tt(" group by 1"),
                    ],
                );
                p.op(p.on(days), p.n("all"), args![p.tyarg("Row")])
            }),
        )
    });
    p.body("tidy", |p| {
        p.block(
            p.k("{"),
            vec![p.let_(
                p.k("let"),
                p.n("gone"),
                None,
                p.op(
                    p.on(p.s("sql\"delete from visit where false\"")),
                    p.n("run"),
                    args![],
                ),
            )],
            Some(p.if_(
                p.k("if"),
                p.bin(p.v("gone"), ">", p.num("0")),
                p.block(
                    p.k("{"),
                    vec![p.x(p.f(
                        p.n("log.info"),
                        args![p.s("'tidied'"), p.f(p.n("how_many"), args![p.g("Berth")])],
                    ))],
                    Some({
                        let gone = |p: &Pen| {
                            p.tpl(p.k("\""), vec![p.th(p.v("gone")), p.tt(" visits are gone")])
                        };
                        p.f(
                            p.n("mail.queue"),
                            args![p.s("\"master@harbour.test\""), p.s("\"Tidied\""), gone(p)],
                        )
                    }),
                ),
                None,
            )),
        )
    });
    p.body("draw", draw);
    p.body("middle", middle);
    p.body("letters", letters);
    p.body("third", |p| {
        p.b1(
            p.k("{"),
            p.catch_arms(
                p.catches(p.index(p.v("all"), p.num("2"))),
                vec![p.arm(
                    p.pat(p.of_case(p.n("Fault"), Some(vec![p.fb("message")]))),
                    None,
                    p.block(
                        p.k("{"),
                        vec![p.x(p.f(p.n("log.warn"), args![p.v("message")]))],
                        Some(p.num("0f")),
                    ),
                )],
            ),
        )
    });
    p.body("give_back", |p| {
        p.b1(p.k("{"), {
            let given = p.f(
                p.n("tides.release"),
                args![
                    p.l(p.n("port"), p.v("port")),
                    p.l(p.n("slot"), p.field(p.v("slot"), "id")),
                ],
            );
            let e = p.error_name("e");
            let handler = p.block(
                p.k("{"),
                vec![p.x(p.f(p.n("log.warn"), args![p.field(p.v("e"), "message")]))],
                Some(p.throw(p.k("throw"), p.v("e"))),
            );
            p.catch(given, e, handler)
        })
    });
    let berths = p.rows("Berth");
    p.body_for("how_many", &[berths], |p| {
        p.b1(p.k("{"), p.op(p.on(p.v("rows")), p.n("count"), args![]))
    });
    p.body("piers", |p| {
        let below = |p: &Pen| {
            p.m(
                p.field(p.v("from"), "beside"),
                p.n("sum_of"),
                args![p.lam(
                    p.here(),
                    vec![p.lp_as(0, "p")],
                    p.f(p.n("piers"), args![p.v("p")]),
                )],
            )
        };
        p.b1(p.k("{"), p.bin(p.num("1"), "+", below(p)))
    });
    p.body("by_depth", by_depth);
    p.body("both", both);
    p.body("test a ship has a name", |p| {
        p.block(
            p.k("{"),
            vec![
                p.x(tides_are_low(p)),
                p.let_(
                    p.k("let"),
                    p.n("north"),
                    None,
                    p.op(
                        p.tab("Berth"),
                        p.n("insert"),
                        args![p.row(
                            p.k("{"),
                            "Berth",
                            vec![
                                p.r(p.n("name"), p.s("\"North\"")),
                                p.r(p.n("depth"), p.num("11.5")),
                            ],
                        )],
                    ),
                ),
                p.let_(
                    p.k("let"),
                    p.n("visit"),
                    None,
                    p.rec(
                        p.k("{"),
                        vec![
                            p.r(p.n("ship"), p.s("\"\"")),
                            p.r(p.n("eta"), p.f(p.n("now"), args![])),
                        ],
                    ),
                ),
                p.let_(
                    p.k("let"),
                    p.n("r"),
                    None,
                    p.f(
                        p.n("request.post"),
                        args![
                            p.tpl(
                                p.k("\""),
                                vec![
                                    p.tt("/api/berths/"),
                                    p.th(p.field(p.v("north"), "id")),
                                    p.tt("/visits"),
                                ],
                            ),
                            p.v("visit"),
                            p.l(
                                p.n("headers"),
                                p.map(p.k("["), vec![(p.s("\"x-office\""), p.g("office_key"))]),
                            ),
                        ],
                    ),
                ),
            ],
            Some(p.f(
                p.n("expect_eq"),
                args![p.bare(p.v("r"), p.n("status")), p.num("422")],
            )),
        )
    });
}

/// `stub(tides.at) { port, day => … }`.
fn tides_are_low(p: &Pen) -> ExprId {
    let name = p.n("stub");
    let at = p.g("tides.at");
    let start = p.k("{");
    let params = vec![p.lp(0, "port", Ty::STR), p.lp(1, "day", Ty::DATE)];
    let hour = |p: &Pen| p.l(p.n("hour"), p.num("6"));
    let tides = p.list(
        p.k("["),
        vec![p.rec_as(
            p.k("{"),
            p.t("Tide"),
            vec![
                p.r(p.n("at"), p.m(p.v("day"), p.n("at"), args![hour(p)])),
                p.r(p.n("height"), p.num("2f")),
            ],
        )],
    );
    p.f(name, args![at, p.tb(start, params, p.b1(start, tides))])
}

fn draw(p: &Pen) -> ExprId {
    p.block(
        p.k("{"),
        vec![
            p.let_(p.k("let"), p.n("made"), None, {
                let plot = p.tpl(
                    p.k("sh\""),
                    vec![p.tt("plot --title "), p.th(p.v("name")), p.tt(" chart.svg")],
                );
                p.m(plot, p.n("run"), args![p.l(p.n("timeout"), p.num("1m"))])
            }),
            p.x(p.if_(
                p.k("if"),
                p.bin(p.field(p.v("made"), "status"), "!=", p.num("0")),
                p.b1(
                    p.k("{"),
                    p.throw(
                        p.k("throw"),
                        p.f(
                            p.n("Upstream"),
                            args![
                                p.s("\"plot\""),
                                p.l(
                                    p.n("message"),
                                    p.m(p.field(p.v("made"), "err"), p.n("text"), args![]),
                                ),
                            ],
                        ),
                    ),
                ),
                None,
            )),
            p.let_(
                p.k("let"),
                p.n("kept"),
                None,
                p.m(p.s("sh\"ls\""), p.n("run"), args![]),
            ),
            p.let_(
                p.k("let"),
                p.n("known"),
                None,
                p.m(p.v("name"), p.n("matches"), args![p.s("re\"[a-z]+\"")]),
            ),
            p.require(
                p.k("require"),
                p.bin(
                    p.v("known"),
                    "&&",
                    p.bin(p.field(p.v("kept"), "status"), "==", p.num("0")),
                ),
                Some(p.s("\"Only small letters\"")),
            ),
        ],
        None,
    )
}

fn middle(p: &Pen) -> ExprId {
    let len = |p: &Pen| p.m(p.v("left"), p.n("len"), args![]);
    p.block(
        p.k("{"),
        vec![
            p.var(p.k("var"), p.n("left"), None, p.v("all")),
            p.x(p.up(
                p.place_("left"),
                p.n("sort_by"),
                args![
                    p.lam(p.here(), vec![p.lp(0, "x", Ty::FLOAT)], p.v("x")),
                    p.c(".asc", p.t("Sort")),
                ],
            )),
            p.while_(
                p.k("while"),
                p.bin(len(p), ">", p.num("2")),
                p.block(
                    p.k("{"),
                    vec![p.set(
                        p.place_("left"),
                        "=",
                        p.slice(
                            p.v("left"),
                            p.range(p.num("1"), p.bin(len(p), "-", p.num("1"))),
                        ),
                    )],
                    None,
                ),
            ),
            p.let_(p.k("let"), p.n("n"), None, len(p)),
        ],
        Some(p.if_(
            p.k("if"),
            p.bin(p.v("n"), "==", p.num("0")),
            p.b1(p.k("{"), p.null()),
            Some(p.b1(
                p.k("{"),
                p.bin(
                    p.paren(p.bin(
                        p.index(p.v("left"), p.num("0")),
                        "+",
                        p.index(p.v("left"), p.bin(p.v("n"), "-", p.num("1"))),
                    )),
                    "/",
                    p.num("2.0f"),
                ),
            )),
        )),
    )
}

fn letters(p: &Pen) -> ExprId {
    let counts = p.t("map<str, int>");
    p.block(
        p.k("{"),
        vec![
            p.var(
                p.k("var"),
                p.n("seen"),
                p.of(),
                p.map(
                    p.k("["),
                    vec![(p.s("\"a\""), p.num("0")), (p.s("\"b\""), p.num("0"))],
                ),
            ),
            p.x(p.for_(
                p.k("for"),
                vec![p.each("word"), p.each("n")],
                p.ov(p.v("seen")),
                p.block(
                    p.k("{"),
                    vec![
                        p.x(p.if_(
                            p.k("if"),
                            p.bin(p.v("n"), ">", p.num("9")),
                            p.block(p.k("{"), vec![p.break_()], None),
                            None,
                        )),
                        p.set(
                            p.step_at(p.place_("seen"), p.v("word")),
                            "=",
                            p.bin(p.v("n"), "+", p.num("1")),
                        ),
                    ],
                    None,
                ),
            )),
            p.let_(
                p.k("let"),
                p.n("last"),
                None,
                p.up(p.place_("seen"), p.n("remove"), args![p.s("\"b\"")]),
            ),
            p.var(
                p.k("var"),
                p.n("all"),
                None,
                p.list(
                    p.k("["),
                    vec![p.f(
                        p.n("Slot"),
                        args![p.l(p.n("id"), p.v("text")), p.l(p.n("wide"), p.num("1f"))],
                    )],
                ),
            ),
            p.set(
                p.step(p.step_at(p.place_("all"), p.num("0")), "wide"),
                "*=",
                p.num("2.0f"),
            ),
            p.x(p.up(
                p.place_("all"),
                p.n("push"),
                args![p.rec_as(
                    p.k("{"),
                    p.t("Slot"),
                    vec![p.r(p.n("id"), p.s("\"z\"")), p.r(p.n("wide"), p.num("0f"))],
                )],
            )),
        ],
        Some(p.if_(
            p.k("if"),
            p.bin(
                p.bin(
                    p.m(
                        p.v("all"),
                        p.n("any"),
                        args![p.lam(
                            p.here(),
                            vec![p.lp(0, "s", p.t("Slot"))],
                            p.bin(p.field(p.v("s"), "wide"), ">=", p.num("3f")),
                        )],
                    ),
                    "||",
                    p.bin(
                        p.m(p.cases(p.n("Mode"), p.n("cases")), p.n("len"), args![]),
                        "!=",
                        p.num("2"),
                    ),
                ),
                "||",
                p.is(p.v("last"), p.lit("0")),
            ),
            p.b1(p.k("{"), p.v("seen")),
            Some(p.b1(p.k("{"), p.empty("[:]", counts))),
        )),
    )
}

fn by_depth(p: &Pen) -> ExprId {
    p.block(
        p.k("{"),
        vec![
            p.let_(p.k("let"), p.n("names"), None, {
                let named = p.m(
                    p.v("all"),
                    p.n("map"),
                    args![p.lam(
                        p.here(),
                        vec![p.lp(0, "b", p.t("Berth.{ name, depth }"))],
                        p.field(p.v("b"), "name"),
                    )],
                );
                p.m(named, p.n("map"), args![p.g("trim")])
            }),
            p.var(
                p.k("var"),
                p.n("found"),
                p.of(),
                p.empty("[:]", p.t("map<decimal, str>")),
            ),
            p.x(p.for_(
                p.k("for"),
                vec![p.each("i"), p.each("one")],
                p.ov(p.v("all")),
                p.block(
                    p.k("{"),
                    vec![p.set(
                        p.step_at(p.place_("found"), p.field(p.v("one"), "depth")),
                        "=",
                        p.index(p.v("names"), p.v("i")),
                    )],
                    None,
                ),
            )),
        ],
        Some(p.v("found")),
    )
}

fn both(p: &Pen) -> ExprId {
    let at = |p: &Pen, port: &str| p.f(p.n("tides.at"), args![p.s(port), p.v("day")]);
    p.block(
        p.k("{"),
        vec![
            p.parallel(
                {
                    let start = p.k("parallel");
                    p.k("{");
                    start
                },
                vec![
                    p.branch_let(p.k("let"), p.n("near"), at(p, "\"rive\"")),
                    p.branch_let(p.k("let"), p.n("far"), at(p, "\"otter\"")),
                    p.branch(p.f(p.n("log.info"), args![p.s("\"asked\"")])),
                ],
            ),
            p.let_(p.k("let"), p.n("sizes"), None, {
                let name = p.n("parallel_map");
                let lists = p.list(p.k("["), vec![p.v("near"), p.v("far")]);
                let limit = p.l(p.n("limit"), p.num("2"));
                let start = p.k("{");
                let list = p.lp(0, "list", p.t("[Tide]"));
                let len = p.m(p.v("list"), p.n("len"), args![]);
                p.f(
                    name,
                    args![lists, limit, p.tb(start, vec![list], p.b1(start, len))],
                )
            }),
            p.let_pat(
                p.k("let"),
                p.of_list(p.k("["), vec![p.bound("first")], p.rest(Some("others"))),
                p.v("sizes"),
            ),
            p.let_(p.k("let"), p.n("mode"), None, {
                let read = {
                    let name = p.n("Mode");
                    p.k("parse");
                    p.parse(name, p.s("\"dry\""))
                };
                let e = p.error_name("e");
                let start = p.k("{");
                let said = p.x(p.f(p.n("log.info"), args![p.field(p.v("e"), "message")]));
                let none = p.ret(p.k("return"), Some(p.s("\"none\"")));
                p.catch(read, e, p.block(start, vec![said, none], None))
            }),
            p.let_(
                p.k("let"),
                p.n("rest"),
                None,
                p.bin(p.f(p.n("int"), args![p.num("7.0")]), "-", p.num("0x1f")),
            ),
        ],
        Some(p.tpl(
            p.k("\""),
            vec![
                p.th(p.m(
                    p.v("sizes"),
                    p.n("sum_of"),
                    args![p.lam(
                        p.here(),
                        vec![p.lp(0, "n", Ty::INT)],
                        p.bin(p.v("n"), "*", p.num("100")),
                    )],
                )),
                p.tt(" "),
                p.th(p.v("mode")),
                p.tt(" "),
                p.th(p.v("rest")),
                p.tt(" "),
                p.th(p.bin(p.v("first"), "+", p.m(p.v("others"), p.n("len"), args![]))),
            ],
        )),
    )
}
