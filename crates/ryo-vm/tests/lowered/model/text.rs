//! Writes a program as the reader of the tests takes it, and notes where each
//! node begins.

use super::tree::{
    Arm, At, Block, CASES, CONTEXTS, Cmp, Expr, Handler, Kind, Name, Op, Otherwise, Param, Pat,
    Place, Program, S, SENDERS, STALL, Step, Stmt, TYPES, Ty,
};

struct Out<'a> {
    program: &'a Program,
    text: String,
    at: At,
    depth: usize,
}

/// The text of a program. Its last function is called by `main`, which tells the
/// result.
pub fn written(program: &Program) -> String {
    let lines = TYPES.lines().count() as u32;
    let mut out = Out {
        program,
        text: TYPES.into(),
        at: (lines, 0),
        depth: 0,
    };
    for (n, func) in program.funcs.iter().enumerate() {
        out.put(&format!("\nfn f{n}("));
        for (n, param) in func.params.iter().enumerate() {
            let comma = if n > 0 { ", " } else { "" };
            out.put(&format!("{comma}v{}: {}", param.name, param.ty.written()));
            if let Some(default) = &param.default {
                out.put(" = ");
                out.expr(default);
            }
        }
        out.put(&format!(") -> {} ", func.result.written()));
        out.block(&func.body);
        out.put("\n");
    }
    let last = program.funcs.len() - 1;
    let teller = program.funcs[last].result.teller();
    out.put(&format!("\nfn main() -> str {{ {teller}(f{last}("));
    out.args(&program.funcs[last].params, &program.args);
    out.put(")) }\n");
    out.text
}

