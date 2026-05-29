use ryo::compiler::lexer::lex_all;
use ryo::compiler::optimize;
use ryo::compiler::parser::Parser;
use ryo::compiler::resolver::Resolver;
use ryo::runtime::exec::Executor;
use ryo::runtime::functions::build_registry;
use ryo::runtime::value::Value;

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
    optimize::optimize_program(&mut program);

    let funcs = build_registry(&program, &std::collections::HashSet::new());
    let route = program.server.routes.first().expect("No routes");

    let mut exec = Executor::new(
        funcs,
        resolver.resolutions.clone(),
        resolver.call_resolutions.clone(),
    );
    futures::executor::block_on(exec.execute_fn(&route.handler))
}

/// Execute route and extract HTML string
fn eval_html(src: &str) -> String {
    let val = run_route(src).expect("Route execution failed");
    val.as_html()
        .unwrap_or_else(|| panic!("Expected Html value, got {:?}", val))
        .to_string()
}

fn eval_html_with_chunks(src: &str) -> (String, Vec<String>) {
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");
    optimize::optimize_program(&mut program);

    let funcs = build_registry(&program, &std::collections::HashSet::new());
    let route = program.server.routes.first().expect("No routes");

    let mut exec = Executor::new(
        funcs,
        resolver.resolutions.clone(),
        resolver.call_resolutions.clone(),
    );
    exec.enable_html_chunk_recording();

    let val = futures::executor::block_on(exec.execute_fn(&route.handler))
        .expect("Route execution failed");
    let html = val
        .as_html()
        .unwrap_or_else(|| panic!("Expected Html value, got {:?}", val))
        .to_string();
    let chunks = exec.take_html_chunks();
    (html, chunks)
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

#[test]
fn html_deferred_component_renders_like_normal_component_for_now() {
    let result = eval_html(
        r#"
        fn Comments(post_id) {
            return html { <section>Comments for ${post_id}</section> }
        }

        server { get "/" { return html { <div><@Comments post_id={42} /></div> } } }
    "#,
    );
    assert_eq!(result, "<div><section>Comments for 42</section></div>");
}

#[test]
fn html_deferred_component_with_children_renders_for_now() {
    let result = eval_html(
        r#"
        fn Sidebar(title, children) {
            return html { <aside><h2>${title}</h2>${children}</aside> }
        }

        server {
            get "/" {
                return html {
                    <@Sidebar title="Related">
                        <p>Post A</p>
                    </@Sidebar>
                }
            }
        }
    "#,
    );
    assert_eq!(result, "<aside><h2>Related</h2><p>Post A</p></aside>");
}

#[test]
fn html_deferred_component_records_shell_and_component_chunks() {
    let source = r#"
            fn Comments() {
                return html { <section>Comments</section> }
            }

            server {
                get "/" {
                    return html {
                        <div><h1>Head</h1><@Comments /><footer>Tail</footer></div>
                    }
                }
            }
        "#;

    let html = eval_html(source);
    let (_tail_html, chunks) = eval_html_with_chunks(source);

    assert_eq!(
        html,
        "<div><h1>Head</h1><section>Comments</section><footer>Tail</footer></div>"
    );
    // Out-of-order streaming: shell with placeholder first, then swap chunk.
    assert_eq!(chunks.len(), 2);
    assert_eq!(
        chunks[0],
        "<div><h1>Head</h1><div id=\"ryo-d-0\" style=\"display:contents\"></div><footer>Tail</footer></div>"
    );
    assert!(chunks[1].contains("<div id=\"ryo-content-0\""));
    assert!(chunks[1].contains("<section>Comments</section>"));
}

#[test]
fn html_deferred_component_inside_wrapper_children_stays_structurally_correct() {
    let source = r#"
        fn Shell(children) {
            return html { <main><h1>Wrapped</h1>${children}</main> }
        }

        fn Comments() {
            return html { <section>Comments</section> }
        }

        server {
            get "/" {
                return html {
                    <Shell>
                        <@Comments />
                    </Shell>
                }
            }
        }
    "#;

    let html = eval_html(source);
    let (_tail_html, chunks) = eval_html_with_chunks(source);

    assert_eq!(
        html,
        "<main><h1>Wrapped</h1><section>Comments</section></main>"
    );
    // Out-of-order streaming: even nested deferred components get queued.
    assert_eq!(chunks.len(), 2);
    assert_eq!(
        chunks[0],
        "<main><h1>Wrapped</h1><div id=\"ryo-d-0\" style=\"display:contents\"></div></main>"
    );
    assert!(chunks[1].contains("<section>Comments</section>"));
}

#[test]
fn html_deferred_marker_rejects_plain_html_tags() {
    let tokens = lex_all(
        r#"
        server {
            get "/" {
                return html { <@div>oops</@div> }
            }
        }
    "#,
    )
    .expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let err = parser.parse_program().expect_err("expected parse failure");
    assert!(
        err.message
            .contains("'@' is only valid on PascalCase components")
    );
}

#[test]
fn html_deferred_chunks_stream_through_channel_incrementally() {
    // Verifies that deferred component chunks are sent through a channel
    // as they are produced — enabling true incremental HTML streaming.
    let source = r#"
        fn FastCard() {
            return html { <div>fast</div> }
        }

        fn SlowCard() {
            sleep(100)
            return html { <div>slow</div> }
        }

        server {
            get "/" {
                return html {
                    <h1>Shell</h1>
                    <@FastCard />
                    <@SlowCard />
                    <footer>end</footer>
                }
            }
        }
    "#;

    let tokens = lex_all(source).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");
    optimize::optimize_program(&mut program);

    let funcs = build_registry(&program, &std::collections::HashSet::new());
    let route = program.server.routes.first().expect("No routes");

    let (tx, rx) = std::sync::mpsc::channel();
    let (chunk_tx, mut chunk_rx) = tokio::sync::mpsc::channel::<String>(16);

    let funcs_c = funcs.clone();
    let res_c: std::sync::Arc<[Option<ryo::runtime::exec::VarRef>]> = {
        let max_id = resolver
            .resolutions
            .keys()
            .chain(resolver.call_resolutions.keys())
            .map(|k| k.0)
            .max()
            .unwrap_or(0) as usize;
        let mut arr = vec![None; max_id + 1];
        for (id, vr) in &resolver.resolutions {
            arr[id.0 as usize] = Some(*vr);
        }
        std::sync::Arc::from(arr)
    };
    let call_c: std::sync::Arc<[Option<usize>]> = {
        let max_id = resolver
            .call_resolutions
            .keys()
            .map(|k| k.0)
            .max()
            .unwrap_or(0) as usize;
        let mut arr = vec![None; max_id + 1];
        for (id, idx) in &resolver.call_resolutions {
            arr[id.0 as usize] = Some(*idx);
        }
        std::sync::Arc::from(arr)
    };
    let handler = route.handler.clone();

    // Run executor with chunk sender in a blocking thread
    std::thread::spawn(move || {
        let mut exec = Executor::new_fast(funcs_c, res_c, call_c);
        exec.enable_html_chunk_recording();
        exec.set_html_chunk_sender(chunk_tx);

        let _val =
            futures::executor::block_on(exec.execute_fn(&handler)).expect("Route execution failed");
        tx.send(()).unwrap();
    });

    // Collect chunks from the channel
    let rt = tokio::runtime::Runtime::new().unwrap();
    let chunks: Vec<String> = rt.block_on(async {
        let mut out = Vec::new();
        while let Some(chunk) = chunk_rx.recv().await {
            out.push(chunk);
        }
        out
    });

    // Wait for executor to finish
    rx.recv().unwrap();

    // Out-of-order streaming: shell (with placeholders + footer) first,
    // then one swap chunk per deferred component.
    assert_eq!(chunks.len(), 3);
    assert!(
        chunks[0].contains("<h1>Shell</h1>"),
        "shell chunk should contain the heading"
    );
    assert!(
        chunks[0].contains("<footer>end</footer>"),
        "shell chunk should contain the footer (no longer blocked)"
    );
    assert!(chunks[1].contains("<div>fast</div>"));
    assert!(chunks[2].contains("<div>slow</div>"));
}

#[test]
fn html_deferred_channel_shell_arrives_before_slow_component() {
    // Proves the key streaming property: the shell chunk is sent BEFORE
    // the slow component finishes, enabling faster first paint.
    let source = r#"
        fn SlowCard() {
            sleep(200)
            return html { <p>slow</p> }
        }

        server {
            get "/" {
                return html {
                    <h1>Shell</h1>
                    <@SlowCard />
                }
            }
        }
    "#;

    let tokens = lex_all(source).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");
    optimize::optimize_program(&mut program);

    let funcs = build_registry(&program, &std::collections::HashSet::new());
    let route = program.server.routes.first().expect("No routes");

    let (chunk_tx, mut chunk_rx) = tokio::sync::mpsc::channel::<String>(16);

    let funcs_c = funcs.clone();
    let res_c: std::sync::Arc<[Option<ryo::runtime::exec::VarRef>]> = {
        let max_id = resolver
            .resolutions
            .keys()
            .chain(resolver.call_resolutions.keys())
            .map(|k| k.0)
            .max()
            .unwrap_or(0) as usize;
        let mut arr = vec![None; max_id + 1];
        for (id, vr) in &resolver.resolutions {
            arr[id.0 as usize] = Some(*vr);
        }
        std::sync::Arc::from(arr)
    };
    let call_c: std::sync::Arc<[Option<usize>]> = {
        let max_id = resolver
            .call_resolutions
            .keys()
            .map(|k| k.0)
            .max()
            .unwrap_or(0) as usize;
        let mut arr = vec![None; max_id + 1];
        for (id, idx) in &resolver.call_resolutions {
            arr[id.0 as usize] = Some(*idx);
        }
        std::sync::Arc::from(arr)
    };
    let handler = route.handler.clone();

    let start = std::time::Instant::now();

    std::thread::spawn(move || {
        let mut exec = Executor::new_fast(funcs_c, res_c, call_c);
        exec.enable_html_chunk_recording();
        exec.set_html_chunk_sender(chunk_tx);
        let _val =
            futures::executor::block_on(exec.execute_fn(&handler)).expect("Route execution failed");
    });

    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        // First chunk (shell with placeholder) should arrive almost immediately
        let first = chunk_rx.recv().await.expect("expected shell chunk");
        let shell_time = start.elapsed();

        assert!(
            first.contains("<h1>Shell</h1>"),
            "shell chunk should contain the heading"
        );
        assert!(
            first.contains("ryo-d-0"),
            "shell chunk should contain the placeholder"
        );
        // Shell should arrive well before 200ms (the slow component's sleep)
        assert!(
            shell_time.as_millis() < 100,
            "Shell chunk took {}ms — should be instant",
            shell_time.as_millis()
        );

        // Second chunk (swap script for slow component) arrives after the sleep
        let second = chunk_rx.recv().await.expect("expected slow swap chunk");
        let slow_time = start.elapsed();

        assert!(
            second.contains("<p>slow</p>"),
            "swap chunk should contain slow component HTML"
        );
        assert!(
            slow_time.as_millis() >= 150,
            "Slow chunk arrived in {}ms — expected ≥ 150ms",
            slow_time.as_millis()
        );
    });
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
    optimize::optimize_program(&mut program);
    let funcs = build_registry(&program, &std::collections::HashSet::new());
    let route = &program.server.routes[2]; // /status
    let mut exec = Executor::new(
        funcs,
        resolver.resolutions.clone(),
        resolver.call_resolutions.clone(),
    );
    let val = futures::executor::block_on(exec.execute_fn(&route.handler)).expect("Execute failed");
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
    optimize::optimize_program(&mut program);

    let funcs = build_registry(&program, &std::collections::HashSet::new());
    let route = &program.server.routes[n];

    let mut exec = Executor::new(
        funcs,
        resolver.resolutions.clone(),
        resolver.call_resolutions.clone(),
    );
    futures::executor::block_on(exec.execute_fn(&route.handler)).expect("Execute failed")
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

