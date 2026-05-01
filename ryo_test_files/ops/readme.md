### Design Review

The right `Ryo Ops` app is **not** a generic “admin dashboard.”  
It should be a **dogfood operations system for shipping Ryo itself**.

That means the app must force Ryo to prove:

- multi-server routing
- SSR + forms
- cookies + sessions + CSRF
- JSON APIs
- file uploads
- migrations
- audit logs
- supervisor behavior
- real deploy / rollback / incident handling

If you make the app too fancy, you stop evaluating Ryo and start evaluating product complexity.  
If you make it too small, you learn nothing.

So the correct shape is:

- **one internal app**
- **one DB**
- **one reverse proxy**
- **one supervisor**
- **two real hosts**
- **one fallback server**
- **no external integrations in v1**

Here is the architecture I’d use:

```visualizer
<svg width="100%" viewBox="0 0 680 430" xmlns="http://www.w3.org/2000/svg">
  <defs>
    <marker id="arrow" markerWidth="8" markerHeight="8" refX="7" refY="4" orient="auto">
      <path d="M0,0 L8,4 L0,8 Z" fill="var(--color-text-secondary)"/>
    </marker>
  </defs>

  <rect x="26" y="20" width="628" height="390" rx="20" fill="var(--color-background-secondary)" stroke="var(--color-border-secondary)" stroke-width="0.5"/>
  <text x="46" y="48" font-family="var(--font-sans)" font-size="16" font-weight="500" fill="var(--color-text-primary)">Ryo Ops application architecture</text>

  <rect x="50" y="78" width="120" height="54" rx="10" fill="var(--color-background-tertiary)" stroke="var(--color-border-tertiary)" stroke-width="0.5"/>
  <text x="110" y="101" text-anchor="middle" font-family="var(--font-sans)" font-size="14" font-weight="500" fill="var(--color-text-primary)">Browser</text>
  <text x="110" y="118" text-anchor="middle" font-family="var(--font-sans)" font-size="12" fill="var(--color-text-secondary)">team users</text>

  <rect x="214" y="78" width="130" height="54" rx="10" fill="var(--color-background-tertiary)" stroke="var(--color-border-tertiary)" stroke-width="0.5"/>
  <text x="279" y="101" text-anchor="middle" font-family="var(--font-sans)" font-size="14" font-weight="500" fill="var(--color-text-primary)">Nginx / Caddy</text>
  <text x="279" y="118" text-anchor="middle" font-family="var(--font-sans)" font-size="12" fill="var(--color-text-secondary)">TLS + routing</text>

  <path d="M170 105 L214 105" fill="none" stroke="var(--color-text-secondary)" stroke-width="1" marker-end="url(#arrow)"/>

  <rect x="390" y="62" width="220" height="150" rx="14" fill="var(--color-background-primary)" stroke="var(--color-border-secondary)" stroke-width="0.6"/>
  <text x="408" y="86" font-family="var(--font-sans)" font-size="14" font-weight="500" fill="var(--color-text-primary)">Ryo app process</text>

  <rect x="410" y="100" width="180" height="40" rx="8" fill="var(--color-background-tertiary)" stroke="var(--color-border-tertiary)" stroke-width="0.5"/>
  <text x="500" y="124" text-anchor="middle" font-family="var(--font-sans)" font-size="14" font-weight="500" fill="var(--color-text-primary)">ops.company.internal</text>

  <rect x="410" y="150" width="180" height="40" rx="8" fill="var(--color-background-tertiary)" stroke="var(--color-border-tertiary)" stroke-width="0.5"/>
  <text x="500" y="173" text-anchor="middle" font-family="var(--font-sans)" font-size="14" font-weight="500" fill="var(--color-text-primary)">api.ops.company.internal</text>

  <rect x="410" y="200" width="180" height="40" rx="8" fill="var(--color-background-tertiary)" stroke="var(--color-border-tertiary)" stroke-width="0.5"/>
  <text x="500" y="223" text-anchor="middle" font-family="var(--font-sans)" font-size="14" font-weight="500" fill="var(--color-text-primary)">fallback server</text>

  <path d="M344 105 L390 105" fill="none" stroke="var(--color-text-secondary)" stroke-width="1" marker-end="url(#arrow)"/>

  <rect x="82" y="260" width="156" height="64" rx="10" fill="var(--color-background-tertiary)" stroke="var(--color-border-tertiary)" stroke-width="0.5"/>
  <text x="160" y="284" text-anchor="middle" font-family="var(--font-sans)" font-size="14" font-weight="500" fill="var(--color-text-primary)">PostgreSQL</text>
  <text x="160" y="301" text-anchor="middle" font-family="var(--font-sans)" font-size="12" fill="var(--color-text-secondary)">users, releases, incidents,</text>
  <text x="160" y="315" text-anchor="middle" font-family="var(--font-sans)" font-size="12" fill="var(--color-text-secondary)">audit log, deployments</text>

  <rect x="262" y="260" width="156" height="64" rx="10" fill="var(--color-background-tertiary)" stroke="var(--color-border-tertiary)" stroke-width="0.5"/>
  <text x="340" y="284" text-anchor="middle" font-family="var(--font-sans)" font-size="14" font-weight="500" fill="var(--color-text-primary)">Artifacts disk</text>
  <text x="340" y="301" text-anchor="middle" font-family="var(--font-sans)" font-size="12" fill="var(--color-text-secondary)">uploads, release bundles,</text>
  <text x="340" y="315" text-anchor="middle" font-family="var(--font-sans)" font-size="12" fill="var(--color-text-secondary)">logs attached to incidents</text>

  <rect x="442" y="260" width="156" height="64" rx="10" fill="var(--color-background-tertiary)" stroke="var(--color-border-tertiary)" stroke-width="0.5"/>
  <text x="520" y="284" text-anchor="middle" font-family="var(--font-sans)" font-size="14" font-weight="500" fill="var(--color-text-primary)">Ryo Supervisor</text>
  <text x="520" y="301" text-anchor="middle" font-family="var(--font-sans)" font-size="12" fill="var(--color-text-secondary)">up / ps / logs / restart</text>
  <text x="520" y="315" text-anchor="middle" font-family="var(--font-sans)" font-size="12" fill="var(--color-text-secondary)">state + restart policy</text>

  <path d="M470 212 L200 260" fill="none" stroke="var(--color-text-secondary)" stroke-width="1" marker-end="url(#arrow)"/>
  <path d="M500 240 L500 260" fill="none" stroke="var(--color-text-secondary)" stroke-width="1" marker-end="url(#arrow)"/>
  <path d="M470 212 L350 260" fill="none" stroke="var(--color-text-secondary)" stroke-width="1" marker-end="url(#arrow)"/>

  <rect x="155" y="352" width="370" height="38" rx="10" fill="var(--color-background-primary)" stroke="var(--color-border-secondary)" stroke-width="0.6"/>
  <text x="340" y="376" text-anchor="middle" font-family="var(--font-sans)" font-size="13" font-weight="500" fill="var(--color-text-primary)">Goal: exercise Ryo’s boring production surfaces, not fancy product features</text>
</svg>
```

