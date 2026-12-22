//! The functions that take a pattern: `matches`, `find`, `find_all` and
//! `replace_all` (§6.7(4) and (5), §26.4), and the time they take (T-RT-05).
//!
//! What each construct means is in `text_pattern_syntax.rs`. Here whole
//! patterns are compared with a backtracking matcher over a `Vec<char>`,
//! written from the definitions: it tries every way to match in order of
//! preference, and takes exponential time for it.

#![forbid(unsafe_code)]
// Miri takes seconds to compile one pattern, and there are hundreds. None of
// this is `unsafe` code; the patterns of `text_values.rs`, whose matches
// become runtime values, do run there.
#![cfg(not(miri))]

use std::borrow::Cow;
use std::time::{Duration, Instant};

use proptest::prelude::*;
use proptest::test_runner::Config;
use ryo_rt::text::re2::{self, Look, Node};
use ryo_rt::text::{self, Pattern, TextFault};

fn pattern(p: &str) -> Pattern {
    Pattern::new(p).unwrap_or_else(|e| panic!("{p}: {e:?}"))
}

/// The matches as texts with their positions.
fn all<'t>(p: &str, s: &'t str) -> Vec<(&'t str, i64, i64)> {
    let p = pattern(p);
    p.find_all(s).map(|m| (m.text, m.start, m.end)).collect()
}

fn replaced(p: &str, s: &str, to: &str) -> String {
    pattern(p).replace_all(s, to).unwrap().into_owned()
}

// ── matches ─────────────────────────────────────────────────────────────

#[test]
fn matches_tests_the_whole_text_6_7_5() {
    let p = pattern("a+b");
    assert!(p.matches("aab"));
    assert!(!p.matches("xaab") && !p.matches("aabx") && !p.matches("aab\n") && !p.matches(""));
    // Not the first match, if another reaches the end.
    assert!(pattern("a|ab").matches("ab"));
    assert!(pattern("a*?").matches("aaa"));
    // The branches are one condition: the ends are of all of them.
    assert!(!pattern("a|b").matches("ac") && !pattern("a|b").matches("cb"));
    let code = pattern("[A-Z]{2}[0-9]{4}");
    assert!(code.matches("RY2026"));
    assert!(!code.matches("RY2026 ") && !code.matches("RY202"));
}

#[test]
fn flags_cannot_undo_the_whole_text_6_7_5() {
    assert!(!pattern("(?m)^a$").matches("a\nb"));
    assert!(pattern("(?m)a$\n^b").matches("a\nb"));
    assert!(!pattern("(?U)a").matches("aa"));
    assert!(!pattern("a|").matches("b"));
}

// ── find ────────────────────────────────────────────────────────────────

#[test]
fn find_searches_within_the_text_6_7_5() {
    let m = pattern("b+")
        .find("aabbcb")
        .map(|m| (m.text, m.start, m.end));
    assert_eq!(m, Some(("bb", 2, 4)));
    assert_eq!(pattern("x").find("aabbcb"), None);
    // The first position first, and then what the pattern prefers.
    assert_eq!(all("b|aab", "aab")[0], ("aab", 0, 3));
    assert_eq!(all("a|aab", "aab")[0], ("a", 0, 1));
}

#[test]
fn a_match_has_positions_in_scalar_values_26_4() {
    let s = "é€😀-é€😀";
    assert_eq!(all("€.", s), [("€😀", 1, 3), ("€😀", 5, 7)]);
    for (found, start, end) in all("€|😀", s) {
        assert_eq!(text::slice(s, start, end), Ok(found));
        assert_eq!(end - start, text::len(found));
    }
    // Both ends count, whatever is between: three lengths of characters.
    let long = "é".repeat(100) + "x" + &"😀".repeat(70) + "x" + &"a".repeat(90) + "x";
    assert_eq!(
        all("x", &long),
        [("x", 100, 101), ("x", 171, 172), ("x", 262, 263)]
    );
}

