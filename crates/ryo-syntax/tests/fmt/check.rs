//! What every formatted text must be, whatever was formatted.

use ryo_syntax::SyntaxKind as K;
use ryo_syntax::fmt::{format_root, same};
use ryo_syntax::tree::{SyntaxNode, TriviaKind, WalkEvent, trivia_pieces};

use super::grammar;

/// The widest line (ruling D-78(1)).
const WIDTH: usize = 100;

/// Formats the program `text` and checks the result. `Err` says what is wrong
/// with it, with both texts.
pub fn try_format(text: &str) -> Result<String, String> {
    checked(text, true)
}

/// The same for a text with no line end after a brace that opens a pair, so
/// each pair that is broken must have a reason of its own.
pub fn try_format_loose(text: &str) -> Result<String, String> {
    checked(text, false)
}

/// Formats the program `text`, and panics if anything is wrong with the
/// result.
#[track_caller]
pub fn format(text: &str) -> String {
    try_format(text).unwrap_or_else(|what| panic!("{what}"))
}

fn checked(text: &str, author: bool) -> Result<String, String> {
    let before = grammar::try_parse(text)?;
    let out = format_root(&before).map_err(|refusal| format!("{refusal} in\n{text}"))?;
    let wrong = |what: String| Err(format!("{what}\nFROM\n{text}\nTO\n{out}"));
    let after = match grammar::try_parse(&out) {
        Ok(after) => after,
        Err(what) => return wrong(what),
    };
    if let Err(difference) = same(&before, &after) {
        return wrong(difference.to_string());
    }
    let again = format_root(&after).map_err(|refusal| refusal.to_string())?;
    if again != out {
        return wrong(format!("a second time it gives\n{again}"));
    }
    if let Err(what) = lines(&after, author) {
        return wrong(what);
    }
    Ok(out)
}

/// A bracket pair that is open.
struct Open {
    kind: K,
    parent: K,
    line: usize,
    /// The width before it on its line, and before it if nothing were broken.
    col: usize,
    flat: usize,
    /// How many tokens it holds.
    held: usize,
    /// Whether its content cannot be written on one line.
    must: bool,
}

