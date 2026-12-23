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
    /// Whether a line ends in it that breaks it whatever fits: that of a
    /// comment, or of a pair with two statements, but not one of a literal or
    /// of markup.
    hard: bool,
    /// Whether a line ends directly after its opening token.
    broken: bool,
    /// Whether what it holds, but not in a pair that must be broken, is broken
    /// and need not be.
    loose: bool,
    /// The width before its last entry if nothing were broken, and that before
    /// the closing token of the last braces in it that may be broken only
    /// because their author broke them.
    entry: usize,
    author: Option<usize>,
    /// How deep the line of its first entry is.
    depth: usize,
}

/// A pair that is broken though it fits behind braces that their author broke.
/// That is right if a call around both, which is closed around it, would have
/// no room for it on one line if the call itself were broken.
struct Late {
    what: String,
    /// The line it begins on, and the width before that if nothing were broken.
    line: usize,
    flat: usize,
}

/// The return type of a declared function, from the `->` on.
struct Returns {
    /// How many nodes are open around it.
    depth: usize,
    line: usize,
    flat: usize,
    /// The indentation of the line that the parameters begin on.
    indent: usize,
    /// Whether the parameters could be broken and are not.
    whole: bool,
    /// Whether a pair in it may be broken for more than its width.
    other: bool,
}

/// A node with places of its own to break at that is open: operators of one
/// level, a chain, or a `require`.
struct Chain {
    /// How many nodes are open in it, itself included.
    depth: usize,
    /// Whether its first token was seen, and the same as of a pair there.
    begun: bool,
    line: usize,
    col: usize,
    flat: usize,
    must: bool,
    /// Whether a line ends at a place of its own; whether a comment ends one
    /// there, after which it is broken whatever fits; and whether a place of
    /// its own is in the middle of a line.
    broken: bool,
    sure: bool,
    skipped: bool,
    /// How many pairs are open around it, and the same as of a pair there.
    pairs: usize,
    loose: bool,
    /// The widest line that there would be if none ended at a place of its
    /// own; and where the last of them begins, and that place in `flat`.
    most: usize,
    base: usize,
    mark: usize,
    /// How deep its lines are, and would be then; and whether a comment ended
    /// a line in the middle of an operand, after which they are deeper.
    level: usize,
    whole: usize,
    continued: bool,
    /// The same as [`Open::author`], and where that closing token would begin
    /// its line if nothing here were broken.
    author: Option<(usize, usize)>,
}

impl Chain {
    /// Where a line that is `at` deep would be if none ended at a place of its
    /// own.
    fn whole(&self, at: usize) -> usize {
        (at + 2 * self.whole).saturating_sub(2 * self.level)
    }
}

/// Notes that something that need not be broken is, `pairs` deep.
fn loosen(open: &mut [Open], chains: &mut [Chain]) {
    let pairs = open.len();
    if let Some(o) = open.last_mut() {
        o.loose = true;
    }
    for c in chains.iter_mut().rev().take_while(|c| c.pairs == pairs) {
        c.loose = true;
    }
}

