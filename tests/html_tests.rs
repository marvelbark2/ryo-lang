use ryo_lang::compiler::lexer::lex_all;
use ryo_lang::compiler::parser::Parser;
use ryo_lang::compiler::resolver::Resolver;
use ryo_lang::runtime::exec::Executor;
use ryo_lang::runtime::functions::build_registry;
use ryo_lang::runtime::value::Value;

// ═══════════════════════════════════════════════════════════════════════════
// HELPERS
// ═══════════════════════════════════════════════════════════════════════════

/// Full pipeline: source → lex → parse → resolve → execute first route → Value
fn run_route(src: &str) -> Result<Value, String> {
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");

    let funcs = build_registry(&program);
    let route = program.server.routes.first().expect("No routes");

    let mut exec = Executor::new(
        funcs,
        resolver.resolutions.clone(),
        resolver.call_resolutions.clone(),
    );
    exec.execute_fn(&route.handler)
}

/// Execute route and extract HTML string
fn eval_html(src: &str) -> String {
    let val = run_route(src).expect("Route execution failed");
    val.as_html()
        .unwrap_or_else(|| panic!("Expected Html value, got {:?}", val))
        .to_string()
}

/// Execute route and expect an error
fn run_route_err(src: &str) -> String {
    run_route(src).unwrap_err()
}

// ═══════════════════════════════════════════════════════════════════════════
// BASIC ELEMENT TESTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn html_simple_element() {
    let result = eval_html(
        r#"
        server { get "/" { return html { <div>hello</div> } } }
    "#,
    );
    assert_eq!(result, "<div>hello</div>");
}

#[test]
fn html_nested_elements() {
    let result = eval_html(
        r#"
        server { get "/" { return html { <div><span>inner</span></div> } } }
    "#,
    );
    assert_eq!(result, "<div><span>inner</span></div>");
}

#[test]
fn html_multiple_children() {
    let result = eval_html(
        r#"
        server { get "/" {
            return html {
                <ul>
                    <li>one</li>
                    <li>two</li>
                </ul>
            }
        } }
    "#,
    );
    assert!(result.contains("<li>one</li>"));
    assert!(result.contains("<li>two</li>"));
    assert!(result.starts_with("<ul>"));
    assert!(result.ends_with("</ul>"));
}

#[test]
fn html_void_elements() {
    let result = eval_html(
        r#"
        server { get "/" { return html { <br> } } }
    "#,
    );
    assert_eq!(result, "<br>");
}

#[test]
fn html_self_closing_void() {
    let result = eval_html(
        r#"
        server { get "/" { return html { <img src="test.png" /> } } }
    "#,
    );
    assert!(result.contains("<img"));
    assert!(result.contains("src=\"test.png\""));
}

#[test]
fn html_empty_element() {
    let result = eval_html(
        r#"
        server { get "/" { return html { <div></div> } } }
    "#,
    );
    assert_eq!(result, "<div></div>");
}

// ═══════════════════════════════════════════════════════════════════════════
// STATIC ATTRIBUTE TESTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn html_static_attribute() {
    let result = eval_html(
        r#"
        server { get "/" { return html { <div class="main">content</div> } } }
    "#,
    );
    assert_eq!(result, "<div class=\"main\">content</div>");
}

#[test]
fn html_multiple_static_attributes() {
    let result = eval_html(
        r#"
        server { get "/" { return html { <a href="/home" class="link">Home</a> } } }
    "#,
    );
    assert!(result.contains("href=\"/home\""));
    assert!(result.contains("class=\"link\""));
}

#[test]
fn html_boolean_attribute() {
    let result = eval_html(
        r#"
        server { get "/" { return html { <input disabled /> } } }
    "#,
    );
    assert!(result.contains("disabled"));
}

