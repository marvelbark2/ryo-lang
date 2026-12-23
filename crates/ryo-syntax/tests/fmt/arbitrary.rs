//! Programs of every production of §3, chosen by a list of numbers, and the
//! ways to write one that differ only in what formatting may change.
//!
//! A shorter list, or smaller numbers in it, make a simpler program, so what
//! `proptest` finds shrinks. The programs are meant to parse, not to mean
//! anything.

use std::fmt;
use std::ops::Range;

use proptest::prelude::*;
use ryo_syntax::fmt::same;
use ryo_syntax::tree::SyntaxNode;

use super::grammar;

/// A part of a program.
#[derive(Clone, Debug)]
enum Piece {
    /// A token, with white space before it if wanted.
    Token(String),
    /// A token in a tag, where `//` begins no comment.
    InTag(String),
    /// A token directly after the one before.
    Glued(String),
    /// A separator between two entries, or after the last: `,` or `;`, which
    /// a line end may replace or not, or nothing where none is needed.
    Separator(char),
    Optional(char),
}

/// A program in pieces.
pub struct Program {
    pieces: Vec<Piece>,
    /// Which pieces are in a `pre`, where all white space counts, or close a
    /// hole, before which a line end does.
    kept: Vec<Range<usize>>,
    /// What is chosen next.
    choices: std::vec::IntoIter<u16>,
}

/// Ways to write what stands between two tokens, a token alone and one with a
/// separator before it: first without comments, to see whether it can be done,
/// then in full.
struct Ways {
    token: &'static [(&'static str, &'static str)],
    comma: &'static [(&'static str, &'static str)],
    semicolon: &'static [(&'static str, &'static str)],
    /// Whether they are for after an opening brace, too.
    after_brace: bool,
}

const FREE: Ways = Ways {
    token: &[
        (" ", " "),
        (" ", " "),
        ("", ""),
        ("\n", "\n"),
        ("\n", "\n\n\t"),
        ("\n", " // after \t\n"),
        ("\n", "\n// own\n"),
        ("\n", " // after\n\n\n/// own\n\n// another\r\n"),
    ],
    comma: &[
        (",", ","),
        (",", ",\n"),
        ("\n", "\n"),
        ("\n,", "\n , "),
        (",\n", ", // after\n"),
        ("\n,\n", " // before\n, // after\n"),
        ("\n", "\n\n"),
    ],
    semicolon: &[
        (";", ";"),
        ("\n", "\n"),
        (";\n", " ; \n\n\n"),
        ("\n", " // after\n"),
        ("\n;\n", "\n/// own\n;\n"),
        ("\n", "\n\n// own\n\n"),
        ("\n", "\n// own\n"),
    ],
    after_brace: true,
};

const LOOSE: Ways = Ways {
    token: &[
        (" ", " "),
        ("", ""),
        ("\n", "\n"),
        ("\n", "\r\n\t  "),
        ("  ", " \t "),
    ],
    comma: &[(",", " ,"), (",", ",\n"), ("\n", "\n"), ("\n,", "\n ,")],
    semicolon: &[(";", ";"), ("\n", "  \n"), (";", " ;")],
    after_brace: false,
};

/// A program and other ways to write it.
pub struct Written {
    /// With one space between tokens, and all separators.
    pub plain: String,
    /// With other white space, comments and separators.
    pub varied: String,
    /// With other white space and separators, but nothing that the layout
    /// depends on: no line end after a brace that opens a pair or before one
    /// that closes a hole, no blank line between entries and no comment.
    pub loose: String,
}

const NAMES: [&str; 8] = [
    "a",
    "id",
    "order",
    "read",
    "unit_price",
    "customer_name",
    "warehouse_with_the_nearest_stock",
    "x",
];
const TYPES: [&str; 5] = ["T", "Order", "LineItem", "PaymentProvider", "NotFound"];
const LABELS: [&str; 10] = [
    "a", "name", "total", "in", "is", "else", "catch", "throw", "return", "for",
];

