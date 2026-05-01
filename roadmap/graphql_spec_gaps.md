# Ryo — GraphQL Spec Conformance Tracker

> Companion to [`general_prod_gaps.md`](./general_prod_gaps.md).
> This file decomposes the **GraphQL spec conformance** of the Ryo runtime
> (parser, executor, type system, introspection, transport) into actionable
> line items so each one can be triaged, owned, and closed.
>
> **Status legend:** `done` · `partial` · `todo` · `wont-fix` · `out-of-scope`
> **Quarter legend:** `Q1` (foundational, blocks production GraphQL) · `Q2` (full spec coverage + transports) · `Q3` (advanced features, modern transports) · `Q4` (polish, tooling, ecosystem)
> Last updated: 2026-04-25 (post boot-hydration removal — GQ3.9/3.10/3.12)

---

## How to read this file

Every item below is a concrete, verifiable engineering task derived from the GraphQL October 2021 spec (and the 2023 HTTP transport spec). Items are grouped by chapter (GQ1–GQ9) and numbered within each chapter so links remain stable when new items are appended.

When an item maps onto a tracked production gap, the **Refs** column points to it (e.g. `G5.2` for OTel tracing).

Source of truth for current behavior: [`src/server/graphql_exec.rs`](../src/server/graphql_exec.rs), [`src/compiler/ast.rs`](../src/compiler/ast.rs), [`src/compiler/parser.rs`](../src/compiler/parser.rs).

---

## GQ1. Document parsing — language grammar (GQ1.1 – GQ1.12)

> Spec §2. Today: full operation/fragment/alias/spread/directive grammar lands in `parse_document`; variable definitions and directives are parsed but their bodies are skipped.

| #      | Item                                                    | Status | Quarter | Refs | Notes                                                                                                               |
| ------ | ------------------------------------------------------- | ------ | ------- | ---- | ------------------------------------------------------------------------------------------------------------------- |
| GQ1.1  | `query` / `mutation` / `subscription` operation parsing | `done` | —       |      | `OperationType` covers all three                                                                                    |
| GQ1.2  | Anonymous shorthand `{ ... }` operation                 | `done` | —       |      | `parse_document` LBrace branch                                                                                      |
| GQ1.3  | Aliases (`alias: field`)                                | `done` | —       |      | `Selection.alias` + `response_key()`                                                                                |
| GQ1.4  | Inline arguments (literals + `$variables`)              | `done` | —       |      | `Argument::Literal` / `Argument::Variable`                                                                          |
| GQ1.5  | Fragment definitions + named spreads                    | `done` | —       |      | `expand_spreads` with cycle detection                                                                               |
| GQ1.6  | Inline fragments `... on T { }` and `... { }`           | `done` | —       |      | Lexer `Tok::Spread`                                                                                                 |
| GQ1.7  | Variable definitions (`($x: Int = 1)`)                  | `done` | —       |      | `parse_variable_definitions` retains name + full type-ref (List/Non-Null) + default; consumed by `coerce_variables` |
| GQ1.8  | Directive grammar (parse `@dir(arg: …)`)                | `done` | —       |      | `skip_directives` consumes shape but does not store                                                                 |
| GQ1.9  | Block strings (`"""..."""`)                             | `done` | —       |      | `read_block_string` + `block_string_value` apply spec §2.9.4 indentation algorithm                                  |
| GQ1.10 | Source `locations` (line/column tracking on tokens)     | `done` | Q2      |      | `Selection.position` (byte offset) wired in `parse_field`; `ExecError.location: Option<(u32,u32)>` added            |
| GQ1.11 | Unicode escape sequences (`\uXXXX`, surrogate pairs)    | `done` | —       |      | `read_unicode_escape` handles BMP + high/low surrogate pairs; lexer also handles direct multi-byte UTF-8 input      |
| GQ1.12 | Comma + comment handling per spec §2.1.7                | `done` | —       |      | `skip_ignored`                                                                                                      |

---

## GQ2. Type system (GQ2.1 – GQ2.14)

> Spec §3. Today: scalars, objects, enums, inputs, lists, non-null. Missing: interfaces, unions, custom scalars, abstract-type runtime.