### Ryo Ops: what it actually is

`Ryo Ops` is an **internal release and incident management app** for the Ryo team.

It should let the team:

- log in
- create release records
- upload build artifacts
- approve or reject releases
- record deployments to environments
- open and resolve incidents
- attach notes and evidence
- view audit history
- inspect current app/runtime health
- test rollback and operational procedures

It is intentionally boring.

That is a feature, not a weakness.

If Ryo cannot make this kind of app pleasant and reliable, it is not ready for broader web claims.

## Proposed product scope

### Core modules

#### 1. Authentication
- email + password login
- server-side session cookie
- logout
- account disable flag
- role-based access

#### 2. Release registry
- create draft release
- store version, commit SHA, notes
- upload artifacts
- mark candidate / approved / rejected
- attach checklist results

#### 3. Environment deployments
- environments: `staging`, `internal_prod`, `public_pilot`
- create deployment record
- record status: started / succeeded / failed / rolled_back
- record actor and timestamps
- link deployment to release

#### 4. Incident tracking
- create incident
- assign severity
- append timeline entries
- mark mitigated / resolved
- attach evidence files
- link incident to deployment or release

#### 5. Audit log
- every write action recorded
- actor, timestamp, request ID, scope, action, before/after summary

#### 6. Ops health page
- show current release per environment
- show recent failures
- show request error counts pulled from app-side summaries
- show restart info from runtime if available through controlled ingestion, not magical direct coupling