// ═══════════════════════════════════════════════════════════════════════════
// STREAMED FOR..IN (@for) TESTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn html_streamed_for_produces_chunks_per_iteration() {
    // `@for` defers to after the shell; each row arrives as a swap chunk
    let (_html, chunks) = eval_html_with_chunks(
        r#"
        server { get "/" {
            let items = [1, 2, 3]
            return html {
                <h1>Table</h1>
                { @for item in items {
                    <tr><td>${item}</td></tr>
                } }
                <footer>end</footer>
            }
        } }
    "#,
    );

    let full = chunks.concat();
    // Full HTML should contain all rows
    assert!(full.contains("<tr><td>1</td></tr>"));
    assert!(full.contains("<tr><td>2</td></tr>"));
    assert!(full.contains("<tr><td>3</td></tr>"));

    // Chunks: shell (with placeholder + footer), row1-swap, row2-swap, row3-swap
    assert_eq!(chunks.len(), 4, "Expected 4 chunks, got: {:?}", chunks);
    // Shell includes the placeholder and everything after the @for
    assert!(chunks[0].contains("<h1>Table</h1>"));
    assert!(chunks[0].contains("ryo-for-0"));
    assert!(chunks[0].contains("<footer>end</footer>"));
    // Each row is a plain HTML chunk (no JS — developer provides their own swap logic)
    assert!(chunks[1].contains("<tr><td>1</td></tr>"));
    assert!(chunks[2].contains("<tr><td>2</td></tr>"));
    assert!(chunks[3].contains("<tr><td>3</td></tr>"));
}

