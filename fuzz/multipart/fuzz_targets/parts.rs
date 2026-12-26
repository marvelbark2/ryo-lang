//! A body, its boundary and the places where it is cut, all chosen by the
//! input. The parser has to find in it what the slow model of the tests does,
//! or the same error at the same byte, whether the body comes at once, byte by
//! byte or in the chunks that the input wants; and each file has to lie in the
//! body, behind the one before.

#![no_main]

use libfuzzer_sys::fuzz_target;

#[allow(dead_code, reason = "a part of what the tests use")]
#[path = "../../../crates/ryo-codec/tests/multipart_support/agree.rs"]
mod agree;
#[allow(dead_code, reason = "a part of what the tests use")]
#[path = "../../../crates/ryo-codec/tests/multipart_support/model.rs"]
mod model;

fuzz_target!(|input: &[u8]| agree::any_input(input));