/// What a program is made of. The numbers say nothing to a reader, so only how
/// many there are is shown.
#[derive(Clone)]
pub struct Choices(pub Vec<u16>);

impl fmt::Debug for Choices {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} choices", self.0.len())
    }
}

/// Up to `max` choices.
pub fn choices(max: usize) -> impl Strategy<Value = Choices> {
    prop::collection::vec(any::<u16>(), 0..max).prop_map(Choices)
}

impl Program {
    /// The program that the choices make.
    pub fn new(Choices(choices): Choices) -> Program {
        let mut p = Program {
            pieces: Vec::new(),
            kept: Vec::new(),
            choices: choices.into_iter(),
        };
        let n = 1 + p.pick(4);
        for i in 0..n {
            if i > 0 {
                p.sep(';');
            }
            p.item();
        }
        p
    }

    /// A number less than `n`; 0 when nothing is left to choose from.
    fn pick(&mut self, n: usize) -> usize {
        usize::from(self.choices.next().unwrap_or(0)) % n
    }

    /// Whether to do something that is done once in `n` times.
    fn once_in(&mut self, n: usize) -> bool {
        self.pick(n) == n - 1
    }

    fn t(&mut self, text: &str) {
        self.pieces.push(Piece::Token(text.to_owned()));
    }

    fn g(&mut self, text: &str) {
        self.pieces.push(Piece::Glued(text.to_owned()));
    }

    fn tag(&mut self, text: &str) {
        self.pieces.push(Piece::InTag(text.to_owned()));
    }

    fn sep(&mut self, c: char) {
        self.pieces.push(Piece::Separator(c));
    }

    fn one_of(&mut self, texts: &[&str]) {
        let text = texts[self.pick(texts.len())];
        self.t(text);
    }

    fn name(&mut self) {
        self.one_of(&NAMES);
    }

    fn ty_name(&mut self) {
        self.one_of(&TYPES);
    }

    fn label(&mut self) {
        self.one_of(&LABELS);
    }

    /// Up to `max` entries, at least `min`, separated by `c`; `last` if a
    /// separator may follow the last.
    fn list(&mut self, min: usize, max: usize, c: char, last: bool, f: fn(&mut Program)) {
        let n = min + self.pick(max - min + 1);
        for i in 0..n {
            if i > 0 {
                self.sep(c);
            }
            f(self);
        }
        if last && n > 0 {
            self.pieces.push(Piece::Optional(c));
        }
    }

