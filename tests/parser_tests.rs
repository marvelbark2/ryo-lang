use ryo::compiler::ast::*;
use ryo::compiler::lexer::lex_all;
use ryo::compiler::parser::Parser;

// ═══════════════════════════════════════════════════════════════════════════
// PARSER TESTS — Helper
// ═══════════════════════════════════════════════════════════════════════════

fn parse(src: &str) -> Result<Program, ryo::core::error::ParseError> {
    let tokens = lex_all(src).expect("Lex failed");
    let mut p = Parser::new(tokens);
    p.parse_program()
}

fn parse_ok(src: &str) -> Program {
    parse(src).unwrap_or_else(|_| panic!("Parse failed for: {}", src))
}

// ═══════════════════════════════════════════════════════════════════════════
// MINIMAL SERVER PROGRAMS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn parse_empty_server() {
    let prog = parse_ok("server { }");
    assert!(prog.functions.is_empty());
    assert!(prog.server.routes.is_empty());
}

#[test]
fn parse_v2_multi_server_target_forms() {
    let prog = parse_ok(
        r#"
        server "api.example.com" {
            get "/a" { return text("a") }
        }

        server ["example.com", "www.example.com"] {
            get "/b" { return text("b") }
        }

        server {
            get "/c" { return text("c") }
        }
    "#,
    );

    assert_eq!(prog.servers.len(), 3);
    assert_eq!(prog.servers[0].hosts, vec!["api.example.com".to_string()]);
    assert!(!prog.servers[0].fallback);
    assert_eq!(
        prog.servers[1].hosts,
        vec!["example.com".to_string(), "www.example.com".to_string()]
    );
    assert!(!prog.servers[1].fallback);
    assert!(prog.servers[2].hosts.is_empty());
    assert!(prog.servers[2].fallback);

    // Backward-compatible merged route view remains available.
    assert_eq!(prog.server.routes.len(), 3);
}

#[test]
fn parse_graphql_mount_in_server() {
    let prog = parse_ok(
        r#"
        server {
            graphql "/graphql" {
                object User {
                    field id: num
                }

                query me: User {
                    resolve {
                        return { id: 1 }
                    }
                }
            }
        }
    "#,
    );

    assert_eq!(prog.server.graphql.len(), 1);
    assert_eq!(prog.server.graphql[0].path, "/graphql");
}

#[test]
fn parse_graphql_loader_decl_and_load_field() {
    let prog = parse_ok(
        r#"
        server {
            graphql "/graphql" {
                loader UserComments: [Comment] {
                    key: ID
                    resolve {
                        return {
                            "u1": [{ id: "c1", body: "First" }],
                            "u2": [{ id: "c2", body: "Hi" }]
                        }
                    }
                }

                query comments_by_user(user_id: ID): [Comment] {
                    load UserComments { key: user_id }
                }
            }
        }
    "#,
    );

    assert_eq!(prog.server.graphql.len(), 1);
    let gql = &prog.server.graphql[0];
    assert_eq!(gql.schema.loaders.len(), 1);
    assert_eq!(gql.schema.loaders[0].name, "UserComments");

    assert_eq!(gql.schema.queries.len(), 1);
    let field = &gql.schema.queries[0];
    assert_eq!(field.name, "comments_by_user");
    assert!(field.loader.is_some());
    let loader_ref = field.loader.as_ref().unwrap();
    assert_eq!(loader_ref.loader_name, "UserComments");
    assert_eq!(loader_ref.key_arg, "user_id");
}

#[test]
fn parse_graphql_mount_in_group_applies_prefix() {
    let prog = parse_ok(
        r#"
        server {
            group "/api" {
                graphql "/graphql" {
                    query ping: str {
                        resolve { return "ok" }
                    }
                }
            }
        }
    "#,
    );

    assert_eq!(prog.server.graphql.len(), 1);
    assert_eq!(prog.server.graphql[0].path, "/api/graphql");
}

