# Phase 5 — Types & Validation

> Status: Partially implemented
> Priority: P1
> Goal: Runtime request validation that is strict, explainable, and predictable.

## Implemented

- Route body typing (`body: TypeName`) exists.
- Runtime validation gate before handler execution exists.
- Validation failures return structured client errors.

## Clarified Scope

This phase is runtime schema validation, not static type checking.

- In scope: request-body shape checks, nested object/array checks, optional fields, error details.
- Out of scope: compile-time type inference and full static typing.

## Remaining Work

1. Schema expressiveness
- Confirm and document support for:
  - optional fields
  - nested types
  - arrays of typed values
- Add precise failures for nested paths (`user.address.city`).

2. Validation diagnostics quality
- Standardize error payload shape and field-path reporting.
- Make coercion rules explicit (if any) and deterministic.

3. Route contract testing
- Add table-driven tests for valid/invalid payloads per route.
- Cover JSON and form body sources.

4. Type declaration ergonomics
- Improve parser/runtime errors for unknown type references and circular type dependencies.

## Risks

- Ambiguous coercion rules can hide client bugs.
- Incomplete nested-path errors make debugging difficult.
- Doc/runtime mismatch quickly confuses API users.

## Acceptance Criteria

- Validation behavior is documented and mirrored by tests.
- Error payloads include stable machine-readable fields and precise path messages.
- Unknown type references fail fast with actionable diagnostics.
- Integration tests cover success and failure payload matrices.

## Out of Scope

- Full static type checker
- Generic type system