    fn item(&mut self) {
        if self.once_in(4) {
            self.g("\n/// What it is for.  \n");
        }
        let kind = self.pick(16);
        if matches!(kind, 0 | 2 | 5) && self.once_in(3) {
            self.one_of(&["pub", "private"]);
        }
        match kind {
            0 => {
                self.t("let");
                self.name();
                if self.once_in(2) {
                    self.t(":");
                    self.ty();
                }
                self.t("=");
                self.expr();
            }
            1 => {
                self.t("use");
                self.name();
                self.t(".");
                self.name();
                if self.once_in(2) {
                    self.t(".{");
                    self.list(1, 6, ',', true, |p| {
                        if p.once_in(2) {
                            p.ty_name();
                        } else {
                            p.name();
                        }
                    });
                    self.t("}");
                }
            }
            2 | 3 => {
                self.t("fn");
                self.name();
                self.ty_params();
                self.params();
                if self.once_in(2) {
                    self.t("->");
                    self.ty();
                }
                self.block();
            }
            4 => {
                self.t("type");
                self.ty_name();
                self.ty_params();
                if self.once_in(3) {
                    self.t("=");
                    self.ty();
                    return;
                }
                self.t("{");
                self.list(0, 4, ',', true, |p| match p.pick(4) {
                    2 => p.invariant(),
                    3 => {
                        p.t("...");
                        p.ty();
                    }
                    _ => p.field(),
                });
                self.t("}");
            }
            5 => {
                self.t("enum");
                self.ty_name();
                self.ty_params();
                self.t("{");
                self.list(1, 5, ',', true, |p| {
                    p.name();
                    if p.once_in(2) {
                        p.t("(");
                        p.list(1, 3, ',', true, Program::param);
                        p.t(")");
                    }
                });
                self.t("}");
            }
            6 => {
                self.t("error");
                self.ty_name();
                if self.once_in(2) {
                    self.params();
                }
                self.t("->");
                self.t("422");
            }
            7 => {
                self.t("table");
                self.ty_name();
                if self.once_in(3) {
                    self.t("as");
                    self.t("\"orders\"");
                }
                self.t("{");
                self.list(0, 4, ',', true, Program::table_member);
                self.t("}");
            }
            8 | 9 => self.route(),
            10 => self.group(2),
            11 => {
                self.t("context");
                self.name();
                self.t(":");
                self.ty();
                self.block();
            }
            12 => {
                self.t("job");
                self.name();
                self.params();
                self.options();
                self.block();
            }
            13 => {
                self.t("on");
                self.name();
                self.t(".");
                self.ty_name();
                if self.once_in(2) {
                    self.t("(");
                    self.name();
                    self.t(")");
                    self.options();
                    self.block();
                } else {
                    self.options();
                    self.t("=>");
                    self.path();
                }
            }
            14 => {
                self.t("client");
                self.name();
                self.options();
                self.t("{");
                self.list(0, 3, ';', true, |p| {
                    p.t("fn");
                    p.name();
                    p.params();
                    if p.once_in(2) {
                        p.t("->");
                        p.ty();
                    }
                    p.t("=");
                    p.t("get");
                    p.t("\"/orders/{id}\"");
                    p.options();
                });
                self.t("}");
            }
            _ => {
                self.t("test");
                self.t("\"it works\"");
                self.block();
            }
        }
    }

    /// `a` or `a.b`.
    fn path(&mut self) {
        self.name();
        while self.once_in(3) {
            self.t(".");
            self.name();
        }
    }

    fn ty_params(&mut self) {
        if self.once_in(3) {
            self.t("<");
            self.list(1, 3, ',', false, Program::ty_name);
            self.t(">");
        }
    }

    fn params(&mut self) {
        self.t("(");
        self.list(0, 4, ',', true, Program::param);
        self.t(")");
    }

    fn param(&mut self) {
        self.name();
        self.t(":");
        self.ty();
        if self.once_in(3) {
            self.t("=");
            self.expr();
        }
    }

    fn field(&mut self) {
        self.label();
        if self.once_in(3) {
            self.t("?");
        }
        self.param_rest();
    }

    fn param_rest(&mut self) {
        self.t(":");
        self.ty();
        if self.once_in(3) {
            self.t("=");
            self.expr();
        }
    }

    fn invariant(&mut self) {
        self.t("require");
        self.expr();
        self.t("else");
        self.t("\"it must hold\"");
    }

    fn table_member(&mut self) {
        match self.pick(7) {
            3 => self.invariant(),
            4 => {
                self.t("policy");
                self.one_of(&["read", "write", "create"]);
                self.t("=");
                self.expr();
            }
            n @ (5 | 6) => {
                self.t(if n == 5 { "index" } else { "unique" });
                self.t("(");
                self.list(1, 4, ',', false, Program::name);
                self.t(")");
            }
            _ => {
                self.label();
                self.param_rest();
                for _ in 0..self.pick(3) {
                    match self.pick(5) {
                        0 => self.t("key"),
                        1 => self.t("unique"),
                        2 => self.t("cascade"),
                        3 => {
                            self.t("as");
                            self.t("\"other_name\"");
                        }
                        _ => {
                            self.t("via");
                            self.ty_name();
                        }
                    }
                }
            }
        }
    }

    fn options(&mut self) {
        if self.once_in(3) {
            self.t("with");
            self.record();
        }
    }

