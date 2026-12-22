//! Skeleton only: what stands for a part of the grammar whose task has not
//! landed. The commit that merges T-FE-03, T-FE-04 and T-FE-05 deletes this
//! file, so a function that still needs it does not compile.
//!
//! [`unlanded`] is not a grammar. It reports that there is none, always, and
//! keeps the tokens of the production it stands for in one `ERROR` node: no
//! token more and none fewer in a well-formed text, so that the caller goes
//! on where it will once the production is parsed, and can be tested before
//! that. How far a production reaches is told by its tokens alone, and
//! roughly: in a malformed text it may be cut elsewhere than the grammar
//! will cut it.

use ryo_base::codes;

use super::{apart, closes_below, context_after, expected, name, report, stood_in};
use crate::ast::{AstElement, Label};
use crate::kinds::{SyntaxKind as K, TokenSet, WordClass};
use crate::parse::Parser;
use crate::token::{LexContext, TokenSource};

/// How the message of [`unlanded`] begins, by which tests tell its reports
/// from those of the grammar.
pub const UNLANDED: &str = "this build has no grammar yet for ";

/// A production that one task parses and others call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Missing {
    /// `item` (T-FE-03).
    Item,
    /// `type` (T-FE-03).
    Type,
    /// `type_name` or `qual_upper` (T-FE-03).
    TypeName,
    /// `expr` (T-FE-04).
    Expr,
    /// `coalesce` (T-FE-04).
    Coalesce,
    /// `record_lit` (T-FE-04).
    Record,
    /// A string, `sql` or `sh` literal with holes (T-FE-04).
    Template,
    /// `block` (T-FE-04).
    Block,
    /// `for_stmt` (T-FE-04).
    For,
    /// `require_stmt` (T-FE-04).
    Require,
    /// `markup` (T-FE-05).
    Markup,
}

impl Missing {
    /// The production, for the message.
    fn what(self) -> &'static str {
        match self {
            Missing::Item => "a declaration",
            Missing::Type => "a type",
            Missing::TypeName => "a type's name",
            Missing::Expr | Missing::Coalesce => "an expression",
            Missing::Record => "a record",
            Missing::Template => "a string with holes",
            Missing::Block => "a block",
            Missing::For => "a `for`",
            Missing::Require => "a `require`",
            Missing::Markup => "markup",
        }
    }

    /// The context in which its first token is read, and the tokens it can
    /// begin with.
    fn first(self) -> (LexContext, TokenSet) {
        match self {
            Missing::Item | Missing::Expr | Missing::Coalesce => (LexContext::Operand, EXPR_FIRST),
            Missing::Type => (
                LexContext::Type,
                TokenSet::new(&[K::LOWER, K::UPPER, K::L_BRACK, K::L_BRACE, K::L_PAREN]),
            ),
            Missing::TypeName => (LexContext::Code, TokenSet::new(&[K::LOWER, K::UPPER])),
            Missing::Record | Missing::Block => (LexContext::Code, TokenSet::new(&[K::L_BRACE])),
            Missing::Template => (
                LexContext::Code,
                TokenSet::new(&[K::STRING_START, K::SQL_START, K::SH_START]),
            ),
            Missing::For => (LexContext::Code, TokenSet::new(&[K::FOR_KW])),
            Missing::Require => (LexContext::Code, TokenSet::new(&[K::REQUIRE_KW])),
            Missing::Markup => (
                LexContext::Operand,
                TokenSet::new(&[K::TAG_START, K::FRAGMENT_START]),
            ),
        }
    }
}

/// The tokens an expression can begin with.
const EXPR_FIRST: TokenSet = TokenSet::new(&[
    K::LOWER,
    K::UPPER,
    K::UNDERSCORE,
    K::IT_KW,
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
    K::SQL,
    K::SH,
    K::REGEX,
    K::CRON,
    K::STRING_START,
    K::SQL_START,
    K::SH_START,
    K::MINUS,
    K::BANG,
    K::THROW_KW,
    K::DOT,
    K::L_PAREN,
    K::L_BRACK,
    K::L_BRACE,
    K::IF_KW,
    K::MATCH_KW,
    K::TAG_START,
    K::FRAGMENT_START,
]);

