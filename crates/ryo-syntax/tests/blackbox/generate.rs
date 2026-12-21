//! Generated large inputs, kept as a compact stream of build steps over one
//! text so that inputs of several MiB cost little besides their text.
//!
//! A generated file repeats the declaration, type, statement, match and
//! component fixtures, and between them functions whose statements bind
//! expressions generated at random (deterministically, from a seed) and
//! printed with the parentheses §3.10 requires, so that the text is what a
//! reader of the grammar would write for that tree.

#![allow(dead_code)]

use ryo_syntax::SyntaxKind as K;
use ryo_syntax::tree::{GreenBuilder, GreenTree};

use super::fixtures;
use super::support::Elem;

/// One step of building a tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Opens a node.
    Start(K),
    /// Closes the innermost node.
    Finish,
    /// A token: its kind, the length of its gap and of its text.
    Tok(K, u32, u32),
}

/// A text and the steps that build its tree.
#[derive(Clone, Debug, Default)]
pub struct Stream {
    /// The text.
    pub text: String,
    /// The steps, in pre-order.
    pub steps: Vec<Step>,
}

impl Stream {
    /// Opens a node.
    pub fn start(&mut self, kind: K) {
        self.steps.push(Step::Start(kind));
    }

    /// Closes the innermost node.
    pub fn finish(&mut self) {
        self.steps.push(Step::Finish);
    }

    /// Adds a token.
    pub fn tok(&mut self, kind: K, gap: &str, text: &str) {
        self.text.push_str(gap);
        self.text.push_str(text);
        self.steps
            .push(Step::Tok(kind, gap.len() as u32, text.len() as u32));
    }

    /// Adds every element of `e`.
    pub fn push(&mut self, e: &Elem) {
        match e {
            Elem::Node(kind, cs) => {
                self.start(*kind);
                for c in cs {
                    self.push(c);
                }
                self.finish();
            }
            Elem::Tok { kind, gap, text } => self.tok(*kind, gap, text),
        }
    }

    /// The number of elements (nodes and tokens).
    pub fn elements(&self) -> usize {
        self.steps
            .iter()
            .filter(|s| !matches!(s, Step::Finish))
            .count()
    }

    /// Feeds the steps to `b`.
    pub fn feed(&self, b: &mut GreenBuilder) {
        let mut at = 0usize;
        for s in &self.steps {
            match *s {
                Step::Start(kind) => b.start_node(kind),
                Step::Finish => b.finish_node(),
                Step::Tok(kind, gap, len) => {
                    let (gap, len) = (gap as usize, len as usize);
                    b.token(
                        kind,
                        &self.text[at..at + gap],
                        &self.text[at + gap..at + gap + len],
                    );
                    at += gap + len;
                }
            }
        }
    }

    /// Builds the tree, with the exact size reserved when `reserve`.
    pub fn build(&self, reserve: bool) -> GreenTree {
        let mut b = if reserve {
            GreenBuilder::with_capacity(self.text.len(), self.elements())
        } else {
            GreenBuilder::new()
        };
        self.feed(&mut b);
        b.finish()
    }
}

/// A small deterministic generator (a 64-bit linear congruential one).
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    /// A generator from `seed`.
    pub fn new(seed: u64) -> Rng {
        Rng(seed ^ 0x9e37_79b9_7f4a_7c15)
    }

    /// A number below `n`.
    pub fn below(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % n
    }
}

/// An expression, as generated.
#[derive(Clone, Debug)]
enum Ex {
    Name(String),
    Int(u64),
    Bin(K, Box<Ex>, Box<Ex>),
    Neg(Box<Ex>),
    Call(String, Vec<Ex>),
    Field(Box<Ex>, String),
}

const NAMES: &[&str] = &[
    "total", "count", "price", "user_id", "limit", "offset", "rate", "items", "a", "b", "amount",
    "tax",
];
const FUNCS: &[&str] = &["round", "max", "min", "clamp", "lookup", "len"];
const FIELDS: &[&str] = &["value", "count", "total", "id"];

/// The binding power and node kind of a binary operator (§3.10).
fn level(op: K) -> (u8, K) {
    match op {
        K::PIPE_PIPE => (3, K::OR_EXPR),
        K::AMP_AMP => (4, K::AND_EXPR),
        K::EQ_EQ | K::LT => (5, K::COMPARE),
        K::PLUS | K::MINUS => (7, K::ADDITIVE),
        K::STAR | K::SLASH | K::PERCENT => (8, K::TERM),
        _ => unreachable!("not a generated operator"),
    }
}

