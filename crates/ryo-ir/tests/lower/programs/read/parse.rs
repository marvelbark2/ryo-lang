//! Expressions and statements as they are written, before they have types.

use super::Reader;
use super::tokens::{Tok, closing, token};
use ryo_sema::hir::{BinaryOp, LogicOp, UnaryOp};
use ryo_sema::ty::{Name, TypeRef};

/// Where something is written.
pub(super) type Place = (usize, usize);

pub(super) struct Ex {
    pub(super) at: Place,
    pub(super) kind: K,
}

pub(super) enum K {
    Num(String),
    /// A text without holes, with its quotes and what stands before them.
    Text(String),
    Template(Vec<Part>),
    Bool(bool),
    Null,
    Name(Name),
    /// `.name`
    Case(Name),
    /// What stands before `?.`.
    Receiver,
    Unary(UnaryOp, Box<Ex>),
    Binary(BinaryOp, Box<Ex>, Box<Ex>),
    Logic(LogicOp, Box<Ex>, Box<Ex>),
    Range(Box<Ex>, Box<Ex>, bool),
    In(Box<Ex>, Box<Ex>),
    Is(Box<Ex>, Pt),
    Throw(Box<Ex>),
    NotNull(Box<Ex>),
    Field(Box<Ex>, Name),
    Safe(Box<Ex>, Box<Ex>),
    Index(Box<Ex>, Box<Ex>),
    Call(Box<Ex>, Vec<(Option<Name>, Ex)>),
    Record(Vec<(Option<Name>, Ex)>),
    List(Vec<Ex>),
    Map(Vec<(Ex, Ex)>),
    Block(Vec<St>),
    If(Box<Ex>, Box<Ex>, Option<Box<Ex>>),
    Match(Box<Ex>, Vec<ArmOf>),
    /// `catch e => …`, or `_` for the name.
    Catch(Box<Ex>, Option<Name>, Box<Ex>),
    /// `catch { … }`
    CatchArms(Box<Ex>, Vec<ArmOf>),
    For(Vec<Name>, Box<Ex>, Box<Ex>),
    Lambda(Vec<(Name, Option<TypeRef>)>, Box<Ex>),
}

pub(super) enum Part {
    Text(Place),
    Hole(Ex),
}

pub(super) struct ArmOf {
    pub(super) at: Place,
    pub(super) pat: Pt,
    pub(super) guard: Option<Ex>,
    pub(super) body: Ex,
}

pub(super) struct St {
    pub(super) at: Place,
    pub(super) kind: S,
}

pub(super) enum S {
    Let(Pt, Option<TypeRef>, Ex),
    Var(Name, Option<TypeRef>, Ex),
    Assign(Ex, Option<BinaryOp>, Ex),
    While(Ex, Ex),
    Return(Option<Ex>),
    Break,
    Continue,
    Require(Ex, Option<Ex>),
    Defer(Ex),
    /// The branches, each with its name if it has one.
    Parallel(Vec<(Place, Option<Pt>, Ex)>),
    Ex(Ex),
}

pub(super) struct Pt {
    pub(super) at: Place,
    pub(super) kind: P,
}

pub(super) enum P {
    Any,
    Name(Name),
    /// An error with fields.
    Error(Name, Vec<(Name, Option<Pt>)>),
    Null,
    Bool(bool),
    Num(bool, String),
    Text(String),
    Range((bool, String), (bool, String), bool),
    Case(Name, Vec<(Name, Option<Pt>)>),
    Record(Vec<(Name, Option<Pt>)>),
    List(Vec<Pt>, Option<(Place, Option<Name>)>),
    Or(Vec<Pt>),
}

/// The levels of the binary operators, from the loosest.
fn level(op: &str) -> Option<u8> {
    Some(match op {
        "??" => 0,
        "||" => 1,
        "&&" => 2,
        "==" | "!=" | "<" | "<=" | ">" | ">=" | "in" | "is" => 3,
        ".." | "..<" => 4,
        "+" | "-" => 5,
        "*" | "/" | "%" => 6,
        _ => return None,
    })
}