#[test]
fn a_match_has_its_groups_26_4() {
    let m = pattern("(a)(b)?(c|(d))").find("xad").unwrap();
    // `groups` holds `$1` first, and `null` for one that took no part.
    assert_eq!(m.groups[..], [Some("a"), None, Some("d"), Some("d")]);
    assert_eq!((m.text, m.start, m.end), ("ad", 1, 3));
    assert!(pattern("ad").find("xad").unwrap().groups.is_empty());
    // An empty match of a group is not the same as none.
    assert_eq!(pattern("(b*)a").find("a").unwrap().groups[..], [Some("")]);
    // A group in a repetition has what it matched last.
    assert_eq!(
        pattern("(?:(a)|b)*").find("ab").unwrap().groups[..],
        [Some("a")]
    );
    assert_eq!(
        pattern("(a|b)*").find("ab").unwrap().groups[..],
        [Some("b")]
    );
}

#[test]
fn a_match_has_all_its_groups_however_many_26_4() {
    // Beyond some hundred groups another engine finds them: `text_memory.rs`
    // says why. The second of each pair takes part where there is a `-`.
    let pairs = 300;
    let p = pattern(&r"(\w)(-)?".repeat(pairs));
    assert_eq!(p.groups(), 2 * pairs);
    let letters = ["e", "b", "7", "_", "z"];
    let letter = |i: usize| letters[i % letters.len()];
    let dash = |i: usize| i.is_multiple_of(3).then_some("-");
    let one: String = (0..pairs)
        .flat_map(|i| [letter(i), dash(i).unwrap_or("")])
        .collect();
    let text = format!("€{one} {one}€{one}");
    let found: Vec<_> = p.find_all(&text).collect();
    assert_eq!(found.len(), 3);
    for (n, m) in found.iter().enumerate() {
        assert_eq!(m.text, one);
        assert_eq!(m.start, 1 + n as i64 * (text::len(&one) + 1));
        assert_eq!(m.end, m.start + text::len(&one));
        for i in 0..pairs {
            assert_eq!(m.groups[2 * i], Some(letter(i)), "{n} {i}");
            assert_eq!(m.groups[2 * i + 1], dash(i), "{n} {i}");
        }
    }
    assert_eq!(p.find(&text).as_ref(), found.first());
    assert!(p.matches(&one) && !p.matches(&text));
    let to = p.replace_all(&text, "$1$2$3$4$5").unwrap();
    assert_eq!(to, "€e-b7 e-b7€e-b7");
}

// ── find_all ────────────────────────────────────────────────────────────

#[test]
fn find_all_goes_from_left_to_right_26_4() {
    assert_eq!(
        all("a.", "abacad"),
        [("ab", 0, 2), ("ac", 2, 4), ("ad", 4, 6)]
    );
    // No match overlaps another.
    assert_eq!(all("aa", "aaaaa"), [("aa", 0, 2), ("aa", 2, 4)]);
    assert_eq!(all("x", "abc"), []);
    assert_eq!(all("a", ""), []);
    // An assertion sees the whole text, not only what is left of it.
    assert_eq!(all("^a", "aaa"), [("a", 0, 1)]);
    assert_eq!(all(r"\ba", "aa a"), [("a", 0, 1), ("a", 3, 4)]);
    let groups: Vec<_> = pattern(r"(\w)=(\d)?")
        .find_all("a=1 b=")
        .map(|m| m.groups)
        .collect();
    assert_eq!(groups[0][..], [Some("a"), Some("1")]);
    assert_eq!(groups[1][..], [Some("b"), None]);
}

#[test]
fn find_all_and_empty_matches_26_4() {
    assert_eq!(all("", "é€"), [("", 0, 0), ("", 1, 1), ("", 2, 2)]);
    assert_eq!(all("", ""), [("", 0, 0)]);
    // None right at the end of the match before it.
    assert_eq!(all("a*", "aab"), [("aa", 0, 2), ("", 3, 3)]);
    assert_eq!(all("a*", "baac"), [("", 0, 0), ("aa", 1, 3), ("", 4, 4)]);
    assert_eq!(all("a*?", "aa"), [("", 0, 0), ("", 1, 1), ("", 2, 2)]);
    assert_eq!(all("|a", "aa"), [("", 0, 0), ("", 1, 1), ("", 2, 2)]);
    assert_eq!(all("$", "ab"), [("", 2, 2)]);
}