// ═══════════════════════════════════════════════════════════════════════════
// DYNAMIC ATTRIBUTE TESTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn html_dynamic_attribute() {
    let result = eval_html(
        r#"
        server { get "/" {
            let cls = "active"
            return html { <div class={cls}>hi</div> }
        } }
    "#,
    );
    assert_eq!(result, "<div class=\"active\">hi</div>");
}

#[test]
fn html_dynamic_attribute_false_omitted() {
    let result = eval_html(
        r#"
        server { get "/" {
            let show = false
            return html { <div hidden={show}>hi</div> }
        } }
    "#,
    );
    assert_eq!(result, "<div>hi</div>");
}

#[test]
fn html_dynamic_attribute_true_boolean() {
    let result = eval_html(
        r#"
        server { get "/" {
            let show = true
            return html { <div hidden={show}>hi</div> }
        } }
    "#,
    );
    assert_eq!(result, "<div hidden>hi</div>");
}

#[test]
fn html_dynamic_attribute_null_omitted() {
    let result = eval_html(
        r#"
        server { get "/" {
            let val = null
            return html { <div data-x={val}>hi</div> }
        } }
    "#,
    );
    assert_eq!(result, "<div>hi</div>");
}

// ═══════════════════════════════════════════════════════════════════════════
// INTERPOLATION TESTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn html_interpolation_variable() {
    let result = eval_html(
        r#"
        server { get "/" {
            let name = "World"
            return html { <h1>${name}</h1> }
        } }
    "#,
    );
    assert_eq!(result, "<h1>World</h1>");
}

#[test]
fn html_interpolation_expression() {
    let result = eval_html(
        r#"
        server { get "/" {
            let x = 5
            return html { <span>${x + 1}</span> }
        } }
    "#,
    );
    assert_eq!(result, "<span>6</span>");
}

#[test]
fn html_interpolation_auto_escape() {
    let result = eval_html(
        r#"
        server { get "/" {
            let user = "<script>alert('xss')</script>"
            return html { <div>${user}</div> }
        } }
    "#,
    );
    assert!(result.contains("&lt;script&gt;"));
    assert!(!result.contains("<script>"));
}

#[test]
fn html_interpolation_escape_ampersand() {
    let result = eval_html(
        r#"
        server { get "/" {
            let text = "a & b"
            return html { <p>${text}</p> }
        } }
    "#,
    );
    assert!(result.contains("a &amp; b"));
}

#[test]
fn html_interpolation_escape_quotes() {
    let result = eval_html(
        r#"
        server { get "/" {
            let text = "say \"hello\""
            return html { <p>${text}</p> }
        } }
    "#,
    );
    assert!(result.contains("&quot;"));
}

// ═══════════════════════════════════════════════════════════════════════════
// RAW() BUILTIN TESTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn html_raw_bypass_escaping() {
    let result = eval_html(
        r#"
        server { get "/" {
            let trusted = "<strong>bold</strong>"
            return html { <div>${raw(trusted)}</div> }
        } }
    "#,
    );
    assert_eq!(result, "<div><strong>bold</strong></div>");
}

#[test]
fn html_raw_with_number() {
    let result = eval_html(
        r#"
        server { get "/" {
            return html { <span>${raw(42)}</span> }
        } }
    "#,
    );
    assert_eq!(result, "<span>42</span>");
}

// ═══════════════════════════════════════════════════════════════════════════
// IF / ELSE CONDITIONAL TESTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn html_if_true() {
    let result = eval_html(
        r#"
        server { get "/" {
            let show = true
            return html {
                <div>
                    { if show { <span>visible</span> } }
                </div>
            }
        } }
    "#,
    );
    assert!(result.contains("<span>visible</span>"));
}

#[test]
fn html_if_false() {
    let result = eval_html(
        r#"
        server { get "/" {
            let show = false
            return html {
                <div>
                    { if show { <span>visible</span> } }
                </div>
            }
        } }
    "#,
    );
    assert!(!result.contains("visible"));
}