fn binary(op: &str) -> BinaryOp {
    match op {
        "+" | "+=" => BinaryOp::Add,
        "-" | "-=" => BinaryOp::Sub,
        "*" | "*=" => BinaryOp::Mul,
        "/" | "/=" => BinaryOp::Div,
        "%" | "%=" => BinaryOp::Rem,
        "==" => BinaryOp::Eq,
        "!=" => BinaryOp::Ne,
        "<" => BinaryOp::Lt,
        "<=" => BinaryOp::Le,
        ">" => BinaryOp::Gt,
        ">=" => BinaryOp::Ge,
        _ => panic!("no operator is written {op}"),
    }
}

impl Reader {
    fn ex(&self, start: usize, kind: K) -> Ex {
        let at = (start, self.at);
        Ex { at, kind }
    }

    /// The next token, unless it is on another line than what was read last.
    fn joined(&self) -> String {
        let (_, start, end) = token(&self.text, self.at);
        let text = &self.text[start..end];
        let goes_on = ["?.", "&&", "||", "??"].contains(&text) || text == "." && !self.in_arm;
        if self.text[self.at..start].contains('\n') && !goes_on {
            return String::new();
        }
        text.to_owned()
    }

    pub(super) fn parse(&mut self) -> Ex {
        let start = self.here();
        let mut left = self.level(0);
        while self.joined() == "catch" {
            self.expect("catch");
            if self.eat("{") {
                let arms = self.arms();
                left = self.ex(start, K::CatchArms(Box::new(left), arms));
                continue;
            }
            let name = self.word();
            let is_any = self.show(name.symbol) == "_";
            self.expect("=>");
            let body = self.parse();
            let kind = K::Catch(Box::new(left), (!is_any).then_some(name), Box::new(body));
            left = self.ex(start, kind);
        }
        left
    }

    /// The arms up to the closing bracket.
    fn arms(&mut self) -> Vec<ArmOf> {
        let mut arms = Vec::new();
        while !self.eat("}") {
            arms.push(self.arm());
        }
        arms
    }

    fn parse_in_head(&mut self) -> Ex {
        let before = std::mem::replace(&mut self.no_block, true);
        let ex = self.parse();
        self.no_block = before;
        ex
    }

    fn parse_inside(&mut self) -> Ex {
        let before = std::mem::replace(&mut self.no_block, false);
        let ex = self.parse();
        self.no_block = before;
        ex
    }

    fn level(&mut self, least: u8) -> Ex {
        let start = self.here();
        let mut left = self.prefixed();
        loop {
            let op = self.joined();
            let Some(own) = level(&op).filter(|own| *own >= least) else {
                return left;
            };
            self.expect(&op);
            if op == "is" {
                let pat = self.pattern();
                left = self.ex(start, K::Is(Box::new(left), pat));
                continue;
            }
            let right = Box::new(self.level(if op == "??" { 0 } else { own + 1 }));
            let first = Box::new(left);
            let kind = match op.as_str() {
                "??" => K::Logic(LogicOp::Coalesce, first, right),
                "||" => K::Logic(LogicOp::Or, first, right),
                "&&" => K::Logic(LogicOp::And, first, right),
                "in" => K::In(first, right),
                ".." => K::Range(first, right, true),
                "..<" => K::Range(first, right, false),
                _ => K::Binary(binary(&op), first, right),
            };
            left = self.ex(start, kind);
        }
    }

    fn prefixed(&mut self) -> Ex {
        let start = self.here();
        if self.eat("-") {
            let operand = Box::new(self.prefixed());
            return self.ex(start, K::Unary(UnaryOp::Neg, operand));
        }
        if self.eat("!") {
            let operand = Box::new(self.prefixed());
            return self.ex(start, K::Unary(UnaryOp::Not, operand));
        }
        if self.eat("throw") {
            let operand = Box::new(self.prefixed());
            return self.ex(start, K::Throw(operand));
        }
        let first = self.operand();
        self.suffixes(start, first)
    }