#[test]
fn find_all_is_an_iterator_that_ends_26_4() {
    let p = pattern("a");
    let mut found = p.find_all("ba");
    assert_eq!(found.next().map(|m| m.start), Some(1));
    assert_eq!(found.next(), None);
    assert_eq!(found.next(), None);
    assert!(!format!("{found:?}").is_empty());
}

// ── replace_all ─────────────────────────────────────────────────────────

#[test]
fn replace_all_replaces_every_match_26_4() {
    assert_eq!(replaced(r"\d+", "a1b22", "#"), "a#b#");
    assert_eq!(replaced("é", "éaé", "€€"), "€€a€€");
    assert_eq!(replaced("a", "aaa", ""), "");
    assert_eq!(replaced("", "é€", "-"), "-é-€-");
    assert_eq!(replaced("a*", "baac", "x"), "xbxcx");
    assert!(matches!(
        pattern("x").replace_all("abc", "y"),
        Ok(Cow::Borrowed("abc"))
    ));
}

#[test]
fn a_dollar_and_a_digit_stand_for_a_group_26_4() {
    assert_eq!(replaced(r"(\w+) (\w+)", "ab cd", "$2 $1"), "cd ab");
    assert_eq!(replaced("(a)(b)?", "aab", "[$1$2]"), "[a][ab]");
    // `$12` is group 1 and a `2`; there is no group 10.
    assert_eq!(replaced("(a)", "a", "$12"), "a2");
    let nine = "(1)(2)(3)(4)(5)(6)(7)(8)(9)(a)";
    assert_eq!(
        replaced(nine, "123456789a", "$9$8$7$6$5$4$3$2$1$10"),
        "98765432110"
    );
    // What a group matched is put in as it is.
    assert_eq!(replaced("(.+)", "$1$2", "<$1>"), "<$1$2>");
}

#[test]
fn any_other_dollar_is_itself_26_4() {
    for to in [
        "$", "$$", "$0", "$x", "${1}", "a$", "$ 1", r"\1", "$é", "$-1", "$０",
    ] {
        assert_eq!(replaced("(a)", "a", to), to);
    }
    assert_eq!(replaced("(a)", "a", "$$1"), "$a");
}

#[test]
fn a_group_the_pattern_does_not_have_faults_26_4() {
    let fault = Err(TextFault::NoSuchGroup);
    assert_eq!(pattern("a").replace_all("a", "$1"), fault);
    assert_eq!(pattern("(a)").replace_all("a", "$1$2"), fault);
    assert_eq!(pattern("(?:a)").replace_all("a", "$1"), fault);
    // The program is as wrong when nothing matches.
    assert_eq!(pattern("(a)").replace_all("", "$2"), fault);
    // One that is there and took no part is another matter.
    assert_eq!(replaced("a(b)?(c)?", "ab", "[$2]"), "[]");
}

// ── Shared by workers ───────────────────────────────────────────────────

#[test]
fn one_pattern_serves_every_worker_6_7_4() {
    fn shared<T: Send + Sync + 'static>() {}
    shared::<Pattern>();
    let p = pattern(r"(\w+)@(\w+)");
    let s = "ana@b, eva@c. ".repeat(200);
    let alone: Vec<_> = p.find_all(&s).collect();
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| assert_eq!(p.find_all(&s).collect::<Vec<_>>(), alone));
        }
    });
}

// ── Time ────────────────────────────────────────────────────────────────

/// Asserts that a function takes time linear in its input, up to 1 MiB:
/// four times the text may take well under the sixteen times that a
/// quadratic one would. A busy machine gets a few tries.
fn linear(name: &str, text: impl Fn(usize) -> String, run: impl Fn(&str)) {
    let (small, large) = (text(1 << 18), text(1 << 20));
    let time = |s: &str, times: u32| {
        let start = Instant::now();
        for _ in 0..times {
            run(s);
        }
        start.elapsed()
    };
    // A busy system stops a thread every few milliseconds for as long or
    // longer. A run that ends before the first stop would look quick beside
    // one that does not, so quick ones are repeated until both have some.
    let least = Duration::from_millis(15).as_nanos();
    let mut seen = Vec::new();
    for _ in 0..5 {
        let once = time(&small, 1).as_nanos().max(1);
        let times = 1 + (least / once).min(10_000) as u32;
        let (a, b) = (time(&small, times), time(&large, times));
        if b < a * 8 {
            return;
        }
        seen.push((times, a, b));
    }
    panic!("{name}: {seen:?}");
}

