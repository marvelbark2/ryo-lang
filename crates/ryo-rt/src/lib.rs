//! Values, layouts, type descriptors, regions, reference counts, tasks and signals (§6, §11; plan ch. 4.5, 4.7).

//! `unsafe` code is permitted in this crate (plan ch. 4.5); each block carries a `// SAFETY:` comment.

pub mod abi;
pub mod atom;
pub mod bytes;
pub mod cmp;
pub mod coll;
pub mod desc;
pub mod handle;
pub mod layout;
pub mod num;
pub mod rc;
pub mod region;
pub mod secret;
pub mod signal;
pub mod stream;
pub mod task;
pub mod text;
pub mod time;
pub mod topic;