/// Checks the lines of a formatted text (ruling D-78, rules 1, 2, 4 to 7 and
/// 10): how they end, that no blank line is where none may be, that no line
/// which is too wide has a place left to break at, and that no pair is broken
/// which fits on one line. `author` is for a text in which braces may be
/// broken because its author did.
pub fn lines(root: &SyntaxNode, author: bool) -> Result<(), String> {
    let text = root.full_text();
    if text.is_empty() {
        return Ok(());
    }
    if !text.ends_with('\n') || text.ends_with("\n\n") || text.starts_with(['\n', ' ']) {
        return Err("the text begins or ends with white space".to_owned());
    }
    let mut starts = vec![0];
    starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    let line_of = |at: u32| starts.partition_point(|s| *s <= at as usize) - 1;
    let width = |text: &str| text.chars().count();
    let widths: Vec<usize> = text.split('\n').map(width).collect();
    // The lines whose text is as its author wrote it, or that hold text of
    // markup, beside which nothing needs to fit.
    let mut free = vec![false; starts.len()];
    let mut nodes: Vec<K> = Vec::new();
    let mut open: Vec<Open> = Vec::new();
    // What could have been broken, and on which line.
    let mut missed: Vec<(usize, String)> = Vec::new();
    // The last token, the line it ends on, whether it closed a call or a
    // projection and whether it is an operator, and the width of the text if
    // nothing were broken.
    let mut last = (K::EOF, 0, false, false);
    let mut flat = 0;
    let mut verbatim: Option<usize> = None;
    for event in root.preorder() {
        let (kind, gap, range) = match event {
            WalkEvent::Enter { kind, .. } => {
                nodes.push(kind);
                continue;
            }
            WalkEvent::Leave { .. } => {
                nodes.pop();
                if verbatim == Some(nodes.len()) {
                    verbatim = None;
                }
                continue;
            }
            WalkEvent::Token {
                kind, gap, range, ..
            } => (kind, gap, range),
        };
        let parent = nodes.last().copied().unwrap_or(K::PROGRAM);
        let (line, end) = (line_of(range.start()), line_of(range.end()));
        let gap_text = &text[gap.to_usize()];
        let token = &text[range.to_usize()];
        let closes = matches!(kind, K::R_PAREN | K::R_BRACK | K::R_BRACE);
        let mut comments = false;
        if verbatim.is_none() {
            for piece in trivia_pieces(gap_text, gap.start()) {
                if matches!(piece.kind, TriviaKind::Comment | TriviaKind::DocComment) {
                    comments = true;
                    let comment = &text[piece.range.to_usize()];
                    if comment.ends_with([' ', '\t']) {
                        return Err(format!("{comment:?} ends with a blank"));
                    }
                }
            }
            if gap_text.contains(" \n") || gap_text.contains(['\t', '\r']) {
                return Err(format!("a line ends with a blank, before {token:?}"));
            }
            let opened = open.last().is_some_and(|o| o.held == 0);
            if gap_text.contains("\n\n\n")
                || closes && gap_text.trim_end_matches(' ').ends_with("\n\n")
                || opened && gap_text.starts_with("\n\n")
            {
                return Err(format!("a blank line too many, before {token:?}"));
            }
        }
        if verbatim.is_none()
            && (parent == K::TEMPLATE
                || kind == K::HTML_NAME && matches!(token, "pre" | "textarea"))
        {
            verbatim = Some(nodes.len() - 1);
        }
        let own = matches!(kind, K::TEXT | K::RAW_TEXT | K::COMMENT | K::DOC);
        if own || line != end || verbatim.is_some() {
            free[line..=end].fill(true);
        }

        // Where the innermost pair is that of arms, no `.` may begin a line,
        // so nothing directly in it is broken.
        let arms = matches!(
            open.last(),
            Some(o) if matches!(o.parent, K::MATCH_EXPR | K::HANDLER)
        );
        let breaks = match kind {
            K::PIPE_PIPE | K::AMP_AMP | K::QUESTION_QUESTION | K::ATTR_NAME => true,
            K::ELSE_KW => matches!(parent, K::REQUIRE_STMT | K::INVARIANT),
            K::DOT | K::QUESTION_DOT => last.2 && parent == K::POSTFIX,
            K::DOT_L_BRACE => last.2 && parent == K::PROJECTION,
            _ => false,
        };
        if (breaks || last.3) && last.1 == line && (!arms || kind == K::ATTR_NAME) {
            missed.push((line, format!("before {token}")));
        }

        // The width between the tokens if there were no line end.
        let opened = open.last().is_some_and(|o| o.held == 0);
        let brace = open
            .last()
            .is_some_and(|o| matches!(o.kind, K::L_BRACE | K::DOT_L_BRACE));
        let broken = gap_text.contains('\n') || last.0 == K::NEWLINE;
        if broken {
            let beside = opened || closes;
            flat += match kind {
                _ if beside => usize::from(brace),
                _ if last.0 == K::NEWLINE => 2,
                K::DOT => usize::from(matches!(parent, K::PRIMARY | K::ALT)),
                K::QUESTION_DOT | K::DOT_L_BRACE | K::TAG_END => 0,
                _ => usize::from(!matches!(last.0, K::DOT_DOT | K::DOT_DOT_LT)),
            };
            if closes && last.0 == K::COMMA {
                flat -= 1;
            }
        } else {
            flat += width(gap_text);
        }
        let start = flat;
        if kind != K::NEWLINE {
            flat += width(token);
        }

        let two = last.0 == K::NEWLINE
            && !closes
            && matches!(
                parent_of_entries(&open),
                Some(K::BLOCK | K::TRAILING_BLOCK | K::GROUP_DECL | K::CLIENT_DECL)
            );
        if let Some(o) = open.last_mut() {
            o.must |= comments || two || line != end;
            o.held += usize::from(kind != K::NEWLINE);
        }
        let mut called = false;
        if matches!(kind, K::L_PAREN | K::L_BRACK | K::L_BRACE | K::DOT_L_BRACE) {
            open.push(Open {
                kind,
                parent,
                line,
                col: width(&text[starts[line]..range.start() as usize]),
                flat: start,
                held: 0,
                must: false,
            });
        } else if closes {
            let o = open.pop().expect("an open pair");
            let name = format!("{:?} of {:?}", o.kind, o.parent);
            if o.line == line {
                if o.held > 1 && !matches!(o.parent, K::HOLE | K::MAP_LIT) {
                    missed.push((line, format!("in the {name}")));
                }
            } else if verbatim.is_none()
                && !o.must
                && o.parent != K::HOLE
                && !(brace && author)
                && o.col + (flat - o.flat) + width(&text[range.end() as usize..starts[line + 1]])
                    <= WIDTH + 1
            {
                return Err(format!("the {name} fits on line {}", o.line + 1));
            }
            if let Some(around) = open.last_mut() {
                around.must |= o.must || author && brace && o.line != line;
            }
            called = matches!(parent, K::CALL_ARGS | K::TRAILING_BLOCK | K::PROJECTION);
        } else if kind == K::FAT_ARROW
            && parent == K::TRAILING_BLOCK
            && let Some(o) = open.last_mut()
        {
            o.held = 0;
        }
        last = (kind, end, called, is_operator(kind, parent));
    }
    for (line, what) in missed {
        if widths[line] > WIDTH && !free[line] {
            let line = text.lines().nth(line).unwrap_or_default();
            return Err(format!("too wide, but not broken {what}:\n{line}"));
        }
    }
    Ok(())
}

/// The node whose entries the innermost pair holds.
fn parent_of_entries(open: &[Open]) -> Option<K> {
    open.last().map(|o| o.parent)
}

/// Whether tokens of `kind` are operators of two operands that a line can end
/// after, and nothing else.
fn is_operator(kind: K, parent: K) -> bool {
    matches!(parent, K::COMPARE | K::ADDITIVE | K::TERM)
        && matches!(
            kind,
            K::EQ_EQ
                | K::BANG_EQ
                | K::LT_EQ
                | K::GT_EQ
                | K::IS_KW
                | K::PLUS
                | K::STAR
                | K::SLASH
                | K::PERCENT
        )
}