    fn suffixes(&mut self, start: usize, mut left: Ex) -> Ex {
        loop {
            let first = Box::new(left);
            let is_adjacent = self.here() == self.at;
            let next = self.joined();
            let kind = match next.as_str() {
                "." => {
                    self.expect(".");
                    K::Field(first, self.word())
                }
                "?." => {
                    self.expect("?.");
                    let from = self.here();
                    let receiver = Box::new(self.ex(first.at.0, K::Receiver));
                    let name = self.word();
                    let access = self.ex(from, K::Field(receiver, name));
                    let access = self.suffixes(from, access);
                    let whole = K::Safe(first, Box::new(access));
                    return self.ex(start, whole);
                }
                "!" if is_adjacent => {
                    self.expect("!");
                    K::NotNull(first)
                }
                "[" if is_adjacent => {
                    self.expect("[");
                    let at = self.parse_inside();
                    self.expect("]");
                    K::Index(first, Box::new(at))
                }
                "(" if is_adjacent => {
                    self.expect("(");
                    let mut args = Vec::new();
                    while !self.eat(")") {
                        args.push(self.argument());
                        self.eat(",");
                    }
                    if !self.no_block && self.joined() == "{" {
                        args.push((None, self.trailing()));
                    }
                    K::Call(first, args)
                }
                _ => return *first,
            };
            left = self.ex(start, kind);
        }
    }

    /// `name: value`, or a value.
    fn argument(&mut self) -> (Option<Name>, Ex) {
        let (tok, _, end) = token(&self.text, self.at);
        let is_label = tok == Tok::Word && self.text[end..].starts_with(": ");
        let label = is_label.then(|| {
            let name = self.word();
            self.expect(":");
            name
        });
        (label, self.parse_inside())
    }

    /// `{ x, y => … }` behind a call.
    fn trailing(&mut self) -> Ex {
        let start = self.here();
        let inner = self.here() + 1;
        let mut names = Vec::new();
        self.at = inner;
        while self.peek().0 == Tok::Word {
            names.push((self.word(), None));
            if !self.eat(",") {
                break;
            }
        }
        if names.is_empty() || !self.eat("=>") {
            names.clear();
            self.at = inner;
        }
        let block = self.statements(start);
        self.ex(start, K::Lambda(names, Box::new(block)))
    }

    fn operand(&mut self) -> Ex {
        let start = self.here();
        let (tok, text) = self.peek();
        match text.as_str() {
            "true" | "false" => {
                self.next();
                self.ex(start, K::Bool(text == "true"))
            }
            "null" => {
                self.next();
                self.ex(start, K::Null)
            }
            "if" => {
                self.next();
                let cond = Box::new(self.parse_in_head());
                let then = Box::new(self.block());
                let otherwise = self.eat("else").then(|| {
                    Box::new(if self.is_next("if") {
                        self.operand()
                    } else {
                        self.block()
                    })
                });
                self.ex(start, K::If(cond, then, otherwise))
            }
            "match" => {
                self.next();
                let subject = Box::new(self.parse_in_head());
                self.expect("{");
                let arms = self.arms();
                self.ex(start, K::Match(subject, arms))
            }
            "for" => {
                self.next();
                let mut names = vec![self.word()];
                while self.eat(",") {
                    names.push(self.word());
                }
                self.expect("in");
                let over = Box::new(self.parse_in_head());
                let body = Box::new(self.block());
                self.ex(start, K::For(names, over, body))
            }
            "." => {
                self.next();
                let name = self.word();
                self.ex(start, K::Case(name))
            }
            "(" => {
                if let Some(lambda) = self.lambda(start) {
                    return lambda;
                }
                self.next();
                let mut inner = self.parse_inside();
                self.expect(")");
                inner.at = (start, self.at);
                inner
            }
            "[" => self.list(start),
            "{" => self.record_or_block(start),
            _ => match tok {
                Tok::Number => {
                    self.next();
                    self.ex(start, K::Num(text))
                }
                Tok::Text => self.quoted(start, text),
                Tok::Word => {
                    let name = self.word();
                    if !self.no_block && self.joined() == "=>" {
                        self.expect("=>");
                        let body = Box::new(self.parse());
                        return self.ex(start, K::Lambda(vec![(name, None)], body));
                    }
                    self.ex(start, K::Name(name))
                }
                _ => self.fail("an expression"),
            },
        }
    }

    /// `(x: int, y) => …`
    fn lambda(&mut self, start: usize) -> Option<Ex> {
        let end = closing(&self.text, start);
        let (_, from, to) = token(&self.text, end);
        // Behind a guard the arrow is that of the arm.
        if self.no_block || &self.text[from..to] != "=>" {
            return None;
        }
        self.expect("(");
        let mut params = Vec::new();
        while !self.eat(")") {
            let name = self.word();
            let ty = self.eat(":").then(|| self.ty());
            params.push((name, ty));
            self.eat(",");
        }
        self.expect("=>");
        let body = Box::new(self.parse());
        Some(self.ex(start, K::Lambda(params, body)))
    }