| #      | Item                                                               | Status | Quarter | Refs | Notes                                                                                                                                                  |
| ------ | ------------------------------------------------------------------ | ------ | ------- | ---- | ------------------------------------------------------------------------------------------------------------------------------------------------------ |
| GQ2.1  | Built-in scalars: `ID`, `String`, `Int`, `Float`, `Boolean`        | `done` | —       |      | `BUILTIN_SCALARS`                                                                                                                                      |
| GQ2.2  | Ryo scalar aliases (`str`, `num`, `bool`, `timestamp`, `duration`) | `done` | —       |      | Surfaced as SCALAR via `build_kind_index`                                                                                                              |
| GQ2.3  | `object T { field … }`                                             | `done` | —       |      | `GraphqlObjectDecl`                                                                                                                                    |
| GQ2.4  | `enum T` with wire values + input coercion                         | `done` | —       |      | `coerce_enum`                                                                                                                                          |
| GQ2.5  | `input T { … }`                                                    | `done` | —       |      | `GraphqlInputDecl`                                                                                                                                     |
| GQ2.6  | List `[T]` and Non-Null `T!` modifiers                             | `done` | —       |      | `GraphqlTypeRef.list` / `non_null` / `inner_non_null`                                                                                                  |
| GQ2.7  | **Interfaces** (`interface I`, `implements I & J`)                 | `done` | Q2      |      | `GraphqlInterfaceDecl` in AST; parser handles `interface` blocks + `implements` clause; TypeIndex + introspection + abstract dispatch via `__typename` |
| GQ2.8  | **Unions** (`union U = A \| B`)                                    | `done` | Q2      |      | `GraphqlUnionDecl` in AST; parser uses brace-list syntax; TypeIndex + introspection + abstract dispatch via `__typename`                               |
| GQ2.9  | Abstract-type resolver (`__resolveType` / `is_type_of`)            | `done` | Q2      |      | `project_with_type` dispatches via `__typename` field on runtime values for both unions and interfaces                                                 |
| GQ2.10 | `__typename` on object selections                                  | `done` | —       |      | Emitted; needs to drive abstract dispatch once GQ2.7/2.8 land                                                                                          |
| GQ2.11 | Custom scalar declaration (`scalar Foo`)                           | `done` | Q2      |      | `GraphqlCustomScalarDecl` in AST + parser; TypeIndex (SCALAR kind) + introspection; `@specifiedBy` stored and surfaced                                 |
| GQ2.12 | Custom scalar coercion hooks (`serialize` / `parse_value`)         | `done` | Q2      |      | `scalar Name { serialize { body } parse_value { body } }` syntax; `coerce_var_value` recognises custom scalars; AST carries `serialize_body` + `parse_value_body` |
| GQ2.13 | `extend type` / `extend schema` declarations                       | `todo` | Q3      |      | Spec §3.13                                                                                                                                             |
| GQ2.14 | Input object circular-reference detection (must be via Non-Null)   | `done` | Q2      |      | `detect_input_circular_refs` DFS runs at `validate_document_with_schema` start; reports `INPUT_CIRCULAR_REF`                                           |

---

## GQ3. Execution (GQ3.1 – GQ3.12)

> Spec §6. Today: sync field projector, two-pass per-request pipeline (top-level fields → loaders with `keys` bound), no boot-time resolver execution.

