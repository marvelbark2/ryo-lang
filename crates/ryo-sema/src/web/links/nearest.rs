//! The route that a path without a route was probably meant for.
//!
//! The segments that fit at the beginning are taken away, and then those at the
//! end. How many are left, of the path or of the route, whichever has more, is
//! how far they are apart. A rest at the end of a route stands for as many
//! parameters as make both equally long, and for one at least. Of routes that
//! are equally far the one wins whose first segment that is left is written
//! most like that of the path, and then the first by definition. Where one of
//! the two has ended before, there is no text on its side.
//!
//! Not chosen: the edit distance of the segments, or of the whole texts, which
//! would cost the square of their length for each route.

use super::text::is_dots;
use crate::web::routes::{Piece, Route, Routes, Segment};

/// How many characters of a segment are compared.
const CHARS: usize = 32;

/// A route with the segment in which it and the path begin to differ.
pub(super) struct Near<'r> {
    pub(super) route: &'r Route,
    /// Of the path: `None` if it ends before.
    pub(super) piece: Option<usize>,
    /// Of the route.
    pub(super) segment: Option<usize>,
}

/// What is left between a path and a route.
#[derive(Clone, Copy)]
struct Left {
    /// How far they are apart.
    count: usize,
    piece: Option<usize>,
    segment: Option<usize>,
}

/// The route that is nearest to a path; `None` if there are no routes.
pub(super) fn nearest<'r>(routes: &'r Routes, pieces: &[Piece<'_>]) -> Option<Near<'r>> {
    // Those that fit nothing, in order.
    let odd: Vec<usize> = (0..pieces.len())
        .filter(|&n| pieces[n] == Piece::Literal("") || is_dots(pieces[n]))
        .collect();
    let mut all: Vec<(&Route, Left)> = Vec::new();
    for route in routes.all() {
        let left = left(&route.path, pieces, &odd);
        let best = all.first().map_or(usize::MAX, |(_, best)| best.count);
        if left.count < best {
            all.clear();
        }
        if left.count <= best {
            all.push((route, left));
        }
    }
    let (mut best, mut least) = (None, usize::MAX);
    for (route, left) in all {
        let piece = left.piece.map(|n| pieces[n]);
        let segment = left.segment.map(|n| &route.path[n]);
        let far = match (piece, segment) {
            // A value in braces has no text that could be like another.
            (Some(Piece::Hole), _) | (None, None) => CHARS,
            (Some(Piece::Literal(own)), None) => apart(own, "", least),
            (None, Some(Segment::Literal(text))) => apart("", text, least),
            (Some(Piece::Literal(own)), Some(Segment::Literal(text))) => apart(own, text, least),
            // One character more would be enough for a parameter.
            (_, Some(Segment::Param(_) | Segment::Rest(_))) => 1,
        };
        if far < least {
            least = far;
            best = Some(Near {
                route,
                piece: left.piece,
                segment: left.segment,
            });
        }
        if least == 0 {
            break;
        }
    }
    best
}

/// Takes away what fits.
fn left(path: &[Segment], pieces: &[Piece<'_>], odd: &[usize]) -> Left {
    let is_rest = |segment: &Segment| matches!(segment, Segment::Rest(_));
    // Nothing that is written behind a rest is ever reached.
    let rest = path.iter().position(is_rest);
    let fixed = rest.unwrap_or(path.len());
    let have = pieces.len();
    let long = match rest {
        Some(_) => have.max(fixed + 1),
        None => fixed,
    };
    let fits = |segment: usize, piece: usize| match (path.get(segment.min(fixed)), pieces[piece]) {
        (Some(Segment::Literal(text)), Piece::Literal(own)) => **text == *own,
        (Some(Segment::Literal(_)), Piece::Hole) | (None, _) => false,
        (Some(Segment::Param(_) | Segment::Rest(_)), piece) => {
            piece != Piece::Literal("") && !is_dots(piece)
        }
    };
    let both = long.min(have);
    let mut start = (0..both.min(fixed)).take_while(|&n| fits(n, n)).count();
    if start == fixed && rest.is_some() {
        // The rest takes everything up to the next one that fits nothing.
        let next = odd.partition_point(|&n| n < fixed);
        start = odd.get(next).map_or(both, |&n| n.min(both)).max(start);
    }
    let mut end = 0;
    if rest.is_some() && long == have {
        // From the end the same.
        let last = odd.last().map_or(fixed, |&n| (n + 1).max(fixed));
        end = (have - last).min(both - start);
        if last > fixed {
            return Left::between(start, end, have, long, fixed);
        }
    }
    while end < both - start && fits(long - 1 - end, have - 1 - end) {
        end += 1;
    }
    Left::between(start, end, have, long, fixed)
}

impl Left {
    fn between(start: usize, end: usize, have: usize, long: usize, fixed: usize) -> Left {
        Left {
            count: have.max(long) - start - end,
            piece: (start < have - end).then_some(start),
            segment: (start < long - end).then_some(start.min(fixed)),
        }
    }
}

/// How many characters have to be changed, added or taken away to make one
/// text of the other, of which the first [`CHARS`] are looked at. No more than
/// `most`: whoever asks for less has it already.
fn apart(one: &str, other: &str, most: usize) -> usize {
    let one: Vec<char> = one.chars().take(CHARS).collect();
    let other: Vec<char> = other.chars().take(CHARS).collect();
    if one.len().abs_diff(other.len()) >= most {
        return most;
    }
    let mut row: Vec<usize> = (0..=other.len()).collect();
    for (n, a) in one.iter().enumerate() {
        let mut corner = std::mem::replace(&mut row[0], n + 1);
        for (m, b) in other.iter().enumerate() {
            let change = corner + usize::from(a != b);
            corner = row[m + 1];
            row[m + 1] = change.min(corner + 1).min(row[m] + 1);
        }
        if row.iter().all(|&far| far >= most) {
            return most;
        }
    }
    row[other.len()].min(most)
}

#[cfg(test)]
mod tests {
    use super::{CHARS, apart};

    #[test]
    fn the_characters_that_differ_are_counted() {
        let cases = [
            ("", "", 0),
            ("kelp", "kelp", 0),
            ("kelp", "Kelp", 1),
            ("kelp", "help!", 2),
            ("", "reef", 4),
            ("名前", "名", 1),
        ];
        for (one, other, far) in cases {
            for (a, b) in [(one, other), (other, one)] {
                assert_eq!(apart(a, b, usize::MAX), far, "{a} {b}");
                for most in 0..6 {
                    assert_eq!(apart(a, b, most), far.min(most), "{a} {b} {most}");
                }
            }
        }
        let long = "x".repeat(CHARS);
        assert_eq!(apart(&long, &format!("{long}yy"), usize::MAX), 0);
        assert_eq!(apart(&long, "", usize::MAX), CHARS);
    }
}