    fn route(&mut self) {
        // A `ws` route has a block of its own and names no handler (§3.2(4)).
        let socket = self.once_in(4);
        if socket {
            self.t("ws");
        } else {
            self.one_of(&["get", "post", "delete"]);
        }
        self.t("\"/orders/{id}\"");
        if self.once_in(2) {
            self.t("(");
            self.list(0, 3, ',', true, |p| {
                p.name();
                p.t(":");
                p.ty();
                if p.once_in(3) {
                    p.t("in");
                    p.coalesce(false);
                }
                if p.once_in(4) {
                    p.t("=");
                    p.expr();
                }
            });
            self.t(")");
        }
        self.options();
        if !socket && self.once_in(2) {
            self.t("=>");
            self.path();
        } else {
            self.block();
        }
    }

    fn group(&mut self, depth: usize) {
        self.t("group");
        if self.once_in(2) {
            self.t("\"/admin\"");
        }
        self.options();
        self.t("{");
        let n = self.pick(4);
        for i in 0..n {
            if i > 0 {
                self.sep(';');
            }
            match self.pick(4) {
                2 => {
                    self.t("require");
                    self.expr();
                }
                3 if depth > 0 => self.group(depth - 1),
                _ => self.route(),
            }
        }
        self.t("}");
    }

    fn ty(&mut self) {
        match self.pick(12) {
            4 => {
                self.t("[");
                self.ty();
                self.t("]");
                if self.once_in(2) {
                    self.t("(");
                    self.t("1");
                    self.t("..");
                    self.t(")");
                }
            }
            5 => {
                self.t("{");
                self.list(0, 3, ',', true, Program::field);
                self.t("}");
            }
            6 => {
                self.t("(");
                self.list(0, 3, ',', false, Program::ty);
                self.t(")");
                self.t("->");
                self.ty();
                return;
            }
            7 => {
                self.t("(");
                self.ty();
                self.t(")");
            }
            8 => {
                self.t("map");
                self.t("<");
                self.t("str");
                self.t(",");
                self.ty();
                self.t(">");
            }
            9 => {
                self.t("str");
                self.t("(");
                self.list(1, 3, ',', false, |p| match p.pick(5) {
                    0 => p.t("re\"[a-z]+\""),
                    1 => {
                        p.t("max");
                        p.t(":");
                        p.expr();
                    }
                    2 => {
                        p.t("..");
                        p.t("9");
                    }
                    3 => {
                        p.t("-");
                        p.t("1");
                        p.t("..<");
                        p.t("-");
                        p.t("0.5");
                    }
                    _ => {
                        p.t("1");
                        p.t("..");
                    }
                });
                self.t(")");
            }
            10 => {
                self.t("shop");
                self.t(".");
                self.t("Order");
                self.ty_proj();
            }
            0 => self.t("int"),
            1 => self.t("str"),
            _ => self.ty_name(),
        }
        if self.once_in(4) {
            self.t("?");
        }
    }

    fn ty_proj(&mut self) {
        self.t(".{");
        self.list(1, 4, ',', true, |p| match p.pick(6) {
            4 => {
                p.t("...");
                p.ty_name();
            }
            5 => {
                p.label();
                p.t("?");
                p.ty_proj();
            }
            _ => {
                p.label();
                if p.once_in(3) {
                    p.t("?");
                }
            }
        });
        self.t("}");
    }

    fn block(&mut self) {
        self.t("{");
        self.statements();
        self.t("}");
    }

    /// A block where an operand is expected. One of a name alone is a record
    /// but for the separator after it (§3.9(1)(f)).
    fn operand_block(&mut self) {
        let at = self.pieces.len();
        self.block();
        if let [_, Piece::Token(t), end @ Piece::Optional(_), _] = &mut self.pieces[at..]
            && NAMES.contains(&&t[..])
        {
            *end = Piece::Separator(';');
        }
    }

    fn statements(&mut self) {
        if self.once_in(8) {
            self.t(";");
        }
        self.list(0, 3, ';', true, Program::statement);
    }