/// Stands for a grammar function whose task has not landed, and keeps the
/// laws of one (see the documentation of [`super`]). Where the production
/// cannot begin, that is reported by the rule the function will report it
/// by, and a rejected name that stands for its first token is taken as one
/// ([`stood_in`]). What is wrong further on only the function will tell.
pub fn unlanded<S: TokenSource>(p: &mut Parser<S>, production: Missing) -> bool {
    let (ctx, first) = production.first();
    let outer = p.set_context(ctx);
    let mut walk = Walk {
        base: p.brackets.len(),
        operand: false,
        last: K::NEWLINE,
        angles: 0,
        ifs: 0,
        branch: false,
    };
    let of_names = matches!(
        production,
        Missing::Type | Missing::TypeName | Missing::Expr | Missing::Coalesce
    );
    if of_names && stood_in(p) {
        walk.operand = true;
        if ctx == LexContext::Operand {
            p.set_context(LexContext::Code);
        }
        if !walk.clone().goes_on(p, production) {
            p.set_context(outer);
            return true;
        }
    } else if production != Missing::Item && !p.at_set(first) {
        let consumed = absent(p, production);
        p.set_context(outer);
        return consumed;
    } else if matches!(production, Missing::Expr | Missing::Coalesce) {
        apart(p);
    }
    p.error_with(codes::PAR0001, format!("{UNLANDED}{}", production.what()));
    let m = p.start();
    // An abandoned marker before the tokens keeps this node from counting as
    // skipped text, after which `report` is silent: what is wrong after the
    // production is the caller's to report, now as later.
    let gone = p.start();
    match production {
        Missing::Item => walk.rest_of_line(p),
        Missing::Type => walk.through(p, Walk::continues_type),
        Missing::TypeName => walk.dotted_name(p),
        Missing::Expr => walk.through(p, Walk::continues_expr),
        Missing::Coalesce => walk.through(p, Walk::continues_coalesce),
        Missing::Record | Missing::Template | Missing::Block | Missing::Markup => walk.group(p),
        Missing::For => {
            // `for a, b in`, its head, and its block.
            while !matches!(p.current(), K::IN_KW | K::L_BRACE) && walk.can_bump(p) {
                walk.bump(p);
            }
            if p.at(K::IN_KW) {
                walk.bump(p);
                walk.operand = false;
                walk.through(p, Walk::continues_head);
            }
            if p.at(K::L_BRACE) {
                walk.group(p);
            }
        }
        Missing::Require => {
            walk.bump(p);
            walk.operand = false;
            walk.through(p, Walk::continues_expr);
            if p.at(K::ELSE_KW) {
                walk.bump(p);
                walk.operand = false;
                walk.through(p, Walk::continues_expr);
            }
        }
    }
    gone.abandon(p);
    m.complete(p, K::ERROR);
    p.set_context(outer);
    true
}

/// Reports a production that cannot begin at the current token. Returns
/// whether that token was taken for its name.
fn absent<S: TokenSource>(p: &mut Parser<S>, production: Missing) -> bool {
    let k = p.current();
    let word = k == K::UNDERSCORE || k.word_class() == Some(WordClass::Reserved);
    match production {
        Missing::Type | Missing::TypeName if word => return name(p, K::UPPER),
        Missing::Expr | Missing::Coalesce if k == K::LT => {
            report(p, codes::PEX0001, "this `<` begins no markup");
        }
        _ => expected(p, production.what()),
    }
    false
}

/// A walk over the tokens of a production.
#[derive(Clone)]
struct Walk {
    /// How many brackets were open where it began.
    base: usize,
    /// Whether the tokens so far end in a complete operand or type.
    operand: bool,
    /// The token consumed last.
    last: K,
    /// The `<` of type arguments still open.
    angles: u32,
    /// The `if`s that an `else` can still follow.
    ifs: u32,
    /// Whether the current token is an `else` that is a part of an `if`: one
    /// directly after a block, with a `{` or an `if` after it. Any other is
    /// the caller's (§3.3, §3.5).
    branch: bool,
}

impl Walk {
    /// Whether the current token can belong to the production at all.
    fn can_bump<S: TokenSource>(&self, p: &mut Parser<S>) -> bool {
        let k = p.current();
        !matches!(
            k,
            K::EOF | K::NEWLINE | K::SEMICOLON | K::R_PAREN | K::R_BRACK | K::R_BRACE
        ) && !closes_below(p, k, self.base)
    }

    /// Consumes a token, and with an opening bracket all that it holds.
    fn bump<S: TokenSource>(&mut self, p: &mut Parser<S>) {
        let ty = p.context() == LexContext::Type;
        let mut k = p.current();
        p.bump();
        while p.brackets.len() > self.base {
            p.set_context(context_after(k));
            k = p.current();
            if k == K::EOF || closes_below(p, k, self.base) {
                break;
            }
            p.bump();
        }
        // After `.` and `?.` any word is a member's name.
        let member = matches!(self.last, K::DOT | K::QUESTION_DOT);
        self.operand = member
            || context_after(k) == LexContext::Code
            || ty && matches!(k, K::GT | K::QUESTION);
        p.set_context(match (ty, self.operand) {
            (true, _) => LexContext::Type,
            (false, true) => LexContext::Code,
            (false, false) => LexContext::Operand,
        });
        self.last = if member { K::LOWER } else { k };
    }

