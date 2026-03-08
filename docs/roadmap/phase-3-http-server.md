# Phase 3 — HTTP Server

> Status: Mostly complete
> Priority: P0/P1
> Goal: Solid HTTP behavior with minimal surprises in request parsing and response normalization.

## Implemented

- Route methods: `get`, `post`, `put`, `patch`, `delete`, `head`, `options`
- Path params with `{name}` syntax and local injection
- Query param declaration and injection
- Request object access (`req.method`, `req.path`, `req.query`, `req.body`)
- Body parsing by content-type (`json`, `form`, text fallback, empty => `null`)
- Response normalization from language values to HTTP responses

## What Needs Improvement

1. Response helper consistency
- Verify/finish status argument behavior across `text(...)` and `json(...)` helper forms.
- Ensure docs and runtime agree for all overloads.

2. Header ergonomics
- Add first-class response header API and document deterministic merge/override order.
- Expose request headers safely in `req`.

3. Redirect/file/static UX
- Keep helpers minimal but explicit:
  - `redirect(url, status?)`
  - `file(path)`
  - static asset serving behavior and route precedence

4. Middleware model clarification
- Define exact execution order and failure propagation.
- Decide whether middleware can short-circuit with a response.

## Risks

- Silent status-code mismatches if helper signatures are ambiguous.
- Route precedence bugs when static and dynamic routes overlap.
- Header mutation behavior becoming implicit or order-sensitive.

## Acceptance Criteria

- End-to-end tests cover all HTTP methods and body content-types.
- Path/query/body injection behavior is deterministic and documented.
- Header/redirect/file APIs are implemented and validated by integration tests.
- No doc/runtime drift on helper signatures.

## Out of Scope

- HTTP/2 optimizations
- Production reverse-proxy features (TLS termination, ALPN)
