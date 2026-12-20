use ryo::compiler::{lexer::lex_all, optimize, parser::Parser, resolver::Resolver};
use ryo::runtime::{exec::Executor, functions::build_registry};

#[test]
fn debug_component_args_vs_children() {
    let src = r#"
fn Layout(title, children) {
  return html {
    <html>
    <head><title>${title}</title></head>
    <body>${children}</body>
    </html>
  }
}

server {
  get "/test" {
    return html {
      <Layout title="MyTitle">
        <p>Hello</p>
      </Layout>
    }
  }
}
    "#;

    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");
    optimize::optimize_program(&mut program);
    let funcs = build_registry(&program, &std::collections::HashSet::new());
    let route = &program.server.routes[0];
    let mut exec = Executor::new(
        funcs,
        resolver.resolutions.clone(),
        resolver.call_resolutions.clone(),
    );
    let val = futures::executor::block_on(exec.execute_fn(&route.handler)).expect("Execute failed");
    let result = val.as_html().expect("Expected HTML");
    assert!(
        result.contains("<title>MyTitle</title>"),
        "Expected <title>MyTitle</title>, got: {}",
        result
    );
}

/// Reproduce the exact failing test from html_tests.rs
#[test]
fn debug_full_layout_title_vs_children() {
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

    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");
    optimize::optimize_program(&mut program);
    let funcs = build_registry(&program, &std::collections::HashSet::new());

    // /status is route index 2
    let route = &program.server.routes[2];
    let mut exec = Executor::new(
        funcs,
        resolver.resolutions.clone(),
        resolver.call_resolutions.clone(),
    );
    let val = futures::executor::block_on(exec.execute_fn(&route.handler)).expect("Execute failed");
    let result = val.as_html().expect("Expected HTML");
    eprintln!("FULL RENDER: {}", result);

    assert!(
        result.contains("<title>Status</title>"),
        "title should be 'Status', got: {}",
        result
    );
}