    fn statement(&mut self) {
        match self.pick(20) {
            0..=3 => {
                self.t("let");
                match self.pick(5) {
                    3 => {
                        self.t("{");
                        self.list(1, 4, ',', true, |p| {
                            p.label();
                            if p.once_in(3) {
                                p.t(":");
                                p.name();
                            }
                        });
                        self.t("}");
                    }
                    4 => {
                        self.t("[");
                        self.list(1, 3, ',', false, Program::name);
                        if self.once_in(2) {
                            self.t(",");
                            self.t("...");
                            self.t("rest");
                        }
                        self.t("]");
                    }
                    _ => self.name(),
                }
                self.t("=");
                self.expr();
            }
            4 => {
                self.t("var");
                self.name();
                self.t(":");
                self.ty();
                self.t("=");
                self.expr();
            }
            5 | 6 => {
                self.name();
                if self.once_in(2) {
                    self.t(".");
                    self.label();
                }
                if self.once_in(3) {
                    self.t("[");
                    self.expr();
                    self.t("]");
                }
                self.one_of(&["=", "+=", "-=", "*=", "/=", "%="]);
                self.expr();
            }
            7 => self.for_stmt(),
            8 => {
                self.t("while");
                self.head();
                self.block();
            }
            9 | 10 => {
                self.t("return");
                if !self.once_in(3) {
                    self.expr();
                }
            }
            11 => self.one_of(&["break", "continue"]),
            12 | 13 => {
                self.t("require");
                self.expr();
                if self.once_in(2) {
                    self.t("else");
                    self.expr();
                }
            }
            14 => {
                self.t("defer");
                self.expr();
            }
            15 => {
                self.t("parallel");
                self.block();
            }
            _ => self.expr(),
        }
    }

    fn for_stmt(&mut self) {
        self.t("for");
        self.name();
        if self.once_in(2) {
            self.t(",");
            self.name();
        }
        self.t("in");
        self.head();
        self.block();
    }

    fn head(&mut self) {
        self.coalesce(true);
    }

    fn expr(&mut self) {
        match self.pick(16) {
            13 => {
                self.t("x");
                self.t("=>");
                self.expr();
            }
            14 => {
                self.t("(");
                self.list(0, 3, ',', true, |p| {
                    p.name();
                    if p.once_in(2) {
                        p.t(":");
                        p.ty();
                    }
                });
                self.t(")");
                self.t("=>");
                self.expr();
            }
            15 => {
                self.coalesce(false);
                self.t("catch");
                if self.once_in(2) {
                    self.t("{");
                    self.list(1, 3, ',', true, Program::arm);
                    self.t("}");
                } else {
                    self.one_of(&["e", "_"]);
                    self.t("=>");
                    self.expr();
                }
            }
            _ => self.coalesce(false),
        }
    }

    fn arm(&mut self) {
        self.pattern();
        if self.once_in(4) {
            self.t("if");
            self.coalesce(false);
        }
        self.t("=>");
        self.expr();
    }

    fn pattern(&mut self) {
        self.pattern_in(false);
    }

    /// A pattern; in a `head` none begins with a brace (§3.9(3)).
    fn pattern_in(&mut self, head: bool) {
        self.alt(head);
        while self.once_in(5) {
            self.t("|");
            self.alt(head);
        }
    }

    fn alt(&mut self, head: bool) {
        match self.pick(12) {
            0 => self.t("_"),
            1 => self.name(),
            2 => self.one_of(&["0", "\"done\"", "true", "null", "1.50"]),
            3 => {
                self.t("-");
                self.t("1");
            }
            4 => {
                self.t("-");
                self.t("1");
                self.t("..");
                self.t("5");
            }
            5 | 6 => {
                self.t(".");
                self.name();
                self.pat_fields();
            }
            7 => {
                self.ty_name();
                self.pat_fields();
            }
            8 => {
                self.t("shop");
                self.t(".");
                self.ty_name();
            }
            9 if !head => {
                self.t("{");
                self.list(1, 3, ',', true, Program::field_pat);
                self.t("}");
            }
            9 => self.t("_"),
            10 => {
                self.t("[");
                self.list(0, 3, ',', false, Program::pattern);
                self.t("]");
            }
            _ => {
                self.t("[");
                self.t("a");
                self.t(",");
                self.t("...");
                if self.once_in(2) {
                    self.name();
                }
                self.t("]");
            }
        }
    }

