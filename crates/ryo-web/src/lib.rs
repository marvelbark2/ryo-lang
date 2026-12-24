//! What stands between `ryo-http` and the handlers of a program: from a request
//! to its route, its inputs and its limits, and from a result to the response.
//!
//! | Module | Has |
//! |---|---|
//! | [`pipeline`] | all steps of §12.5, in their order |
//! | [`router`] | step 2: which route serves a request |
//! | [`admit`] | step 3: the size of the body, and the limits |
//! | [`origin`] | step 4: where the request comes from |
//! | [`middleware`] | steps 6 and 10: the functions around a handler |
//! | [`bind`] | step 7: the inputs, with rows and `id`s |
//! | [`response`] | step 9: what a result becomes |
//! | [`commit`] | step 11: the end of the transaction |
//! | [`context`] | contexts, and what code can read of a request (§12.7) |
//! | [`errors`] | the answers to failures (§13.6) |
//! | [`forms`] | forms (§15) |
//! | [`idempotent`] | requests that are repeated (§12.14) |
//! | [`markup`] | pages (§14) |
//! | [`deferred`] | the parts of a page that come later (§14.7) |
//! | [`stream`] | streams (§16) |
//! | [`socket`] | socket routes (§16.4) |
//! | [`session`] | sessions (§26.10) |
//!
//! What several of these modules share is declared in [`pipeline`], and never
//! here.

#![forbid(unsafe_code)]

pub mod admit;
pub mod bind;
pub mod commit;
pub mod context;
pub mod deferred;
pub mod errors;
pub mod forms;
pub mod idempotent;
pub mod markup;
pub mod middleware;
pub mod origin;
pub mod pipeline;
pub mod response;
pub mod router;
pub mod session;
pub mod socket;
pub mod stream;
