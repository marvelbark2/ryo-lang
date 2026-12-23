//! Programs in which one name has every width: `@` stands for a part of it. So
//! each line that it is on passes the limit letter by letter, and with it every
//! place where one thing is broken instead of another.

/// How wide the part that `@` stands for is made, from nothing on.
const WIDEST: usize = 104;

/// The texts of a program for each width of its name.
pub fn widths(text: &str) -> impl Iterator<Item = String> {
    (0..=WIDEST).map(move |width| text.replace('@', &"m".repeat(width)))
}

/// A program, chosen by a list of numbers.
pub struct Swept {
    choices: std::vec::IntoIter<u16>,
}

impl Swept {
    /// A number less than `n`, 0 at the end of the list.
    fn pick(&mut self, n: usize) -> usize {
        usize::from(self.choices.next().unwrap_or(0)) % n
    }

    fn one<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[self.pick(of.len())]
    }

    /// `text`, in which only one `@` is left: all others have a width of their
    /// own.
    fn finish(&mut self, text: &str) -> String {
        let parts: Vec<&str> = text.split('@').collect();
        let swept = 1 + self.pick(parts.len() - 1);
        let mut out = parts[0].to_owned();
        for (i, part) in parts.iter().enumerate().skip(1) {
            if i == swept {
                out.push('@');
            } else {
                let most = [1, 6, 30, 90][self.pick(4)];
                out += &"m".repeat(self.pick(most));
            }
            out += part;
        }
        out
    }

    /// What stands after a brace: its author's line end or none.
    fn end(&mut self) -> &'static str {
        self.one(&["\n", " "])
    }

    /// Calls and operators that end with a pair around the name, behind a
    /// literal of several lines and braces that their author broke; most of
    /// them in a hole that opens in the middle of a deep line, where a closing
    /// token stands less deep than the entries by some levels.
    pub fn behind_literals(choices: Vec<u16>) -> String {
        let mut swept = Swept {
            choices: choices.into_iter(),
        };
        let depth = 1 + swept.pick(2);
        let nested = swept.nested(depth);
        let literal = match swept.pick(6) {
            0 => String::new(),
            1 => format!("\"x{}\ny\", ", swept.name()),
            _ => format!("\"x\ny{}\", ", swept.name()),
        };
        let mut value = format!("f({literal}{nested})");
        value += swept.one(&["", " ?? z", " catch _ => d", ".c().d()"]);
        for _ in 0..[0, 0, 1, 2][swept.pick(4)] {
            value = match swept.pick(3) {
                0 => format!("<>{{{value}}}</>"),
                1 => format!("<p>{{f({value}) + 1}}</p>"),
                _ => format!("<p a={{{value}}}/>"),
            };
        }
        let levels = 2 + swept.pick(10);
        let (open, close) = if swept.pick(4) == 0 {
            ("if a {\n", "}\n")
        } else {
            value = format!("<p>{{{value}}}</p>");
            ("<a>\n", "</a>\n")
        };
        let (open, close) = (open.repeat(levels), close.repeat(levels));
        format!("fn f() {{\n{open}{value}\n{close}}}\n")
    }

    /// A name, or none, of a width of its own.
    fn name(&mut self) -> String {
        let most = [1, 1, 1, 6, 6, 40][self.pick(6)];
        "m".repeat(self.pick(most))
    }

    /// An expression that ends with the name, so deep in others.
    fn nested(&mut self, depth: usize) -> String {
        let Some(depth) = depth.checked_sub(1) else {
            return "a@".to_owned();
        };
        let mut before = String::new();
        for _ in 0..[0, 0, 1, 2][self.pick(4)] {
            let first = self.one(&[
                "{\na: b",
                "x => {\nb",
                "c {\nd",
                "h({\na: 1 }, {\na: b",
                "{ a: b",
            ]);
            let end = if first.starts_with('h') { " })" } else { " }" };
            before += &format!("{first}{}{end}, ", self.name());
        }
        let inner = self.nested(depth);
        let end = self.end();
        match self.pick(12) {
            0 => format!("h({before}{inner}, 1)"),
            1 => format!("h({before}x => {{{end}{inner} }})"),
            2..=4 => format!("h({{\na: 1 }}, {before}{{{end}a: {inner} }})"),
            5 => format!("{{\na: 1 }} ?? {inner}"),
            6 => format!("{{\na: 1 }}.b({before}{inner})"),
            7 | 8 => format!("{{\na: 1 }} ?? {{{end}a: {inner} }}"),
            9 => format!("a && b{} || h({before}{inner})", self.name()),
            10 => format!("[{before}{inner}]"),
            _ => format!("h({before}1).c().d({inner})"),
        }
    }

    /// Functions with parameters and a return type of every kind, of a file
    /// and of a client.
    pub fn headers(choices: Vec<u16>) -> String {
        let mut swept = Swept {
            choices: choices.into_iter(),
        };
        let mut params = Vec::new();
        for _ in 0..swept.pick(4) {
            params.push(match swept.pick(6) {
                0 => "a: str = \"x\ny@\"".to_owned(),
                1 | 2 => format!("b@: {}", swept.ty(2)),
                _ => "c@: A@".to_owned(),
            });
        }
        let depth = swept.pick(4);
        let result = swept.ty(depth);
        let header = format!("fn f@({}) -> {result}", params.join(", "));
        let text = if swept.pick(2) == 0 {
            format!("{header} {{{}x@ }}\n", swept.end())
        } else {
            let options = match swept.pick(3) {
                0 => format!(" with {{{}a: b@ }}", swept.end()),
                _ => String::new(),
            };
            format!("client c {{\n{header} = get \"/b@\"{options}\n}}\n")
        };
        swept.finish(&text)
    }

    fn ty(&mut self, depth: usize) -> String {
        let Some(depth) = depth.checked_sub(1) else {
            return "A@".to_owned();
        };
        let end = self.end();
        match self.pick(12) {
            0 => format!("[{}]", self.ty(depth)),
            1 | 2 => format!("{{{end}a: {} }}", self.ty(depth)),
            3 => format!("{{{end}a: {}, b@: B }}", self.ty(depth)),
            4 => format!("() -> {}", self.ty(depth)),
            5 => format!("({}, A@) -> {}", self.ty(depth), self.ty(depth)),
            6 => format!("map<A@, {}>", self.ty(depth)),
            7 => "str(a: b@, c: d)".to_owned(),
            8 => "str(a: \"x\ny@\")".to_owned(),
            9 => format!("str(a: {{{end}b: c@ }})"),
            10 => format!("A@.{{{end}a, b@ }}"),
            _ => format!("[{}]?", self.ty(depth)),
        }
    }

    /// Arms whose guards and values are operators and chains.
    pub fn arms(choices: Vec<u16>) -> String {
        let mut swept = Swept {
            choices: choices.into_iter(),
        };
        let mut arms = Vec::new();
        for _ in 0..=swept.pick(2) {
            let guard = match swept.pick(3) {
                0 => format!(" if {}", swept.operators(1, 1)),
                _ => String::new(),
            };
            arms.push(format!("A@{guard} => {}", swept.operators(0, 2)));
        }
        let end = swept.end();
        let between = swept.one(&["\n", ", "]);
        let head = swept.one(&["match m@", "b = m@() catch", "b = f@(1, m()) catch"]);
        let value = format!("{head} {{{end}{} }}", arms.join(between));
        let levels = swept.pick(6);
        let (open, close) = ("if a {\n".repeat(levels), "}\n".repeat(levels));
        swept.finish(&format!("fn f() {{\n{open}{value}\n{close}}}\n"))
    }

    /// Operators that bind tighter than those of `level`, around operands
    /// that hold others in brackets, `depth` deep.
    fn operators(&mut self, level: usize, depth: usize) -> String {
        const LEVELS: [&[&str]; 6] = [
            &["??"],
            &["||"],
            &["&&"],
            &["==", "in"],
            &["+", "-"],
            &["*"],
        ];
        let level = LEVELS.len() - self.pick(LEVELS.len() + 1 - level);
        let Some(operators) = LEVELS.get(level) else {
            return self.operand(depth);
        };
        let mut out = self.operators(level + 1, depth);
        // Comparisons are not joined.
        let more = if level == 3 { 1 } else { 1 + self.pick(2) };
        for _ in 0..more {
            let operator = self.one(operators);
            out += &format!(" {operator} {}", self.operators(level + 1, depth));
        }
        out
    }

    fn operand(&mut self, depth: usize) -> String {
        let Some(depth) = depth.checked_sub(1) else {
            return "a@".to_owned();
        };
        let end = self.end();
        match self.pick(12) {
            9 => format!("f({}, b@)", self.operators(0, depth)),
            1 => format!("({})", self.operators(0, depth)),
            2 => "a.b@().c().d@()".to_owned(),
            3 => format!("a@.b().c({})", self.operators(0, depth)),
            4 => format!("f({{{end}a: {} }})", self.operators(0, depth)),
            5 => format!("f(x => {{{end}{} }})", self.operators(0, depth)),
            6 => ".b@".to_owned(),
            7 => "\"x\ny@\"".to_owned(),
            8 => format!("a@.{{{end}b, c@ }}"),
            _ => "a@".to_owned(),
        }
    }
}