#[test]
fn parse_graphql_mount_inherits_host_scope() {
    let prog = parse_ok(
        r#"
        server "api.example.com" {
            graphql "/graphql" { }
        }

        server {
            graphql "/graphql" { }
        }
    "#,
    );

    assert_eq!(prog.servers.len(), 2);
    assert_eq!(prog.server.graphql.len(), 2);

    let named = prog
        .server
        .graphql
        .iter()
        .find(|g| !g.fallback_host)
        .expect("named graphql endpoint");
    assert_eq!(named.host_targets, vec!["api.example.com".to_string()]);

    let fallback = prog
        .server
        .graphql
        .iter()
        .find(|g| g.fallback_host)
        .expect("fallback graphql endpoint");
    assert!(fallback.host_targets.is_empty());
}

#[test]
fn parse_single_get_route() {
    let prog = parse_ok(r#"server { get "/ping" { return text("pong") } }"#);
    assert_eq!(prog.server.routes.len(), 1);
    assert_eq!(prog.server.routes[0].method, HttpMethod::Get);
    assert_eq!(prog.server.routes[0].path, "/ping");
}

#[test]
fn parse_multiple_routes() {
    let prog = parse_ok(
        r#"
        server {
            get "/a" { return text("a") }
            post "/b" { return text("b") }
            put "/c" { return text("c") }
            delete "/d" { return text("d") }
            patch "/e" { return text("e") }
            head "/f" { return text("f") }
            options "/g" { return text("g") }
        }
    "#,
    );
    assert_eq!(prog.server.routes.len(), 7);
    assert_eq!(prog.server.routes[0].method, HttpMethod::Get);
    assert_eq!(prog.server.routes[1].method, HttpMethod::Post);
    assert_eq!(prog.server.routes[2].method, HttpMethod::Put);
    assert_eq!(prog.server.routes[3].method, HttpMethod::Delete);
    assert_eq!(prog.server.routes[4].method, HttpMethod::Patch);
    assert_eq!(prog.server.routes[5].method, HttpMethod::Head);
    assert_eq!(prog.server.routes[6].method, HttpMethod::Options);
}

#[test]
fn parse_route_with_handler_params() {
    let prog = parse_ok(r#"server { get "/ping" (req) { return text("pong") } }"#);
    assert_eq!(
        prog.server.routes[0].handler.params,
        vec![Param::untyped("req".into())]
    );
}

#[test]
fn parse_route_without_handler_params() {
    let prog = parse_ok(r#"server { get "/ping" { return text("pong") } }"#);
    assert!(prog.server.routes[0].handler.params.is_empty());
}

// ═══════════════════════════════════════════════════════════════════════════
// PATH PARAMETERS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn parse_path_params() {
    let prog = parse_ok(r#"server { get "/users/{id}" { return json({ id: id }) } }"#);
    assert_eq!(prog.server.routes[0].path_params, vec!["id"]);
}

// ═══════════════════════════════════════════════════════════════════════════
// SCHEDULER
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn parse_schedule_block_with_every_and_cron_tasks() {
    let prog = parse_ok(
        r#"
        event Tick {
            value: num
            on (t) { print(t.value) }
        }

        schedule {
            every 250ms => emit Tick { value: 1 }
            cron "0 8 * * 1" => emit Tick { value: 2 }
        }

        server {
            get "/health" { return text("ok") }
        }
    "#,
    );

    let schedule = prog.schedule.expect("expected schedule block");
    assert_eq!(schedule.tasks.len(), 2);
    assert_eq!(schedule.tasks[0].event_name, "Tick");
    assert_eq!(
        schedule.tasks[0].trigger,
        ScheduleTrigger::Every(250.0, "ms".into())
    );
    assert_eq!(schedule.tasks[0].fields.len(), 1);
    assert_eq!(schedule.tasks[1].event_name, "Tick");
    assert_eq!(
        schedule.tasks[1].trigger,
        ScheduleTrigger::Cron("0 8 * * 1".into())
    );
}

#[test]
fn parse_schedule_requires_emit_entries() {
    let result = parse(
        r#"
        event Tick { value: num }

        schedule {
            every 5s => { value: 1 }
        }

        server {
            get "/health" { return text("ok") }
        }
    "#,
    );

    let err = result.expect_err("schedule entry without emit should fail");
    assert!(
        err.message
            .contains("Expected 'emit' after '=>' in schedule")
    );
}

#[test]
fn parse_path_params_auto_injects_locals_in_order() {
    let prog = parse_ok(
        r#"
        server {
            get "/users/{userId}/posts/{postId}" {
                return text(userId + ":" + postId)
            }
        }
    "#,
    );

    let stmts = &prog.server.routes[0].handler.body.stmts;
    assert!(
        matches!(&stmts[0], Stmt::Let { name, init, .. } if name == "userId" && matches!(init.kind, ExprKind::Null))
    );
    assert!(
        matches!(&stmts[1], Stmt::Let { name, init, .. } if name == "postId" && matches!(init.kind, ExprKind::Null))
    );
    assert!(matches!(&stmts[2], Stmt::Return { .. }));
}

#[test]
fn parse_multiple_path_params() {
    let prog = parse_ok(
        r#"server { get "/users/{userId}/posts/{postId}" { return json({ u: userId, p: postId }) } }"#,
    );
    assert_eq!(prog.server.routes[0].path_params, vec!["userId", "postId"]);
}

#[test]
fn parse_no_path_params() {
    let prog = parse_ok(r#"server { get "/hello" { return text("hi") } }"#);
    assert!(prog.server.routes[0].path_params.is_empty());
}

#[test]
fn parse_query_params_from_route_pattern() {
    let prog = parse_ok(r#"server { get "/search?q&limit" { return text(q ?? limit ?? "") } }"#);
    assert_eq!(prog.server.routes[0].path, "/search");
    assert_eq!(prog.server.routes[0].query_params, vec!["q", "limit"]);
}

#[test]
fn parse_query_params_auto_injects_locals_after_path_params() {
    let prog = parse_ok(
        r#"
        server {
            get "/users/{id}?tab&sort" {
                return text(id + ":" + (tab ?? "all") + ":" + (sort ?? "asc"))
            }
        }
    "#,
    );

    let stmts = &prog.server.routes[0].handler.body.stmts;
    assert!(matches!(&stmts[0], Stmt::Let { name, .. } if name == "id"));
    assert!(matches!(&stmts[1], Stmt::Let { name, .. } if name == "tab"));
    assert!(matches!(&stmts[2], Stmt::Let { name, .. } if name == "sort"));
    assert!(matches!(&stmts[3], Stmt::Return { .. }));
}

#[test]
fn parse_type_decl_and_typed_route_body() {
    let prog = parse_ok(
        r#"
        type CreateUser {
            name: string,
            age: number?,
            tags: [string]
        }

        server {
            post "/users" body: CreateUser {
                return json(body)
            }
        }
    "#,
    );

    assert_eq!(prog.types.len(), 1);
    assert_eq!(prog.types[0].name, "CreateUser");
    assert_eq!(prog.types[0].fields.len(), 3);
    assert_eq!(prog.types[0].fields[0].type_ann, TypeAnnotation::Str);
    assert_eq!(prog.types[0].fields[1].type_ann, TypeAnnotation::Num);
    assert!(prog.types[0].fields[1].optional);
    assert_eq!(
        prog.types[0].fields[2].type_ann,
        TypeAnnotation::Array(Box::new(TypeAnnotation::Str))
    );
    assert_eq!(
        prog.server.routes[0].body_type.as_deref(),
        Some("CreateUser")
    );
}

#[test]
fn parse_deferred_html_component() {
    let prog = parse_ok(
        r#"
        fn Comments(post_id) {
            return html { <section>${post_id}</section> }
        }

        server {
            get "/" {
                return html { <@Comments post_id={42} /> }
            }
        }
    "#,
    );

    let stmts = &prog.server.routes[0].handler.body.stmts;
    let expr = match &stmts[0] {
        Stmt::Return { value, .. } => value,
        other => panic!("expected return statement, got {:?}", other),
    };

    let nodes = match &expr.kind {
        ExprKind::Html(nodes) => nodes,
        other => panic!("expected html expression, got {:?}", other),
    };

    match &nodes[0] {
        HtmlNode::Component { name, deferred, .. } => {
            assert_eq!(name, "Comments");
            assert!(*deferred);
        }
        other => panic!("expected component node, got {:?}", other),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// FUNCTION DECLARATIONS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn parse_single_function() {
    let prog = parse_ok(
        r#"
        fn greet(name) {
            return text(name)
        }
        server { get "/x" { return greet("Ada") } }
    "#,
    );
    assert_eq!(prog.functions.len(), 1);
    assert_eq!(prog.functions[0].name, "greet");
    assert_eq!(
        prog.functions[0].params,
        vec![Param::untyped("name".into())]
    );
}

#[test]
fn parse_function_no_params() {
    let prog = parse_ok(
        r#"
        fn hello() { return text("hi") }
        server { get "/x" { return hello() } }
    "#,
    );
    assert_eq!(prog.functions[0].params.len(), 0);
}

#[test]
fn parse_multiple_functions() {
    let prog = parse_ok(
        r#"
        fn add(a, b) { return a + b }
        fn sub(a, b) { return a - b }
        server { get "/x" { return json({ r: add(1, 2) }) } }
    "#,
    );
    assert_eq!(prog.functions.len(), 2);
    assert_eq!(prog.functions[0].name, "add");
    assert_eq!(prog.functions[1].name, "sub");
}

// ═══════════════════════════════════════════════════════════════════════════
// STATEMENTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn parse_let_statement() {
    let prog = parse_ok(r#"server { get "/x" { let a = 10; return json({ a: a }) } }"#);
    let stmts = &prog.server.routes[0].handler.body.stmts;
    assert!(stmts.len() >= 2);
    assert!(matches!(&stmts[0], Stmt::Let { name, .. } if name == "a"));
}

#[test]
fn parse_mut_statement() {
    let prog = parse_ok(r#"server { get "/x" { mut a = 10; return json({ a: a }) } }"#);
    let stmts = &prog.server.routes[0].handler.body.stmts;
    assert!(matches!(&stmts[0], Stmt::Let { name, mutable, .. } if name == "a" && *mutable));
}

#[test]
fn parse_mut_statement_with_type_annotation() {
    let prog = parse_ok(r#"server { get "/x" { mut x:num = 0; return json({ x: x }) } }"#);
    let stmts = &prog.server.routes[0].handler.body.stmts;
    assert!(matches!(&stmts[0], Stmt::Let { name, mutable, type_ann: Some(TypeAnnotation::Num), .. } if name == "x" && *mutable));
}

#[test]
fn parse_let_statement_with_type_annotation() {
    let prog = parse_ok(r#"server { get "/x" { let x:int = 0; return json({ x: x }) } }"#);
    let stmts = &prog.server.routes[0].handler.body.stmts;
    assert!(matches!(&stmts[0], Stmt::Let { name, mutable, type_ann: Some(TypeAnnotation::Int), .. } if name == "x" && !*mutable));
}

#[test]
fn parse_function_return_type_annotation() {
    let prog = parse_ok(r#"fn answer(): int { return 42 } server { get "/x" { return answer() } }"#);
    assert!(matches!(prog.functions[0].return_type, Some(TypeAnnotation::Int)));
}

#[test]
fn parse_return_statement() {
    let prog = parse_ok(r#"server { get "/x" { return text("ok") } }"#);
    let stmts = &prog.server.routes[0].handler.body.stmts;
    assert!(matches!(&stmts[0], Stmt::Return { .. }));
}

#[test]
fn parse_break_statement() {
    let prog = parse_ok(
        r#"
        server {
            get "/x" {
                let i = 0
                while i < 10 {
                    break
                }
                return text("done")
            }
        }
    "#,
    );
    let stmts = &prog.server.routes[0].handler.body.stmts;
    assert!(stmts.len() >= 2);
}

#[test]
fn parse_continue_statement() {
    let prog = parse_ok(
        r#"
        server {
            get "/x" {
                let i = 0
                while i < 10 {
                    i = i + 1
                    continue
                }
                return text("done")
            }
        }
    "#,
    );
    assert!(prog.server.routes.len() == 1);
}

// ═══════════════════════════════════════════════════════════════════════════
// CONTROL FLOW
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn parse_if() {
    let prog = parse_ok(
        r#"
        server {
            get "/x" {
                let a = 10
                if a > 5 {
                    return text("big")
                }
                return text("small")
            }
        }
    "#,
    );
    let stmts = &prog.server.routes[0].handler.body.stmts;
    assert!(matches!(&stmts[1], Stmt::If { else_, .. } if else_.is_none()));
}

#[test]
fn parse_if_else() {
    let prog = parse_ok(
        r#"
        server {
            get "/x" {
                let a = 10
                if a > 5 {
                    return text("big")
                } else {
                    return text("small")
                }
            }
        }
    "#,
    );
    let stmts = &prog.server.routes[0].handler.body.stmts;
    // Check that the if statement has an else branch
    match &stmts[1] {
        Stmt::If { else_, .. } => {
            assert!(else_.is_some(), "Expected else branch in if statement");
        }
        other => panic!("Expected If statement at index 1, got {:?}", other),
    }
}

#[test]
fn parse_else_if() {
    let prog = parse_ok(
        r#"
        server {
            get "/x" {
                let a = 50
                if a > 100 {
                    return text("big")
                } else if a > 50 {
                    return text("medium")
                } else {
                    return text("small")
                }
            }
        }
    "#,
    );
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_else_if_is_nested_if_in_else_block() {
    let prog = parse_ok(
        r#"
        server {
            get "/x" {
                if true {
                    return text("a")
                } else if false {
                    return text("b")
                } else {
                    return text("c")
                }
            }
        }
    "#,
    );

    let stmts = &prog.server.routes[0].handler.body.stmts;
    match &stmts[0] {
        Stmt::If {
            else_: Some(else_block),
            ..
        } => {
            assert_eq!(else_block.stmts.len(), 1);
            assert!(matches!(
                &else_block.stmts[0],
                Stmt::If { else_: Some(_), .. }
            ));
        }
        other => panic!("Expected outer If with else block, got {:?}", other),
    }
}

#[test]
fn parse_while() {
    let prog = parse_ok(
        r#"
        server {
            get "/x" {
                let i = 0
                while i < 10 {
                    i = i + 1
                }
                return json({ i: i })
            }
        }
    "#,
    );
    let stmts = &prog.server.routes[0].handler.body.stmts;
    assert!(matches!(&stmts[1], Stmt::While { .. }));
}

#[test]
fn parse_while_with_parens() {
    // while (condition) should also be valid
    let prog = parse_ok(
        r#"
        server {
            get "/x" {
                let i = 0
                while (i < 10) {
                    i = i + 1
                }
                return json({ i: i })
            }
        }
    "#,
    );
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_for_in() {
    let prog = parse_ok(
        r#"
        server {
            get "/x" {
                let items = [1, 2, 3]
                let total = 0
                for item in items {
                    total = total + item
                }
                return json({ total: total })
            }
        }
    "#,
    );
    let stmts = &prog.server.routes[0].handler.body.stmts;
    assert!(matches!(&stmts[2], Stmt::ForIn { .. }));
}

#[test]
fn parse_indexed_for_in() {
    let prog = parse_ok(
        r#"
        server {
            get "/x" {
                let items = [1, 2, 3]
                for item, i in items {
                    print($"{i}:{item}")
                }
                return json({ ok: true })
            }
        }
    "#,
    );
    let stmts = &prog.server.routes[0].handler.body.stmts;
    match &stmts[1] {
        Stmt::ForIn {
            variable,
            index_variable,
            ..
        } => {
            assert!(
                matches!(&variable.kind, ryo::compiler::ast::ExprKind::Ident(name) if name == "item")
            );
            assert!(matches!(
                index_variable.as_ref().map(|expr| &expr.kind),
                Some(ryo::compiler::ast::ExprKind::Ident(name)) if name == "i"
            ));
        }
        other => panic!("expected indexed for-in, got {other:?}"),
    }
}

#[test]
fn parse_match_expression() {
    let prog = parse_ok(
        r#"
        server {
            get "/x" {
                let n = 404
                return match n {
                    200 => text("OK"),
                    404 => text("Not Found"),
                    _ => text("Unknown")
                }
            }
        }
    "#,
    );
    assert!(prog.server.routes.len() == 1);
}

// ═══════════════════════════════════════════════════════════════════════════
// EXPRESSIONS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn parse_number_literal() {
    let prog = parse_ok(r#"server { get "/x" { return json({ n: 42 }) } }"#);
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_string_literal() {
    let prog = parse_ok(r#"server { get "/x" { return text("hello") } }"#);
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_bool_literal() {
    let prog = parse_ok(r#"server { get "/x" { return json({ t: true, f: false }) } }"#);
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_null_literal() {
    let prog = parse_ok(r#"server { get "/x" { return json({ n: null }) } }"#);
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_array_literal() {
    let prog = parse_ok(r#"server { get "/x" { return json([1, 2, 3]) } }"#);
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_empty_array() {
    let prog = parse_ok(r#"server { get "/x" { return json([]) } }"#);
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_object_literal() {
    let prog = parse_ok(r#"server { get "/x" { return json({ a: 1, b: 2 }) } }"#);
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_empty_object() {
    let prog = parse_ok(r#"server { get "/x" { let m = {}; return json(m) } }"#);
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_nested_objects() {
    let prog = parse_ok(
        r#"
        server {
            get "/x" {
                return json({ a: { b: { c: 1 } } })
            }
        }
    "#,
    );
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_binary_add() {
    let prog = parse_ok(r#"server { get "/x" { let a = 1 + 2; return json({ a: a }) } }"#);
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_complex_binary() {
    let prog =
        parse_ok(r#"server { get "/x" { let a = 1 + 2 * 3 - 4 / 2; return json({ a: a }) } }"#);
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_parenthesized_expr() {
    let prog = parse_ok(r#"server { get "/x" { let a = (1 + 2) * 3; return json({ a: a }) } }"#);
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_comparison_ops() {
    let prog = parse_ok(
        r#"
        server {
            get "/x" {
                let a = 1 < 2
                let b = 2 > 1
                let c = 1 <= 1
                let d = 1 >= 1
                let e = 1 == 1
                let f = 1 != 2
                return json({ a: a, b: b, c: c, d: d, e: e, f: f })
            }
        }
    "#,
    );
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_logical_ops() {
    let prog = parse_ok(
        r#"
        server {
            get "/x" {
                let a = true && false
                let b = true || false
                let c = !true
                return json({ a: a, b: b, c: c })
            }
        }
    "#,
    );
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_unary_negation() {
    let prog = parse_ok(r#"server { get "/x" { let a = -42; return json({ a: a }) } }"#);
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_unary_not() {
    let prog = parse_ok(r#"server { get "/x" { let a = !true; return json({ a: a }) } }"#);
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_null_coalesce() {
    let prog = parse_ok(
        r#"
        server {
            get "/x" {
                let a = null
                let b = a ?? "fallback"
                return json({ b: b })
            }
        }
    "#,
    );
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_catch_arrow() {
    let prog = parse_ok(
        r#"
        server {
            get "/x" {
                let a = null
                let r = (a / 0) catch => 0
                return json({ r: r })
            }
        }
    "#,
    );
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_catch_block() {
    let prog = parse_ok(
        r#"
        server {
            get "/x" {
                let a = null
                let r = (a / 0) catch {
                    return json({ error: "oops" })
                }
                return json({ r: r })
            }
        }
    "#,
    );
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_member_access() {
    let prog = parse_ok(
        r#"
        server {
            get "/x" {
                let user = { name: "Ada" }
                return text(user.name)
            }
        }
    "#,
    );
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_optional_member_access() {
    let prog = parse_ok(
        r#"
        server {
            get "/x" {
                let user = null
                let name = user?.name
                return text(name ?? "anon")
            }
        }
    "#,
    );
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_index_access() {
    let prog = parse_ok(
        r#"
        server {
            get "/x" {
                let arr = [1, 2, 3]
                return json({ first: arr[0] })
            }
        }
    "#,
    );
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_function_call() {
    let prog = parse_ok(
        r#"
        fn double(x) { return x * 2 }
        server {
            get "/x" {
                return json({ result: double(21) })
            }
        }
    "#,
    );
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_nested_function_calls() {
    let prog = parse_ok(
        r#"
        fn double(x) { return x * 2 }
        fn add(a, b) { return a + b }
        server {
            get "/x" {
                return json({ result: add(double(1), double(2)) })
            }
        }
    "#,
    );
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_assignment() {
    let prog = parse_ok(
        r#"
        server {
            get "/x" {
                let a = 10
                a = 20
                return json({ a: a })
            }
        }
    "#,
    );
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_string_interpolation() {
    let prog = parse_ok(
        r#"
        server {
            get "/x" {
                let name = "world"
                let msg = "Hello ${name}!"
                return text(msg)
            }
        }
    "#,
    );
    assert!(prog.server.routes.len() == 1);
}

// ═══════════════════════════════════════════════════════════════════════════
// PARSE ERROR CASES
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn parse_error_missing_server() {
    let result = parse("get \"/x\" { }");
    assert!(result.is_err());
}

#[test]
fn parse_error_missing_brace() {
    let result = parse("server { get \"/x\" { return text(\"ok\") }");
    assert!(result.is_err());
}

#[test]
fn parse_error_missing_route_path() {
    let result = parse("server { get { return text(\"ok\") } }");
    assert!(result.is_err());
}

#[test]
fn parse_error_unexpected_token_in_server() {
    let result = parse("server { 42 }");
    assert!(result.is_err());
}

#[test]
fn parse_error_invalid_assignment() {
    let result = parse(r#"server { get "/x" { 42 = 10 } }"#);
    assert!(result.is_err());
}

// ═══════════════════════════════════════════════════════════════════════════
// COMPLEX PROGRAMS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn parse_fibonacci_program() {
    let prog = parse_ok(
        r#"
        fn fib(n) {
            if n <= 1 { return n }
            return fib(n - 1) + fib(n - 2)
        }
        server {
            get "/fib" (req) {
                let n = 10
                return json({ result: fib(n) })
            }
        }
    "#,
    );
    assert_eq!(prog.functions.len(), 1);
    assert_eq!(prog.functions[0].name, "fib");
    assert_eq!(prog.server.routes.len(), 1);
}

#[test]
fn parse_rest_api_pattern() {
    let prog = parse_ok(
        r#"
        server {
            get "/users" {
                return json([{ id: 1, name: "Ada" }])
            }
            get "/users/{id}" {
                return json({ id: id, name: "Ada" })
            }
            post "/users" (req) {
                return json({ created: true })
            }
            put "/users/{id}" (req) {
                return json({ updated: id })
            }
            delete "/users/{id}" {
                return json({ deleted: id })
            }
        }
    "#,
    );
    assert_eq!(prog.server.routes.len(), 5);
}

#[test]
fn parse_complex_control_flow() {
    let prog = parse_ok(
        r#"
        fn classify(n) {
            if n > 100 {
                return "big"
            } else if n > 50 {
                return "medium"
            } else if n > 0 {
                return "small"
            } else {
                return "zero or negative"
            }
        }
        fn sum_for_in(items) {
            let total = 0
            for item in items {
                total = total + item
            }
            return total
        }
        server {
            get "/test" {
                let result = classify(75)
                let sum = sum_for_in([1, 2, 3, 4, 5])
                return json({ result: result, sum: sum })
            }
        }
    "#,
    );
    assert_eq!(prog.functions.len(), 2);
}

#[test]
fn parse_match_with_all_pattern_types() {
    let prog = parse_ok(
        r#"
        server {
            get "/x" {
                let v = 42
                return match v {
                    0 => text("zero"),
                    42 => text("answer"),
                    _ => text("other")
                }
            }
        }
    "#,
    );
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_deeply_nested_blocks() {
    let prog = parse_ok(
        r#"
        server {
            get "/x" {
                if true {
                    if true {
                        if true {
                            return text("deep")
                        }
                    }
                }
                return text("shallow")
            }
        }
    "#,
    );
    assert!(prog.server.routes.len() == 1);
}

#[test]
fn parse_method_call_on_member() {
    let prog = parse_ok(
        r#"
        server {
            get "/x" {
                let s = "hello"
                let n = s.len()
                return json({ n: n })
            }
        }
    "#,
    );
    assert!(prog.server.routes.len() == 1);
}

// ═══════════════════════════════════════════════════════════════════════════
// TYPED PARAMETERS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn parse_fn_typed_params() {
    let prog = parse_ok(
        r#"
        fn greet(name: str, age: int) { return name }
        server { get "/" { return greet("Ada", 30) } }
    "#,
    );
    assert_eq!(
        prog.functions[0].params,
        vec![
            Param::typed("name".into(), TypeAnnotation::Str),
            Param::typed("age".into(), TypeAnnotation::Int),
        ]
    );
}

#[test]
fn parse_fn_mixed_typed_untyped_params() {
    let prog = parse_ok(
        r#"
        fn mixed(a: str, b, c: bool) { return a }
        server { get "/" { return mixed("ok", 1, true) } }
    "#,
    );
    assert_eq!(
        prog.functions[0].params,
        vec![
            Param::typed("a".into(), TypeAnnotation::Str),
            Param::untyped("b".into()),
            Param::typed("c".into(), TypeAnnotation::Bool),
        ]
    );
}

#[test]
fn parse_fn_all_type_annotations() {
    let prog = parse_ok(
        r#"
        fn all(a: str, b: int, c: float, d: num, e: bool, f: list, g: map, h: any, i: bytes) { return a }
        server { get "/" { return null } }
    "#,
    );
    let params = &prog.functions[0].params;
    assert_eq!(params.len(), 9);
    assert_eq!(params[0].type_ann, Some(TypeAnnotation::Str));
    assert_eq!(params[1].type_ann, Some(TypeAnnotation::Int));
    assert_eq!(params[2].type_ann, Some(TypeAnnotation::Float));
    assert_eq!(params[3].type_ann, Some(TypeAnnotation::Num));
    assert_eq!(params[4].type_ann, Some(TypeAnnotation::Bool));
    assert_eq!(params[5].type_ann, Some(TypeAnnotation::List));
    assert_eq!(params[6].type_ann, Some(TypeAnnotation::Map));
    assert_eq!(params[7].type_ann, Some(TypeAnnotation::Any));
    assert_eq!(params[8].type_ann, Some(TypeAnnotation::Bytes));
}

#[test]
fn parse_route_handler_typed_params() {
    let prog = parse_ok(r#"server { get "/ping" (req: map) { return text("pong") } }"#);
    assert_eq!(
        prog.server.routes[0].handler.params,
        vec![Param::typed("req".into(), TypeAnnotation::Map)]
    );
}

#[test]
fn parse_fn_unknown_type_fails() {
    let result = parse(
        r#"
        fn bad(x: unknown) { return x }
        server { get "/" { return null } }
    "#,
    );
    assert!(result.is_err());
}

// ═══════════════════════════════════════════════════════════════════════════
// STREAM FN SUGAR
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn parse_stream_fn_desugars_to_return_stream() {
    // `stream fn` should desugar into `fn` whose body is `return stream { <original body> }`
    let prog = parse_ok(
        r#"
        stream fn nums() {
            emit 1
            emit 2
        }
        server { get "/" { return null } }
    "#,
    );
    assert_eq!(prog.functions.len(), 1);
    let f = &prog.functions[0];
    assert_eq!(f.name, "nums");

    // The outer body should contain a single Return statement
    assert_eq!(f.body.stmts.len(), 1);
    match &f.body.stmts[0] {
        Stmt::Return { value, .. } => match &value.kind {
            ExprKind::Stream(inner_block) => {
                // The inner stream block should have the 2 emit statements
                assert_eq!(inner_block.stmts.len(), 2);
                assert!(matches!(&inner_block.stmts[0], Stmt::Emit { .. }));
                assert!(matches!(&inner_block.stmts[1], Stmt::Emit { .. }));
            }
            other => panic!("Expected Stream expr, got {:?}", other),
        },
        other => panic!("Expected Return stmt, got {:?}", other),
    }
}