#[test]
fn html_streamed_for_works_with_streams() {
    // `@for` defers stream iteration to after the shell
    let (_html, chunks) = eval_html_with_chunks(
        r#"
        server { get "/" {
            let nums = stream { emit 10; emit 20; emit 30 }
            return html {
                <h1>Stream</h1>
                { @for n in nums {
                    <p>${n}</p>
                } }
            }
        } }
    "#,
    );

    let full = chunks.concat();
    assert!(full.contains("<p>10</p>"));
    assert!(full.contains("<p>20</p>"));
    assert!(full.contains("<p>30</p>"));

    // Chunks: shell (with placeholder), row1-swap, row2-swap, row3-swap
    assert_eq!(chunks.len(), 4, "Expected 4 chunks, got: {:?}", chunks);
    assert!(chunks[0].contains("<h1>Stream</h1>"));
    assert!(chunks[0].contains("ryo-for-0"));
    assert!(chunks[1].contains("<p>10</p>"));
    assert!(chunks[2].contains("<p>20</p>"));
    assert!(chunks[3].contains("<p>30</p>"));
}

#[test]
fn html_streamed_for_flushes_shell_before_slow_stream_yields() {
    let source = r#"
        server { get "/" {
            let nums = stream {
                sleep(200)
                emit 10
                sleep(200)
                emit 20
            }
            return html {
                <h1>Stream</h1>
                { @for n in nums {
                    <p>${n}</p>
                } }
                <footer>end</footer>
            }
        } }
    "#;

    let tokens = lex_all(source).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");
    optimize::optimize_program(&mut program);

    let funcs = build_registry(&program, &std::collections::HashSet::new());
    let route = program.server.routes.first().expect("No routes");

    let (chunk_tx, mut chunk_rx) = tokio::sync::mpsc::channel::<String>(16);

    let funcs_c = funcs.clone();
    let res_c: std::sync::Arc<[Option<ryo::runtime::exec::VarRef>]> = {
        let max_id = resolver
            .resolutions
            .keys()
            .chain(resolver.call_resolutions.keys())
            .map(|k| k.0)
            .max()
            .unwrap_or(0) as usize;
        let mut arr = vec![None; max_id + 1];
        for (id, vr) in &resolver.resolutions {
            arr[id.0 as usize] = Some(*vr);
        }
        std::sync::Arc::from(arr)
    };
    let call_c: std::sync::Arc<[Option<usize>]> = {
        let max_id = resolver
            .call_resolutions
            .keys()
            .map(|k| k.0)
            .max()
            .unwrap_or(0) as usize;
        let mut arr = vec![None; max_id + 1];
        for (id, idx) in &resolver.call_resolutions {
            arr[id.0 as usize] = Some(*idx);
        }
        std::sync::Arc::from(arr)
    };
    let handler = route.handler.clone();

    let start = std::time::Instant::now();

    std::thread::spawn(move || {
        let mut exec = Executor::new_fast(funcs_c, res_c, call_c);
        exec.enable_html_chunk_recording();
        exec.set_html_chunk_sender(chunk_tx);
        let _val =
            futures::executor::block_on(exec.execute_fn(&handler)).expect("Route execution failed");
    });

    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let first = chunk_rx.recv().await.expect("expected shell chunk");
        let shell_time = start.elapsed();

        // Shell includes everything: h1, placeholder, footer
        assert!(first.contains("<h1>Stream</h1>"), "shell should contain h1");
        assert!(
            first.contains("ryo-for-0"),
            "shell should contain placeholder"
        );
        assert!(
            first.contains("<footer>end</footer>"),
            "shell should contain footer"
        );
        assert!(
            shell_time.as_millis() < 100,
            "Shell chunk took {}ms — should be sent before the first emit",
            shell_time.as_millis()
        );

        let second = chunk_rx.recv().await.expect("expected first row chunk");
        let first_row_time = start.elapsed();

        assert!(
            second.contains("<p>10</p>"),
            "first row should contain p>10"
        );
        assert!(
            first_row_time.as_millis() >= 150,
            "First row arrived in {}ms — expected stream work after shell flush",
            first_row_time.as_millis()
        );
    });
}