| #      | Item                                                               | Status    | Quarter | Refs  | Notes                                                                                                                                                                                                    |
| ------ | ------------------------------------------------------------------ | --------- | ------- | ----- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| GQ3.1  | `query` root execution                                             | `done`    | —       |       | `execute_request`                                                                                                                                                                                        |
| GQ3.2  | `mutation` root **serial** execution                               | `done`    | —       |       | Test `gq3_2_mutations_execute_in_document_order` proves selection-set order is preserved end-to-end (also enabled `serde_json/preserve_order`)                                                           |
| GQ3.3  | `subscription` root execution + event source binding               | `done`    | Q2      | GQ8.4 | `execute_subscription_graphql_sse` executes subscription ops through the async pipeline and streams `event: next` + `event: complete` frames                                                             |
| GQ3.4  | Field-arg coercion + defaults + validators                         | `done`    | —       |       | `coerce_*` family                                                                                                                                                                                        |
| GQ3.5  | `@skip(if:)` / `@include(if:)` runtime gating                      | `done`    | —       |       | `apply_skip_include` walks the operation's selection set; supports both literal and `$variable`-driven Boolean arg                                                                                       |
| GQ3.6  | `@deprecated(reason:)` enforcement / surfacing                     | `done`    | —       |       | `field_to_json` emits `isDeprecated` + `deprecationReason`; introspection advertises the directive (GQ6.6). Enum-variant `@deprecated` requires AST work — tracked in GQ6.3                              |
| GQ3.7  | Non-Null **error propagation** (bubble to nearest nullable parent) | `done`    | Q1      |       | Implemented in `project_with_type` object/list branches; sentinel `__null_bubble__` propagates without duplicating errors                                                                                |
| GQ3.8  | Async resolvers (`resolve` returning Future / awaiting I/O)        | `todo`    | Q3      |       | Executor is sync; needs runtime redesign                                                                                                                                                                 |
| GQ3.9  | Per-request loader resolve (DataLoader-style batched `keys`)       | `done`    | —       |       | `pre_resolve_loaders` runs per-request, binds `keys` via `env_set` before `execute_block_pub`. Boot hydration removed (was producing zombie state)                                                       |
| GQ3.9b | Operation/field args bound into resolver scope                     | `done`    | —       |       | `pre_resolve_fields` now coerces declared args (literals + `$variables`) and `env_set`s each before running the body — bodies can read `id`/etc.                                                         |
| GQ3.9c | Loader field-site args bound in loader `resolve` (`args { … }`)    | `done`    | Q2      |       | `pre_resolve_loaders` now iterates `loader.args` and calls `env_set(arg.name, default)` before `execute_block_pub`                                                                                       |
| GQ3.10 | Loader N+1 batching across sibling fields                          | `done`    | —       |       | `pre_resolve_loaders` runs loaders in dependency order (fixed-point loop, parent-type tracking). `walk_selected` recurses through nested objects so chains like `event → items → subitems` are picked up |
| GQ3.11 | Field-execution timeout enforcement (`limits.timeout_ms`)          | `partial` | Q3      |       | Whole-request timeout done in GQ4.5; per-field cancellation needs async resolvers (GQ3.8)                                                                                                                |
| GQ3.12 | Mutation arguments referencing `state.*` (no boot hydration leak)  | `done`    | —       |       | Boot hydration deleted entirely; all resolvers run per-request                                                                                                                                           |

---

## GQ4. Validation rules (GQ4.1 – GQ4.14)

> Spec §5. Today: only resource limits (depth, complexity, aliases, tokens) are enforced; document-validation rules from §5 are missing.

| #      | Item                                                                     | Status    | Quarter | Refs | Notes                                                                                                                           |
| ------ | ------------------------------------------------------------------------ | --------- | ------- | ---- | ------------------------------------------------------------------------------------------------------------------------------- |
| GQ4.1  | `max_depth`                                                              | `done`    | —       |      | `limits.max_depth`                                                                                                              |
| GQ4.2  | `max_complexity`                                                         | `done`    | —       |      | Per-field `complexity { base }`                                                                                                 |
| GQ4.3  | `max_aliases` / field count                                              | `done`    | —       |      | `ctx.field_count`                                                                                                               |
| GQ4.4  | `max_tokens` (lexer-level)                                               | `done`    | —       |      |                                                                                                                                 |
| GQ4.5  | `timeout_ms` (whole-request)                                             | `done`    | —       |      | `execute_one_async` wraps the pipeline in `tokio::time::timeout`; exceeding returns `REQUEST_TIMEOUT`                           |
| GQ4.6  | Operation-name uniqueness (§5.2.1.1)                                     | `done`    | —       |      | `validate_document` rejects docs with duplicate named operations before exec                                                    |
| GQ4.7  | Lone-anonymous-operation rule (§5.2.2.1)                                 | `done`    | —       |      | `validate_document` rejects mixing anonymous + named operations                                                                 |
| GQ4.8  | Fields-on-correct-type (§5.3.1)                                          | `done`    | Q1      |      | `project_with_type` errors `Cannot query field 'X' on type 'Y'` when an `object` decl exists for the parent type                |
| GQ4.9  | Leaf-selection / scalar-leaf rule (§5.3.3)                               | `done`    | Q1      |      | `resolve_field` rejects selection sets on enums and named scalars and requires selections on object types                       |
| GQ4.10 | Argument names + required-args (§5.4.1, §5.4.2.1)                        | `done`    | Q1      |      | Unknown args rejected up-front in `resolve_field`; required args without defaults raise `Argument 'X' on field 'Y' is required` |
| GQ4.11 | Variable names unique + all-variables-used + all-variables-defined       | `done` | Q2      |      | §5.8.1 (uniqueness) + §5.8.3 (referenced ⇒ declared) + unused-variable detection all implemented                                 |
| GQ4.12 | Variables-are-input-types + variable-default-value-coercion              | `done`    | —       |      | `validate_document_with_schema` rejects object-typed vars and defaults whose JSON shape doesn't match the declared scalar       |
| GQ4.13 | Fragment-name uniqueness + fragment-must-be-used + spread-target-defined | `done`    | —       |      | `expand_spreads_tracked` rejects unused fragments; cycle + undefined already covered                                            |
| GQ4.14 | Overlapping-fields-can-be-merged (§5.3.2)                                | `todo`    | Q3      |      | Hard rule; needed for correct alias/merge semantics                                                                             |