    /// Consumes the first token, and with it all that its bracket holds.
    fn group<S: TokenSource>(&mut self, p: &mut Parser<S>) {
        self.bump(p);
    }

    /// Whether the production goes on after a name that stood in for its
    /// first token.
    fn goes_on<S: TokenSource>(&mut self, p: &mut Parser<S>, production: Missing) -> bool {
        let k = p.current();
        self.can_bump(p)
            && match production {
                Missing::TypeName => k == K::DOT,
                Missing::Type => self.continues_type(k),
                Missing::Coalesce => self.continues_coalesce(k),
                _ => self.continues_expr(k),
            }
    }

    /// Consumes tokens while an operand is still missing or `continues` says
    /// that the token after one goes on.
    fn through<S: TokenSource>(&mut self, p: &mut Parser<S>, continues: fn(&mut Walk, K) -> bool) {
        loop {
            let k = p.current();
            self.branch = k == K::ELSE_KW
                && self.last == K::R_BRACE
                && p.probe(|p| {
                    p.bump();
                    matches!(p.current(), K::L_BRACE | K::IF_KW)
                });
            if !self.can_bump(p) || !continues(self, k) {
                return;
            }
            self.bump(p);
        }
    }

    fn continues_type(&mut self, k: K) -> bool {
        match k {
            K::LT => self.angles += 1,
            K::GT if self.angles > 0 => self.angles -= 1,
            K::GT | K::EQ | K::FAT_ARROW => return false,
            K::COMMA => return self.angles > 0,
            K::L_PAREN | K::DOT_L_BRACE | K::QUESTION | K::THIN_ARROW | K::DOT => {}
            _ => return !self.operand,
        }
        true
    }

    fn continues_expr(&mut self, k: K) -> bool {
        matches!(k, K::CATCH_KW | K::FAT_ARROW) && self.operand || self.continues_coalesce(k)
    }

    fn continues_coalesce(&mut self, k: K) -> bool {
        // After `.` and `?.` any word is a member's name.
        if matches!(self.last, K::DOT | K::QUESTION_DOT)
            && (k == K::UPPER || Label::can_cast_kind(k))
        {
            return true;
        }
        match k {
            K::COMMA | K::COLON | K::EQ | K::CATCH_KW | K::FAT_ARROW => false,
            K::ELSE_KW => {
                let open = self.branch && self.ifs > 0;
                self.ifs = self.ifs.saturating_sub(1);
                open
            }
            K::IF_KW if !self.operand => {
                self.ifs += 1;
                true
            }
            K::L_PAREN | K::L_BRACK | K::L_BRACE | K::DOT_L_BRACE => true,
            _ => !self.operand || OPERATORS.contains(k),
        }
    }

    fn continues_head(&mut self, k: K) -> bool {
        k != K::L_BRACE && self.continues_expr(k)
    }

    fn dotted_name<S: TokenSource>(&mut self, p: &mut Parser<S>) {
        let mut dotted = false;
        while p.at(K::DOT) || p.at(K::LOWER) {
            if p.at(K::LOWER) && dotted && !p.probe(|p| p.eat(K::LOWER) && p.at(K::DOT)) {
                break;
            }
            self.bump(p);
            if !p.at(K::DOT) && self.last != K::DOT {
                return;
            }
            dotted = true;
        }
        // What stands after a `.` is the name itself, whatever it is.
        if p.at(K::UPPER) {
            self.bump(p);
        } else {
            name(p, K::UPPER);
        }
    }

    fn rest_of_line<S: TokenSource>(&mut self, p: &mut Parser<S>) {
        while !matches!(p.current(), K::EOF | K::NEWLINE | K::SEMICOLON) {
            self.bump(p);
        }
    }
}

/// The operators that go on after an operand.
const OPERATORS: TokenSet = TokenSet::new(&[
    K::PLUS,
    K::MINUS,
    K::STAR,
    K::SLASH,
    K::PERCENT,
    K::EQ_EQ,
    K::BANG_EQ,
    K::LT,
    K::LT_EQ,
    K::GT,
    K::GT_EQ,
    K::AMP_AMP,
    K::PIPE_PIPE,
    K::QUESTION_QUESTION,
    K::DOT_DOT,
    K::DOT_DOT_LT,
    K::IN_KW,
    K::IS_KW,
    K::PIPE,
    K::DOT,
    K::QUESTION_DOT,
]);