/// Patterns that take a backtracking matcher exponential time, or a high
/// power of the length, on the text beside them.
const PATHOLOGICAL: [(&str, &str); 5] = [
    ("(a*)*b", "a"),
    ("(a|aa)+$b", "a"),
    ("(?:a?){50}a{50}b", "a"),
    (r"(\w+\s?)*!", "word "),
    ("(.*)(.*)(.*)(.*)(.*)x", "ab"),
];

#[test]
fn a_pathological_pattern_is_linear_6_7_4() {
    for (p, unit) in PATHOLOGICAL {
        let compiled = pattern(p);
        let text = |n: usize| unit.repeat(n / unit.len());
        linear(p, text, |s| assert!(!compiled.matches(s)));
        linear(p, text, |s| assert_eq!(compiled.find(s), None));
        linear(p, text, |s| assert_eq!(compiled.find_all(s).count(), 0));
        linear(p, text, |s| {
            assert_eq!(compiled.replace_all(s, "-").unwrap(), s)
        });
    }
}

#[test]
fn many_matches_are_linear_6_7_4() {
    // Every search looks to the end of the text for its preferred branch
    // before it settles for one character: found one by one, the matches
    // of 1 MiB would take the square of it.
    for (p, unit, matches) in [
        (".*[^A-Z]|[A-Z]", "A", 1),
        ("(.*[^A-Z])|([A-Z])", "A", 1),
        ("(?s).*b|a", "a", 1),
        ("a*?b|(a)", "a", 1),
        ("a[^b]*b|a", "ac", 2),
        (r"\w+@\w+|\w", "a", 1),
    ] {
        let compiled = pattern(p);
        let text = |n: usize| unit.repeat(n / unit.len());
        linear(p, text, |s| {
            assert_eq!(compiled.find_all(s).count(), s.len() / matches);
        });
        let to = if compiled.groups() > 0 { "[$1]" } else { "-" };
        linear(p, text, |s| {
            assert!(matches!(compiled.replace_all(s, to), Ok(Cow::Owned(_))));
        });
    }
}

#[test]
fn checking_a_pattern_is_linear_6_7_4() {
    // Each is read to its end. The first two begin over and over what only
    // a `:]` ends, and there is none.
    for unit in ["[[:", "[^[:a", "[a-z", "(", "(?i)"] {
        linear(
            unit,
            |n| unit.repeat(n / unit.len()),
            |s| {
                let e = re2::check(s).err();
                assert!(e.is_none_or(|e| e.end == s.len()), "{e:?}");
            },
        );
    }
}

#[test]
fn positions_are_counted_once_26_4() {
    // A match at every other character, none of them ASCII.
    let p = pattern("é");
    linear(
        "é",
        |n| "é€".repeat(n / 5),
        |s| {
            assert!(
                p.find_all(s)
                    .enumerate()
                    .all(|(i, m)| m.start == 2 * i as i64)
            )
        },
    );
}

// ── The reference ───────────────────────────────────────────────────────

/// What a way to match has so far: for `$0` and each group, its start and
/// its end.
type Slots = Vec<Option<usize>>;

struct Reference<'t> {
    text: &'t [char],
    /// How many more steps it may take.
    steps: u32,
}