    fn list(&mut self, start: usize) -> Ex {
        self.expect("[");
        if self.eat(":") {
            self.expect("]");
            return self.ex(start, K::Map(Vec::new()));
        }
        let (mut items, mut entries) = (Vec::new(), Vec::new());
        while !self.eat("]") {
            let item = self.parse_inside();
            if self.eat(":") {
                entries.push((item, self.parse_inside()));
            } else {
                items.push(item);
            }
            self.eat(",");
        }
        if entries.is_empty() {
            self.ex(start, K::List(items))
        } else {
            self.ex(start, K::Map(entries))
        }
    }

    fn record_or_block(&mut self, start: usize) -> Ex {
        let (tok, from, to) = token(&self.text, start + 1);
        let is_field = tok == Tok::Word && self.text[to..].starts_with(':');
        if !(is_field || ["...", "}"].contains(&&self.text[from..to])) {
            return self.block();
        }
        self.expect("{");
        let mut entries = Vec::new();
        while !self.eat("}") {
            if self.eat("...") {
                entries.push((None, self.parse_inside()));
            } else {
                let name = self.word();
                self.expect(":");
                entries.push((Some(name), self.parse_inside()));
            }
            self.eat(",");
        }
        self.ex(start, K::Record(entries))
    }

    fn quoted(&mut self, start: usize, text: String) -> Ex {
        let (_, _, end) = token(&self.text, self.at);
        if !text.starts_with('"') || !has_hole(&text) {
            self.at = end;
            return self.ex(start, K::Text(text));
        }
        let mut parts = Vec::new();
        let (mut from, mut at) = (start + 1, start + 1);
        while at < end - 1 {
            match self.text.as_bytes()[at] {
                b'\\' => at += 2,
                b'{' => {
                    if from < at {
                        parts.push(Part::Text((from, at)));
                    }
                    self.at = at + 1;
                    parts.push(Part::Hole(self.parse_inside()));
                    self.expect("}");
                    (from, at) = (self.at, self.at);
                }
                _ => at += 1,
            }
        }
        if from < end - 1 {
            parts.push(Part::Text((from, end - 1)));
        }
        self.at = end;
        self.ex(start, K::Template(parts))
    }

    fn arm(&mut self) -> ArmOf {
        let start = self.here();
        let pat = self.pattern();
        let guard = self.eat("if").then(|| self.parse_in_head());
        self.expect("=>");
        // The next arm can begin with a dot.
        let before = std::mem::replace(&mut self.in_arm, true);
        let body = self.parse_inside();
        self.in_arm = before;
        self.eat(",");
        ArmOf {
            at: (start, self.at),
            pat,
            guard,
            body,
        }
    }

    // ── Statements ─────────────────────────────────────────────────────────

    pub(super) fn block(&mut self) -> Ex {
        let start = self.here();
        self.expect("{");
        self.statements(start)
    }

    /// The statements of a block whose bracket is read.
    fn statements(&mut self, start: usize) -> Ex {
        let before = std::mem::replace(&mut self.no_block, false);
        let was_in_arm = std::mem::replace(&mut self.in_arm, false);
        let mut stmts = Vec::new();
        while !self.eat("}") {
            let start = self.here();
            let kind = self.statement();
            let at = (start, self.at);
            stmts.push(St { at, kind });
        }
        self.no_block = before;
        self.in_arm = was_in_arm;
        self.ex(start, K::Block(stmts))
    }

