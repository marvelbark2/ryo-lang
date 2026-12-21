//! Hand-written declarations, one of each of the fourteen kinds of §3.3
//! plus a component and a `match`, as source text and tree shape. They are
//! the corpus of the declaration tests, the memory test and the bench.

/// One declaration: its text and its shape as an `ITEM`.
#[derive(Debug)]
pub struct Decl {
    pub name: &'static str,
    pub text: &'static str,
    pub shape: &'static str,
}

pub const DECLS: [Decl; 17] = [
    Decl {
        name: "use",
        text: "use billing.invoices.{Invoice, total}\n",
        shape: "ITEM[USE_DECL[USE_KW MODULE_PATH[LOWER DOT LOWER] DOT_L_BRACE UPPER COMMA LOWER R_BRACE]] NEWLINE",
    },
    Decl {
        name: "let",
        text: "/// The default page size.\npub let page_size: int(1..100) = 25\n",
        shape: "ITEM[DOC PUB_KW LET_DECL[LET_KW LOWER COLON \
                NAMED_TYPE[LOWER REFINEMENT[L_PAREN RANGE_SPEC[INT DOT_DOT INT] R_PAREN]] EQ INT]] NEWLINE",
    },
    Decl {
        name: "fn",
        text: "fn add(a: int, b: int = 1) -> int {\n    a + b\n}\n",
        shape: "ITEM[FN_DECL[FN_KW LOWER L_PAREN PARAMS[PARAM[LOWER COLON LOWER] COMMA \
                PARAM[LOWER COLON LOWER EQ INT]] R_PAREN THIN_ARROW LOWER \
                BLOCK[L_BRACE ADDITIVE[LOWER PLUS LOWER] NEWLINE R_BRACE]]] NEWLINE",
    },
    Decl {
        name: "type",
        text: "type Account {\n    id: id\n    email?: str\n    ...Audit\n    \
               require email != \"\" else \"email is empty\"\n}\n",
        shape: "ITEM[TYPE_DECL[TYPE_KW UPPER RECORD_BODY[L_BRACE FIELD[LOWER COLON LOWER] NEWLINE \
                FIELD[LOWER QUESTION COLON LOWER] NEWLINE SPREAD[DOT_DOT_DOT UPPER] NEWLINE \
                INVARIANT[REQUIRE_KW COMPARE[LOWER BANG_EQ STRING] ELSE_KW STRING] NEWLINE R_BRACE]]] NEWLINE",
    },
    Decl {
        name: "enum",
        text: "enum Status {\n    draft\n    sent(at: time)\n}\n",
        shape: "ITEM[ENUM_DECL[ENUM_KW UPPER L_BRACE CASE[LOWER] NEWLINE \
                CASE[LOWER L_PAREN PARAMS[PARAM[LOWER COLON LOWER]] R_PAREN] NEWLINE R_BRACE]] NEWLINE",
    },
    Decl {
        name: "error",
        text: "error NotFound(what: str) -> 404\n",
        shape: "ITEM[ERROR_DECL[ERROR_KW UPPER L_PAREN PARAMS[PARAM[LOWER COLON LOWER]] R_PAREN THIN_ARROW INT]] NEWLINE",
    },
    Decl {
        name: "table",
        text: "table Customer as \"customers\" {\n    id: id key\n    email: str unique\n    \
               plan: str = \"free\"\n    owner: id via User cascade\n    index(email, plan)\n    \
               policy read = it.owner == user.id // owners only\n}\n",
        shape: "ITEM[TABLE_DECL[TABLE_KW UPPER AS_KW STRING L_BRACE \
                COLUMN[LOWER COLON LOWER KEY_KW] NEWLINE \
                COLUMN[LOWER COLON LOWER UNIQUE_KW] NEWLINE \
                COLUMN[LOWER COLON LOWER EQ STRING] NEWLINE \
                COLUMN[LOWER COLON LOWER COLUMN_MOD[VIA_KW UPPER] CASCADE_KW] NEWLINE \
                INDEX_DECL[INDEX_KW L_PAREN LOWER COMMA LOWER R_PAREN] NEWLINE \
                POLICY_DECL[POLICY_KW LOWER EQ COMPARE[POSTFIX[IT_KW DOT LOWER] EQ_EQ POSTFIX[LOWER DOT LOWER]]] \
                NEWLINE R_BRACE]] NEWLINE",
    },
    Decl {
        name: "route",
        text: "get \"/customers/{id}\"(id: id) with { auth: true } {\n    return Customer.find(id)\n}\n",
        shape: "ITEM[ROUTE_DECL[GET_KW PATH L_PAREN ROUTE_PARAMS[ROUTE_PARAM[LOWER COLON LOWER]] R_PAREN \
                OPTIONS[WITH_KW RECORD_LIT[L_BRACE REC_ENTRY[LOWER COLON TRUE_KW] R_BRACE]] \
                BLOCK[L_BRACE RETURN_STMT[RETURN_KW POSTFIX[POSTFIX[UPPER DOT LOWER] CALL_ARGS[L_PAREN LOWER R_PAREN]]] \
                NEWLINE R_BRACE]]] NEWLINE",
    },
    Decl {
        name: "group",
        text: "group \"/admin\" with { role: \"admin\" } {\n    get \"/stats\" => admin.stats\n    require user.active\n}\n",
        shape: "ITEM[GROUP_DECL[GROUP_KW PATH OPTIONS[WITH_KW RECORD_LIT[L_BRACE REC_ENTRY[LOWER COLON STRING] R_BRACE]] \
                L_BRACE ROUTE_DECL[GET_KW PATH FAT_ARROW QUAL_LOWER[LOWER DOT LOWER]] NEWLINE \
                REQUIRE_STMT[REQUIRE_KW POSTFIX[LOWER DOT LOWER]] NEWLINE R_BRACE]] NEWLINE",
    },
    Decl {
        name: "context",
        text: "context user: User? {\n    return session.user\n}\n",
        shape: "ITEM[CONTEXT_DECL[CONTEXT_KW LOWER COLON TYPE[UPPER QUESTION] \
                BLOCK[L_BRACE RETURN_STMT[RETURN_KW POSTFIX[LOWER DOT LOWER]] NEWLINE R_BRACE]]] NEWLINE",
    },
    Decl {
        name: "job",
        text: "job send_reminders(days: int = 3) with { every: cron\"0 9 * * *\" } {\n    \
               for c, i in Customer.overdue(days) {\n        notify(c)\n    }\n}\n",
        shape: "ITEM[JOB_DECL[JOB_KW LOWER L_PAREN PARAMS[PARAM[LOWER COLON LOWER EQ INT]] R_PAREN \
                OPTIONS[WITH_KW RECORD_LIT[L_BRACE REC_ENTRY[LOWER COLON CRON] R_BRACE]] \
                BLOCK[L_BRACE FOR_STMT[FOR_KW LOWER COMMA LOWER IN_KW \
                HEAD_EXPR[POSTFIX[POSTFIX[UPPER DOT LOWER] CALL_ARGS[L_PAREN LOWER R_PAREN]]] \
                BLOCK[L_BRACE POSTFIX[LOWER CALL_ARGS[L_PAREN LOWER R_PAREN]] NEWLINE R_BRACE]] NEWLINE R_BRACE]]] NEWLINE",
    },
    Decl {
        name: "on",
        text: "on billing.InvoicePaid(event) {\n    log(event.id)\n}\n",
        shape: "ITEM[ON_DECL[ON_KW QUAL_UPPER[LOWER DOT UPPER] L_PAREN LOWER R_PAREN \
                BLOCK[L_BRACE POSTFIX[LOWER CALL_ARGS[L_PAREN POSTFIX[LOWER DOT LOWER] R_PAREN]] NEWLINE R_BRACE]]] NEWLINE",
    },
    Decl {
        name: "client",
        text: "client stripe with { base: \"https://api.stripe.example\" } {\n    \
               fn charge(amount: int) -> Charge = post \"/v1/charges\"\n}\n",
        shape: "ITEM[CLIENT_DECL[CLIENT_KW LOWER OPTIONS[WITH_KW RECORD_LIT[L_BRACE REC_ENTRY[LOWER COLON STRING] R_BRACE]] \
                L_BRACE CLIENT_FN[FN_KW LOWER L_PAREN PARAMS[PARAM[LOWER COLON LOWER]] R_PAREN THIN_ARROW UPPER \
                EQ POST_KW PATH] NEWLINE R_BRACE]] NEWLINE",
    },
    Decl {
        name: "test",
        text: "test \"total adds tax\" {\n    let t = total(100, rate: 0.2)\n    \
               require t == 120 else \"wrong total: {t}\"\n}\n",
        shape: "ITEM[TEST_DECL[TEST_KW STRING BLOCK[L_BRACE \
                LET_STMT[LET_KW LOWER EQ POSTFIX[LOWER CALL_ARGS[L_PAREN INT COMMA ARG[LOWER COLON DECIMAL] R_PAREN]]] NEWLINE \
                REQUIRE_STMT[REQUIRE_KW COMPARE[LOWER EQ_EQ INT] ELSE_KW \
                TEMPLATE[STRING_START STRING_PART TEMPLATE_HOLE[L_BRACE LOWER R_BRACE] STRING_END]] NEWLINE R_BRACE]]] NEWLINE",
    },
    // Two more functions, for markup and for patterns.
    Decl {
        name: "component",
        text: "fn Badge(label: str) {\n    <span class=\"badge\">{label}!</span>\n}\n",
        shape: "ITEM[FN_DECL[FN_KW UPPER L_PAREN PARAMS[PARAM[LOWER COLON LOWER]] R_PAREN \
                BLOCK[L_BRACE ELEMENT[TAG_START HTML_NAME ATTRIBUTE[ATTR_NAME EQ STRING] TAG_END \
                HOLE[L_BRACE LOWER R_BRACE] TEXT END_TAG_START HTML_NAME TAG_END] NEWLINE R_BRACE]]] NEWLINE",
    },
    Decl {
        name: "match",
        text: "fn label(s: Status) -> str {\n    match s {\n        .draft => \"Draft\"\n        \
               .sent(at) if at > now() => \"Scheduled\"\n        _ => \"Sent\"\n    }\n}\n",
        shape: "ITEM[FN_DECL[FN_KW LOWER L_PAREN PARAMS[PARAM[LOWER COLON UPPER]] R_PAREN THIN_ARROW LOWER \
                BLOCK[L_BRACE MATCH_EXPR[MATCH_KW HEAD_EXPR[LOWER] L_BRACE \
                ARM[PATTERN[ALT[DOT LOWER]] FAT_ARROW STRING] NEWLINE \
                ARM[PATTERN[ALT[DOT LOWER PAT_FIELDS[L_PAREN LOWER R_PAREN]]] IF_KW \
                COMPARE[LOWER GT POSTFIX[LOWER CALL_ARGS[L_PAREN R_PAREN]]] FAT_ARROW STRING] NEWLINE \
                ARM[PATTERN[UNDERSCORE] FAT_ARROW STRING] NEWLINE R_BRACE] NEWLINE R_BRACE]]] NEWLINE",
    },
    // And one for places, branches, suffixes and projections.
    Decl {
        name: "expressions",
        text: "fn tidy() {\n    a.b[0] += 1\n    if x { 1 } else if y { 2 } else { 3 }\n    \
               items.map { i => i }\n    u.{name, posts.{title}}\n    v[1]\n}\n",
        shape: "ITEM[FN_DECL[FN_KW LOWER L_PAREN R_PAREN BLOCK[L_BRACE \
                ASSIGN_STMT[PLACE[LOWER DOT LOWER L_BRACK INT R_BRACK] PLUS_EQ INT] NEWLINE \
                IF_EXPR[IF_KW HEAD_EXPR[LOWER] BLOCK[L_BRACE INT R_BRACE] ELSE_KW IF_KW HEAD_EXPR[LOWER] \
                BLOCK[L_BRACE INT R_BRACE] ELSE_KW BLOCK[L_BRACE INT R_BRACE]] NEWLINE \
                POSTFIX[POSTFIX[LOWER DOT LOWER] TRAILING_BLOCK[L_BRACE BLOCK_PARAMS[LOWER] FAT_ARROW LOWER R_BRACE]] NEWLINE \
                POSTFIX[LOWER PROJECTION[DOT_L_BRACE LOWER COMMA PROJ_ENTRY[LOWER PROJECTION[DOT_L_BRACE LOWER R_BRACE]] \
                R_BRACE]] NEWLINE \
                POSTFIX[LOWER L_BRACK INT R_BRACK] NEWLINE R_BRACE]]] NEWLINE",
    },
];

/// All the declarations in one file, separated by blank lines.
pub fn all_in_one() -> (String, String) {
    let mut text = String::new();
    let mut shape = String::from("PROGRAM[");
    for d in &DECLS {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(d.text);
        shape.push_str(d.shape);
        shape.push(' ');
    }
    shape.push_str("EOF]");
    (text, shape)
}