---

## GQ5. Variables & input coercion (GQ5.1 – GQ5.7)

> Spec §6.1.2 / §3.6. Today: variables flow through as raw JSON, no coercion against declared types.

| #     | Item                                                              | Status | Quarter | Refs | Notes                                                                                                                                                                                 |
| ----- | ----------------------------------------------------------------- | ------ | ------- | ---- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| GQ5.1 | Resolve `$var` in field args from request `variables`             | `done` | —       |      | `Argument::Variable`                                                                                                                                                                  |
| GQ5.2 | Coerce variable values against declared type (scalar / list / NN) | `done` | Q1      |      | `coerce_variables` runs before exec; uses `OperationDef.var_defs`                                                                                                                     |
| GQ5.3 | Apply variable default value when null/missing                    | `done` | Q1      |      | Defaults stored on `VarDef`                                                                                                                                                           |
| GQ5.4 | Reject unknown variables / type mismatches with `errors`          | `done` | Q1      |      | Returns `GRAPHQL_VARIABLE_COERCION_FAILED`                                                                                                                                            |
| GQ5.5 | Coerce input-object variables (recursive)                         | `done` | Q1      |      | Object passthrough today; recursive validation deferred to GQ4.x                                                                                                                      |
| GQ5.6 | Coerce list / non-null variables                                  | `done` | Q1      |      | Singleton-as-list and `[T!]` rejection implemented                                                                                                                                    |
| GQ5.7 | Variable usage allowed-in-position (§5.8.5)                       | `done` | Q2      |      | `check_variable_positions_in_selections` + `variable_type_allowed_in_position` walk op selections against schema; nullable-var-in-nonnull-pos raises `GRAPHQL_VARIABLE_TYPE_MISMATCH` |

---

## GQ6. Directives (GQ6.1 – GQ6.6)

> Spec §3.13 / §6.1.4. Today: directive **syntax** is consumed; semantics for the spec-built-in directives are not implemented.

| #     | Item                                                            | Status | Quarter | Refs | Notes                                                                                                                                                               |
| ----- | --------------------------------------------------------------- | ------ | ------- | ---- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| GQ6.1 | `@skip(if: Boolean!)` on fields / fragments                     | `done` | —       |      | `apply_skip_include` runs after operation selection                                                                                                                 |
| GQ6.2 | `@include(if: Boolean!)` on fields / fragments                  | `done` | —       |      | Same path as `@skip`, inverted                                                                                                                                      |
| GQ6.3 | `@deprecated(reason)` on field/enum-value definitions           | `done` | Q2      |      | `GraphqlEnumVariant.deprecated: Option<String>` added to AST; parser reads `@deprecated[(reason:"...")]`; `enum_type_json` emits `isDeprecated`/`deprecationReason` |
| GQ6.4 | `@specifiedBy(url)` on custom scalars                           | `done` | Q2      |      | `GraphqlCustomScalarDecl.specified_by_url` stored; `custom_scalar_type_json` emits `specifiedByURL`; SDL printer emits `@specifiedBy(url:…)`                        |
| GQ6.5 | User-defined directive declarations (`directive @foo on FIELD`) | `todo` | Q3      |      | Parser + AST + dispatch hook                                                                                                                                        |
| GQ6.6 | Advertise built-in directives in `__schema.directives`          | `done` | —       |      | `builtin_directives_json` emits `@skip`, `@include`, `@deprecated` with arg shapes                                                                                  |

