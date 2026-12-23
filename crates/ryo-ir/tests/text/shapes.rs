//! Functions made at random, of shapes that no front end makes: any block
//! goes to any other, handlers stand in each other and share what follows
//! them, and a cycle can be entered in several places.
//!
//! They are nearly right. Each block has a set of owned registers that are to
//! be full where it begins, one of a few, and its code ends by making true
//! what the next one asks. What it does between is by chance.

#![allow(dead_code)]

use std::fmt::Write;

use crate::machine::Random;

/// `r0` to `r3` are the parameters: a text, a number, a truth value and a
/// list that is moved. Then the texts it owns, a list, what it borrows, and
/// numbers.
const TEXTS: [u32; 3] = [4, 5, 6];
const LIST: u32 = 3;
const NUMBERS: [u32; 3] = [11, 12, 13];
const HEAD: &str = "  r0: ref t4
  r1: t1
  r2: t0
  r3: own t13
  r4: own t4
  r5: own t4
  r6: own t4
  r7: ref(r3) t4
  r8: ref(r3) t4
  r9: ref(r4) t4
  r10: ref t4
  r11: t1
  r12: t1
  r13: t1
  r14: own t4
  r15: own t14
  r16: ref(r15) t4
  r17: cursor
  r18: ref t15
  r19: ref t4
  r20: ref t4
";
/// The failure of handler `h` is in register `FAILURE + h`.
const FAILURE: u32 = 21;

struct Shape<'r> {
    random: &'r mut Random,
    code: String,
    /// What is full, as far as this knows.
    full: Vec<u32>,
    /// The handler around the sites of this block.
    handler: Option<usize>,
    /// For each handler, its kind, the one around it, and what it needs.
    handlers: Vec<(&'static str, Option<usize>, Vec<u32>)>,
    waits: bool,
}

impl Shape<'_> {
    fn line(&mut self, text: &str) {
        writeln!(self.code, "  {text}").unwrap();
    }

    fn site(&mut self, text: &str) {
        let line = 1 + self.random.below(9);
        let handler = self.handler.filter(|h| self.fits(*h));
        let handler = handler.map_or(String::new(), |h| format!(" h{h}"));
        self.line(&format!("{text} @ src0:{line}:0{handler}"));
    }

    /// Whether what a handler and those around it need is full.
    fn fits(&self, mut h: usize) -> bool {
        loop {
            let (_, outer, needs) = &self.handlers[h];
            if !needs.iter().all(|r| self.full.contains(r)) {
                return false;
            }
            match outer {
                Some(o) => h = *o,
                None => return true,
            }
        }
    }

    fn fill(&mut self, r: u32) {
        match r {
            LIST => self.line("r3 = new_list ()"),
            _ => self.line(&format!("r{r} = retain r0")),
        }
        self.full.push(r);
    }

    fn object(&mut self) {
        self.line("r14 = retain r0");
        self.line("r15 = new_object t14, {r14, r1, absent}");
    }

    fn release(&mut self, r: u32) {
        self.line(&format!("release r{r}"));
        self.full.retain(|f| *f != r);
    }

    fn become_full(&mut self, wanted: &[u32]) {
        for r in self.full.clone() {
            if !wanted.contains(&r) {
                self.release(r);
            }
        }
        for r in wanted {
            if !self.full.contains(r) {
                self.fill(*r);
            }
        }
    }

    /// Something that leaves the same registers full, or nearly.
    fn something(&mut self) {
        let number = *self.random.of(&NUMBERS);
        let other = *self.random.of(&NUMBERS);
        let text = *self.random.of(&TEXTS);
        let full = self.full.clone();
        let is_there = |r: u32| full.contains(&r);
        match self.random.below(18) {
            0 => self.line(&format!("r{number} = const k1")),
            1 => self.site(&format!("r{number} = int_add r{other}, r1")),
            2 => self.site(&format!("r{number} = call f0, (r0)")),
            3 if is_there(text) => self.line(&format!("r{number} = len r{text}")),
            4 if is_there(LIST) => {
                let part = 7 + self.random.below(2);
                self.site(&format!("r{part} = list_get r3, r{other}, proved=false"));
                if self.random.one_in(2) {
                    self.line(&format!("r{number} = len r{part}"));
                }
            }
            5 if is_there(LIST) => {
                self.line("r14 = retain r0");
                self.site("list_append r3, r14");
            }
            6 if is_there(4) => {
                self.line("r9 = copy r4");
                self.site(&format!("r{number} = call f0, (r9)"));
            }
            7 if self.waits => self.site("call_wait f3, ()"),
            8 if is_there(text) => {
                self.full.retain(|r| *r != text);
                self.site(&format!("call f1, (move r{text})"));
            }
            9 if !is_there(text) => self.fill(text),
            10 => {
                self.object();
                self.line("r16 = field_get r15, .0");
                self.site(&format!("r{number} = call f0, (r16)"));
                self.line("release r15");
            }
            // This is gone, now and then.
            11 => {
                self.object();
                self.line("r16 = field_get r15, .0");
                let [a, b] = ["release r15", "r11 = len r16"];
                let is_late = self.random.one_in(4);
                self.line(if is_late { a } else { b });
                self.line(if is_late { b } else { a });
            }
            // One of these may be gone, or was never there.
            12 if self.random.one_in(4) => {
                let part = 7 + self.random.below(3);
                self.line(&format!("r{number} = len r{part}"));
            }
            13 => {
                self.object();
                self.line("r14 = retain r10");
                self.site("store r15, .0, r14");
                self.line("r16 = field_get r15, .0");
                self.line("r14 = retain r0");
                self.site("r14 = exchange r15, .0, r14");
                self.line("release r14");
                self.line("release r15");
            }
            14 => self.site("signal_check hold"),
            15 if !is_there(text) => {
                self.site(&format!("r{text} = call f2, ()"));
                self.full.push(text);
            }
            _ => self.site(&format!("r{number} = int_add r{number}, r{number}")),
        }
    }
}