#[test]
fn html_if_else() {
    let result = eval_html(
        r#"
        server { get "/" {
            let logged_in = false
            return html {
                <div>
                    {
                        if logged_in {
                            <span>Welcome</span>
                        } else {
                            <span>Login</span>
                        }
                    }
                </div>
            }
        } }
    "#,
    );
    assert!(result.contains("Login"));
    assert!(!result.contains("Welcome"));
}

// ═══════════════════════════════════════════════════════════════════════════
// FOR..IN LOOP TESTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn html_for_in_loop() {
    let result = eval_html(
        r#"
        server { get "/" {
            let items = [1, 2, 3]
            return html {
                <ul>
                    {
                        for item in items {
                            <li>${item}</li>
                        }
                    }
                </ul>
            }
        } }
    "#,
    );
    assert!(result.contains("<li>1</li>"));
    assert!(result.contains("<li>2</li>"));
    assert!(result.contains("<li>3</li>"));
}

#[test]
fn html_for_in_string_items() {
    let result = eval_html(
        r#"
        server { get "/" {
            let names = ["Alice", "Bob"]
            return html {
                <div>
                    {
                        for name in names {
                            <p>${name}</p>
                        }
                    }
                </div>
            }
        } }
    "#,
    );
    assert!(result.contains("<p>Alice</p>"));
    assert!(result.contains("<p>Bob</p>"));
}

#[test]
fn html_for_in_empty_list() {
    let result = eval_html(
        r#"
        server { get "/" {
            let items = []
            return html {
                <ul>
                    {
                        for item in items {
                            <li>${item}</li>
                        }
                    }
                </ul>
            }
        } }
    "#,
    );
    assert_eq!(result, "<ul></ul>");
}

#[test]
fn html_for_in_loop_inside_helper_function() {
    let result = eval_html(
        r#"
        fn render_list(items) {
            return html {
                <ul>
                    {
                        for item in items {
                            <li>${item}</li>
                        }
                    }
                </ul>
            }
        }

        server { get "/" {
            return render_list([1, 2, 3])
        } }
    "#,
    );
    assert!(result.contains("<li>1</li>"));
    assert!(result.contains("<li>2</li>"));
    assert!(result.contains("<li>3</li>"));
}

// ═══════════════════════════════════════════════════════════════════════════
// COMPONENT TESTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn html_component_basic() {
    let result = eval_html(
        r#"
        fn Card(title, children) {
            return html { <div class="card"><h2>${title}</h2>${children}</div> }
        }
        server { get "/" {
            return html { <Card title="Hello"><p>body</p></Card> }
        } }
    "#,
    );
    assert!(result.contains("<div class=\"card\">"));
    assert!(result.contains("<h2>Hello</h2>"));
    assert!(result.contains("<p>body</p>"));
}

#[test]
fn html_component_no_children() {
    let result = eval_html(
        r#"
        fn Badge(label, children) {
            return html { <span class="badge">${label}</span> }
        }
        server { get "/" {
            return html { <Badge label="new"></Badge> }
        } }
    "#,
    );
    assert!(result.contains("<span class=\"badge\">new</span>"));
}

#[test]
fn html_component_dynamic_attr() {
    let result = eval_html(
        r#"
        fn Greeting(name, children) {
            let msg = $"Hello {name}"
            return html { <p>${msg}</p> }
        }
        server { get "/" {
            let who = "World"
            return html { <Greeting name={who}></Greeting> }
        } }
    "#,
    );
    assert!(result.contains("Hello World"));
}

// ═══════════════════════════════════════════════════════════════════════════
// HTML AS FIRST-CLASS VALUE
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn html_assigned_to_variable() {
    let result = eval_html(
        r#"
        server { get "/" {
            let page = html { <h1>Title</h1> }
            return page
        } }
    "#,
    );
    assert_eq!(result, "<h1>Title</h1>");
}

#[test]
fn html_returned_from_function() {
    let result = eval_html(
        r#"
        fn header() {
            return html { <header>My App</header> }
        }
        server { get "/" {
            return header()
        } }
    "#,
    );
    assert_eq!(result, "<header>My App</header>");
}