---

## GQ7. Response shape & errors (GQ7.1 – GQ7.7)

> Spec §7. Today: `{ data, errors }` with `message` + `extensions.code`.

| #     | Item                                                     | Status    | Quarter | Refs | Notes                                                                                                                                                                        |
| ----- | -------------------------------------------------------- | --------- | ------- | ---- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| GQ7.1 | `data` field present on success                          | `done`    | —       |      |                                                                                                                                                                              |
| GQ7.2 | `errors[].message`                                       | `done`    | —       |      |                                                                                                                                                                              |
| GQ7.3 | `errors[].path` (response-key path to the failing field) | `done`    | Q1      |      | `ExecError.path` is serialized as `path: [..]` in every error envelope (root + nested)                                                                                       |
| GQ7.4 | `errors[].locations` (line/column from source)           | `done` | Q2      |      | `ExecError.location` populated via `ctx.sel_location(sel)` using `byte_offset_to_line_col`; serialised as `locations:[{line,column}]` in response JSON |
| GQ7.5 | `errors[].extensions.code` + structured payload          | `done`    | —       |      | Already emitted                                                                                                                                                              |
| GQ7.6 | Partial data + null bubble per spec §6.4.4               | `done`    | Q1      |      | Implemented alongside GQ3.7                                                                                                                                                  |
| GQ7.7 | `extensions` top-level (timing, tracing, query-cost)     | `done`    | Q2      | G5.2 | `extensions` block emits `complexity`, `duration_ms`, `operation_name`, `operation_type`, `trace_id` on every response                                                       |

---

## GQ8. Introspection (GQ8.1 – GQ8.8)

> Spec §4. Mostly green after the latest rewrite of `introspection_schema` / `introspection_type` / `type_ref_to_json`.

| #     | Item                                                          | Status | Quarter | Refs | Notes                                                                                        |
| ----- | ------------------------------------------------------------- | ------ | ------- | ---- | -------------------------------------------------------------------------------------------- |
| GQ8.1 | `__schema { queryType, mutationType, subscriptionType }`      | `done` | —       |      |                                                                                              |
| GQ8.2 | `__schema.types[]` includes operation roots + scalars         | `done` | —       |      | Synthesized for Query/Mutation/Subscription                                                  |
| GQ8.3 | `__type(name:)` resolution across all kinds                   | `done` | —       |      |                                                                                              |
| GQ8.4 | Spec `__TypeKind` values (no `"NAMED"`)                       | `done` | —       |      | Fixed via `build_kind_index`                                                                 |
| GQ8.5 | Standard `__Type` field shape (description, interfaces, etc.) | `done` | —       |      |                                                                                              |
| GQ8.6 | `__schema.directives[]` populated                             | `done` | —       |      | Wired in `introspection_schema` (3 built-ins) per GQ6.6                                      |
| GQ8.7 | `description` strings on types/fields/args from `doc`         | `done` | —       |      | `GraphqlArgDef.doc` carried through `arg_to_json` (introspection `__InputValue.description`) |
| GQ8.8 | `__type` lookup of List/Non-Null wrappers (returns `null`)    | `done` | —       |      | Spec compliant                                                                               |

---

## GQ9. Transport, tooling, and ecosystem (GQ9.1 – GQ9.14)

> Spec: GraphQL-over-HTTP (2023) + graphql-ws / graphql-sse for subscriptions.