#### 7. Live updates
- use **SSE**, not WebSocket, for v1
- stream:
  - deployment state changes
  - incident timeline updates
  - release approval changes

That choice matters.

**SSE is the right first streaming surface.**  
WebSocket is more featureful, but also more failure-prone, more stateful, and less aligned with “minimal web-first server DX.”

## Why this app is a good Ryo evaluator

Because it forces the language/runtime to prove the common server case:

- SSR page rendering
- POST forms
- cookies
- CSRF
- route middleware
- uploads
- JSON APIs
- multi-host routing
- DB transactions
- structured logs
- graceful shutdown under real usage
- supervisor restart behavior

It does **not** require:

- massive frontend SPA complexity
- distributed jobs
- external OAuth
- billing
- chat
- payments
- multitenancy
- long-running async orchestration

That is exactly what you want for a first real deployment.

## Technical Specification

### 1. System topology

#### Host layout

- `ops.company.internal`
  - human-facing SSR application
  - forms, sessions, CSRF, uploads, audit pages, incident pages
- `api.ops.company.internal`
  - machine-facing JSON API
  - used by internal scripts, smoke tests, automation, controlled integrations
- fallback `server { }`
  - returns `404 unknown host`

#### Runtime topology

- reverse proxy in front: **Nginx or Caddy**
- TLS terminates at proxy
- proxy forwards plain HTTP to Ryo app
- single Ryo app process group under **Ryo Supervisor**
- PostgreSQL as primary DB
- artifact storage on local disk for v1

### 2. Non-goals for v1

This is important. Without hard non-goals, the app will sprawl.

#### Explicitly out of scope
- SSO / OAuth
- GitHub integration
- Slack integration
- email sending
- background job workers
- object storage
- mobile UI
- full text search
- WebSocket
- multi-node clustering
- public signup
- public users

That is the right discipline for the first production app.

### 3. Users and roles

#### Roles

- `viewer`
  - read releases, incidents, deployments, audit summaries
- `engineer`
  - create releases, upload artifacts, open incidents, add timeline events
- `admin`
  - approve releases, manage environments, disable users, perform rollback actions

Do **not** build fine-grained RBAC in v1.  
It is unnecessary complexity.

### 4. Data model

Here is the schema I would use.

#### `users`
- `id`
- `email`
- `password_hash`
- `role`
- `is_disabled`
- `created_at`
- `last_login_at`

#### `sessions`
- `id`
- `user_id`
- `token_hash`
- `created_at`
- `expires_at`
- `ip_addr`
- `user_agent_hash`

#### `releases`
- `id`
- `version`
- `git_sha`
- `title`
- `notes_md`
- `status` (`draft`, `candidate`, `approved`, `rejected`)
- `created_by`
- `created_at`
- `updated_at`

#### `release_artifacts`
- `id`
- `release_id`
- `filename`
- `content_type`
- `size_bytes`
- `sha256`
- `storage_path`
- `uploaded_by`
- `uploaded_at`

#### `environments`
- `id`
- `name`
- `kind` (`staging`, `internal_prod`, `public_pilot`)
- `is_active`

