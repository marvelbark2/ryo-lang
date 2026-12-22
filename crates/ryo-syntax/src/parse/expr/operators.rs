//! Binary and prefix operators, by the levels of §3.10 (see the notes of the
//! parent module).

use ryo_base::codes;

use super::super::recover::{apart, report, stood_in};
use super::super::{Marker, Parser, pattern};
use super::suffix::suffixed;
use super::{Left, Read};
use crate::kinds::{SyntaxKind as K, TokenSet};
use crate::token::{LexContext, TokenSource};

/// The nodes of the binary operators, from the loosest level: 2 to 8 of
/// §3.10 are 0 to 6 here.
const NODES: [K; 7] = [
    K::COALESCE,
    K::OR_EXPR,
    K::AND_EXPR,
    K::COMPARE,
    K::RANGE,
    K::ADDITIVE,
    K::TERM,
];

/// The level that associates to the right.
const DEFAULT: usize = 0;
/// The two levels that do not chain.
const COMPARE: usize = 3;
const RANGE: usize = 4;

/// The level of the binary operator `op`, if it is one.
fn level(op: K) -> Option<usize> {
    Some(match op {
        K::QUESTION_QUESTION => DEFAULT,
        K::PIPE_PIPE => 1,
        K::AMP_AMP => 2,
        K::EQ_EQ | K::BANG_EQ | K::LT | K::LT_EQ | K::GT | K::GT_EQ | K::IN_KW | K::IS_KW => {
            COMPARE
        }
        K::DOT_DOT | K::DOT_DOT_LT => RANGE,
        K::PLUS | K::MINUS => 5,
        K::STAR | K::SLASH | K::PERCENT => 6,
        _ => return None,
    })
}

const PREFIX: TokenSet = TokenSet::new(&[K::MINUS, K::BANG, K::THROW_KW]);

/// The tokens an operand can begin with, after its prefix operators.
const OPERAND_FIRST: TokenSet = LITERAL_FIRST.union(TokenSet::new(&[
    K::IT_KW,
    K::SQL,
    K::SH,
    K::REGEX,
    K::CRON,
    K::SQL_START,
    K::SH_START,
    K::L_PAREN,
    K::IF_KW,
    K::MATCH_KW,
    K::TAG_START,
    K::FRAGMENT_START,
]));

/// The tokens a pattern can begin with.
const PATTERN_FIRST: TokenSet = LITERAL_FIRST.with(K::MINUS);

/// The tokens an operand and a pattern can both begin with.
const LITERAL_FIRST: TokenSet = TokenSet::new(&[
    K::LOWER,
    K::UPPER,
    K::UNDERSCORE,
    K::TRUE_KW,
    K::FALSE_KW,
    K::NULL_KW,
    K::INT,
    K::DECIMAL,
    K::FLOAT,
    K::DURATION,
    K::SIZE,
    K::STRING,
    K::RAW_STRING,
    K::STRING_START,
    K::DOT,
    K::L_BRACK,
    K::L_BRACE,
]);

/// The nodes that wait for their right operand, by level. A tighter level is
/// inside every looser one.
#[derive(Default)]
struct Open {
    /// For `??` this is the first of a chain, the outermost node.
    nodes: [Option<Marker>; NODES.len()],
    /// The other `??` of the chain, each inside the one before.
    defaults: Vec<Marker>,
    /// Whether the chain of comparisons, or of ranges, that is being read is
    /// reported already.
    told: [bool; NODES.len()],
}

impl Open {
    /// Completes the nodes from `level` on, innermost first, `left` being the
    /// right operand of the innermost; returns what they made.
    fn close<S: TokenSource>(&mut self, p: &mut Parser<S>, mut left: Left, level: usize) -> Left {
        for l in (level..NODES.len()).rev() {
            if l == DEFAULT {
                while let Some(m) = self.defaults.pop() {
                    left.leave(p);
                    left = Left::Done(m.complete(p, NODES[l]));
                }
            }
            if let Some(m) = self.nodes[l].take() {
                left.leave(p);
                left = Left::Done(m.complete(p, NODES[l]));
            }
        }
        left
    }
}