    fn pat_fields(&mut self) {
        if self.once_in(2) {
            self.t("(");
            self.list(0, 3, ',', true, Program::field_pat);
            self.t(")");
        }
    }

    fn field_pat(&mut self) {
        self.label();
        if self.once_in(3) {
            self.t(":");
            self.pattern();
        }
    }

    fn coalesce(&mut self, head: bool) {
        self.binary(0, head);
        while self.once_in(6) {
            self.t("??");
            self.binary(0, head);
        }
    }

    fn binary(&mut self, level: usize, head: bool) {
        const LEVELS: [(&[&str], usize, usize); 6] = [
            (&["||"], 9, 4),
            (&["&&"], 8, 4),
            (&["==", "!=", "<", "<=", ">", ">=", "in", "is"], 6, 1),
            (&["..", "..<"], 12, 1),
            (&["+", "-"], 6, 4),
            (&["*", "/", "%"], 6, 4),
        ];
        let Some((ops, n, most)) = LEVELS.get(level) else {
            return self.unary(head);
        };
        self.binary(level + 1, head);
        for _ in 0..*most {
            if !self.once_in(*n) {
                break;
            }
            let op = ops[self.pick(ops.len())];
            self.t(op);
            if op == "is" {
                self.pattern_in(head);
            } else {
                self.binary(level + 1, head);
            }
        }
    }

    fn unary(&mut self, head: bool) {
        match self.pick(12) {
            9 => self.t("-"),
            10 => self.t("!"),
            11 => self.t("throw"),
            _ => {}
        }
        self.primary(head);
        for _ in 0..6 {
            if !self.once_in(3) {
                break;
            }
            self.suffix(head);
        }
    }

    /// Whether a `{` after the last token would begin a trailing block: after
    /// a `LOWER` or a `)` (§3.9(1)(d)).
    fn takes_block(&self) -> bool {
        const WORDS: [&str; 10] = [
            "it", "true", "false", "null", "in", "is", "else", "catch", "throw", "return",
        ];
        matches!(self.pieces.last(), Some(Piece::Token(t))
            if t == ")" || t.starts_with(|c: char| c.is_ascii_lowercase())
                && t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                && !WORDS.contains(&&t[..])
                && t != "for")
    }

    fn suffix(&mut self, head: bool) {
        match self.pick(9) {
            0 | 1 => {
                self.t(".");
                self.label();
            }
            2 => {
                self.t("?.");
                self.name();
            }
            3..=5 => {
                self.t("(");
                self.list(0, 3, ',', true, |p| {
                    if p.once_in(3) {
                        p.label();
                        p.t(":");
                    }
                    p.expr();
                });
                self.t(")");
            }
            6 if !head && self.takes_block() => {
                self.t("{");
                if self.once_in(2) {
                    self.t("a");
                    if self.once_in(2) {
                        self.t(",");
                        self.t("_");
                    }
                    self.t("=>");
                }
                self.statements();
                self.t("}");
            }
            7 => {
                self.t("[");
                self.expr();
                self.t("]");
            }
            8 => {
                self.t(".{");
                self.list(1, 4, ',', true, |p| match p.pick(6) {
                    3 => {
                        p.label();
                        p.t(":");
                        p.expr();
                    }
                    4 => {
                        p.label();
                        for _ in 0..=p.pick(3) {
                            p.suffix(false);
                        }
                    }
                    5 => {
                        p.t("...");
                        p.ty_name();
                    }
                    _ => p.label(),
                });
                self.t("}");
            }
            _ => {
                self.t("(");
                self.t(")");
            }
        }
    }