impl Out<'_> {
    fn put(&mut self, text: &str) {
        for c in text.chars() {
            self.at = match c {
                '\n' => (self.at.0 + 1, 0),
                _ => (self.at.0, self.at.1 + 1),
            };
        }
        self.text.push_str(text);
    }

    fn line(&mut self) {
        self.put("\n");
        self.put(&"  ".repeat(self.depth));
    }

    fn list(&mut self, items: &[Expr]) {
        for (n, item) in items.iter().enumerate() {
            self.put(if n > 0 { ", " } else { "" });
            self.expr(item);
        }
    }

    /// Arguments that do not stand where their parameters do have names.
    fn args(&mut self, params: &[Param], args: &[(usize, Expr)]) {
        let is_named = args.iter().enumerate().any(|(n, (param, _))| n != *param);
        for (n, (param, arg)) in args.iter().enumerate() {
            self.put(if n > 0 { ", " } else { "" });
            if is_named {
                self.put(&format!("v{}: ", params[*param].name));
            }
            self.expr(arg);
        }
    }

    /// An operator with its operands stands in brackets, and begins with them.
    fn expr(&mut self, expr: &Expr) {
        expr.at.set(self.at);
        let infix = |out: &mut Self, op: &str, [a, b]: &[Expr; 2]| {
            out.put("(");
            out.expr(a);
            out.put(&format!(" {op} "));
            out.expr(b);
            out.put(")");
        };
        let dots = |inclusive: bool| if inclusive { ".." } else { "..<" };
        match &expr.kind {
            Kind::Int(n) => self.put(&n.to_string()),
            Kind::Str(text) => self.put(&format!("\"{text}\"")),
            Kind::Bool(b) => self.put(if *b { "true" } else { "false" }),
            Kind::Null => self.put("null"),
            Kind::Local(name) => self.put(&format!("v{name}")),
            Kind::Arith(Op::Div, both) => {
                self.put("int");
                infix(self, "/", both);
            }
            Kind::Arith(op, both) => infix(self, sign(*op), both),
            Kind::Concat(both) => infix(self, "+", both),
            Kind::Neg(inner) => {
                self.put("(-");
                self.expr(inner);
                self.put(")");
            }
            Kind::Not(inner) => {
                self.put("(!");
                self.expr(inner);
                self.put(")");
            }
            Kind::Compare(cmp, both) => {
                let sign = match cmp {
                    Cmp::Eq => "==",
                    Cmp::Ne => "!=",
                    Cmp::Lt => "<",
                    Cmp::Le => "<=",
                    Cmp::Gt => ">",
                    Cmp::Ge => ">=",
                };
                infix(self, sign, both);
            }
            Kind::IsNull(inner, is_not) => {
                self.put("(");
                self.expr(inner);
                self.put(if *is_not { " != null)" } else { " == null)" });
            }
            Kind::And(both) => infix(self, "&&", both),
            Kind::Or(both) => infix(self, "||", both),
            Kind::In(both) => infix(self, "in", both),
            Kind::OrElse(both) => infix(self, "??", both),
            Kind::Between(all, inclusive) => {
                let [x, low, high] = &**all;
                self.put("(");
                self.expr(x);
                self.put(" in ");
                self.expr(low);
                self.put(dots(*inclusive));
                self.expr(high);
                self.put(")");
            }
            Kind::Is(subject, pat) => {
                self.put("(");
                self.expr(subject);
                self.put(" is ");
                self.pat(pat);
                self.put(")");
            }
            Kind::Field(record, name) => {
                self.expr(record);
                self.put(&format!(".{name}"));
            }
            Kind::Safe(record, name) => {
                self.expr(record);
                self.put(&format!("?.{name}"));
            }
            Kind::Index(both) => {
                let [xs, at] = &**both;
                self.expr(xs);
                self.put("[");
                self.expr(at);
                self.put("]");
            }
            Kind::Slice(all, inclusive) => {
                let [xs, from, to] = &**all;
                self.expr(xs);
                self.put("[");
                self.expr(from);
                self.put(dots(*inclusive));
                self.expr(to);
                self.put("]");
            }
            Kind::List(items) => {
                self.put("[");
                self.list(items);
                self.put("]");
            }
            Kind::Map(entries) => {
                self.put(if entries.is_empty() { "[:" } else { "[" });
                for (n, (key, value)) in entries.iter().enumerate() {
                    let comma = if n > 0 { ", " } else { "" };
                    self.put(&format!("{comma}\"{key}\": "));
                    self.expr(value);
                }
                self.put("]");
            }
            Kind::Record(from, fields) => {
                self.put("{ ");
                if let Some(from) = from {
                    self.put("...");
                    self.expr(from);
                }
                for (n, (name, value)) in fields.iter().enumerate() {
                    let comma = if n > 0 || from.is_some() { ", " } else { "" };
                    self.put(&format!("{comma}{name}: "));
                    self.expr(value);
                }
                self.put(" }");
            }
            Kind::Case(case, values) => {
                self.put(&format!("Shape.{}", CASES[*case].0));
                if !values.is_empty() {
                    self.put("(");
                    self.list(values);
                    self.put(")");
                }
            }
            Kind::Template(parts) => {
                self.put("\"");
                for part in parts {
                    match part {
                        Ok(text) => self.put(text),
                        Err(hole) => {
                            self.put("{");
                            self.expr(hole);
                            self.put("}");
                        }
                    }
                }
                self.put("\"");
            }
            Kind::If(cond, then, otherwise) => {
                self.put("(if ");
                self.expr(cond);
                self.put(" ");
                self.block(then);
                self.put(" else ");
                self.block(otherwise);
                self.put(")");
            }
            Kind::Block(block) => self.block(block),
            Kind::Match(subject, arms) => self.matched(subject, arms),
            Kind::Call(func, args) => {
                self.put(&format!("f{func}("));
                let program = self.program;
                self.args(&program.funcs[*func].params, args);
                self.put(")");
            }
            Kind::CallLocal(name, arg) => {
                self.put(&format!("v{name}("));
                self.expr(arg);
                self.put(")");
            }
            Kind::Lambda(param, body) => {
                self.put(&format!("(v{param}: int) => "));
                self.expr(body);
            }
            Kind::Func(func) => self.put(&format!("f{func}")),
            Kind::Apply(block) => {
                self.put("apply(() => ");
                self.block(block);
                self.put(")");
            }
            Kind::Twice(both) => {
                self.put("twice_in_ryo(");
                self.list(&both[..]);
                self.put(")");
            }
            Kind::Mapped(both) => {
                self.expr(&both[0]);
                self.put(".map(");
                self.expr(&both[1]);
                self.put(")");
            }
            Kind::Fetch(inner) => {
                self.put("fetch(");
                self.expr(inner);
                self.put(")");
            }
            Kind::Parse(ty, inner) => {
                self.put(&format!("{}.parse(", ty.written()));
                self.expr(inner);
                self.put(")");
            }
            Kind::Context(n) => self.put(CONTEXTS[*n].0),
            Kind::Len(inner) => {
                self.expr(inner);
                self.put(".len()");
            }
            Kind::Pop(place) => {
                self.place(place);
                self.put(".pop()");
            }
            Kind::Error(error, fields) => {
                self.put(&format!("{}(", error.name()));
                self.list(fields);
                self.put(")");
            }
            Kind::Throw(thrown) => {
                self.put("(throw ");
                self.expr(thrown);
                self.put(")");
            }
            Kind::Catch(operand, handler) => {
                // The body of a lambda would go on through the `catch`.
                let is_open = matches!(operand.kind, Kind::Lambda(..));
                self.put(if is_open { "((" } else { "(" });
                self.expr(operand);
                self.put(if is_open { ")" } else { "" });
                match handler {
                    Handler::All(name, body) => {
                        let name = name.map_or("_".into(), |name| format!("v{name}"));
                        self.put(&format!(" catch {name} => "));
                        self.expr(body);
                    }
                    Handler::Arms(arms) => {
                        self.put(" catch ");
                        self.arms(arms);
                    }
                }
                self.put(")");
            }
            Kind::Send(what, inner) => {
                self.put(&format!("{}(", SENDERS[*what]));
                self.expr(inner);
                self.put(")");
            }
        }
    }

    fn parallel(&mut self, branches: &[(Name, Expr)]) {
        self.put("parallel {");
        self.depth += 1;
        for (name, value) in branches {
            self.line();
            self.put(&format!("let v{name} = "));
            self.expr(value);
        }
        self.depth -= 1;
        self.line();
        self.put("}");
    }

    fn matched(&mut self, subject: &Expr, arms: &[Arm]) {
        self.put("match ");
        self.expr(subject);
        self.put(" ");
        self.arms(arms);
    }

    fn arms(&mut self, arms: &[Arm]) {
        self.put("{");
        self.depth += 1;
        for arm in arms {
            self.line();
            self.pat(&arm.pat);
            if let Some(guard) = &arm.guard {
                self.put(" if ");
                self.expr(guard);
            }
            self.put(" => ");
            self.expr(&arm.body);
        }
        self.depth -= 1;
        self.line();
        self.put("}");
    }

    fn pat(&mut self, pat: &Pat) {
        let fields = |out: &mut Self, fields: &[(&str, Pat)]| {
            for (n, (name, pat)) in fields.iter().enumerate() {
                let comma = if n > 0 { ", " } else { "" };
                out.put(&format!("{comma}{name}: "));
                out.pat(pat);
            }
        };
        match pat {
            Pat::Any => self.put("_"),
            Pat::Bind(name) => self.put(&format!("v{name}")),
            Pat::Null => self.put("null"),
            Pat::Int(n) => self.put(&n.to_string()),
            Pat::Str(text) => self.put(&format!("\"{text}\"")),
            Pat::Range(low, high, inclusive) => {
                let dots = if *inclusive { ".." } else { "..<" };
                self.put(&format!("{low}{dots}{high}"));
            }
            Pat::Case(case, own) => {
                self.put(&format!(".{}", CASES[*case].0));
                if !own.is_empty() {
                    self.put("(");
                    fields(self, own);
                    self.put(")");
                }
            }
            Pat::Record(_, own) => {
                self.put("{ ");
                fields(self, own);
                self.put(" }");
            }
            Pat::List(items, rest) => {
                self.put("[");
                for (n, item) in items.iter().enumerate() {
                    self.put(if n > 0 { ", " } else { "" });
                    self.pat(item);
                }
                if let Some(rest) = rest {
                    self.put(if items.is_empty() { "..." } else { ", ..." });
                    if let Some(name) = rest {
                        self.put(&format!("v{name}"));
                    }
                }
                self.put("]");
            }
            Pat::Or(sides) => {
                for (n, side) in sides.iter().enumerate() {
                    self.put(if n > 0 { " | " } else { "" });
                    self.pat(side);
                }
            }
            Pat::Error(error, own) => {
                self.put(error.name());
                if !own.is_empty() {
                    self.put("(");
                    fields(self, own);
                    self.put(")");
                }
            }
            Pat::Fault(None) => self.put("Fault"),
            Pat::Fault(Some(name)) => {
                self.put("Fault(name: ");
                self.pat(name);
                self.put(")");
            }
        }
    }

    fn place(&mut self, place: &Place) {
        self.put(&format!("v{}", place.root));
        for step in &place.steps {
            match step {
                Step::Field(_, (name, _)) => self.put(&format!(".{name}")),
                Step::Element(at, _) | Step::Entry(at) => {
                    self.put("[");
                    self.expr(at);
                    self.put("]");
                }
            }
        }
    }

    fn block(&mut self, block: &Block) {
        self.put("{");
        self.lines(block);
    }

    /// What stands in a block, and its last bracket.
    fn lines(&mut self, block: &Block) {
        self.depth += 1;
        for stmt in &block.stmts {
            self.line();
            self.stmt(stmt);
        }
        if let Some(value) = &block.value {
            self.line();
            self.expr(value);
        }
        self.depth -= 1;
        self.line();
        self.put("}");
    }

    fn stmt(&mut self, stmt: &Stmt) {
        stmt.at.set(self.at);
        let declare = |out: &mut Self, word: &str, name: u32, ty: Ty, value: &Expr| {
            out.put(&format!("{word} v{name}: {} = ", ty.written()));
            out.expr(value);
        };
        match &stmt.kind {
            S::Let(name, ty, value) => declare(self, "let", *name, *ty, value),
            S::Var(name, ty, value) => declare(self, "var", *name, *ty, value),
            S::Take(pat, value, at) => {
                self.put("let ");
                at.set(self.at);
                self.pat(pat);
                self.put(" = ");
                self.expr(value);
            }
            S::Assign(place, op, value) => {
                self.place(place);
                self.put(&format!(" {}= ", op.map_or("", sign)));
                self.expr(value);
            }
            S::Push(place, value) => {
                self.place(place);
                self.put(".push(");
                self.expr(value);
                self.put(")");
            }
            S::Defer(expr) => {
                self.put("defer ");
                self.expr(expr);
            }
            S::Require(cond, otherwise) => {
                self.put("require ");
                self.expr(cond);
                match otherwise {
                    Otherwise::Bare => {}
                    Otherwise::Message(value) | Otherwise::Error(value) => {
                        self.put(" else ");
                        self.expr(value);
                    }
                }
            }
            S::Parallel(branches) => self.parallel(branches),
            S::Race(branches) => self.parallel(&branches[..]),
            S::Stall => self.put(&format!("pause({}s)", STALL.as_secs())),
            S::Log(ty, value) => {
                self.put(&format!("log.info({}(", ty.teller()));
                self.expr(value);
                self.put("))");
            }
            S::Unused(value) => self.expr(value),
            S::If(cond, then, otherwise) => {
                self.put("if ");
                self.expr(cond);
                self.put(" ");
                self.block(then);
                if let Some(otherwise) = otherwise {
                    self.put(" else ");
                    self.block(otherwise);
                }
            }
            S::Match(subject, arms) => self.matched(subject, arms),
            S::While(count, most, cond, body) => {
                self.put(&format!("var v{count} = 0"));
                self.line();
                self.put(&format!("while v{count} < {most} && "));
                self.expr(cond);
                self.put(" {");
                self.depth += 1;
                self.line();
                self.depth -= 1;
                self.put(&format!("v{count} += 1"));
                self.lines(body);
            }
            S::Each(at, name, over, body) => {
                let at = at.map_or(String::new(), |at| format!("v{at}, "));
                self.put(&format!("for {at}v{name} in "));
                self.expr(over);
                self.put(" ");
                self.block(body);
            }
            S::Entries(key, value, over, body) => {
                self.put(&format!("for v{key}, v{value} in "));
                self.expr(over);
                self.put(" ");
                self.block(body);
            }
            S::Range(name, ends, inclusive, body) => {
                self.put(&format!("for v{name} in "));
                self.expr(&ends[0]);
                self.put(if *inclusive { ".." } else { "..<" });
                self.expr(&ends[1]);
                self.put(" ");
                self.block(body);
            }
            S::Return(value) => {
                self.put("return ");
                self.expr(value);
            }
            S::Break => self.put("break"),
            S::Continue => self.put("continue"),
        }
    }
}

fn sign(op: Op) -> &'static str {
    match op {
        Op::Add => "+",
        Op::Sub => "-",
        Op::Mul => "*",
        Op::Div => "/",
        Op::Rem => "%",
    }
}