/// `coalesce` and all that binds more tightly (§3.6), from the operand that
/// begins at the marker `at`. If `begun`, its first token is consumed: a
/// `LOWER`, or a name the lexer rejected.
///
/// It leaves the context at [`LexContext::Code`], or at
/// [`LexContext::Operand`] where an operand is missing.
pub(super) fn binary<S: TokenSource>(
    p: &mut Parser<S>,
    at: Marker,
    begun: bool,
    head: bool,
) -> (Left, Read) {
    let (mut left, mut read) = operand(p, at, begun, head);
    if read != Read::Whole || level(p.current()).is_none() {
        return (left, read);
    }
    let mut open = Open::default();
    while read == Read::Whole {
        let op = p.current();
        let Some(l) = level(op) else { break };
        if matches!(left, Left::Pattern) && l > COMPARE {
            // Nothing that binds more tightly than `is` follows its pattern.
            break;
        }
        open.told[l + 1..].fill(false);
        if matches!(l, COMPARE | RANGE) && open.nodes[l].is_some() && !open.told[l] {
            open.told[l] = true;
            chained(p, op, head);
        }
        // `??` associates to the right: it closes no other one.
        left = open.close(p, left, l.max(DEFAULT + 1));
        let m = left.wrap(p);
        p.bump();
        if l == DEFAULT && open.nodes[l].is_some() {
            open.defaults.push(m);
        } else {
            open.nodes[l] = Some(m);
        }
        (left, read) = if op == K::IS_KW {
            (Left::Pattern, pattern::pattern(p, head))
        } else {
            let at = p.start();
            operand(p, at, false, head)
        };
        if read == Read::Nothing {
            read = Read::Part;
        }
    }
    (open.close(p, left, DEFAULT), read)
}

/// Reports the operator `op` here, the second of its level in a chain, if the
/// operand after it is there.
fn chained<S: TokenSource>(p: &mut Parser<S>, op: K, head: bool) {
    let follows = p.probe(|p| {
        p.bump();
        let first = if op == K::IS_KW {
            PATTERN_FIRST
        } else {
            p.set_context(LexContext::Operand);
            while !stood_in(p) && p.at_set(PREFIX) {
                p.bump();
            }
            OPERAND_FIRST
        };
        stood_in(p) || p.at_set(first) && !(head && p.at(K::L_BRACE))
    });
    if !follows {
        return;
    }
    if level(op) == Some(COMPARE) {
        let message = "comparisons do not chain: put one of them in parentheses, or join two \
                       with `&&`";
        report(p, codes::PEX0003, message);
    } else {
        report(
            p,
            codes::PEX0004,
            "a range has two ends, and is no end of another range",
        );
    }
}

/// `unary` (§3.6), from the marker `at`; `begun` as in [`binary`].
fn operand<S: TokenSource>(p: &mut Parser<S>, at: Marker, begun: bool, head: bool) -> (Left, Read) {
    let begun = begun || {
        p.set_context(LexContext::Operand);
        stood_in(p)
    };
    if !begun {
        apart(p);
        if p.at_set(PREFIX) {
            return prefixed(p, at, head);
        }
    }
    suffixed(p, at, begun, head)
}

/// A prefix operator, those after it, and their operand. A chain is a loop,
/// so it needs no level of nesting.
fn prefixed<S: TokenSource>(p: &mut Parser<S>, first: Marker, head: bool) -> (Left, Read) {
    let mut others = Vec::new();
    let (at, begun) = loop {
        p.bump();
        let at = p.start();
        if stood_in(p) {
            break (at, true);
        }
        apart(p);
        if !p.at_set(PREFIX) {
            break (at, false);
        }
        others.push(at);
    };
    let (left, read) = suffixed(p, at, begun, head);
    left.leave(p);
    while let Some(m) = others.pop() {
        m.complete(p, K::UNARY);
    }
    let node = first.complete(p, K::UNARY);
    let read = match read {
        Read::Whole => Read::Whole,
        _ => Read::Part,
    };
    (Left::Done(node), read)
}
