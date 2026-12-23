//! What the formatter knows of the grammar: which tokens stand beside each
//! other without a space, which brackets hold which lists, and where the
//! operators and suffixes are that a long expression breaks at. All are
//! functions of a token's kind and the node it is a child of.

use super::doc::Shape;
use crate::kinds::SyntaxKind as K;

/// What separates the entries of a pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Sep {
    /// Nothing: it holds one thing.
    None,
    /// `,`, and after the last entry too if `last`.
    Comma { last: bool },
    /// `isep` (§3.3).
    Isep,
    /// `seps` (§3.2).
    Seps,
}

/// The pair that a bracket opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PairKind {
    pub(super) shape: Shape,
    pub(super) sep: Sep,
}

impl PairKind {
    const fn bracket(sep: Sep) -> PairKind {
        PairKind {
            shape: Shape::Bracket { call: false },
            sep,
        }
    }

    const fn brace(sep: Sep) -> PairKind {
        PairKind {
            shape: Shape::Brace,
            sep,
        }
    }
}

/// The pair that a token of `kind` opens as a child of a node of kind
/// `parent`, if it opens one.
pub(super) fn opens(kind: K, parent: K) -> Option<PairKind> {
    const LIST: Sep = Sep::Comma { last: true };
    const STRICT: Sep = Sep::Comma { last: false };
    Some(match kind {
        K::L_PAREN => match parent {
            K::CALL_ARGS => PairKind {
                shape: Shape::Bracket { call: true },
                sep: LIST,
            },
            K::INDEX_DECL | K::UNIQUE_DECL | K::REFINEMENT | K::FN_TYPE => {
                PairKind::bracket(STRICT)
            }
            K::ON_DECL | K::TYPE_ATOM | K::PRIMARY => PairKind::bracket(Sep::None),
            _ => PairKind::bracket(LIST),
        },
        K::L_BRACK => match parent {
            K::LIST_LIT | K::MAP_LIT => PairKind::bracket(LIST),
            K::BINDING | K::ALT => PairKind::bracket(STRICT),
            _ => PairKind::bracket(Sep::None),
        },
        K::L_BRACE => match parent {
            K::HOLE => PairKind {
                shape: Shape::Hole,
                sep: Sep::None,
            },
            K::BINDING | K::ALT => PairKind::brace(LIST),
            K::BLOCK | K::TRAILING_BLOCK | K::GROUP_DECL | K::CLIENT_DECL => {
                PairKind::brace(Sep::Seps)
            }
            _ => PairKind::brace(Sep::Isep),
        },
        K::DOT_L_BRACE => match parent {
            K::USE_DECL => PairKind::brace(LIST),
            _ => PairKind::brace(Sep::Isep),
        },
        _ => return None,
    })
}

/// Whether a pair opened in a node of kind `parent` holds arms: a `.` that is
/// the first token of a line begins the next one there (§2.9 clause 3).
pub(super) fn holds_arms(parent: K) -> bool {
    matches!(parent, K::MATCH_EXPR | K::HANDLER)
}

/// Whether a `,` that is a child of a node of kind `parent` separates the
/// entries of the pair around it. The others stand inside an entry.
pub(super) fn separates(parent: K) -> bool {
    !matches!(
        parent,
        K::TYPE_ARGS | K::TYPE_PARAMS | K::BLOCK_PARAMS | K::FOR_STMT
    )
}

/// Whether the entries of a node of this kind are separated by `isep`, where
/// a line end can stand for each `,` (§3.3).
pub(super) fn is_isep(parent: K) -> bool {
    matches!(
        parent,
        K::RECORD_BODY
            | K::ENUM_DECL
            | K::TABLE_DECL
            | K::RECORD_TYPE
            | K::TYPE_PROJ
            | K::HANDLER
            | K::MATCH_EXPR
            | K::PROJECTION
            | K::RECORD_LIT
    )
}

/// Whether the list that is a node of this kind may end with a `,`; of the
/// bindings, that in braces.
pub(super) fn may_end_with_comma(parent: K) -> bool {
    matches!(
        parent,
        K::USE_DECL
            | K::PARAMS
            | K::ROUTE_PARAMS
            | K::BINDING
            | K::LAMBDA_HEAD
            | K::CALL_ARGS
            | K::LIST_LIT
            | K::MAP_LIT
            | K::ALT
            | K::PAT_FIELDS
    )
}

/// Whether operators of nodes of this kind are broken at together.
pub(super) fn has_operators(kind: K) -> bool {
    matches!(
        kind,
        K::COALESCE | K::OR_EXPR | K::AND_EXPR | K::COMPARE | K::RANGE | K::ADDITIVE | K::TERM
    )
}

/// Whether a line can end before a token of `kind`, a child of an operator's
/// node or of a `require`, when the operands around it are broken.
pub(super) fn breaks_before(kind: K, parent: K) -> bool {
    match kind {
        K::QUESTION_QUESTION | K::PIPE_PIPE | K::AMP_AMP => has_operators(parent),
        K::ELSE_KW => matches!(parent, K::REQUIRE_STMT | K::INVARIANT),
        _ => false,
    }
}

