# Phase 4 — HTML & Server-Side Rendering

> **Status:** Not started  
> **Priority:** P0 (core feature — 35-40% of Ryo's value)  
> **Depends on:** Phase 2 (string interpolation ✅, for..in ✅, if/else if ✅), Phase 3 (route handlers ✅)  
> **Ready to start:** Yes — all dependencies are met

This is the heart of Ryo's value proposition — first-class HTML blocks that render server-side, like PHP but with modern syntax. HTML blocks are **expressions** that return rendered strings.

---

## 4.1 — `html { }` Block (Parser Enters HTML Mode)

### What's Missing

The parser has no concept of HTML. `html` is not a keyword, and `{ }` blocks are always statement blocks.

### Target Syntax

```ryo
get "/" {
  return html {
    <h1>Hello World</h1>
    <p>Welcome to Ryo</p>
  }
}

// html { } is an expression — can be assigned
let page = html {
  <div>content</div>
}
```

### Implementation

**Token** — add `KwHtml` keyword.

**Lexer dual-mode** — this is the hardest part. When the lexer encounters `html {`, it must switch to **HTML mode** where:
- Raw text between tags is captured as `HtmlText` tokens
- `<` starts an `HtmlOpenTag` / `HtmlCloseTag`
- `${` starts an expression interpolation (back to normal mode until `}`)
- `{` after an attribute `=` starts an expression (e.g., `href={url}`)
- Nested `{ }` must be tracked for the block end

**Approach: Post-parse rewrite.** Instead of modifying the lexer, parse `html { ... }` as a special block in the parser that reads raw characters until the matching `}` (tracking brace depth), then parses the HTML content with a separate mini-parser.

```rust
// lexer.rs — when in HTML mode, emit these new token types:
HtmlText(String),           // raw text content
HtmlOpenTag(String),        // <div
HtmlCloseTag(String),       // </div>
HtmlSelfClose,              // />
HtmlAttrName(String),       // class, href
HtmlInterpolStart,          // ${
HtmlInterpolEnd,            // } (back to HTML mode)
```

**AST:**

```rust
// ast.rs
ExprKind::Html {
    children: Vec<HtmlNode>,
}

#[derive(Debug, Clone)]
pub enum HtmlNode {
    Text(String),                               // raw text
    Interpolation(Expr),                        // ${expr}
    Element {
        tag: String,                            // "div", "h1", etc.
        attrs: Vec<HtmlAttr>,
        children: Vec<HtmlNode>,
        self_closing: bool,
    },
    Component {
        name: String,                           // PascalCase — "Layout", "Card"
        attrs: Vec<HtmlAttr>,
        children: Vec<HtmlNode>,
    },
    If {
        cond: Expr,
        then_children: Vec<HtmlNode>,
        else_if_branches: Vec<(Expr, Vec<HtmlNode>)>,
        else_children: Option<Vec<HtmlNode>>,
    },
    ForIn {
        variable: String,
        iterable: Expr,
        body: Vec<HtmlNode>,
    },
}

#[derive(Debug, Clone)]
pub struct HtmlAttr {
    pub name: String,
    pub value: HtmlAttrValue,
}

#[derive(Debug, Clone)]
pub enum HtmlAttrValue {
    String(String),          // class="foo"
    Expr(Expr),              // href={url}
}
```

**Runtime** — render `HtmlNode` tree to a string:

```rust
// runtime/exec.rs or new runtime/html.rs
fn render_html(nodes: &[HtmlNode], exec: &mut Executor) -> Result<String, String> {
    let mut out = String::new();
    for node in nodes {
        match node {
            HtmlNode::Text(s) => out.push_str(s),
            HtmlNode::Interpolation(expr) => {
                let val = exec.eval_expr(expr)?;
                out.push_str(&html_escape(&val.stringify()));
            }
            HtmlNode::Element { tag, attrs, children, self_closing } => {
                out.push_str(&format!("<{}", tag));
                for attr in attrs {
                    out.push_str(&format!(" {}=\"{}\"", attr.name, render_attr_value(attr, exec)?));
                }
                if *self_closing {
                    out.push_str(" />");
                } else {
                    out.push('>');
                    out.push_str(&render_html(children, exec)?);
                    out.push_str(&format!("</{}>", tag));
                }
            }
            // ... Component, If, ForIn handled similarly
        }
    }
    Ok(out)
}
```

**Response** — `html { }` evaluates to `Value::Response(Response::html(rendered_string))`:

```rust
// runtime/value.rs
impl Response {
    pub fn html(body: String) -> Self {
        Self {
            status: 200,
            body,
            content_type: "text/html".into(),
        }
    }
}
```

### Test File

```ryo
server {
  get "/page" {
    return html {
      <h1>Hello</h1>
      <p>This is Ryo</p>
    }
  }
}
// GET /page → "<h1>Hello</h1><p>This is Ryo</p>" (text/html)
```

---

## 4.2 — `${expr}` Interpolation in HTML

### What's Missing

HTML blocks can't embed dynamic values.

### Target Syntax

```ryo
get "/hello?name" {
  let greeting = "Welcome"
  return html {
    <h1>${greeting}, ${name ?? "stranger"}!</h1>
    <p>2 + 2 = ${2 + 2}</p>
  }
}
```

### Implementation

**HTML parser** — when scanning HTML text content, detect `${`. Switch to expression parsing mode:

```
scan text → accumulate chars → hit "${"
  → emit HtmlNode::Text(accumulated)
  → parse expression until matching "}"
  → emit HtmlNode::Interpolation(expr)
  → continue scanning text
```

**Runtime** — in `render_html`, evaluate the expression and auto-escape the result (see 4.3).

### Test File

```ryo
server {
  get "/interp?name" {
    let x = 42
    return html {
      <p>Name: ${name ?? "anon"}</p>
      <p>Value: ${x}</p>
      <p>Calc: ${x * 2}</p>
    }
  }
}
// GET /interp?name=Ada → "<p>Name: Ada</p><p>Value: 42</p><p>Calc: 84</p>"
```

---

## 4.3 — Auto-Escaping (XSS Protection)

### What's Missing

By default, `${expr}` in HTML must escape `<`, `>`, `&`, `"`, `'` to prevent XSS.

### Target Syntax

```ryo
// Auto-escaped (safe)
let user_input = "<script>alert('xss')</script>"
html { <p>${user_input}</p> }
// Renders: <p>&lt;script&gt;alert('xss')&lt;/script&gt;</p>

// Opt-in raw (unsafe, trusted only)
html { <p>${raw(trusted_html)}</p> }
```

### Implementation

**Escape function:**

```rust
fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(ch),
        }
    }
    out
}
```

**Runtime** — all `HtmlNode::Interpolation` values are escaped **unless** the expression is a `raw()` call:

```rust
HtmlNode::Interpolation(expr) => {
    let val = exec.eval_expr(expr)?;
    let text = val.stringify();
    // Check if the value was produced by raw() — mark with a wrapper type
    if val.is_raw_html() {
        out.push_str(&text);
    } else {
        out.push_str(&html_escape(&text));
    }
}
```

**Value** — add a `RawHtml(String)` variant or a wrapper:

```rust
Value::RawHtml(String),  // bypasses escaping
```

**Builtin:**

```rust
"raw" => {
    if let Some(Value::Str(s)) = args.get(0) {
        return Some(Ok(Value::RawHtml(s.clone())));
    }
    Some(Err("raw() expects string".into()))
}
```

### Test File

```ryo
server {
  get "/safe" {
    let input = "<b>bold</b>"
    return html {
      <p>${input}</p>
    }
  }
  // Expected: <p>&lt;b&gt;bold&lt;/b&gt;</p>

  get "/raw-test" {
    let trusted = "<b>bold</b>"
    return html {
      <p>${raw(trusted)}</p>
    }
  }
  // Expected: <p><b>bold</b></p>
}
```

---

## 4.4 — `if / else` Inside HTML Blocks

### What's Missing

No way to conditionally render HTML content.

### Target Syntax

```ryo
get "/dashboard?admin" {
  let is_admin = admin == "true"
  return html {
    <h1>Dashboard</h1>
    if is_admin {
      <div class="admin-panel">
        <h2>Admin Panel</h2>
        <button>Delete All</button>
      </div>
    } else {
      <p>Regular user view</p>
    }
  }
}
```

### Implementation

**HTML parser** — when encountering `if` keyword inside an HTML block, parse it as an `HtmlNode::If`:

```rust
// In the HTML parser:
if current_token == KwIf {
    let cond = parse_expr();
    expect(LBrace);
    let then_children = parse_html_children();  // recurse
    expect(RBrace);
    
    let mut else_if_branches = Vec::new();
    let mut else_children = None;
    
    while check(KwElse) {
        if check(KwIf) {
            let cond = parse_expr();
            expect(LBrace);
            let children = parse_html_children();
            expect(RBrace);
            else_if_branches.push((cond, children));
        } else {
            expect(LBrace);
            else_children = Some(parse_html_children());
            expect(RBrace);
            break;
        }
    }
    
    HtmlNode::If { cond, then_children, else_if_branches, else_children }
}
```

**Runtime** — evaluate the condition and render the matching branch:

```rust
HtmlNode::If { cond, then_children, else_if_branches, else_children } => {
    let val = exec.eval_expr(cond)?;
    if is_truthy(&val) {
        out.push_str(&render_html(then_children, exec)?);
    } else {
        let mut matched = false;
        for (branch_cond, branch_children) in else_if_branches {
            if is_truthy(&exec.eval_expr(branch_cond)?) {
                out.push_str(&render_html(branch_children, exec)?);
                matched = true;
                break;
            }
        }
        if !matched {
            if let Some(els) = else_children {
                out.push_str(&render_html(els, exec)?);
            }
        }
    }
}
```

### Test File

```ryo
server {
  get "/greet?logged_in" {
    let authed = logged_in == "true"
    return html {
      if authed {
        <p>Welcome back!</p>
      } else {
        <p>Please log in</p>
      }
    }
  }
}
// GET /greet?logged_in=true → "<p>Welcome back!</p>"
// GET /greet → "<p>Please log in</p>"
```

---

## 4.5 — `for..in` Inside HTML Blocks

### What's Missing

No way to render lists of HTML elements.

### Target Syntax

```ryo
get "/users" {
  let users = [
    { name: "Ada", role: "admin" },
    { name: "Bob", role: "user" }
  ]
  return html {
    <ul>
      for user in users {
        <li>${user.name} (${user.role})</li>
      }
    </ul>
  }
}
```

### Implementation

**HTML parser** — when encountering `for` keyword inside HTML, parse `for ident in expr { html_children }`:

```rust
if current_token == KwFor {
    let variable = expect_ident();
    expect(KwIn);
    let iterable = parse_expr();
    expect(LBrace);
    let body = parse_html_children();
    expect(RBrace);
    HtmlNode::ForIn { variable, iterable, body }
}
```

**Runtime:**

```rust
HtmlNode::ForIn { variable, iterable, body } => {
    let collection = exec.eval_expr(iterable)?;
    match collection {
        Value::List(items) => {
            for item in items {
                exec.env.begin_scope();
                exec.env.define(variable.clone(), item);
                out.push_str(&render_html(body, exec)?);
                exec.env.end_scope();
            }
        }
        _ => return Err("for..in in HTML requires an array".into()),
    }
}
```

### Test File

```ryo
server {
  get "/list" {
    let items = ["alpha", "beta", "gamma"]
    return html {
      <ul>
        for item in items {
          <li>${item}</li>
        }
      </ul>
    }
  }
}
// GET /list → "<ul><li>alpha</li><li>beta</li><li>gamma</li></ul>"
```

---

## 4.6 — Dynamic Attributes `attr={expr}`

### What's Missing

HTML attributes are always static strings.

### Target Syntax

```ryo
get "/link?url" {
  let target = url ?? "https://example.com"
  let active = true
  return html {
    <a href={target} class={active ? "active" : "inactive"}>Click</a>
    <input value={name ?? ""} disabled={!active} />
  }
}
```

### Implementation

**HTML parser** — when parsing attributes, if the value starts with `{`, parse an expression instead of a string:

```rust
fn parse_html_attr(&mut self) -> HtmlAttr {
    let name = self.expect_ident();
    self.expect(Eq);
    let value = if self.check(LBrace) {
        self.advance();
        let expr = self.parse_expr();
        self.expect(RBrace);
        HtmlAttrValue::Expr(expr)
    } else {
        let s = self.expect_string();
        HtmlAttrValue::String(s)
    };
    HtmlAttr { name, value }
}
```

**Runtime** — evaluate expr attributes and escape the value:

```rust
fn render_attr_value(attr: &HtmlAttr, exec: &mut Executor) -> Result<String, String> {
    match &attr.value {
        HtmlAttrValue::String(s) => Ok(html_escape(s)),
        HtmlAttrValue::Expr(expr) => {
            let val = exec.eval_expr(expr)?;
            // Special: bool false → omit attribute entirely
            // Special: bool true → emit bare attribute (disabled, checked)
            Ok(html_escape(&val.stringify()))
        }
    }
}
```

**Boolean attributes** — `disabled={true}` renders as `disabled`, `disabled={false}` omits the attribute entirely.

### Test File

```ryo
server {
  get "/dynamic?color" {
    let c = color ?? "red"
    return html {
      <div style={"color: " + c}>
        <p>Colored text</p>
      </div>
    }
  }
}
```

---

## 4.7 — Components (Functions → HTML)

### What's Missing

No way to create reusable HTML components.

### Target Syntax

```ryo
fn Card(title, body) {
  return html {
    <div class="card">
      <h3>${title}</h3>
      <p>${body}</p>
    </div>
  }
}

get "/" {
  return html {
    <Card title="Hello" body="World" />
    <Card title="Goodbye" body="Moon" />
  }
}
```

### Implementation

**Detection** — in the HTML parser, PascalCase tag names (first char uppercase) are components, lowercase are HTML tags:

```rust
fn is_component(tag: &str) -> bool {
    tag.chars().next().map_or(false, |c| c.is_uppercase())
}
```

**Parser** — when a PascalCase tag is found, parse it as `HtmlNode::Component`:

```rust
HtmlNode::Component {
    name: String,          // "Card"
    attrs: Vec<HtmlAttr>,  // passed as named arguments
    children: Vec<HtmlNode>,
}
```

**Runtime** — call the function with attrs as named arguments. If the component has children, pass them as a special `children` argument:

```rust
HtmlNode::Component { name, attrs, children } => {
    // Build argument list from attrs
    let mut args = Vec::new();
    for attr in attrs {
        args.push(render_attr_value_raw(attr, exec)?);
    }
    
    // If component has children, render them and pass as last arg
    if !children.is_empty() {
        let rendered_children = render_html(children, exec)?;
        args.push(Value::RawHtml(rendered_children));
    }
    
    // Call the function
    let result = exec.call_function(name, &args)?;
    
    // The function returns html { } which is already a rendered string
    match result {
        Value::Response(r) if r.content_type == "text/html" => {
            out.push_str(&r.body);
        }
        Value::Str(s) => out.push_str(&s),
        _ => return Err(format!("Component {} must return html", name))
    }
}
```

### Test File

```ryo
fn Greeting(name) {
  return html {
    <p>Hello ${name}!</p>
  }
}

server {
  get "/comp" {
    return html {
      <Greeting name="Ada" />
      <Greeting name="Bob" />
    }
  }
}
// GET /comp → "<p>Hello Ada!</p><p>Hello Bob!</p>"
```

---

## 4.8 — Children / Slots (Layout Pattern)

### What's Missing

Components can't wrap other content.

### Target Syntax

```ryo
fn Layout(title, children) {
  return html {
    <!DOCTYPE html>
    <html>
      <head><title>${title}</title></head>
      <body>
        <nav>Ryo App</nav>
        ${raw(children)}
        <footer>Built with Ryo</footer>
      </body>
    </html>
  }
}

get "/" {
  return html {
    <Layout title="Home">
      <h1>Welcome</h1>
      <p>This is the home page</p>
    </Layout>
  }
}
```

### Implementation

**Concept** — when a component has children (`<Layout>...</Layout>` instead of `<Layout />`), the inner HTML content is rendered to a string and passed as the `children` parameter.

**Runtime:**

```rust
HtmlNode::Component { name, attrs, children } => {
    let func = exec.resolve_function(name)?;
    
    // Render children to string
    let children_html = if children.is_empty() {
        Value::Null
    } else {
        Value::RawHtml(render_html(children, exec)?)
    };
    
    // Map attrs to named params expected by the function
    let mut args = map_attrs_to_params(&func.params, attrs, exec)?;
    
    // If function has a "children" param, inject it
    if func.params.contains(&"children".to_string()) {
        args.insert("children".to_string(), children_html);
    }
    
    let result = exec.call_with_named_args(name, args)?;
    // ... render result
}
```

> **Key detail:** `children` is a `RawHtml` value (already escaped during child rendering). The component uses `${raw(children)}` to embed it without double-escaping. Consider making `children` auto-raw in html blocks.

### Test File

```ryo
fn Wrapper(children) {
  return html {
    <div class="wrapper">${raw(children)}</div>
  }
}

server {
  get "/wrapped" {
    return html {
      <Wrapper>
        <p>Inside wrapper</p>
      </Wrapper>
    }
  }
}
// GET /wrapped → <div class="wrapper"><p>Inside wrapper</p></div>
```

---

## Lexer Strategy: HTML Mode

The biggest technical challenge is the **dual-mode lexer**. Two approaches:

### Option A: Lexer Mode Switch (Recommended)

```rust
enum LexerMode {
    Normal,
    Html { brace_depth: usize },
}

impl Lexer {
    fn next_token(&mut self) -> Token {
        match self.mode {
            LexerMode::Normal => self.lex_normal(),
            LexerMode::Html { .. } => self.lex_html(),
        }
    }
    
    fn lex_html(&mut self) -> Token {
        // Scan for: < (tag), ${ (interpolation), } (end if depth=0), or text
        match self.peek() {
            '<' => self.lex_html_tag(),
            '$' if self.peek_next() == '{' => {
                self.advance(); self.advance();
                self.mode = LexerMode::Normal; // switch back for expr
                Token::HtmlInterpolStart
            }
            '}' if self.html_brace_depth() == 0 => {
                self.mode = LexerMode::Normal;
                Token::RBrace  // end of html { }
            }
            _ => self.lex_html_text(), // accumulate until < or ${ or }
        }
    }
}
```

### Option B: Two-Pass (Simpler, slower)

1. First pass: lex everything normally, mark `html { ... }` as raw string tokens
2. Second pass: parse the raw HTML string with a separate mini-lexer/parser

### Recommendation

**Option A** — mode switching. It's more work upfront but produces clean tokens that the parser can handle with its existing infrastructure.

---

## Implementation Order

```
4.1  html { } block              — lexer mode + basic AST
4.2  ${expr} interpolation       — expression inside HTML
4.3  auto-escaping               — security foundation
4.6  dynamic attributes          — {expr} in attrs
4.4  if/else inside HTML         — conditional rendering
4.5  for..in inside HTML         — list rendering
4.7  components                  — PascalCase = function call
4.8  children / slots            — Layout pattern
```

---

## Checklist Per Feature

1. [ ] Write test `.ryo` file in `tests/`
2. [ ] Add HTML-related tokens to `token.rs`
3. [ ] Implement lexer mode switching in `lexer.rs`
4. [ ] Add `HtmlNode`, `HtmlAttr` enums to `ast.rs`
5. [ ] Add HTML parsing methods to `parser.rs`
6. [ ] Create `runtime/html.rs` for HTML rendering
7. [ ] Add `Response::html()` to `runtime/value.rs`
8. [ ] Add `raw()` builtin to `runtime/builtins.rs`
9. [ ] Update `http_server.rs` to handle HTML responses
10. [ ] Update `spec/grammar/ryo.ebnf`
11. [ ] Add Makefile test target
12. [ ] Run `make dev`