#### `deployments`
- `id`
- `release_id`
- `environment_id`
- `status` (`started`, `succeeded`, `failed`, `rolled_back`)
- `summary`
- `started_by`
- `started_at`
- `finished_at`

#### `incidents`
- `id`
- `title`
- `severity` (`sev1`, `sev2`, `sev3`)
- `state` (`open`, `mitigated`, `resolved`)
- `owner_user_id`
- `release_id` nullable
- `deployment_id` nullable
- `created_at`
- `resolved_at`

#### `incident_events`
- `id`
- `incident_id`
- `actor_user_id`
- `event_type`
- `body_md`
- `created_at`

#### `check_runs`
- `id`
- `release_id`
- `check_key`
- `status` (`pass`, `fail`, `waived`)
- `evidence_md`
- `recorded_by`
- `recorded_at`

#### `audit_log`
- `id`
- `actor_user_id`
- `scope_type`
- `scope_id`
- `action`
- `request_id`
- `ip_addr`
- `created_at`
- `before_json`
- `after_json`

### 5. Authentication model

#### Session model
- opaque random session token
- only token hash stored in DB
- cookie name: `ryo_ops_session`
- host-only or explicitly scoped to web host only
- `HttpOnly = true`
- `Secure = true`
- `SameSite = Lax`

#### Password model
- Argon2id password hashing
- login rate-limited per IP and per email
- session rotation after successful login
- logout invalidates current session server-side

#### CSRF model
- enabled on the web host
- required for all state-changing form submits
- double-submit cookie or framework-native CSRF token flow
- exact route exemptions only, ideally none in v1

### 6. Security policy by host

#### `ops.company.internal`
Use:

- `security { mode: "web_app" }`

With explicit expectations:

- CSRF enabled
- cookies secure by default
- security headers on
- CORS disabled
- request IDs enabled

#### `api.ops.company.internal`
Use:

- `security { mode: "api" }`

With strictness:

- browser CORS disabled by default
- if browser access is later needed, explicitly allow only `https://ops.company.internal`
- prefer token-based automation auth for machine clients
- no cookie auth on API host in v1 if you want to keep semantics clean

That last point is important:

**Do not make cross-origin cookie auth part of the first evaluator app unless you explicitly want to test that complexity.**

### 7. Route map

### Web host: `ops.company.internal`

#### Authentication
- `GET /login`
- `POST /login`
- `POST /logout`

#### Dashboard
- `GET /`
- `GET /dashboard`

#### Releases
- `GET /releases`
- `GET /releases/new`
- `POST /releases`
- `GET /releases/:id`
- `POST /releases/:id/approve`
- `POST /releases/:id/reject`

#### Artifacts
- `GET /releases/:id/artifacts`
- `POST /releases/:id/artifacts`

#### Deployments
- `GET /deployments`
- `GET /deployments/new`
- `POST /deployments`
- `GET /deployments/:id`
- `POST /deployments/:id/rollback`

#### Incidents
- `GET /incidents`
- `GET /incidents/new`
- `POST /incidents`
- `GET /incidents/:id`
- `POST /incidents/:id/events`
- `POST /incidents/:id/resolve`

#### Audit
- `GET /audit`

#### Streaming
- `GET /events`

### API host: `api.ops.company.internal`

#### Health / version
- `GET /v1/health`
- `GET /v1/version`

#### Releases
- `GET /v1/releases`
- `GET /v1/releases/:id`

#### Deployments
- `GET /v1/deployments`
- `GET /v1/deployments/:id`

#### Incidents
- `GET /v1/incidents`
- `GET /v1/incidents/:id`

#### Checks
- `GET /v1/releases/:id/checks`

This is enough.  
Do not build a huge public API surface for the evaluator app.

### 8. Upload rules

Uploads are important because they hit real production concerns.

#### Allowed upload types
- `.zip`
- `.tar.gz`
- `.txt`
- `.log`
- `.json`

