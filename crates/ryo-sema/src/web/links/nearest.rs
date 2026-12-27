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

use super::text::fits_nothing;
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
        .filter(|&n| fits_nothing(pieces[n]))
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
    let count = |text: &str| text.chars().take(CHARS).count();
    // Most of them begin to differ in the same segment.
    let mut word: Option<(usize, Word)> = None;
    let (mut best, mut least) = (None, usize::MAX);
    for (route, left) in all {
        let piece = left.piece.map(|n| (n, pieces[n]));
        let segment = left.segment.map(|n| &route.path[n]);
        let far = match (piece, segment) {
            // A value in braces has no text that could be like another.
            (Some((_, Piece::Hole)), _) | (None, None) => CHARS,
            (Some((_, Piece::Literal(own))), None) => count(own),
            (None, Some(Segment::Literal(text))) => count(text),
            (Some((n, Piece::Literal(own))), Some(Segment::Literal(text))) => {
                let known = word.take().filter(|(at, _)| *at == n);
                let (_, own) = word.insert(known.unwrap_or_else(|| (n, Word::new(own))));
                own.apart(text)
            }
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
        (Some(Segment::Param(_) | Segment::Rest(_)), piece) => !fits_nothing(piece),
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

/// A text that many others are compared with.
struct Word {
    /// How many of its characters are looked at, [`CHARS`] at most.
    count: usize,
    /// Where each of these stands, as a bit for each place: those below 128 by
    /// their number, and the others with themselves.
    low: [u32; 128],
    others: Vec<(char, u32)>,
}

impl Word {
    fn new(text: &str) -> Word {
        let mut word = Word {
            count: 0,
            low: [0; 128],
            others: Vec::new(),
        };
        for (n, one) in text.chars().take(CHARS).enumerate() {
            word.count = n + 1;
            match word.low.get_mut(one as usize) {
                Some(places) => *places |= 1 << n,
                None => word.others.push((one, 1 << n)),
            }
        }
        word
    }

    fn places(&self, one: char) -> u32 {
        self.low.get(one as usize).copied().unwrap_or_else(|| {
            let same = self.others.iter().filter(|(other, _)| *other == one);
            same.fold(0, |all, (_, place)| all | place)
        })
    }

    /// How many characters have to be changed, added or taken away to make the
    /// other text of this one, of which the first [`CHARS`] are looked at.
    ///
    /// It goes over the table of the distances between the beginnings of both,
    /// a column for each character of the other. Next to each other they
    /// differ by one at most, so a column is two numbers: a bit in `more` where
    /// it is one more than above, and one in `less` where it is one less. The
    /// sum carries a match down through all places at once (Myers 1999).
    fn apart(&self, other: &str) -> usize {
        let other = other.chars().take(CHARS);
        let Some(last) = self.count.checked_sub(1) else {
            return other.count();
        };
        let (mut more, mut less, mut far) = (u32::MAX, 0_u32, self.count);
        for one in other {
            let same = self.places(one);
            let down = same | less;
            let along = ((same & more).wrapping_add(more) ^ more) | same;
            let grows = less | !(along | more);
            let shrinks = more & along;
            far += (grows >> last & 1) as usize;
            far -= (shrinks >> last & 1) as usize;
            let grows = grows << 1 | 1;
            more = shrinks << 1 | !(down | grows);
            less = grows & down;
        }
        far
    }
}

#[cfg(test)]
mod tests {
    use super::{CHARS, Word, fits_nothing, left};
    use crate::web::routes::{Piece, Segment};

    /// What is left, in the plainest way: a rest becomes as many parameters as
    /// are needed, then both are taken apart from the beginning and from the
    /// end.
    fn plain(path: &[Segment], pieces: &[Piece<'_>]) -> (usize, Option<usize>, Option<usize>) {
        #[derive(Clone, Copy)]
        enum Own<'a> {
            Word(&'a str),
            Any,
        }
        let mut own = Vec::new();
        let mut place = Vec::new();
        for (n, segment) in path.iter().enumerate() {
            match segment {
                Segment::Literal(text) => own.push(Own::Word(text)),
                Segment::Param(_) => own.push(Own::Any),
                Segment::Rest(_) => {
                    own.push(Own::Any);
                    place.push(n);
                    while own.len() < pieces.len() {
                        own.push(Own::Any);
                        place.push(n);
                    }
                    break;
                }
            }
            place.push(n);
        }
        let fits = |own: Own<'_>, piece: Piece<'_>| match (own, piece) {
            (Own::Word(word), Piece::Literal(text)) => word == text,
            (Own::Word(_), Piece::Hole) => false,
            (Own::Any, piece) => !matches!(piece, Piece::Literal("" | "..")),
        };
        let (mut from, mut a, mut b) = (0, own.len(), pieces.len());
        while from < a && from < b && fits(own[from], pieces[from]) {
            from += 1;
        }
        while from < a && from < b && fits(own[a - 1], pieces[b - 1]) {
            a -= 1;
            b -= 1;
        }
        (
            (a - from).max(b - from),
            (from < b).then_some(from),
            (from < a).then(|| place[from]),
        )
    }

    fn all<T: Clone>(atoms: &[T], longest: usize) -> Vec<Vec<T>> {
        let mut all = vec![Vec::new()];
        let mut last = all.clone();
        for _ in 0..longest {
            last = last
                .iter()
                .flat_map(|one| {
                    atoms.iter().map(|atom| {
                        let mut one = one.clone();
                        one.push(atom.clone());
                        one
                    })
                })
                .collect();
            all.extend(last.iter().cloned());
        }
        all
    }

    #[test]
    fn what_is_left_is_what_a_plain_count_leaves() {
        let segments = [
            Segment::Literal("a".into()),
            Segment::Literal("b".into()),
            Segment::Param(None),
            Segment::Rest(None),
        ];
        let pieces = [
            Piece::Literal("a"),
            Piece::Literal("b"),
            Piece::Literal(""),
            Piece::Literal(".."),
            Piece::Hole,
        ];
        let paths = all(&pieces, 5);
        for route in all(&segments, 4) {
            for path in &paths {
                let odd: Vec<usize> = (0..path.len()).filter(|&n| fits_nothing(path[n])).collect();
                let found = left(&route, path, &odd);
                assert_eq!(
                    (found.count, found.piece, found.segment),
                    plain(&route, path),
                    "{route:?} {path:?}"
                );
            }
        }
    }

    /// How far two texts are apart.
    fn apart(one: &str, other: &str) -> usize {
        Word::new(one).apart(other)
    }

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
                assert_eq!(apart(a, b), far, "{a} {b}");
            }
        }
        // The first 32 of each, and no more of one than of the other.
        let ends = |count: usize, end: &str| "x".repeat(count) + end;
        assert_eq!(apart(&ends(31, "a"), &ends(31, "b")), 1);
        assert_eq!(apart(&ends(32, "a"), &ends(32, "b")), 0);
        let long = "x".repeat(CHARS);
        assert_eq!(apart(&long, &format!("{long}yy")), 0);
        assert_eq!(apart(&long, ""), CHARS);
        assert_eq!(apart("", &long), CHARS);
        assert_eq!(apart(&long, &"y".repeat(CHARS + 1)), CHARS);
    }

    /// The distance by its table, cell by cell.
    fn plain_apart(one: &[char], other: &[char]) -> usize {
        let one = &one[..one.len().min(CHARS)];
        let mut row: Vec<usize> = (0..=one.len()).collect();
        for (n, to) in other.iter().take(CHARS).enumerate() {
            let mut next = vec![n + 1];
            for (at, from) in one.iter().enumerate() {
                let change = row[at] + usize::from(from != to);
                next.push(change.min(row[at + 1] + 1).min(next[at] + 1));
            }
            row = next;
        }
        row[one.len()]
    }

    #[test]
    fn the_distance_is_that_of_the_plain_table() {
        // All short texts, and then long ones in which few letters repeat.
        let letters = ['a', 'b', '名'];
        let short = all(&letters, 4);
        let mut state = 0x9e37_79b9_u64;
        let mut draw = |most: usize| {
            state = state.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
            (state >> 33) as usize % most
        };
        let mut long = Vec::new();
        for n in 0..200 {
            let one: Vec<char> = (0..CHARS + 3 - n % 8).map(|_| letters[draw(3)]).collect();
            let mut other = one.clone();
            for _ in 0..n % 40 {
                let at = draw(other.len());
                match draw(3) {
                    0 => other[at] = letters[draw(3)],
                    1 => other.insert(at, letters[draw(3)]),
                    _ => _ = other.remove(at),
                }
            }
            long.extend([one, other]);
        }
        for texts in [short, long] {
            for one in &texts {
                let word = Word::new(&one.iter().collect::<String>());
                for other in &texts {
                    let text: String = other.iter().collect();
                    let far = plain_apart(one, other);
                    assert_eq!(word.apart(&text), far, "{one:?} {text}");
                }
            }
        }
    }
}