#[test]
fn html_composed_from_other_html() {
    let result = eval_html(
        r#"
        fn header() {
            return html { <header>Title</header> }
        }
        server { get "/" {
            let hdr = header()
            return html { <div>${hdr}</div> }
        } }
    "#,
    );
    // hdr is already Html, so it should be inserted raw (not escaped)
    assert_eq!(result, "<div><header>Title</header></div>");
}

// ═══════════════════════════════════════════════════════════════════════════
// TYPE NAME AND VALUE KIND
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn html_type_is_html() {
    let val = run_route(
        r#"
        server { get "/" { return html { <p>hi</p> } } }
    "#,
    )
    .unwrap();
    assert!(val.as_html().is_some());
}

// ═══════════════════════════════════════════════════════════════════════════
// COMPLEX / COMBINED TESTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn html_full_page() {
    let result = eval_html(
        r#"
        server { get "/" {
            let title = "My Page"
            let items = ["one", "two", "three"]
            return html {
                <html>
                    <head><title>${title}</title></head>
                    <body>
                        <h1>${title}</h1>
                        <ul>
                            {
                                for item in items {
                                    <li>${item}</li>
                                }
                            }
                        </ul>
                    </body>
                </html>
            }
        } }
    "#,
    );
    assert!(result.contains("<title>My Page</title>"));
    assert!(result.contains("<h1>My Page</h1>"));
    assert!(result.contains("<li>one</li>"));
    assert!(result.contains("<li>two</li>"));
    assert!(result.contains("<li>three</li>"));
}

#[test]
fn html_conditional_class() {
    let result = eval_html(
        r#"
        server { get "/" {
            let active = true
            return html {
                <div>
                    {
                        if active {
                            <span class="on">active</span>
                        } else {
                            <span class="off">inactive</span>
                        }
                    }
                </div>
            }
        } }
    "#,
    );
    assert!(result.contains("<span class=\"on\">active</span>"));
}

#[test]
fn html_escaping_in_attributes() {
    let result = eval_html(
        r#"
        server { get "/" {
            let val = "a&b"
            return html { <div data-x={val}>test</div> }
        } }
    "#,
    );
    assert!(result.contains("data-x=\"a&amp;b\""));
}

#[test]
fn html_nested_interpolation() {
    let result = eval_html(
        r#"
        server { get "/" {
            let x = 10
            let y = 20
            return html { <p>${x} + ${y} = ${x + y}</p> }
        } }
    "#,
    );
    assert!(result.contains("10"));
    assert!(result.contains("20"));
    assert!(result.contains("30"));
}

