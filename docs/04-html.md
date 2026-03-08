# HTML & Server-Side Rendering

Ryo treats HTML as a **first-class value**. No template engine, no separate files, no build step.

---

## html Blocks

The `html { }` block is an expression that produces HTML content:

```ryo
get "/" {
  return html {
    <h1>Welcome to Ryo</h1>
    <p>Server-side rendering, no nonsense.</p>
  }
}
```

Inside `html { }`, you write standard HTML with superpowers:

- `${expr}` — interpolation (auto-escaped)
- `if / else if / else` — conditional rendering
- `for..in` — loops
- `@for .. in` — streamed lazy loops (rows/chunks emitted progressively)
- `<Component />` — component calls

---

## Interpolation

Use `${expr}` to embed values inside HTML:

```ryo
get "/hello?name" {
  let greeting = "Welcome"

  return html {
    <h1>${greeting}, ${name ?? "stranger"}!</h1>
    <p>2 + 2 = ${2 + 2}</p>
  }
}
```

### Auto-escaping (XSS protection)

All interpolated values are **HTML-escaped by default**:

```ryo
let input = "<script>alert('xss')</script>"

html {
  <p>${input}</p>
  // Renders: &lt;script&gt;alert('xss')&lt;/script&gt;
}
```

To render raw, trusted HTML:

```ryo
html {
  <div>${raw(trusted_html)}</div>
}
```

> Only use `raw()` with content you fully control. Never use it with user input.

---

## Conditional Rendering

Use `if / else if / else` directly inside `html { }`:

```ryo
get "/dashboard" (req) {
  let user = get_user(req)

  return html {
    <div class="header">
      if user {
        <span>Welcome, ${user.name}</span>
        <a href="/logout">Logout</a>
      } else {
        <a href="/login">Login</a>
      }
    </div>
  }
}
```

---

## Loops

Use `for..in` to render lists:

```ryo
get "/users" {
  let users = db.find("users")

  return html {
    <h1>Users</h1>
    <ul>
      for user in users {
        <li>
          <strong>${user.name}</strong> — ${user.email}
        </li>
      }
    </ul>

    if users.len() == 0 {
      <p>No users found.</p>
    }
  }
}
```

### Streamed `@for` (lazy rendering)

Use `@for` when you want progressive streaming instead of eager materialization.

```ryo
return html {
  <table>
    <tr><th>Value</th></tr>
    {
      @for v in slow_stream() {
        <tr><td>${v}</td></tr>
      }
    }
  </table>
}
```

Behavior notes:

- The page shell is flushed first.
- Stream items are then rendered and appended chunk-by-chunk.
- Nested usage is supported (for example inside `<Layout>` / `<FeatureSection>`).
- Laziness applies to the iterable traversal, but any eager work before `return html { ... }` still delays first paint.

Example of eager pre-render work that blocks shell flush:

```ryo
let xs = repeat_value("x", 3) |> collect() // eager, blocks before html
return html { ... }
```

---

## Dynamic Attributes

Static attributes use quotes. Dynamic attributes use braces:

```ryo
// Static
<a href="/about">About</a>

// Dynamic
<a href={link.url} class={link.active ? "active" : ""}>
  ${link.label}
</a>

// Boolean attributes
<input type="checkbox" checked={user.admin} />
```

---

## Components

Components are **just functions that return `html { }`**. No classes, no hooks, no lifecycle.

### Defining Components

```ryo
fn Button(text, href) {
  return html {
    <a href={href} class="btn">${text}</a>
  }
}

fn Alert(message, type) {
  let css = "alert alert-${type ?? "info"}"

  return html {
    <div class={css}>
      <strong>${type ?? "Info"}:</strong> ${message}
    </div>
  }
}
```

### Using Components

Components are referenced by **PascalCase** name (capitalized = component, lowercase = HTML tag):

```ryo
get "/page" {
  return html {
    <Button text="Click me" href="/go" />
    <Alert message="Saved!" type="success" />
  }
}
```

### Deferred Component Syntax

Ryo also accepts `<@Component />` and `</@Component>` syntax for deferred server components:

```ryo
fn Comments(post_id) {
  return html {
    <section>Comments for ${post_id}</section>
  }
}

get "/posts/{id}" {
  return html {
    <article>
      <@Comments post_id={id} />
    </article>
  }
}
```

Current status: when served over HTTP, deferred components stream as later HTML chunks in the same response. The plain executor still materializes one final `html` value in memory, so direct evaluation APIs do not expose chunk timing.

### Children

Components receive nested content as `children`:

```ryo
fn Card(title, children) {
  return html {
    <div class="card">
      <h2>${title}</h2>
      <div class="card-body">
        ${children}
      </div>
    </div>
  }
}

// Usage
html {
  <Card title="User Profile">
    <p>Name: ${user.name}</p>
    <p>Email: ${user.email}</p>
  </Card>
}
```

---

## Layouts

A layout is just a component that wraps a full page:

```ryo
fn Layout(title, children) {
  return html {
    <!DOCTYPE html>
    <html>
    <head>
      <meta charset="utf-8" />
      <title>${title} — MyApp</title>
      <link rel="stylesheet" href="/public/style.css" />
    </head>
    <body>
      <NavBar />
      <main>
        ${children}
      </main>
      <footer>
        <p>Built with Ryo</p>
      </footer>
    </body>
    </html>
  }
}

fn NavBar() {
  return html {
    <nav>
      <a href="/">Home</a>
      <a href="/users">Users</a>
      <a href="/about">About</a>
    </nav>
  }
}
```

### Using a Layout

```ryo
server {
  get "/" {
    return html {
      <Layout title="Home">
        <h1>Welcome</h1>
        <p>This is the homepage.</p>
      </Layout>
    }
  }

  get "/about" {
    return html {
      <Layout title="About">
        <h1>About Us</h1>
        <p>We build things with Ryo.</p>
      </Layout>
    }
  }
}
```

---

## Full Example: User Management App

```ryo
import { Layout } from "./components"
import { User } from "./types"

server {
  static "/public"

  get "/users" {
    let users = db.find("users")

    return html {
      <Layout title="Users">
        <h1>All Users</h1>

        if users.len() > 0 {
          <table>
            <tr>
              <th>Name</th>
              <th>Email</th>
              <th>Actions</th>
            </tr>
            for user in users {
              <tr>
                <td>${user.name}</td>
                <td>${user.email}</td>
                <td>
                  <a href="/users/${user.id}">View</a>
                  <a href="/users/${user.id}/edit">Edit</a>
                </td>
              </tr>
            }
          </table>
        } else {
          <p>No users yet. <a href="/users/new">Create one</a>.</p>
        }
      </Layout>
    }
  }

  get "/users/new" {
    return html {
      <Layout title="New User">
        <h1>Create User</h1>
        <form method="POST" action="/users">
          <label>Name <input type="text" name="name" /></label>
          <label>Email <input type="email" name="email" /></label>
          <button type="submit">Create</button>
        </form>
      </Layout>
    }
  }

  post "/users" {
    let saved = db.insert("users", body)
    return redirect("/users")
  }
}
```