impl Reference<'_> {
    /// Tries the ways `node` can match at `i`, in order of preference,
    /// until `then` accepts where one ends.
    fn run(
        &mut self,
        node: &Node,
        i: usize,
        slots: &mut Slots,
        then: &mut dyn FnMut(&mut Self, usize, &mut Slots) -> bool,
    ) -> bool {
        if self.steps == 0 {
            return false;
        }
        self.steps -= 1;
        match node {
            Node::Empty => then(self, i, slots),
            Node::Set(set) => {
                self.text.get(i).is_some_and(|c| set.contains(*c)) && then(self, i + 1, slots)
            }
            Node::Look(look) => self.holds(*look, i) && then(self, i, slots),
            Node::Group(n, inner) => {
                let n = 2 * *n as usize;
                let before = slots[n];
                slots[n] = Some(i);
                let found = self.run(inner, i, slots, &mut |m, end, slots| {
                    let before = slots[n + 1];
                    slots[n + 1] = Some(end);
                    let found = then(m, end, slots);
                    if !found {
                        slots[n + 1] = before;
                    }
                    found
                });
                if !found {
                    slots[n] = before;
                }
                found
            }
            Node::Concat(nodes) => self.sequence(nodes, i, slots, then),
            Node::Alternate(nodes) => nodes.iter().any(|n| self.run(n, i, slots, then)),
            Node::Repeat {
                node,
                min,
                max,
                greedy,
            } => self.repeat(node, (*min, *max, *greedy), i, slots, then),
        }
    }

    fn sequence(
        &mut self,
        nodes: &[Node],
        i: usize,
        slots: &mut Slots,
        then: &mut dyn FnMut(&mut Self, usize, &mut Slots) -> bool,
    ) -> bool {
        match nodes {
            [] => then(self, i, slots),
            [node, rest @ ..] => self.run(node, i, slots, &mut |m, i, slots| {
                m.sequence(rest, i, slots, then)
            }),
        }
    }

    /// `x{n,m}` is `n` times `x` and then `x` or nothing, `m - n` times,
    /// one inside another; `x{n,}` is `n - 1` times `x` and then `x+`.
    fn repeat(
        &mut self,
        node: &Node,
        (min, max, greedy): (u32, Option<u32>, bool),
        i: usize,
        slots: &mut Slots,
        then: &mut dyn FnMut(&mut Self, usize, &mut Slots) -> bool,
    ) -> bool {
        if max == Some(0) {
            return then(self, i, slots);
        }
        if min == 0 && !greedy && then(self, i, slots) {
            return true;
        }
        let once_more = if max.is_none() && min <= 1 {
            self.plus(node, greedy, true, i, slots, then)
        } else {
            let left = (min.saturating_sub(1), max.map(|m| m - 1), greedy);
            self.run(node, i, slots, &mut |m, end, slots| {
                m.repeat(node, left, end, slots, then)
            })
        };
        once_more || min == 0 && greedy && then(self, i, slots)
    }

    /// `x+`. One `x` that takes nothing is enough of them; a further one
    /// that takes nothing would lead back to where it began, and is no way
    /// to match.
    fn plus(
        &mut self,
        node: &Node,
        greedy: bool,
        first: bool,
        i: usize,
        slots: &mut Slots,
        then: &mut dyn FnMut(&mut Self, usize, &mut Slots) -> bool,
    ) -> bool {
        self.run(node, i, slots, &mut |m, end, slots| {
            if end == i {
                return first && then(m, end, slots);
            }
            !greedy && then(m, end, slots)
                || m.plus(node, greedy, false, end, slots, then)
                || greedy && then(m, end, slots)
        })
    }

    fn holds(&self, look: Look, i: usize) -> bool {
        let word = |i: Option<usize>| {
            i.and_then(|i| self.text.get(i))
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_')
        };
        let boundary = word(i.checked_sub(1)) != word(Some(i));
        match look {
            Look::TextStart => i == 0,
            Look::TextEnd => i == self.text.len(),
            Look::LineStart => i == 0 || self.text[i - 1] == '\n',
            Look::LineEnd => i == self.text.len() || self.text[i] == '\n',
            Look::Word => boundary,
            Look::NotWord => !boundary,
        }
    }
}

/// Every match, by the definition of `find_all`: the first position from
/// where the last ended at which there is one, but no empty one there.
/// `None` if the reference takes too long.
fn reference(p: &str, text: &[char]) -> Option<(bool, Vec<Slots>)> {
    let syntax = re2::check(p).unwrap();
    let mut m = Reference {
        text,
        steps: 30_000,
    };
    let empty: Slots = vec![None; 2 * (syntax.groups as usize + 1)];
    let whole = m.run(&syntax.root, 0, &mut empty.clone(), &mut |m, end, _| {
        end == m.text.len()
    });
    let mut found: Vec<Slots> = Vec::new();
    let (mut at, mut last) = (0, None);
    while at <= text.len() {
        let mut slots = empty.clone();
        let mut end = 0;
        let ok = m.run(&syntax.root, at, &mut slots, &mut |_, e, _| {
            end = e;
            true
        });
        if !ok || end == at && last == Some(at) {
            at += 1;
            continue;
        }
        (slots[0], slots[1]) = (Some(at), Some(end));
        found.push(slots);
        (at, last) = (end, Some(end));
    }
    (m.steps > 0).then_some((whole, found))
}

