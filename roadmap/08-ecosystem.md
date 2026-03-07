# Ecosystem Strategy

**Ryo — Package Registry, Community, Plugins, Deployment, and Observability**

---

## 1. Ecosystem Philosophy

> **A language without an ecosystem is a library. A language with a vibrant ecosystem is a platform.**

Ryo reaches its potential when developers can solve any common web problem by adding a package — not by reinventing it. The ecosystem grows in three phases:

1. **Core team seeding (0.3–0.6):** Core team builds 10–15 essential packages to establish patterns
2. **Early adopter growth (0.7–0.9):** Community contributors fill gaps; registry hits 50+ packages
3. **Organic growth (1.0+):** Ecosystem grows on its own; core team maintains quality standards

---

## 2. Package Registry

### 2.1 Registry Architecture

The Ryo package registry (`packages.ryo-lang.org`) is a simple HTTPS-based registry following the model of crates.io and npmjs.com:

```
Package upload: POST /packages/{name}/{version}
Package download: GET /packages/{name}/{version}/tarball
Package metadata: GET /packages/{name}
Search: GET /search?q=auth
```

**Implementation stack:**
- Hosted as a static/CDN-friendly layout (files stored in object storage)
- Index served via Git repository (like crates.io index)
- Authentication via API keys
- Package signing via checksums (SHA-256 per tarball)

### 2.2 Package Structure

A Ryo package is a directory with:

```
my-package/
├── ryo.toml          # Package manifest
├── README.md         # Documentation (shown on registry)
├── LICENSE
├── src/
│   ├── index.ryo     # Package entry point
│   └── ...
└── tests/
    └── my_package.test.ryo
```

`ryo.toml` for a library:
```toml
[project]
name = "ryo-auth"
version = "1.0.0"
description = "Authentication helpers for Ryo — JWT, sessions, OAuth"
license = "MIT"
authors = ["Jane Smith <jane@example.com>"]
keywords = ["auth", "jwt", "session"]
categories = ["web", "security"]
homepage = "https://github.com/ryo-lang/ryo-auth"
repository = "https://github.com/ryo-lang/ryo-auth"

[package]
entry = "src/index.ryo"
include = ["src/**", "README.md", "LICENSE"]

[dependencies]
std = "*"   # stdlib dependency (always available)
```

### 2.3 Publishing

```bash
ryo publish                  # Publish to registry
ryo publish --dry-run        # Validate without publishing
ryo publish --tag beta       # Publish as pre-release
```

Publishing requires:
1. Account and API key at `packages.ryo-lang.org`
2. Package passes `ryo check` with no errors
3. `ryo test` passes
4. `ryo fmt --check` passes
5. Version not already published (versions are immutable)

### 2.4 Registry Quality Standards

Unlike npm, Ryo has opinionated quality gates:

| Requirement                     | Enforced                               |
| ------------------------------- | -------------------------------------- |
| `README.md` must exist          | Registry warning                       |
| `LICENSE` must exist            | Registry warning                       |
| Tests must pass                 | Required                               |
| Formatter must pass             | Required                               |
| Security audit on publish       | Automated check for known-bad patterns |
| No bundled binaries             | Rejected                               |
| No network calls at import time | Linted                                 |

### 2.5 Namespacing

Packages use a flat namespace by default:
- `ryo-auth` — official/community packages start with `ryo-`
- User-scoped: `@username/package-name` (for personal packages)
- Org-scoped: `@org/package-name` (for company packages)

Reserved prefixes:
- `std/` — standard library (runtime built-in)
- `ryo-*` (unprefixed scope) — first-come, first-served

---

## 3. Core Team Seed Packages (0.3–0.7)

The core team builds these packages to establish idiomatic patterns:

| Package          | Version | Description                                     |
| ---------------- | ------- | ----------------------------------------------- |
| `ryo-auth`       | 0.3     | JWT, session management, middleware helpers     |
| `ryo-validate`   | 0.3     | Extended validation beyond built-in type system |
| `ryo-email`      | 0.4     | SMTP + Resend/Postmark/SES adapters             |
| `ryo-query`      | 0.5     | SQL query builder                               |
| `ryo-queue`      | 0.5     | Persistent background job queue                 |
| `ryo-redis`      | 0.6     | Redis client + cache helpers                    |
| `ryo-s3`         | 0.6     | AWS S3 / R2 / MinIO object storage              |
| `ryo-openai`     | 0.6     | OpenAI API client                               |
| `ryo-stripe`     | 0.7     | Stripe payments integration                     |
| `ryo-markdown`   | 0.7     | Markdown to HTML rendering                      |
| `ryo-test`       | 0.3     | Extended test utilities beyond `ryo test`       |
| `ryo-slug`       | 0.4     | URL slug generation                             |
| `ryo-csv`        | 0.5     | CSV parsing and generation                      |
| `ryo-xml`        | 0.5     | XML parsing                                     |
| `ryo-pagination` | 0.5     | Cursor and offset pagination helpers            |

