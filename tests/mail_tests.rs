use std::sync::Arc;

use ryo::compiler::lexer::lex_all;
use ryo::compiler::optimize;
use ryo::compiler::parser::Parser;
use ryo::compiler::resolver::Resolver;
use ryo::runtime::exec::Executor;
use ryo::runtime::functions::build_registry;
use ryo::runtime::value::{Value, ValueKind};

// ═══════════════════════════════════════════════════════════════════════════
// HELPERS
// ═══════════════════════════════════════════════════════════════════════════

/// Register a mail config with memory transport (no SMTP needed).
fn register_memory_mail(name: &str) {
    use ryo::runtime::builtins::mail::{MailClientConfig, SmtpConfig};
    let cfg = MailClientConfig {
        name: name.to_string(),
        from_addr: "test@example.com".to_string(),
        from_name: Some("Test".to_string()),
        reply_to: None,
        smtp: None,
        transport: "memory".to_string(),
        incoming: vec![],
    };
    ryo::runtime::builtins::mail::register(cfg);
}

/// Register a mail config with memory transport and an incoming source.
fn register_memory_mail_with_incoming(name: &str, source: &str) {
    use ryo::runtime::builtins::mail::{IncomingConfig, MailClientConfig};
    let cfg = MailClientConfig {
        name: name.to_string(),
        from_addr: "test@example.com".to_string(),
        from_name: Some("Test".to_string()),
        reply_to: None,
        smtp: None,
        transport: "memory".to_string(),
        incoming: vec![IncomingConfig {
            source: source.to_string(),
            mode: "webhook".to_string(),
            path: Some(format!("/_mail/{}", source)),
            secret: None,
            signature_header: None,
            emit_event: "InboundMailReceived".to_string(),
            provider: None,
            filter_content_type: None,
        }],
    };
    ryo::runtime::builtins::mail::register(cfg);
}

/// Full pipeline: source → lex → parse → resolve → execute first route → Value
fn run_route(src: &str) -> Result<Value, String> {
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");
    optimize::optimize_program(&mut program);

    // Process mail configs from the program
    for cfg in &program.configs {
        if cfg.kind == "mail" {
            let config_name = cfg.name.clone().unwrap_or_else(|| "default".to_string());
            let eval_str = |expr: &ryo::compiler::ast::Expr| -> Option<String> {
                use ryo::compiler::ast::ExprKind;
                match &expr.kind {
                    ExprKind::Str(s) => Some(s.clone()),
                    _ => None,
                }
            };
            let eval_num = |expr: &ryo::compiler::ast::Expr| -> Option<f64> {
                if let ryo::compiler::ast::ExprKind::Number(n) = &expr.kind {
                    Some(*n)
                } else {
                    None
                }
            };
            let eval_bool = |expr: &ryo::compiler::ast::Expr| -> Option<bool> {
                if let ryo::compiler::ast::ExprKind::Bool(b) = &expr.kind {
                    Some(*b)
                } else {
                    None
                }
            };
            let mail_cfg = ryo::runtime::builtins::mail::extract_config(
                &config_name,
                &cfg.entries,
                &eval_str,
                &eval_num,
                &eval_bool,
            );
            ryo::runtime::builtins::mail::register(mail_cfg);
        }
    }

    let funcs = build_registry(&program);
    let route = program.server.routes.first().expect("No routes");

    let mut exec = Executor::new(
        funcs,
        resolver.resolutions.clone(),
        resolver.call_resolutions.clone(),
    );
    futures::executor::block_on(exec.execute_fn(&route.handler))
}