/// Patterns with every kind of node.
fn any_pattern() -> impl Strategy<Value = String> {
    let leaf = prop::sample::select(vec![
        "a", "b", "é", "😀", ".", "(?s).", "[ab]", "[^a]", r"\w", r"\W", r"\s", "(?i)A", "", "^",
        "$", "(?m)^", "(?m)$", r"\b", r"\B", r"\pL", r"\z", "ab",
    ])
    .prop_map(|s| {
        if s.starts_with("(?") {
            format!("(?:{s})")
        } else {
            s.to_owned()
        }
    });
    leaf.prop_recursive(4, 16, 3, |inner| {
        let repeat = prop::sample::select(vec![
            "*", "+", "?", "*?", "+?", "??", "{2}", "{0,2}", "{1,2}?", "{2,}", "{0}", "{1,}?",
        ]);
        prop_oneof![
            3 => prop::collection::vec(inner.clone(), 2..4).prop_map(|v| v.concat()),
            2 => prop::collection::vec(inner.clone(), 2..4).prop_map(|v| format!("(?:{})", v.join("|"))),
            2 => inner.clone().prop_map(|p| format!("({p})")),
            3 => (inner, repeat).prop_map(|(p, r)| format!("(?:{p}){r}")),
        ]
    })
}

fn any_text() -> impl Strategy<Value = Vec<char>> {
    let c = prop::sample::select(vec!['a', 'a', 'b', 'A', 'é', '😀', '\n', ' ', '-']);
    prop::collection::vec(c, 0..9)
}

proptest! {
    #![proptest_config(Config {
        cases: Config::default().cases * 8,
        failure_persistence: None,
        ..Config::default()
    })]

    #[test]
    fn patterns_agree_with_the_reference_6_7_4(p in any_pattern(), chars in any_text()) {
        let Some((whole, expected)) = reference(&p, &chars) else {
            return Ok(());
        };
        let s: String = chars.iter().collect();
        let compiled = pattern(&p);
        prop_assert_eq!(compiled.matches(&s), whole);
        let part = |slots: &Slots, n: usize| -> Option<String> {
            Some(chars[slots[2 * n]?..slots[2 * n + 1]?].iter().collect())
        };
        let found: Vec<_> = compiled.find_all(&s).collect();
        prop_assert_eq!(found.len(), expected.len(), "{} in {:?}: {:?}", p, s, found);
        let mut rebuilt = String::new();
        let mut copied = 0;
        for (m, slots) in found.iter().zip(&expected) {
            let (start, end) = (slots[0].unwrap(), slots[1].unwrap());
            prop_assert_eq!((m.start, m.end), (start as i64, end as i64), "{} in {:?}", p, s);
            prop_assert_eq!(Some(m.text.to_owned()), part(slots, 0));
            let groups: Vec<_> = (1..slots.len() / 2).map(|n| part(slots, n)).collect();
            let got: Vec<_> = m.groups.iter().map(|g| g.map(str::to_owned)).collect();
            prop_assert_eq!(got, groups.clone(), "{} in {:?}", p, s);
            rebuilt.extend(&chars[copied..start]);
            rebuilt.push('<');
            rebuilt.push_str(groups.first().cloned().flatten().as_deref().unwrap_or(""));
            rebuilt.push('>');
            copied = end;
        }
        rebuilt.extend(&chars[copied..]);
        prop_assert_eq!(compiled.find(&s), found.into_iter().next());
        let to = if compiled.groups() > 0 { "<$1>" } else { "<>" };
        prop_assert_eq!(compiled.replace_all(&s, to).unwrap(), rebuilt);
    }
}