---

## 4. Community Library Strategy

### 4.1 Governance Model

Community packages have no gatekeeping beyond the registry quality standards. The core team's role is:
- Maintaining the registry infrastructure
- Enforcing quality standards via automated CI
- Highlighting good packages via a curated "Awesome Ryo" list
- Advising package authors on API design when asked

The core team does **not** endorse specific packages or decide which are "official" beyond the stdlib.

### 4.2 Encouraging Contributions

| Initiative               | Description                                         |
| ------------------------ | --------------------------------------------------- |
| `ryo-contrib` GitHub org | Home for community packages that want a shared home |
| Good first issue labels  | Core repo issues tagged for new contributors        |
| API design office hours  | Monthly call for package authors                    |
| Package showcases        | Monthly blog post highlighting new packages         |
| Hackathons               | Quarterly events focused on building Ryo packages   |

### 4.3 Package Discovery

The registry provides:
- Full-text search
- Category browsing
- Sort by: downloads, recent, trending
- Compatibility filter (min Ryo version)
- "Dependents" view — find packages that depend on this one
- Weekly/monthly download statistics

---

## 5. Plugin Architecture

### 5.1 Language Plugins (v0.7)

Ryo supports compile-time plugins that can:
- Add custom linter rules (`check` plugins)
- Add code transformation passes (for DSLs)
- Generate code from annotations

Plugins are declared in `ryo.toml`:
```toml
[plugins]
check = ["ryo-security-check"]
transform = ["ryo-graphql"]
```

Plugins are **not** macros. They run as separate processes with a defined JSON protocol. This keeps the language simple and plugin failure isolated.

### 5.2 Runtime Extension Points

External packages can extend Ryo via:
- **Custom response types** via the `Response` trait
- **Custom middleware** via the standardized `fn(req, next) → Response` signature
- **Custom DB adapters** via the `Database` protocol interface (for MySQL, MongoDB, etc.)
- **Custom serializers** via the `Serializable` protocol

### 5.3 Native Extensions (v0.9)

For performance-critical operations, packages can include native Rust code compiled as a shared library:

```toml
[native]
lib = "libnative.so"  # Built by the package, not Ryo
```

Native extensions are sandboxed and require explicit user consent:
```bash
ryo install ryo-image --allow-native
```

---

## 6. Deployment Tooling

### 6.1 `ryo build` — Self-Contained Binary

The primary deployment artifact is a single static binary:

```bash
ryo build --target linux-x64 --release
# → dist/my-app  (~15–30MB, self-contained)
```

This binary:
- Requires no Ryo runtime on the target
- Embeds all `.ryo` source files (compiled to bytecode)
- Embeds all static assets
- Includes the Ryo runtime (Tokio, hyper, etc.)
- Cross-compiles from macOS to Linux via `--target linux-x64`

### 6.2 Docker

```bash
ryo docker                   # Generate optimized Dockerfile
ryo docker --build           # Build Docker image
ryo docker --push registry/my-app:latest
```

Generated `Dockerfile` (via `ryo docker`):
```dockerfile
# Build stage
FROM rust:1.78-slim AS builder
WORKDIR /app
COPY . .
RUN ryo build --target linux-x64 --release

# Runtime stage
FROM gcr.io/distroless/cc-debian12
COPY --from=builder /app/dist/my-app /app
EXPOSE 3000
ENTRYPOINT ["/app"]
```

Final image: ~20MB (distroless + binary).

### 6.3 Cloud Platform Integrations

| Platform           | Command                | Notes                                        |
| ------------------ | ---------------------- | -------------------------------------------- |
| Fly.io             | `ryo deploy --fly`     | Generates `fly.toml`, builds binary, deploys |
| Railway            | `ryo deploy --railway` | Uses Railway's native build pipeline         |
| Render             | `ryo deploy --render`  | Provides `render.yaml`                       |
| AWS Lambda         | `ryo deploy --lambda`  | Wraps in Lambda adapter                      |
| Cloudflare Workers | Future (v2.0)          | Requires WASM compilation                    |
| Vercel             | Not applicable         | Edge-only, no persistent server              |