#### Limits
- max files per request: `5`
- max single file: `10 MiB`
- max total request size: `25 MiB`

#### Required validation
- filename normalization
- content type verification
- SHA-256 digest calculation
- disk path generated internally, never from user filename
- no archive extraction in app request path

That last one is non-negotiable.  
Do not let the first dogfood app become an archive-processing system.

### 9. SSE event model

Use SSE only for a small number of event types:

- `release.updated`
- `deployment.updated`
- `incident.updated`

Payload fields:
- `event_type`
- `entity_id`
- `summary`
- `actor_email`
- `created_at`

Keep events append-only and shallow.  
No general pub/sub design. No fancy channels. No per-user subscriptions beyond authenticated connection.

### 10. Deployment spec

#### Infrastructure
- 1 Linux VM
- 1 PostgreSQL instance
- 1 reverse proxy
- 1 artifact directory mounted on local disk

#### Process management
- run under `ryo up`
- generate systemd unit for reboot survival
- logs captured via supervisor
- JSON request logs on stdout

#### Config separation
- source code:
  - routes
  - middleware
  - security blocks
  - host structure
- runtime YAML:
  - bind host/port
  - worker count
  - timeouts
  - logging format
- environment:
  - DB URL
  - password pepper if used
  - artifact root path
  - app secret material

### 11. Suggested runtime YAML

```yaml
app: app.ryo
name: ryo-ops

bind:
  host: 127.0.0.1
  port: 8080

runtime:
  workers: auto
  request_timeout: 15s
  read_timeout: 10s
  write_timeout: 15s
  idle_timeout: 60s
  graceful_timeout: 30s

logging:
  level: info
  format: json
  destination: stdout

env_file: .env
```

### 12. Suggested Ryo host structure

This is the kind of layout the app should prove.

```ryo
server "ops.company.internal" {
  security {
    mode: "web_app"
  }

  get "/login" { ... }
  post "/login" { ... }
  post "/logout" { ... }

  get "/" { ... }
  get "/releases" { ... }
  post "/releases" { ... }
  post "/deployments" { ... }
  get "/incidents" { ... }
  post "/incidents" { ... }
  get "/events" { ... }
}

server "api.ops.company.internal" {
  security {
    mode: "api"
  }

  get "/v1/health" { ... }
  get "/v1/releases" { ... }
  get "/v1/deployments" { ... }
  get "/v1/incidents" { ... }
}

server {
  get "/*" {
    return text("unknown host", 404)
  }
}
```

### 13. Operational acceptance criteria

The app should not just exist. It should prove things.

#### Required production proof
- used daily by the Ryo team for at least 14 days
- at least 10 real releases recorded
- at least 10 artifact uploads
- at least 5 incident records created and updated
- at least 5 successful deploy/rollback drills
- at least 3 restarts under active user traffic
- at least 1 graceful shutdown rehearsal
- at least 1 DB outage drill
- at least 1 bad migration rollback rehearsal

#### Observability proof
For every incident, operators must be able to answer:

- what request failed?
- who triggered it?
- what release was active?
- what environment was affected?
- what request ID should be searched?
- what exact timestamp window matters?

If the logs do not make that easy, Ryo still has production DX problems.

### 14. Testing matrix for this app

The app must deliberately test:

#### Web correctness
- login success / failure
- expired session
- CSRF rejection
- invalid form input
- duplicate release version
- upload over limit
- missing artifact file
- invalid severity value

#### Runtime behavior
- graceful shutdown during upload
- supervisor restart after crash
- request timeout on slow endpoint
- DB timeout during create/update
- fallback host hit
- malformed host header
- SSE disconnect/reconnect

#### Security behavior
- cookie flags set correctly
- CSRF token required
- request ID present in logs and response headers
- secrets never logged
- unauthorized role blocked from approval and rollback routes

### Potential Problems

#### 1. The app can become too large
If you add:

- CI integration
- Git hosting integration
- notifications
- chat
- dashboards
- external metrics ingestion