fn binding_power(e: &Ex) -> u8 {
    match e {
        Ex::Bin(op, ..) => level(*op).0,
        Ex::Neg(_) => 9,
        _ => 10,
    }
}

fn gen_ex(rng: &mut Rng, depth: u32) -> Ex {
    if depth == 0 || rng.below(4) == 0 {
        return match rng.below(5) {
            0 => Ex::Int(rng.below(1000)),
            1 => Ex::Field(
                Box::new(Ex::Name(
                    NAMES[rng.below(NAMES.len() as u64) as usize].into(),
                )),
                FIELDS[rng.below(FIELDS.len() as u64) as usize].into(),
            ),
            _ => Ex::Name(NAMES[rng.below(NAMES.len() as u64) as usize].into()),
        };
    }
    match rng.below(10) {
        0 => Ex::Neg(Box::new(gen_ex(rng, depth - 1))),
        1 => {
            let args = (0..rng.below(3) + 1)
                .map(|_| gen_ex(rng, depth - 1))
                .collect();
            Ex::Call(FUNCS[rng.below(FUNCS.len() as u64) as usize].into(), args)
        }
        _ => {
            let ops = [
                K::PLUS,
                K::MINUS,
                K::STAR,
                K::SLASH,
                K::PERCENT,
                K::PLUS,
                K::STAR,
                K::EQ_EQ,
                K::LT,
                K::AMP_AMP,
                K::PIPE_PIPE,
            ];
            let op = ops[rng.below(ops.len() as u64) as usize];
            Ex::Bin(
                op,
                Box::new(gen_ex(rng, depth - 1)),
                Box::new(gen_ex(rng, depth - 1)),
            )
        }
    }
}

/// The tree of `e`, with `gap` before its first token; parenthesised when
/// `paren`.
fn ex_elem(e: &Ex, gap: &str, paren: bool, sp: &str) -> Elem {
    let tok = |kind: K, gap: &str, text: &str| Elem::Tok {
        kind,
        gap: gap.into(),
        text: text.into(),
    };
    if paren {
        return Elem::Node(
            K::PRIMARY,
            vec![
                tok(K::L_PAREN, gap, "("),
                ex_elem(e, "", false, sp),
                tok(K::R_PAREN, "", ")"),
            ],
        );
    }
    match e {
        Ex::Name(s) => tok(K::LOWER, gap, s),
        Ex::Int(v) => tok(K::INT, gap, &v.to_string()),
        Ex::Bin(op, l, r) => {
            let (bp, kind) = level(*op);
            let chains = !matches!(op, K::EQ_EQ | K::LT);
            let lp = binding_power(l) < bp || (!chains && binding_power(l) == bp);
            let rp = binding_power(r) <= bp;
            Elem::Node(
                kind,
                vec![
                    ex_elem(l, gap, lp, sp),
                    tok(*op, sp, op.fixed_text().expect("operator text")),
                    ex_elem(r, sp, rp, sp),
                ],
            )
        }
        Ex::Neg(inner) => Elem::Node(
            K::UNARY,
            vec![
                tok(K::MINUS, gap, "-"),
                ex_elem(inner, "", binding_power(inner) < 9, sp),
            ],
        ),
        Ex::Call(f, args) => {
            let mut cs = vec![tok(K::L_PAREN, "", "(")];
            for (i, a) in args.iter().enumerate() {
                if i > 0 {
                    cs.push(tok(K::COMMA, "", ","));
                }
                cs.push(ex_elem(a, if i == 0 { "" } else { sp }, false, sp));
            }
            cs.push(tok(K::R_PAREN, "", ")"));
            Elem::Node(
                K::POSTFIX,
                vec![tok(K::LOWER, gap, f), Elem::Node(K::CALL_ARGS, cs)],
            )
        }
        Ex::Field(base, name) => Elem::Node(
            K::POSTFIX,
            vec![
                ex_elem(base, gap, false, sp),
                tok(K::DOT, "", "."),
                tok(K::LOWER, "", name),
            ],
        ),
    }
}

