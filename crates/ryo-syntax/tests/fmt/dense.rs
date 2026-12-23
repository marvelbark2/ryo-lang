//! Statements in which literals of several lines stand in brackets, operators
//! and markup, deep in blocks and with names of every width. A line that begins
//! at the margin has more room than any other, and what is broken decides where
//! those after it begin: that is what programs of the usual kind seldom reach.
//! Comments among them end lines too. Beside them calls that can stay closed
//! around the pair at their end, behind others that their author broke.

/// A statement in some blocks, chosen by a list of numbers.
pub struct Dense {
    choices: std::vec::IntoIter<u16>,
    /// How many elements are open.
    elements: usize,
}

impl Dense {
    pub fn program(choices: Vec<u16>) -> String {
        let mut dense = Dense {
            choices: choices.into_iter(),
            elements: 0,
        };
        let levels = dense.pick(12);
        let depth = 1 + dense.pick(4);
        let expr = dense.expr(depth);
        let end = match dense.pick(3) {
            0 => String::new(),
            1 => format!(" + {}", dense.name(80)),
            _ => format!(".j({})", dense.name(80)),
        };
        let (open, close) = ("if a {\n".repeat(levels), "}\n".repeat(levels));
        format!("fn f() {{\n{open}b = {expr}{end}\n{close}}}\n")
    }

    /// Calls in calls, of arguments that end with a pair, some of which their
    /// author broke.
    pub fn calls(choices: Vec<u16>) -> String {
        let mut dense = Dense {
            choices: choices.into_iter(),
            elements: 0,
        };
        let levels = dense.pick(6);
        let head = dense.name(60);
        let value = format!("{head}({})", dense.arguments(3));
        let value = match dense.pick(6) {
            0 | 1 => value,
            2 => format!("{value} catch _ => {}", dense.name(30)),
            3 => format!("{value} + {}", dense.name(30)),
            4 => format!("{value}.c().{}", dense.name(30)),
            _ => format!("<p>{{{value}}}{}</p>", dense.name(10)),
        };
        let (open, close) = ("if a {\n".repeat(levels), "}\n".repeat(levels));
        format!("fn f() {{\n{open}b = {value}\n{close}}}\n")
    }

    fn arguments(&mut self, depth: usize) -> String {
        let all: Vec<String> = (0..=self.pick(3)).map(|_| self.argument(depth)).collect();
        all.join(", ")
    }

    fn argument(&mut self, depth: usize) -> String {
        match self.pick(8) {
            0 => format!("x => {}", self.block(60)),
            1 => format!("(a + {})", self.operand(depth)),
            2 => format!("a ?? {}", self.operand(depth)),
            _ => self.operand(depth),
        }
    }

    fn operand(&mut self, depth: usize) -> String {
        let Some(depth) = depth.checked_sub(1) else {
            return self.name(40);
        };
        match self.pick(12) {
            0 | 1 => self.record(60),
            2 => format!("{}.b({})", self.record(20), self.arguments(depth)),
            3 => format!("[{}]", self.arguments(depth)),
            4 => format!("f({}).d({})", self.arguments(depth), self.arguments(depth)),
            5 => format!("c {{ {}; d }}", self.name(20)),
            6 => format!("c {}", self.block(20)),
            7 => self.literal(),
            8 => self.name(60),
            _ => format!("g({})", self.arguments(depth)),
        }
    }

    /// Braces that stand on one line, or that their author broke.
    fn record(&mut self, most: usize) -> String {
        let end = ["\n", " "][self.pick(2)];
        format!("{{{end}a: {} }}", self.name(most))
    }

    fn block(&mut self, most: usize) -> String {
        let end = ["\n", " "][self.pick(2)];
        format!("{{{end}c({}) }}", self.name(most))
    }

    /// A number less than `n`, 0 at the end of the list.
    fn pick(&mut self, n: usize) -> usize {
        usize::from(self.choices.next().unwrap_or(0)) % n
    }

    fn name(&mut self, most: usize) -> String {
        "n".repeat(1 + self.pick(most))
    }

    fn list(&mut self, depth: usize) -> String {
        let entries: Vec<String> = (0..=self.pick(3)).map(|_| self.expr(depth)).collect();
        entries.join(", ")
    }

    fn literal(&mut self) -> String {
        match self.pick(4) {
            0 => "\"g\nh\"".to_owned(),
            1 => "\"g\n\"".to_owned(),
            2 => "\"\nh\"".to_owned(),
            _ => format!("\"{}\n{}\"", self.name(40), self.name(40)),
        }
    }

    fn expr(&mut self, depth: usize) -> String {
        let Some(depth) = depth.checked_sub(1) else {
            return match self.pick(12) {
                0..6 => self.literal(),
                6 => "a".to_owned(),
                7 => "c { d; e }".to_owned(),
                8 if self.elements == 0 => "c {\nd }".to_owned(),
                9 => "f(a, b)".to_owned(),
                10 => "x.y().z()".to_owned(),
                _ => self.name(30),
            };
        };
        match self.pick(18) {
            0 | 1 => format!("f({})", self.list(depth)),
            2 => format!("[{}]", self.list(depth)),
            3 | 4 => {
                let op = ["+", "-", "*", "??", "&&"][self.pick(5)];
                format!("(a {op} {} {op} {})", self.expr(depth), self.expr(depth))
            }
            5 => format!("f({}).b().{}()", self.expr(depth), self.name(60)),
            6 => format!("g(x => {{ {} }})", self.expr(depth)),
            7 => format!("{} + {}", self.name(90), self.literal()),
            8 => format!("f({}, {})", self.name(95), self.literal()),
            // A line after a comment is deeper, but for all of its entry once.
            12 => format!("(a // c\n+ {})", self.expr(depth)),
            13 => format!("(a // c\n.b({}).c())", self.expr(depth)),
            // What follows operators on a line can be long too.
            9 => format!("({} catch e => {})", self.expr(depth), self.expr(depth)),
            10 | 11 => {
                let op = [" + ", " ?? ", ".b()."][self.pick(3)];
                let (first, last) = (self.name(90), self.name(60));
                format!("({first}{op}{last} catch e => {})", self.expr(depth))
            }
            _ => self.element(depth),
        }
    }

    fn element(&mut self, depth: usize) -> String {
        self.elements += 1;
        let mut out = "<p".to_owned();
        for _ in 0..self.pick(4) {
            let value = match self.pick(4) {
                0 => format!("'g\n{}'", self.name(60)),
                1 => format!("{{{}}}", self.name(90)),
                _ => format!("{{{}}}", self.expr(depth)),
            };
            out += &format!(" a={value}");
        }
        if self.pick(3) == 0 {
            out += "/>";
        } else {
            out += ">";
            for _ in 0..=self.pick(3) {
                out += &match self.pick(7) {
                    6 => format!("{{a // c\n>= {} && b}}", self.name(80)),
                    0 => "\n".to_owned(),
                    1 => "t".to_owned(),
                    2 | 3 => format!("\n{{{}}}", self.expr(depth)),
                    4 => format!("{{{}}}", self.expr(depth)),
                    _ => self.element(depth.saturating_sub(1)),
                };
            }
            out += "</p>";
        }
        self.elements -= 1;
        out
    }
}