    fn statement(&mut self) -> S {
        match self.peek().1.as_str() {
            "let" => {
                self.next();
                let pat = self.pattern();
                let ty = self.eat(":").then(|| self.ty());
                self.expect("=");
                S::Let(pat, ty, self.parse())
            }
            "var" => {
                self.next();
                let name = self.word();
                let ty = self.eat(":").then(|| self.ty());
                self.expect("=");
                S::Var(name, ty, self.parse())
            }
            "while" => {
                self.next();
                let cond = self.parse_in_head();
                S::While(cond, self.block())
            }
            "return" => {
                self.next();
                let ends = self.joined().is_empty() || self.is_next("}");
                S::Return((!ends).then(|| self.parse()))
            }
            "break" => {
                self.next();
                S::Break
            }
            "continue" => {
                self.next();
                S::Continue
            }
            "require" => {
                self.next();
                let cond = self.parse_in_head();
                S::Require(cond, self.eat("else").then(|| self.parse()))
            }
            "defer" => {
                self.next();
                S::Defer(self.block())
            }
            "parallel" => {
                self.next();
                self.expect("{");
                let mut branches = Vec::new();
                while !self.eat("}") {
                    let start = self.here();
                    let pat = self.eat("let").then(|| {
                        let pat = self.pattern();
                        self.expect("=");
                        pat
                    });
                    let ex = self.parse();
                    branches.push(((start, self.at), pat, ex));
                }
                S::Parallel(branches)
            }
            _ => {
                let left = self.parse();
                match self.joined().as_str() {
                    "=" => {
                        self.expect("=");
                        S::Assign(left, None, self.parse())
                    }
                    op @ ("+=" | "-=" | "*=" | "/=" | "%=") => {
                        self.expect(op);
                        S::Assign(left, Some(binary(op)), self.parse())
                    }
                    _ => S::Ex(left),
                }
            }
        }
    }

    // ── Patterns ───────────────────────────────────────────────────────────

    pub(super) fn pattern(&mut self) -> Pt {
        let start = self.here();
        let first = self.pattern_alone();
        if self.joined() != "|" {
            return first;
        }
        let mut sides = vec![first];
        while self.eat("|") {
            sides.push(self.pattern_alone());
        }
        let at = (start, self.at);
        let kind = P::Or(sides);
        Pt { at, kind }
    }

    fn pattern_alone(&mut self) -> Pt {
        let start = self.here();
        let (tok, text) = self.peek();
        let kind = match text.as_str() {
            "_" => {
                self.next();
                P::Any
            }
            "null" => {
                self.next();
                P::Null
            }
            "true" | "false" => {
                self.next();
                P::Bool(text == "true")
            }
            "." => {
                self.next();
                let name = self.word();
                let is_adjacent = self.here() == self.at;
                let fields = if is_adjacent && self.eat("(") {
                    self.field_patterns(")")
                } else {
                    Vec::new()
                };
                P::Case(name, fields)
            }
            "{" => {
                self.next();
                P::Record(self.field_patterns("}"))
            }
            "[" => {
                self.next();
                let (mut items, mut rest) = (Vec::new(), None);
                while !self.eat("]") {
                    let from = self.here();
                    if self.eat("...") {
                        let is_named = self.peek().0 == Tok::Word;
                        let name = is_named.then(|| self.word());
                        rest = Some(((from, self.at), name));
                    } else {
                        items.push(self.pattern());
                    }
                    self.eat(",");
                }
                P::List(items, rest)
            }
            _ if tok == Tok::Number || text == "-" => {
                let low = self.signed_number();
                let is_whole = self.is_next("..");
                if is_whole || self.is_next("..<") {
                    self.next();
                    P::Range(low, self.signed_number(), is_whole)
                } else {
                    P::Num(low.0, low.1)
                }
            }
            _ if tok == Tok::Text => {
                self.next();
                P::Text(text)
            }
            _ => {
                let name = self.word();
                let is_adjacent = self.here() == self.at;
                if is_adjacent && self.eat("(") {
                    P::Error(name, self.field_patterns(")"))
                } else {
                    P::Name(name)
                }
            }
        };
        let at = (start, self.at);
        Pt { at, kind }
    }

    fn signed_number(&mut self) -> (bool, String) {
        let is_negative = self.eat("-");
        (is_negative, self.next().1)
    }

    fn field_patterns(&mut self, end: &str) -> Vec<(Name, Option<Pt>)> {
        let mut fields = Vec::new();
        while !self.eat(end) {
            let name = self.word();
            let pat = self.eat(":").then(|| self.pattern());
            fields.push((name, pat));
            self.eat(",");
        }
        fields
    }
}

fn has_hole(text: &str) -> bool {
    let mut is_escaped = false;
    text.chars().any(|c| {
        let is_hole = c == '{' && !is_escaped;
        is_escaped = c == '\\' && !is_escaped;
        is_hole
    })
}