    fn record(&mut self) {
        self.t("{");
        self.list(0, 4, ',', true, |p| match p.pick(5) {
            3 => p.name(),
            4 => {
                p.t("...");
                p.expr();
            }
            _ => {
                p.label();
                p.t(":");
                p.expr();
            }
        });
        self.t("}");
    }

    fn primary(&mut self, head: bool) {
        match self.pick(26) {
            0..=6 => self.name(),
            7 => self.ty_name(),
            8 => self.t("it"),
            9 => self.one_of(&["1", "0.20", "90m", "5mb", "1_000_000"]),
            10 => self.one_of(&[
                "\"\"",
                "\"text\"",
                "\"a much longer text, of which there is always one in a program somewhere\"",
                "\"order {order.id} of {customer.name}\"",
                "\"two\n   lines\"",
                "\"two\n  {lines}\n\"",
                "'raw \\ text'",
            ]),
            11 => self.one_of(&[
                "sql\"select {id}\"",
                "sh\"ls\"",
                "re\"a+\"",
                "cron\"0 0 * * *\"",
            ]),
            12 => self.one_of(&["true", "false", "null"]),
            13 => {
                self.t(".");
                self.name();
            }
            14 | 15 => {
                self.t("(");
                self.expr();
                self.t(")");
            }
            16 => {
                self.t("[");
                self.list(0, 4, ',', true, Program::expr);
                self.t("]");
            }
            17 => {
                self.t("[");
                if self.once_in(4) {
                    self.t(":");
                } else {
                    self.list(1, 3, ',', true, |p| {
                        p.coalesce(false);
                        p.t(":");
                        p.expr();
                    });
                }
                self.t("]");
            }
            18 if !head => self.record(),
            19 if !head => self.operand_block(),
            20 => {
                self.t("if");
                self.head();
                self.block();
                while self.once_in(4) {
                    self.t("else");
                    self.t("if");
                    self.head();
                    self.block();
                }
                if self.once_in(2) {
                    self.t("else");
                    self.block();
                }
            }
            21 => {
                self.t("match");
                self.head();
                self.t("{");
                self.list(1, 4, ',', true, Program::arm);
                self.t("}");
            }
            22..=24 => self.markup(),
            _ => self.name(),
        }
    }

    fn markup(&mut self) {
        if self.once_in(6) {
            self.t("<>");
            self.children();
            self.g("</>");
            return;
        }
        let name = ["div", "p", "br", "Card", "ui.Card", "pre", "script", "img"][self.pick(8)];
        self.t(&format!("<{name}"));
        for _ in 0..self.pick(5) {
            let names = [
                "class",
                "on:click",
                "aria-label",
                "data-long-attribute-name",
            ];
            let name = names[self.pick(names.len())];
            self.tag(name);
            match self.pick(4) {
                0 => {}
                1 => {
                    self.tag("=");
                    let values = ["\"a b\"", "'raw'", "\"a {b} c\""];
                    let value = values[self.pick(values.len())];
                    self.tag(value);
                }
                _ => {
                    self.tag("=");
                    self.tag("{");
                    self.hole();
                }
            }
        }
        if self.once_in(3) {
            self.tag("/>");
            return;
        }
        self.tag(">");
        match name {
            "br" | "img" => return,
            "script" => self.g("\n  if (a < b) {  }  \n"),
            _ => {
                let from = self.pieces.len();
                self.children();
                if name == "pre" {
                    self.kept.push(from..self.pieces.len());
                }
            }
        }
        self.g(&format!("</{name}"));
        self.tag(">");
    }

    /// The rest of a hole.
    fn hole(&mut self) {
        if self.once_in(4) {
            self.for_stmt();
        } else {
            self.expr();
        }
        let closer = self.pieces.len();
        self.kept.push(closer..closer + 1);
        self.t("}");
    }