/// Checks the lines of a formatted text (ruling D-78, rules 1, 2, 4 to 7 and
/// 10): how they end, that no blank line is where none may be, that no line
/// which is too wide has a place left to break at, and that nothing is broken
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
    // The lines that hold text of markup, beside which nothing needs to fit.
    let mut free = vec![false; starts.len()];
    let mut nodes: Vec<K> = Vec::new();
    let mut open: Vec<Open> = Vec::new();
    let mut chains: Vec<Chain> = Vec::new();
    // The elements that are open: the line each begins on, and what
    // [`Open::hard`] was before of the pair around it.
    let mut elements: Vec<(usize, bool)> = Vec::new();
    // What could have been broken, and on which line.
    let mut missed: Vec<(usize, String)> = Vec::new();
    // The last token, the line it ends on, whether it closed a call or a
    // projection and whether it is an operator, with how many nodes are open
    // in that one's; where it ends, and the width of the text up to there if
    // nothing were broken.
    let mut last = (K::EOF, 0, false, None);
    let mut last_end = 0;
    let mut last_flat = 0;
    // The width before each line if nothing were broken; and of one that begins
    // with the closing token of braces that may be broken only because their
    // author broke them, how deep their entries are.
    let mut flats = vec![0; starts.len()];
    let mut entries = vec![None; starts.len()];
    let mut late: Option<Late> = None;
    let mut returns: Option<Returns> = None;
    // Of the last pair that was closed, the line it began on and whether it is
    // one that could be broken and is not.
    let mut closed = (0, false);
    // Whether the last token, but a `,`, closed a pair that is broken.
    let mut ends_broken = false;
    let mut flat = 0;
    // The node in which everything is as it is written, and whether that is a
    // literal and not the content of an element.
    let mut verbatim: Option<usize> = None;
    let mut literal = false;
    // The start tags of the elements that keep their blanks.
    let mut keeping: Vec<usize> = Vec::new();
    for event in root.preorder() {
        let (kind, gap, range) = match event {
            WalkEvent::Enter { kind, .. } => {
                // One in another of its kind breaks with that.
                let inner = nodes.last() == Some(&kind)
                    && (kind != K::POSTFIX || chains.last().is_some_and(|c| !c.begun));
                nodes.push(kind);
                if has_breaks(kind) && !inner && verbatim.is_none() {
                    chains.push(Chain {
                        depth: nodes.len(),
                        begun: false,
                        line: 0,
                        col: 0,
                        flat: 0,
                        must: false,
                        broken: false,
                        sure: false,
                        skipped: false,
                        pairs: open.len(),
                        loose: false,
                        most: 0,
                        base: 0,
                        mark: 0,
                        level: 0,
                        whole: 0,
                        continued: false,
                        author: None,
                    });
                }
                continue;
            }
            WalkEvent::Leave { .. } => {
                if let Some(c) = chains.pop_if(|c| c.depth == nodes.len()) {
                    let rest = text[last_end..].lines().next().map_or(0, width);
                    let last = c.base + (flat - c.mark) + rest;
                    // Behind a literal of several lines the closing token of a
                    // pair can begin further to the right than the chain does.
                    let behind = |(at, col)| col + (flat - at) + rest;
                    let last = last.max(c.author.map_or(0, behind));
                    let whole = !c.must && last.max(c.col + (flat - c.flat) + rest) <= WIDTH;
                    if (c.sure || c.broken) && c.skipped {
                        return Err(format!(
                            "what begins on line {} is broken at some of its places only",
                            c.line + 1
                        ));
                    }
                    if !c.sure && c.broken && (whole || !c.loose && c.most.max(last) <= WIDTH) {
                        let kind = nodes.last();
                        return Err(format!(
                            "the {kind:?} that begins on line {} fits on it",
                            c.line + 1
                        ));
                    }
                    if !c.sure && c.broken || c.loose {
                        loosen(&mut open, &mut chains);
                    }
                    if let Some(around) = chains.last_mut() {
                        around.must |= c.must;
                    }
                }
                let kind = nodes.pop();
                if let Some(r) = returns.take_if(|r| r.depth == nodes.len())
                    && r.whole
                    && !r.other
                    && r.line != last.1
                {
                    // What follows the parameters is on the line of their
                    // closing token if they are broken.
                    let rest = text[last_end..].lines().next().map_or(0, width);
                    if r.indent + 1 + (flat - r.flat) + rest <= WIDTH {
                        return Err(format!(
                            "the return type on line {} fits behind broken parameters",
                            r.line + 1
                        ));
                    }
                }
                if matches!(kind, Some(K::ELEMENT | K::FRAGMENT))
                    && let Some((line, hard)) = elements.pop()
                    && line != last.1
                {
                    if let Some(o) = open.last_mut() {
                        o.hard = hard;
                    }
                    loosen(&mut open, &mut chains);
                }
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
        let line = line_of(range.start());
        // The line end that a `NEWLINE` stands for is not in its line.
        let end = if kind == K::NEWLINE {
            line
        } else {
            line_of(range.end())
        };
        let gap_text = &text[gap.to_usize()];
        let token = &text[range.to_usize()];
        let closes = matches!(kind, K::R_PAREN | K::R_BRACK | K::R_BRACE);
        let mut comments = false;
        // The width that the comments add to the line before them, and that
        // of the lines they stand on.
        let mut beside = 0;
        let mut own_lines = 0;
        if verbatim.is_none() {
            for piece in trivia_pieces(gap_text, gap.start()) {
                if matches!(piece.kind, TriviaKind::Comment | TriviaKind::DocComment) {
                    comments = true;
                    let comment = &text[piece.range.to_usize()];
                    if comment.ends_with([' ', '\t']) {
                        return Err(format!("{comment:?} ends with a blank"));
                    }
                    let at = piece.range.start() as usize;
                    let before = &text[starts[line_of(at as u32)]..at];
                    if before.trim().is_empty() {
                        own_lines = own_lines.max(width(before) + width(comment));
                    } else {
                        beside = 1 + width(comment);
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
        let inner = verbatim.is_some();
        if kind == K::HTML_NAME && last.0 == K::TAG_START && keeps_blanks(token) {
            keeping.push(nodes.len());
        }
        let content =
            keeping.pop_if(|n| *n == nodes.len() && matches!(kind, K::TAG_END | K::TAG_SELF_CLOSE));
        if verbatim.is_none() && (parent == K::TEMPLATE || content.is_some() && kind == K::TAG_END)
        {
            verbatim = Some(nodes.len() - 1);
            literal = parent == K::TEMPLATE;
        }
        let own = matches!(kind, K::TEXT | K::RAW_TEXT | K::COMMENT | K::DOC);
        if own || verbatim.is_some() && !literal {
            free[line..=end].fill(true);
        }

        // Where the innermost pair is that of arms, a `.` that begins a line
        // begins an arm, but one after an operator does not.
        let arm = matches!(
            open.last(),
            Some(o) if matches!(o.parent, K::MATCH_EXPR | K::HANDLER)
        ) && last.3.is_none()
            && matches!(kind, K::DOT | K::QUESTION_DOT | K::DOT_L_BRACE);
        let breaks = match kind {
            K::PIPE_PIPE | K::AMP_AMP | K::QUESTION_QUESTION | K::ATTR_NAME => true,
            K::ELSE_KW => matches!(parent, K::REQUIRE_STMT | K::INVARIANT),
            K::DOT | K::QUESTION_DOT => last.2 && matches!(parent, K::POSTFIX | K::PROJ_ENTRY),
            K::DOT_L_BRACE => last.2 && parent == K::PROJECTION,
            _ => false,
        };
        let after = last.3;
        let ends = gap_text.contains('\n') || last.0 == K::NEWLINE;
        // What stands between two entries moves nothing in them.
        let within = !closes && last.0 != K::NEWLINE && open.last().is_none_or(|o| o.held > 0);
        let innermost = chains.iter().rposition(|c| c.begun);
        // Operators in what is kept as it is have no place to break at, but one
        // can be before the first token of a literal.
        let own = !inner && kind != K::ATTR_NAME && (breaks || after.is_some());
        let of = after.unwrap_or(nodes.len() - usize::from(parent == K::PROJECTION));
        let of = chains.iter().rposition(|c| own && c.depth <= of);
        let of = of.filter(|_| !arm);
        if let Some(i) = of {
            chains[i].skipped |= !ends;
            chains[i].sure |= ends && comments;
        }
        for (i, c) in chains
            .iter_mut()
            .enumerate()
            .filter(|(_, c)| c.begun && ends)
        {
            if Some(i) == of {
                c.level = 1;
                if !comments {
                    c.broken = true;
                    continue;
                }
                c.whole = 1;
            } else if Some(i) == innermost
                && c.pairs == open.len()
                && comments
                && within
                && !c.continued
            {
                c.continued = true;
                c.level += 1;
                c.whole += 1;
            }
            c.most = c.most.max(c.base + (flat - c.mark) + beside);
            c.most = c.most.max(c.whole(own_lines));
            c.base = usize::MAX;
        }
        let place = verbatim.is_none() && last.1 == line && !arm;
        if place && (breaks || after.is_some()) {
            missed.push((line, format!("before {token}")));
        }

        // The width between the tokens if there were no line end.
        let opened = open.last().is_some_and(|o| o.held == 0);
        let brace = open
            .last()
            .is_some_and(|o| matches!(o.kind, K::L_BRACE | K::DOT_L_BRACE));
        if ends {
            // A block of one name has a `;` there, or it would be a record.
            let lone = closes
                && open
                    .last()
                    .is_some_and(|o| o.parent == K::BLOCK && o.held == 1);
            flat += match kind {
                _ if opened || closes => usize::from(brace) + usize::from(lone),
                _ if last.0 == K::NEWLINE => 2,
                K::DOT => usize::from(matches!(parent, K::PRIMARY | K::ALT)),
                K::QUESTION_DOT | K::DOT_L_BRACE | K::TAG_END => 0,
                // `..<` is one token.
                K::TAG_START | K::FRAGMENT_START if last.0 == K::DOT_DOT => 1,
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
        let indent = |line: usize| {
            let line = &text[starts[line]..];
            line.len() - line.trim_start_matches(' ').len()
        };
        if text[starts[line]..range.start() as usize].trim().is_empty() {
            flats[line] = start;
        }
        if !closes && let Some(late) = late.take() {
            return Err(late.what);
        }
        returns.take_if(|r| r.depth == nodes.len());
        if kind == K::THIN_ARROW && matches!(parent, K::FN_DECL | K::CLIENT_FN) {
            let (first, whole) = closed;
            returns = Some(Returns {
                depth: nodes.len(),
                line,
                flat: last_flat,
                indent: indent(first),
                whole,
                other: false,
            });
        }
        if let Some(r) = &mut returns {
            r.other |= comments;
        }

        let two = matches!(last.0, K::NEWLINE | K::SEMICOLON)
            && !closes
            && open.last().is_some_and(|o| o.held > 0)
            && matches!(
                parent_of_entries(&open),
                Some(K::BLOCK | K::TRAILING_BLOCK | K::GROUP_DECL | K::CLIENT_DECL)
            );
        // In markup and in literals the author's line ends stay, in a hole those
        // beside its braces: any other there can be one of the formatter.
        let beside_hole = gap_text.contains('\n')
            && open
                .last()
                .is_some_and(|o| o.parent == K::HOLE && (o.held == 0 || closes));
        let kept = gap_text.contains('\n')
            && (inner || beside_hole || matches!(parent, K::ELEMENT | K::ATTRIBUTE | K::TAG_NAME));
        if let Some(c) = chains.iter_mut().rfind(|c| c.begun) {
            c.must |= comments || two || kept;
        }
        if matches!(kind, K::TAG_START | K::FRAGMENT_START) {
            elements.push((line, open.last().is_some_and(|o| o.hard)));
        }
        let col = width(&text[starts[line]..range.start() as usize]);
        for c in &mut chains {
            if !c.begun {
                c.begun = true;
                (c.line, c.col, c.flat) = (line, col, start);
                (c.base, c.mark) = (col, start);
            } else if c.base == usize::MAX {
                (c.base, c.mark) = (c.whole(col), start);
            }
            if line != end {
                let first = token.lines().next().map_or(0, width);
                c.most = c.most.max(c.base + (start - c.mark) + first);
                (c.base, c.mark) = (width(token.rsplit('\n').next().unwrap_or("")), flat);
            }
        }
        if let Some(o) = open.last_mut()
            && o.held == 0
        {
            o.broken |= ends;
        }
        if let Some(c) = chains.last_mut() {
            c.must |= line != end;
        }
        if let Some(o) = open.last_mut() {
            o.must |= comments || two || line != end || beside_hole;
            o.hard |= comments || two;
            if o.held == 0 {
                o.depth = indent(line);
            }
            if o.held == 0 || last.0 == K::COMMA {
                o.entry = start;
            }
            o.held += usize::from(!matches!(kind, K::NEWLINE | K::SEMICOLON));
        }
        let tail = std::mem::take(&mut ends_broken);
        if kind == K::COMMA {
            ends_broken = tail;
        }
        let mut called = false;
        if matches!(kind, K::L_PAREN | K::L_BRACK | K::L_BRACE | K::DOT_L_BRACE) {
            open.push(Open {
                kind,
                parent,
                line,
                col,
                flat: start,
                held: 0,
                must: false,
                hard: false,
                broken: false,
                loose: false,
                entry: flat,
                author: None,
                depth: 0,
            });
        } else if closes {
            let o = open.pop().expect("an open pair");
            let name = format!("{:?} of {:?}", o.kind, o.parent);
            if o.line == line {
                if verbatim.is_none() && o.held > 1 && !matches!(o.parent, K::HOLE | K::MAP_LIT) {
                    missed.push((line, format!("in the {name}")));
                }
            } else if verbatim.is_none()
                && !o.must
                && o.broken
                && o.parent != K::HOLE
                && !(brace && author)
            {
                let rest = text[range.end() as usize..].lines().next().map_or(0, width);
                // Where braces in it are broken for their author, the last line
                // begins with their closing token if it is not broken. Behind a
                // literal that can be further to the right.
                let last = o.author.map_or(0, |at| indent(line) + (flat - at) + rest);
                if last.max(o.col + (flat - o.flat) + rest) <= WIDTH {
                    let what = format!("the {name} fits on line {}", o.line + 1);
                    if entries[o.line].is_none() {
                        return Err(what);
                    }
                    late.get_or_insert(Late {
                        what,
                        line: o.line,
                        flat: flats[o.line],
                    });
                }
            }
            if let Some(l) = &late
                && let Some(depth) = entries[l.line]
                && o.parent == K::CALL_ARGS
                && !o.broken
                && o.line < l.line
            {
                // Its last entry begins a line then, or the closing token of
                // braces in that does, as deep as what they hold is now. A `,`
                // follows it.
                late.take_if(|l| depth + (start - l.flat.max(o.entry)) + 1 > WIDTH);
            }
            closed = (o.line, o.held > 1 && !o.broken);
            let author_broke = author && brace && o.broken && !o.must;
            let at = if author_broke { Some(start) } else { o.author };
            if author_broke {
                entries[line] = Some(o.depth);
                for c in chains.iter_mut().filter(|c| c.begun) {
                    // Pairs between them are a level each if they are broken.
                    let pairs = open.iter().skip(c.pairs).filter(|o| o.broken);
                    let col = c.whole(indent(line)).saturating_sub(2 * pairs.count());
                    c.author = Some((start, col));
                }
            }
            if let Some(r) = &mut returns {
                r.other |= o.must || author_broke;
            }
            // What is around braces is not broken for them if nothing but
            // their author broke them.
            if let Some(around) = open.last_mut() {
                around.author = at.or(around.author);
                around.must |= o.must;
                around.hard |= o.hard;
            }
            // A call that a pair at its end keeps closed was to be, and what
            // is around it broken instead.
            let tail = o.parent == K::CALL_ARGS && tail;
            if o.broken && (!o.hard || tail) || o.loose && !o.broken {
                loosen(&mut open, &mut chains);
            }
            ends_broken = o.line != line;
            called = matches!(parent, K::CALL_ARGS | K::TRAILING_BLOCK | K::PROJECTION);
        } else if kind == K::FAT_ARROW
            && parent == K::TRAILING_BLOCK
            && let Some(o) = open.last_mut()
        {
            o.held = 0;
        }
        let operator = is_operator(kind, parent).then_some(nodes.len());
        last = (kind, end, called, operator);
        last_end = range.end() as usize;
        last_flat = flat;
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

/// Whether the content of an element of this name is kept as it is.
fn keeps_blanks(name: &str) -> bool {
    ["pre", "textarea"]
        .iter()
        .any(|n| n.eq_ignore_ascii_case(name))
}

/// Whether nodes of `kind` have places of their own to break at.
fn has_breaks(kind: K) -> bool {
    matches!(
        kind,
        K::COALESCE
            | K::OR_EXPR
            | K::AND_EXPR
            | K::COMPARE
            | K::RANGE
            | K::ADDITIVE
            | K::TERM
            | K::POSTFIX
            | K::PROJ_ENTRY
            | K::REQUIRE_STMT
            | K::INVARIANT
    )
}

/// Whether a token of `kind`, a child of a node of kind `parent`, is an
/// operator of two operands that a line can end after.
fn is_operator(kind: K, parent: K) -> bool {
    matches!(parent, K::COMPARE | K::RANGE | K::ADDITIVE | K::TERM)
        && matches!(
            kind,
            K::EQ_EQ
                | K::BANG_EQ
                | K::LT
                | K::GT
                | K::LT_EQ
                | K::GT_EQ
                | K::IN_KW
                | K::IS_KW
                | K::DOT_DOT
                | K::DOT_DOT_LT
                | K::PLUS
                | K::MINUS
                | K::STAR
                | K::SLASH
                | K::PERCENT
        )
}