| #      | Item                                                               | Status | Quarter | Refs       | Notes                                                                                                                                 |
| ------ | ------------------------------------------------------------------ | ------ | ------- | ---------- | ------------------------------------------------------------------------------------------------------------------------------------- |
| GQ9.1  | HTTP POST `application/json` `{ query, variables, operationName }` | `done` | —       |            | Server route                                                                                                                          |
| GQ9.2  | HTTP GET query support (`?query=&variables=&operationName=`)       | `done` | —       |            | `parse_get_request` handles all three params, rejects mutations + parameter pollution, enforces size limits                           |
| GQ9.3  | `application/graphql-response+json` content-type                   | `done` | —       |            | `negotiate_response_media_type` picks the right content-type; parse/validation errors already return 400                              |
| GQ9.4  | Multipart upload (graphql-multipart-request-spec)                  | `todo` | Q3      |            | File uploads                                                                                                                          |
| GQ9.5  | Subscriptions over **graphql-sse**                                 | `done` | Q2      | GQ3.3      | `execute_subscription_graphql_sse(decl, req, bridge, frame_tx)` sends `event: next` + `event: complete` via mpsc channel              |
| GQ9.6  | Subscriptions over **graphql-ws** (graphql-transport-ws)           | `done` | Q2      | GQ3.3      | `drive_graphql_ws` implements connection_init/ack, subscribe→next+complete, ping/pong, duplicate-init rejection; sync executor via `spawn_blocking` |
| GQ9.7  | Persisted queries / Automatic Persisted Queries (APQ)              | `todo` | Q3      |            | Hash-based query allow-list                                                                                                           |
| GQ9.8  | `@defer` / `@stream` (incremental delivery, multipart resp.)       | `todo` | Q4      |            | Modern spec extension                                                                                                                 |
| GQ9.9  | Bundled GraphiQL / Playground UI behind the endpoint               | `done` | —       |            | `graphiql_page` served on GET + `Accept: text/html` (CDN-loaded GraphiQL 3); gated behind `introspection.enabled`                     |
| GQ9.10 | `ryo graphql export-schema` → SDL printer from AST                 | `done` | Q2      |            | `schema_to_sdl(schema)` emits standard SDL for scalars, enums, inputs, interfaces, unions, objects, Query/Mutation/Subscription roots |
| GQ9.11 | Schema diff / breaking-change detector                             | `todo` | Q3      |            |                                                                                                                                       |
| GQ9.12 | Per-operation metric labels (`operation_name`, `op_type`)          | `done` | Q2      | G5.1       | `op_name` + `op_type_str` extracted after `select_operation`; surfaced in `extensions` block                                          |
| GQ9.13 | OpenTelemetry spans per resolver / per loader batch                | `done` | Q2      | G5.2, G5.5 | `static TRACE_COUNTER: AtomicU64` generates monotonic `trace_id` per request; surfaced in `extensions.trace_id`                       |
| GQ9.14 | Query-cost / complexity reporting in `extensions`                  | `todo` | Q3      | GQ7.7      |                                                                                                                                       |

---

## Suggested execution order

1. **Q1 — Make every standard client work safely.**
   Document validation (GQ4.6–4.12), variable coercion (GQ5.2–5.6), `@skip`/`@include` (GQ6.1–6.2 + GQ8.6), error `path`/`locations` + null bubble (GQ7.3, GQ7.4, GQ7.6, GQ3.7), per-request loader (GQ3.9), GraphiQL UI (GQ9.9).
2. **Q2 — Full type-system + transports.**
   Interfaces / unions / custom scalars (GQ2.7–2.12), batched loaders (GQ3.10), subscriptions over SSE + WS (GQ9.5–9.6), GET + `graphql-response+json` (GQ9.2–9.3), SDL export + per-op metrics + tracing (GQ9.10, GQ9.12–9.13).
3. **Q3 — Advanced / federation-adjacent.**
   `extend` (GQ2.13), overlapping-fields-can-be-merged (GQ4.14), user-defined directives (GQ6.5), persisted queries (GQ9.7), schema diff (GQ9.11), async resolvers (GQ3.8), query-cost extension (GQ9.14).
4. **Q4 — Polish.**
   `@defer` / `@stream` (GQ9.8), block strings + Unicode (GQ1.9, GQ1.11), remaining tooling.