/// A generated function: `fn calc_N(a: int, b: int) -> int { let … }`.
fn gen_fn(rng: &mut Rng, index: usize, dense: bool) -> Elem {
    let (sp, indent) = if dense { ("", "") } else { (" ", "    ") };
    let tok = |kind: K, gap: &str, text: &str| Elem::Tok {
        kind,
        gap: gap.into(),
        text: text.into(),
    };
    let param = |name: &str, gap: &str| {
        Elem::Node(
            K::PARAM,
            vec![
                tok(K::LOWER, gap, name),
                tok(K::COLON, "", ":"),
                tok(K::LOWER, " ", "int"),
            ],
        )
    };
    let mut body = vec![tok(K::L_BRACE, " ", "{")];
    let lines = rng.below(6) + 2;
    for i in 0..lines {
        let e = gen_ex(rng, 4);
        body.push(Elem::Node(
            K::LET_STMT,
            vec![
                tok(
                    K::LET_KW,
                    &if i == 0 {
                        format!("\n{indent}")
                    } else {
                        indent.to_owned()
                    },
                    "let",
                ),
                tok(K::LOWER, " ", &format!("v{i}")),
                tok(K::EQ, sp, "="),
                ex_elem(&e, sp, false, sp),
            ],
        ));
        body.push(tok(K::NEWLINE, "", "\n"));
    }
    body.push(Elem::Node(
        K::RETURN_STMT,
        vec![
            tok(K::RETURN_KW, indent, "return"),
            tok(K::LOWER, " ", &format!("v{}", lines - 1)),
        ],
    ));
    body.push(tok(K::NEWLINE, "", "\n"));
    body.push(tok(K::R_BRACE, "", "}"));
    let comment = if index.is_multiple_of(3) {
        "\n// A generated function.\n"
    } else {
        "\n"
    };
    Elem::Node(
        K::ITEM,
        vec![Elem::Node(
            K::FN_DECL,
            vec![
                tok(K::FN_KW, comment, "fn"),
                tok(K::LOWER, " ", &format!("calc_{index}")),
                tok(K::L_PAREN, "", "("),
                Elem::Node(
                    K::PARAMS,
                    vec![param("a", ""), tok(K::COMMA, "", ","), param("b", " ")],
                ),
                tok(K::R_PAREN, "", ")"),
                tok(K::THIN_ARROW, " ", "->"),
                tok(K::LOWER, " ", "int"),
                Elem::Node(K::BLOCK, body),
            ],
        )],
    )
}

/// The children of a fixture's `PROGRAM`, without its `EOF`.
fn program_children(e: &Elem) -> &[Elem] {
    let Elem::Node(K::PROGRAM, cs) = e else {
        panic!("a fixture's root is a PROGRAM")
    };
    &cs[..cs.len() - 1]
}

/// A generated file of at least `target` bytes (at most about 8 KiB more).
pub fn generate(target: usize, seed: u64) -> Stream {
    generate_with(target, seed, false)
}

/// Generated functions only, written densely: no spaces around operators
/// and no indentation, so that tokens are short and gaps empty. The worst
/// realistic case for the size of a tree against its text.
pub fn generate_dense(target: usize, seed: u64) -> Stream {
    let mut rng = Rng::new(seed);
    let mut s = Stream::default();
    s.start(K::PROGRAM);
    let mut index = 0usize;
    while s.text.len() < target {
        s.push(&gen_fn(&mut rng, index, true));
        s.tok(K::NEWLINE, "", "\n");
        index += 1;
    }
    s.tok(K::EOF, "", "");
    s.finish();
    s
}

fn generate_with(target: usize, seed: u64, dense: bool) -> Stream {
    let mut rng = Rng::new(seed);
    let parts: Vec<Elem> = fixtures::declarations()
        .into_iter()
        .chain([
            fixtures::types(),
            fixtures::statements(),
            fixtures::matching(),
            fixtures::component(),
        ])
        .map(|f| f.elem())
        .collect();
    let mut s = Stream::default();
    s.start(K::PROGRAM);
    let mut index = 0usize;
    while s.text.len() < target {
        for p in &parts {
            for c in program_children(p) {
                s.push(c);
            }
            for _ in 0..4 {
                s.push(&gen_fn(&mut rng, index, dense));
                s.tok(K::NEWLINE, "", "\n");
                index += 1;
            }
            if s.text.len() >= target {
                break;
            }
        }
    }
    s.tok(K::EOF, "", "");
    s.finish();
    s
}