/// Whether a line can end after a token of `kind`, a child of an operator's
/// node: every other operator of two operands.
pub(super) fn breaks_after(kind: K, parent: K) -> bool {
    match parent {
        K::COMPARE => matches!(
            kind,
            K::EQ_EQ | K::BANG_EQ | K::LT | K::LT_EQ | K::GT | K::GT_EQ | K::IN_KW | K::IS_KW
        ),
        K::RANGE => matches!(kind, K::DOT_DOT | K::DOT_DOT_LT),
        K::ADDITIVE => matches!(kind, K::PLUS | K::MINUS),
        K::TERM => matches!(kind, K::STAR | K::SLASH | K::PERCENT),
        _ => false,
    }
}

/// Whether `kind` is a suffix that a chain can break before, once it follows
/// a call or a projection; `parent` is the node it is a child of.
pub(super) fn is_suffix(kind: K, parent: K) -> bool {
    match kind {
        K::DOT | K::QUESTION_DOT => matches!(parent, K::POSTFIX | K::PROJ_ENTRY),
        K::DOT_L_BRACE => parent == K::PROJECTION,
        _ => false,
    }
}

/// Whether `<` or `>` here is a bracket and no comparison.
pub(super) fn is_angle(kind: K, parent: K) -> bool {
    matches!(kind, K::LT | K::GT) && matches!(parent, K::TYPE_ARGS | K::TYPE_PARAMS)
}

/// Whether nothing stands between a token of `kind`, a child of a node of
/// kind `parent`, and the token before it.
pub(super) fn is_tight_before(kind: K, parent: K) -> bool {
    match kind {
        K::COMMA
        | K::COLON
        | K::QUESTION
        | K::QUESTION_DOT
        | K::DOT_DOT
        | K::DOT_DOT_LT
        | K::DOT_L_BRACE
        | K::R_PAREN
        | K::R_BRACK
        | K::TAG_END => true,
        K::DOT => !matches!(parent, K::PRIMARY | K::ALT),
        K::L_PAREN => !matches!(
            parent,
            K::PRIMARY | K::LAMBDA_HEAD | K::FN_TYPE | K::TYPE_ATOM | K::ROUTE_DECL | K::ON_DECL
        ),
        K::L_BRACK => matches!(parent, K::POSTFIX | K::PLACE),
        K::EQ => parent == K::ATTRIBUTE,
        K::LT | K::GT => is_angle(kind, parent),
        _ => false,
    }
}

/// Whether nothing stands between a token of `kind`, a child of a node of
/// kind `parent`, and the token after it.
pub(super) fn is_tight_after(kind: K, parent: K) -> bool {
    match kind {
        K::L_PAREN
        | K::L_BRACK
        | K::DOT
        | K::QUESTION_DOT
        | K::DOT_DOT
        | K::DOT_DOT_LT
        | K::DOT_DOT_DOT
        | K::BANG
        | K::TAG_START
        | K::END_TAG_START => true,
        K::MINUS => matches!(parent, K::UNARY | K::BOUND | K::PAT_LITERAL | K::PAT_RANGE),
        K::LT => is_angle(kind, parent),
        K::EQ => parent == K::ATTRIBUTE,
        K::L_BRACE => parent == K::HOLE,
        _ => false,
    }
}

/// Whether the tokens `before` and `kind` would be read as another token if
/// nothing stood between them (§2.8): `? .{` and `.. <` and `.. .`.
pub(super) fn would_join(before: K, kind: K) -> bool {
    match before {
        K::QUESTION => kind == K::DOT_L_BRACE,
        K::DOT_DOT => matches!(kind, K::DOT | K::TAG_START | K::FRAGMENT_START),
        _ => false,
    }
}

/// Whether a block that is a child of a node of kind `owner` belongs to a
/// header, and is no expression.
fn has_block(owner: K) -> bool {
    matches!(
        owner,
        K::FN_DECL
            | K::ROUTE_DECL
            | K::CONTEXT_DECL
            | K::JOB_DECL
            | K::ON_DECL
            | K::TEST_DECL
            | K::FOR_STMT
            | K::WHILE_STMT
            | K::PARALLEL_STMT
            | K::IF_EXPR
    )
}

/// Whether the braces of a node of kind `parent`, a child of one of kind
/// `owner`, could hold a block as well as a record by where they stand, for an
/// operand is expected there: then what they begin with decides (§3.9(1)(f)).
pub(super) fn is_block_or_record(parent: K, owner: K) -> bool {
    match parent {
        K::BLOCK => !has_block(owner),
        K::RECORD_LIT => owner != K::OPTIONS,
        _ => false,
    }
}

/// Whether the `{`, `else` or `catch` here stands where the entry it is in
/// begins, if a comment ended the line before it: a block of its header, or
/// what follows a block. `owner` is the node that `parent` is a child of.
pub(super) fn stands_out(kind: K, parent: K, owner: K, before: K) -> bool {
    match kind {
        K::L_BRACE => match parent {
            K::BLOCK => has_block(owner),
            _ => matches!(
                parent,
                K::RECORD_BODY
                    | K::ENUM_DECL
                    | K::TABLE_DECL
                    | K::GROUP_DECL
                    | K::CLIENT_DECL
                    | K::MATCH_EXPR
                    | K::HANDLER
                    | K::TRAILING_BLOCK
            ),
        },
        K::ELSE_KW => parent == K::IF_EXPR,
        K::CATCH_KW => before == K::R_BRACE,
        _ => false,
    }
}