/// A function `f5`, without its maps.
pub fn shape(random: &mut Random) -> String {
    let blocks = 2 + random.below(9);
    let handlers = random.below(4);
    let waits = random.one_in(2);
    // Few sets, so that many blocks can go to each other.
    let sets: Vec<Vec<u32>> = (0..1 + random.below(3))
        .map(|_| {
            let mut set: Vec<u32> = TEXTS.into_iter().filter(|_| random.one_in(2)).collect();
            if !random.one_in(4) {
                set.push(LIST);
            }
            set
        })
        .collect();
    let set_of: Vec<usize> = (0..blocks).map(|_| random.below(sets.len())).collect();
    let kinds = ["catch", "catch faults", "cleanup", "cleanup"];
    let handlers: Vec<_> = (0..handlers)
        .map(|h| {
            let outer = (h > 0 && !random.one_in(3)).then(|| random.below(h));
            let needs: Vec<u32> = sets[random.below(sets.len())].clone();
            let needs = needs.into_iter().filter(|_| !random.one_in(3)).collect();
            (*random.of(&kinds), outer, needs)
        })
        .collect();

    let how = if waits { "suspending" } else { "direct" };
    let mut code = format!(
        "fn f5 \"it\" function src0:9:0 {how} (t4 borrow, t1 borrow, t0 borrow, t13 move, ) -> (t1)\n{HEAD}"
    )
    .replace(", )", ")");
    for h in 0..handlers.len() {
        writeln!(code, "  r{}: own failure", FAILURE + h as u32).unwrap();
    }
    for (h, (kind, outer, _)) in handlers.iter().enumerate() {
        let entry = blocks + h;
        write!(code, "  h{h}: {kind} b{entry} r{}", FAILURE + h as u32).unwrap();
        if let Some(o) = outer {
            write!(code, " outer h{o}").unwrap();
        }
        code.push('\n');
    }

    let mut s = Shape {
        random,
        code,
        full: Vec::new(),
        handler: None,
        handlers,
        waits,
    };
    for b in 0..blocks + s.handlers.len() {
        writeln!(s.code, "b{b}:").unwrap();
        let caught = b.checked_sub(blocks);
        s.handler = match caught {
            // What it fails into stands around it, or nothing.
            Some(h) => s.handlers[h].1,
            None if s.handlers.is_empty() || s.random.one_in(4) => None,
            None => Some(s.random.below(s.handlers.len())),
        };
        s.full = match caught {
            Some(h) => s.handlers[h].2.clone(),
            None if b == 0 => vec![LIST],
            None => sets[set_of[b]].clone(),
        };
        if b == 0 {
            for r in NUMBERS {
                s.line(&format!("r{r} = const k1"));
            }
            s.line("r10 = const k0");
            if s.random.one_in(2) {
                // Some handlers can be reached only from here.
                let set = sets[set_of[0]].clone();
                s.become_full(&set);
            }
        } else if !s.random.one_in(12) {
            s.site(["signal_check deliver", "signal_check hold"][b % 2]);
        }
        // A site that failed may have been to write one of them.
        if caught.is_some() && !s.random.one_in(6) {
            for r in NUMBERS {
                s.line(&format!("r{r} = const k1"));
            }
        }
        let mut failure = caught.map(|h| FAILURE + h as u32);
        if let Some(r) = failure
            && s.random.one_in(2)
        {
            if s.random.one_in(2) {
                s.line(&format!("r11 = failure_kind r{r}"));
            }
            s.line(&format!("release r{r}"));
            failure = None;
        }
        for _ in 0..s.random.below(5) {
            s.something();
        }
        if let Some(r) = failure {
            if s.random.one_in(2) {
                s.site(&format!("rethrow r{r}"));
                continue;
            }
            s.line(&format!("release r{r}"));
        }
        // Where it goes: blocks that ask for the same.
        let set = s.random.below(sets.len());
        let to: Vec<usize> = (1..blocks).filter(|b| set_of[*b] == set).collect();
        let kind = s.random.below(9);
        if to.is_empty() || kind == 0 {
            if s.random.one_in(4) {
                s.site("fault internal, r0");
                continue;
            }
            s.become_full(&[]);
            let number = *s.random.of(&NUMBERS);
            s.line(&format!("return (r{number})"));
            continue;
        }
        s.become_full(&sets[set].clone());
        let [a, b, c] = [0; 3].map(|_| *s.random.of(&to));
        let (number, other) = (*s.random.of(&NUMBERS), *s.random.of(&NUMBERS));
        match kind {
            1 => s.line(&format!("switch r{number}, [b{a}, b{b}], b{c}")),
            2 => s.line(&format!("switch r{number}, [], b{a}")),
            3 if s.full.contains(&LIST) => {
                s.line(&format!("r7 = list_next r3, r{number}, b{a}, b{b}"));
            }
            4 => {
                let end = if number == other { 1 } else { other };
                s.line(&format!(
                    "range_next r{number}, r{end}, inclusive=false, b{a}, b{b}"
                ));
            }
            5 => s.line(&format!("jump b{a}")),
            _ => s.line(&format!("branch r2, b{a}, b{b}")),
        }
    }
    s.code
}