#[test]
fn html_layout_title_vs_children() {
    // Full html.ryo content inline — all routes
    let src = r#"
fn Layout(title, children) {
  return html {
    <html>
    <head><title>${title}</title></head>
    <body>
      <nav><a href="/">Home</a> <a href="/users">Users</a> <a href="/about">About</a></nav>
      <hr>
      ${children}
      <footer><p>Powered by Ryo</p></footer>
    </body>
    </html>
  }
}

fn Card(title, children) {
  return html {
    <div class="card">
      <h3>${title}</h3>
      ${children}
    </div>
  }
}

fn Badge(label, children) {
  return html { <span class="badge">${label}</span> }
}

server {
  get "/" {
    let app_name = "Ryo"
    return html {
      <Layout title={app_name}>
        <h1>${app_name}</h1>
        <p>Server-side HTML rendering with zero build step.</p>
      </Layout>
    }
  }

  get "/escape" {
    let safe = "Hello"
    let dangerous = "<script>alert('xss')</script>"
    return html {
      <div>
        <p>${safe}</p>
        <p>${dangerous}</p>
        <p>${raw("<em>trusted html</em>")}</p>
      </div>
    }
  }

  get "/status" {
    let logged_in = true
    let is_admin = false
    return html {
      <Layout title="Status">
        {
          if logged_in {
            <p>Welcome back!</p>
            {
              if is_admin {
                <Badge label="Admin"></Badge>
              } else {
                <Badge label="User"></Badge>
              }
            }
          } else {
            <p>Please log in.</p>
          }
        }
      </Layout>
    }
  }

  get "/users" {
    let users = [
      { name: "Ada", role: "admin" },
      { name: "Linus", role: "user" },
      { name: "Grace", role: "user" }
    ]
    return html {
      <Layout title="Users">
        <h1>Users</h1>
        <ul>
          {
            for user in users {
              <li>
                <Card title={user.name}>
                  <Badge label={user.role}></Badge>
                </Card>
              </li>
            }
          }
        </ul>
      </Layout>
    }
  }

  get "/toggle" {
    let enabled = true
    let disabled = false
    let cls = "btn-primary"
    return html {
      <div>
        <button class={cls} disabled={disabled}>Click me</button>
        <input type="text" required={enabled} />
        <input type="password" hidden={disabled} />
      </div>
    }
  }

  get "/void" {
    return html {
      <div>
        <img src="logo.png" alt="Logo" />
        <br>
        <hr>
        <input type="email" />
        <meta name="viewport" />
        <link rel="stylesheet" href="style.css" />
      </div>
    }
  }

  get "/about" {
    return html {
      <Layout title="About">
        <Card title="What is Ryo?">
          <p>A language for building web servers.</p>
          <p>HTML is a first-class value.</p>
        </Card>
        <Card title="Features">
          <ul>
            <li>Server-side rendering</li>
            <li>Auto XSS escaping</li>
            <li>Components with children</li>
          </ul>
        </Card>
      </Layout>
    }
  }
}
    "#;
    // Run the /status route (index 2: 0=/, 1=/escape, 2=/status)
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");
    let funcs = build_registry(&program);
    let route = &program.server.routes[2]; // /status
    let mut exec = Executor::new(
        funcs,
        resolver.resolutions.clone(),
        resolver.call_resolutions.clone(),
    );
    let val = exec.execute_fn(&route.handler).expect("Execute failed");
    let result = val.as_html().expect("Expected HTML");
    println!("FULL RENDER: {}", result);
    // Title should contain "Status", not the children
    assert!(
        result.contains("<title>Status</title>"),
        "title should be 'Status'"
    );
    // Body should contain the children
    assert!(
        result.contains("<p>Welcome back!</p>"),
        "body should have Welcome back"
    );
    assert!(
        result.contains("<span class=\"badge\">User</span>"),
        "body should have User badge"
    );
}

/// Exact html.ryo source — reproduces the server bug
fn run_route_n(src: &str, n: usize) -> Value {
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");

    let funcs = build_registry(&program);
    let route = &program.server.routes[n];

    let mut exec = Executor::new(
        funcs,
        resolver.resolutions.clone(),
        resolver.call_resolutions.clone(),
    );
    exec.execute_fn(&route.handler).expect("Execute failed")
}

#[test]
fn html_full_file_status_route() {
    let src = std::fs::read_to_string("ryo_test_files/html.ryo").expect("read html.ryo");
    // Route 2 is GET /status (0=/, 1=/escape, 2=/status)
    let val = run_route_n(&src, 2);
    let result = val.as_html().expect("Expected HTML");
    println!("STATUS ROUTE: {result}");
    assert!(
        result.contains("<title>Status</title>"),
        "title should be 'Status' but got: {result}"
    );
}

#[test]
fn html_full_file_home_route() {
    let src = std::fs::read_to_string("ryo_test_files/html.ryo").expect("read html.ryo");
    let val = run_route_n(&src, 0);
    let result = val.as_html().expect("Expected HTML");
    println!("HOME ROUTE: {result}");
    assert!(
        result.contains("<title>Ryo</title>"),
        "title should be 'Ryo' but got: {result}"
    );
}