    fn children(&mut self) {
        let mut text = false;
        for _ in 0..self.pick(6) {
            match self.pick(8) {
                0..=3 if !text => {
                    let texts = [
                        "\n",
                        " words ",
                        "\n    words on a line\n",
                        "a\n\n   b  \n\n\n",
                        "  ",
                        " \n \n  ",
                        "\\{ & \\}",
                        "\ta line \n\tand  another  ",
                        "a line with so many words on it that no tag beside it would fit on it too, ",
                    ];
                    let i = self.pick(texts.len());
                    self.g(texts[i]);
                    text = true;
                    continue;
                }
                4 => self.g("<!-- a\n   comment -->"),
                5 | 6 => {
                    let at = self.pieces.len();
                    self.markup();
                    if let Piece::Token(first) = &self.pieces[at] {
                        self.pieces[at] = Piece::Glued(first.clone());
                    }
                }
                _ => {
                    self.g("{");
                    self.hole();
                }
            }
            text = false;
        }
    }

    /// The program in the plain way and in others that the rest of the
    /// choices make.
    pub fn write(mut self) -> Written {
        let mut plain: Vec<&str> = Vec::new();
        for piece in &self.pieces {
            plain.push(match piece {
                Piece::Token(_) | Piece::InTag(_) => " ",
                Piece::Glued(_) | Piece::Optional(_) => "",
                Piece::Separator(',') => ",",
                Piece::Separator(_) => ";",
            });
        }
        let text = self.text(&plain);
        let tree = grammar::parse(&text);
        let varied = self.vary(&tree, plain.clone(), &FREE);
        let loose = self.vary(&tree, plain, &LOOSE);
        Written {
            plain: text,
            varied,
            loose,
        }
    }

    /// The text with some of its gaps written in one of `ways`: each change is
    /// kept if the tree stays that of `tree`.
    fn vary(&mut self, tree: &SyntaxNode, mut gaps: Vec<&'static str>, ways: &Ways) -> String {
        let mut last = Vec::new();
        for i in 0..gaps.len() {
            let ways = match &self.pieces[i] {
                _ if i == 0 => continue,
                Piece::Glued(_) => continue,
                _ if !ways.after_brace && self.kept.iter().any(|r| r.contains(&i)) => continue,
                Piece::Token(_)
                    if !ways.after_brace
                        && (self.opens_before(i)
                            || matches!(self.pieces[i - 1], Piece::Separator(_))) =>
                {
                    continue;
                }
                // The comment after it begins with a line end.
                Piece::Separator(_)
                    if !ways.after_brace
                        && matches!(&self.pieces[i + 1], Piece::Glued(t) if t.contains("///")) =>
                {
                    continue;
                }
                Piece::Token(_) => ways.token,
                Piece::InTag(_) => LOOSE.token,
                Piece::Separator(',') | Piece::Optional(',') => ways.comma,
                _ => ways.semicolon,
            };
            let (simple, full) = ways[self.pick(ways.len())];
            let old = std::mem::replace(&mut gaps[i], simple);
            let text = self.text(&gaps);
            if grammar::try_parse(&text).is_ok_and(|t| same(tree, &t).is_ok()) {
                last.push((i, full));
            } else {
                gaps[i] = old;
            }
        }
        for (i, full) in last {
            gaps[i] = full;
        }
        self.text(&gaps)
    }

    /// Whether a brace opens before the piece `i`, or the parameters of a
    /// block end there.
    fn opens_before(&self, i: usize) -> bool {
        i > 0
            && match &self.pieces[i - 1] {
                Piece::Token(t) | Piece::InTag(t) | Piece::Glued(t) => {
                    matches!(&t[..], "{" | ".{" | "=>")
                }
                _ => false,
            }
    }

    fn text(&self, gaps: &[&str]) -> String {
        let mut text = String::new();
        for (piece, gap) in self.pieces.iter().zip(gaps) {
            text.push_str(gap);
            if let Piece::Token(t) | Piece::InTag(t) | Piece::Glued(t) = piece {
                text.push_str(t);
            }
        }
        text
    }
}