/// Run route and extract JSON response body as string.
fn eval_json(src: &str) -> String {
    let val = run_route(src).expect("Route execution failed");
    match val.kind() {
        ValueKind::Response(r) => r.body.to_string(),
        _ => val.stringify(),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// TESTS: Memory transport + sent log
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn mail_memory_transport_send_and_sent() {
    ryo::runtime::builtins::mail::clear_all();

    let s = eval_json(
        r#"
config mail {
    from: "noreply@test.com"
    transport: "memory"
}
server {
    get "/" {
        mail.send({
            to: "alice@example.com",
            subject: "Hello",
            text: "body here"
        })
        let msgs = mail.sent
        return json({ count: msgs.len() })
    }
}
"#,
    );

    assert!(
        s.contains("\"count\":1") || s.contains("\"count\": 1"),
        "Expected count=1 in sent log, got: {}",
        s
    );
}

#[test]
fn mail_memory_clear_sent() {
    ryo::runtime::builtins::mail::clear_all();

    let s = eval_json(
        r#"
config mail {
    from: "noreply@test.com"
    transport: "memory"
}
server {
    get "/" {
        mail.send({
            to: "bob@example.com",
            subject: "First",
            text: "msg 1"
        })
        mail.send({
            to: "bob@example.com",
            subject: "Second",
            text: "msg 2"
        })
        mail.clear_sent()
        let msgs = mail.sent
        return json({ count: msgs.len() })
    }
}
"#,
    );

    assert!(
        s.contains("\"count\":0") || s.contains("\"count\": 0"),
        "Expected count=0 after clear_sent, got: {}",
        s
    );
}

#[test]
fn mail_named_config_memory_transport() {
    ryo::runtime::builtins::mail::clear_all();

    let s = eval_json(
        r#"
config mail billing {
    from: "billing@test.com"
    transport: "memory"
}
server {
    get "/" {
        mail.billing.send({
            to: "customer@example.com",
            subject: "Invoice",
            text: "Your invoice"
        })
        let msgs = mail.sent
        return json({ count: msgs.len() })
    }
}
"#,
    );

    assert!(
        s.contains("\"count\":1") || s.contains("\"count\": 1"),
        "Expected count=1 for named config, got: {}",
        s
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// TESTS: Incoming inject/fetch
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn mail_incoming_inject_and_fetch() {
    ryo::runtime::builtins::mail::clear_all();

    let s = eval_json(
        r#"
config mail {
    from: "noreply@test.com"
    transport: "memory"
    incoming support {
        mode: "webhook"
        path: "/_mail/support"
    }
}
server {
    get "/" {
        mail.incoming.support.inject({
            from: "user@example.com",
            subject: "Help me",
            body: "I need help"
        })
        let msgs = mail.incoming.support.fetch()
        return json({ count: msgs.len() })
    }
}
"#,
    );

    assert!(
        s.contains("\"count\":1") || s.contains("\"count\": 1"),
        "Expected count=1 for injected incoming, got: {}",
        s
    );
}

#[test]
fn mail_incoming_fetch_drains_queue() {
    ryo::runtime::builtins::mail::clear_all();

    let s = eval_json(
        r#"
config mail {
    from: "noreply@test.com"
    transport: "memory"
    incoming support {
        mode: "webhook"
        path: "/_mail/support"
    }
}
server {
    get "/" {
        mail.incoming.support.inject({ from: "a@b.com", subject: "One" })
        mail.incoming.support.inject({ from: "c@d.com", subject: "Two" })
        let first = mail.incoming.support.fetch()
        let second = mail.incoming.support.fetch()
        return json({ first_count: first.len(), second_count: second.len() })
    }
}
"#,
    );

    assert!(
        s.contains("\"first_count\":2") || s.contains("\"first_count\": 2"),
        "Expected first_count=2, got: {}",
        s
    );
    assert!(
        s.contains("\"second_count\":0") || s.contains("\"second_count\": 0"),
        "Expected second_count=0 (drained), got: {}",
        s
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// TESTS: Config parsing with incoming blocks
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn mail_config_parses_incoming_block() {
    ryo::runtime::builtins::mail::clear_all();

    let src = r#"
config mail {
    from: "noreply@test.com"
    transport: "memory"
    incoming support {
        mode: "webhook"
        path: "/_mail/support"
        emit: "SupportMailReceived"
    }
    incoming returns {
        mode: "webhook"
        path: "/_mail/returns"
        secret: "my-secret-key"
        signature_header: "x-webhook-sig"
    }
}
server {
    get "/" {
        return json({ ok: true })
    }
}
"#;

    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");

    // Process mail configs
    for cfg in &program.configs {
        if cfg.kind == "mail" {
            let config_name = cfg.name.clone().unwrap_or_else(|| "default".to_string());
            let eval_str = |expr: &ryo::compiler::ast::Expr| -> Option<String> {
                if let ryo::compiler::ast::ExprKind::Str(s) = &expr.kind {
                    Some(s.clone())
                } else {
                    None
                }
            };
            let eval_num = |expr: &ryo::compiler::ast::Expr| -> Option<f64> {
                if let ryo::compiler::ast::ExprKind::Number(n) = &expr.kind {
                    Some(*n)
                } else {
                    None
                }
            };
            let eval_bool = |expr: &ryo::compiler::ast::Expr| -> Option<bool> {
                if let ryo::compiler::ast::ExprKind::Bool(b) = &expr.kind {
                    Some(*b)
                } else {
                    None
                }
            };
            let mail_cfg = ryo::runtime::builtins::mail::extract_config(
                &config_name,
                &cfg.entries,
                &eval_str,
                &eval_num,
                &eval_bool,
            );
            ryo::runtime::builtins::mail::register(mail_cfg);
        }
    }

    let configs = ryo::runtime::builtins::mail::all_incoming_configs();
    assert_eq!(configs.len(), 2, "Expected 2 incoming configs");

    let support = configs.iter().find(|(_, c)| c.source == "support").unwrap();
    assert_eq!(support.1.mode, "webhook");
    assert_eq!(support.1.path.as_deref(), Some("/_mail/support"));
    assert_eq!(support.1.emit_event, "SupportMailReceived");

    let returns = configs.iter().find(|(_, c)| c.source == "returns").unwrap();
    assert_eq!(returns.1.secret.as_deref(), Some("my-secret-key"));
    assert_eq!(returns.1.signature_header.as_deref(), Some("x-webhook-sig"));
}

#[test]
fn mail_log_transport_does_not_crash() {
    ryo::runtime::builtins::mail::clear_all();

    let s = eval_json(
        r#"
config mail {
    from: "noreply@test.com"
    transport: "log"
}
server {
    get "/" {
        mail.send({
            to: "anyone@example.com",
            subject: "Log test",
            text: "This goes to stderr"
        })
        return json({ ok: true })
    }
}
"#,
    );

    assert!(s.contains("true"), "Expected ok:true, got: {}", s);
}