then you stop validating Ryo’s core web path and start building a platform product.

That is a mistake.

#### 2. Two browser-facing hosts can create unnecessary auth complexity
If the UI calls `api.ops.company.internal` directly from the browser, you now have:

- origin complexity
- CORS rules
- credential mode questions
- cross-subdomain cookie decisions

For a first deployment, that may be noise, not signal.

**My recommendation:** keep the browser app mostly same-origin on `ops.company.internal`, and keep `api.ops.company.internal` for automation and tests.

#### 3. WebSocket is probably the wrong streaming primitive for v1
Yes, Ryo supports WebSocket-related surfaces.  
But the first evaluator app should prefer **SSE**.

Why?

- simpler failure model
- less stateful
- easier to debug
- better fit for append-only ops events

If you use WebSocket first, you are biasing the evaluation toward the most failure-prone path.

#### 4. Local disk artifact storage is acceptable but limited
For a single-node internal dogfood app, local disk is fine.

But be honest:

- it is not multi-node ready
- it is not HA
- it complicates future migration

That is acceptable for the first evaluator app, but it must be documented as a deliberate limitation.

#### 5. Fine-grained RBAC is a trap
Do not invent a complex policy engine for the first deployment.

It increases:

- parser/config complexity
- test matrix size
- operator confusion
- app complexity

Three roles are enough.

### Suggestions for Improvement

#### Recommended implementation order

##### Phase 1
- auth
- dashboard
- releases CRUD
- incidents CRUD
- audit log
- supervisor deployment

##### Phase 2
- artifacts upload
- environment deployments
- rollback records
- structured checks

##### Phase 3
- SSE updates
- health summary
- public pilot preparation

That phased approach is better than trying to ship the “complete ops platform” in one pass.

#### Keep the schema intentionally small
Target **8–10 tables max** for v1.  
If it grows to 20+ tables before real use, the app is overdesigned.

#### Prefer PostgreSQL for this evaluator app
If your goal is real production proof, Postgres is the better choice than SQLite because it exercises:

- network DB behavior
- pool exhaustion
- reconnect logic
- query timeout behavior
- migration realism

SQLite is great for side projects and local development, but it hides too many distributed failure modes for this specific evaluation app.

#### Write docs from the app
Use `Ryo Ops` to generate the missing docs in `before_prod.md`:

- production deployment guide
- reverse proxy examples
- systemd example
- tuning guide
- incident runbook
- known limitations

That is exactly why this app is valuable.

### Alternative Syntax Ideas (if relevant)

If you want to make Ryo itself nicer based on this app, these are the syntax pressures I’d watch:

#### 1. Auth/session middleware ergonomics
If the app ends up needing too much repetitive auth wiring, Ryo probably wants a cleaner middleware surface.

#### 2. Form handling sugar
This app will reveal whether Ryo forms are pleasant or too manual.

#### 3. Upload handling syntax
If artifact upload routes feel verbose or error-prone, Ryo may want a smaller first-class upload API.

#### 4. Security preset override UX
This app will expose whether:

```ryo
security { mode: "web_app" }
```

is enough, or whether common overrides still feel too noisy.

#### 5. SSE ergonomics
If SSE requires awkward boilerplate, that is a real DX problem for a web-first language.

### DX Score (1–10)

For this proposed app as a **first real deployment target**:

- **Evaluation quality:** `9/10`
- **Blast-radius safety:** `8/10`
- **Operational realism:** `9/10`
- **Risk of accidental overengineering:** `6/10`

Overall:

## DX Score (1–10): **8.5/10**

It is the right dogfood app because it is:

- real
- useful
- operationally meaningful
- technically representative
- not absurdly risky

If you want, next I can turn this into a **full copy-paste spec document** like:

- `ryo_ops_application_spec.md`

with strict sections:
- goals
- non-goals
- schema
- route contract
- security contract
- deployment contract
- acceptance test protocol