### 6.4 Infrastructure as Code

```ryo
// deploy.ryo — deployment definition
deploy {
  name = "my-app"
  region = "us-east-1"
  
  service {
    instances = 2
    cpu = "1x"
    memory = "512mb"
    
    env {
      DATABASE_URL = secret("prod/database_url")
      JWT_SECRET = secret("prod/jwt_secret")
    }
  }
  
  database {
    type = "postgres"
    tier = "basic"
  }
}
```

---

## 7. Observability

### 7.1 Built-in Metrics (v0.7)

Every Ryo server exposes a `/metrics` endpoint in Prometheus format:

```
# HELP ryo_requests_total Total number of HTTP requests
# TYPE ryo_requests_total counter
ryo_requests_total{method="GET",route="/users",status="200"} 1234

# HELP ryo_request_duration_seconds HTTP request duration
# TYPE ryo_request_duration_seconds histogram
ryo_request_duration_seconds_bucket{route="/users",le="0.01"} 1100
ryo_request_duration_seconds_bucket{route="/users",le="0.05"} 1230
ryo_request_duration_seconds_bucket{route="/users",le="+Inf"} 1234

# HELP ryo_db_queries_total Total database queries
ryo_db_queries_total{driver="sqlite",operation="query"} 5678

# HELP ryo_memory_bytes Current memory usage
ryo_memory_bytes 14745600
```

Configurable:
```ryo
server {
  metrics {
    enabled = true
    path = "/metrics"
    auth = { token: env.require("METRICS_TOKEN") }
  }
}
```

### 7.2 Structured Logging

Every request is logged in structured JSON format (when `use request_log` middleware is active):

```json
{
  "ts": "2026-03-07T10:00:00.123Z",
  "level": "info",
  "type": "request",
  "method": "GET",
  "path": "/users/123",
  "status": 200,
  "duration_ms": 4.2,
  "ip": "1.2.3.4",
  "user_agent": "curl/7.88.1",
  "request_id": "req_abc123"
}
```

### 7.3 Distributed Tracing (v0.8)

OpenTelemetry integration:

```ryo
import tracing from "std/tracing"

server {
  use tracing.middleware({ 
    endpoint: env.get("OTEL_ENDPOINT"),
    service_name: "my-app"
  })

  get "/users/{id}" {
    let span = tracing.start("fetch_user")
    let user = state.db.query_one("SELECT * FROM users WHERE id = ?", [id])
    span.finish()
    return json(user)
  }
}
```

Traces are exported to:
- Jaeger
- Honeycomb
- Datadog
- Any OTLP-compatible backend

### 7.4 Health Checks (v0.7)

Auto-generated health endpoint:

```ryo
server {
  health {
    path = "/health"    // default
    checks {
      database = fn() { state.db.query_one("SELECT 1", []) != null }
      cache = fn() { state.cache.ping() }
    }
  }
}
```

Response:
```json
{
  "status": "healthy",
  "version": "1.0.0",
  "uptime_seconds": 3600,
  "checks": {
    "database": "ok",
    "cache": "ok"
  }
}
```

### 7.5 Error Tracking (v0.8, via package)

Integration with Sentry:

```ryo
import sentry from "ryo-sentry"

server {
  use sentry.middleware({ dsn: env.require("SENTRY_DSN") })
}
```

All unhandled errors are automatically captured with:
- Full stack trace
- Request context (method, path, headers)
- User context (if available)
- Environment info

---

## 8. Ecosystem Growth Metrics

Milestones that signal ecosystem health:

| Milestone                        | Target Version |
| -------------------------------- | -------------- |
| 10 packages on registry          | v0.6           |
| 50 packages on registry          | v0.8           |
| 100 packages on registry         | v1.0           |
| 1000 GitHub stars                | v0.7           |
| 10,000 GitHub stars              | v1.0           |
| First production app using Ryo   | v0.5           |
| 5 non-trivial production apps    | v0.9           |
| VS Code extension 500 installs   | v0.7           |
| VS Code extension 5,000 installs | v1.0           |
| First conference talk about Ryo  | v0.8           |
| Community Discord 500 members    | v1.0           |