#[test]
fn html_regular_for_still_works_without_streaming() {
    // Regular `for` (no @) should NOT produce chunks — backwards compat
    let (html, chunks) = eval_html_with_chunks(
        r#"
        server { get "/" {
            let items = [1, 2, 3]
            return html {
                <ul>
                    { for item in items {
                        <li>${item}</li>
                    } }
                </ul>
            }
        } }
    "#,
    );

    assert!(html.contains("<li>1</li>"));
    assert!(html.contains("<li>2</li>"));
    assert!(html.contains("<li>3</li>"));

    // No chunks — regular for doesn't create streaming boundaries
    assert!(
        chunks.is_empty(),
        "Regular for should not produce chunks, got: {:?}",
        chunks
    );
}

#[test]
fn html_streamed_for_empty_list_no_extra_chunks() {
    // Empty list with @for still defers; 0 rows → just the shell chunk
    let (_html, chunks) = eval_html_with_chunks(
        r#"
        server { get "/" {
            let items = []
            return html {
                <h1>Empty</h1>
                { @for item in items {
                    <tr>${item}</tr>
                } }
                <p>done</p>
            }
        } }
    "#,
    );

    let full = chunks.concat();
    assert!(full.contains("<h1>Empty</h1>"));
    assert!(full.contains("<p>done</p>"));

    // One chunk: the full shell with placeholder (no row swap chunks)
    assert_eq!(chunks.len(), 1, "Expected 1 chunk, got: {:?}", chunks);
    assert!(chunks[0].contains("<h1>Empty</h1>"));
    assert!(chunks[0].contains("ryo-for-0"));
    assert!(chunks[0].contains("<p>done</p>"));
}
