//! Client functions and the calls of `env`: what comes from outside without
//! a request.
//!
//! ## Alternatives rejected
//!
//! - **One plan for a client**, with its functions inside: the code runs a
//!   function, and an instruction names one plan. What the functions of a
//!   client share is little, and is merged in.
//! - **The calls of `env` as natives**: all of them are made before the
//!   first `let`, so that a program with several wrong settings says so once
//!   and for all of them. For that they have to be found without running
//!   anything.

use crate::common::{Content, DefaultValue, Place, Setting, Signature, Verb};
use crate::id::{CodecId, LetId};
use crate::route::Segment;

/// A function of a client (§23.1). Its operands are the parameters.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ClientPlan {
    /// The qualified name of the client, with that of its package if it is one
    /// of a dependency ([`crate::work`]). The keys of idempotent calls are made
    /// with it, and *interim:* it is what an error about the client calls it.
    pub client: Box<str>,
    /// The name of the function.
    pub function: Box<str>,
    /// The method.
    pub verb: Verb,
    /// The path after the base. Its segments name entries of
    /// [`ClientPlan::sent`].
    pub path: Box<[Segment]>,
    /// Where each parameter goes, in their order.
    pub sent: Box<[Sent]>,
    /// The address before the path. A known one is the text of a `Url` that was
    /// checked when the program was built. A `let` holds a `Url`, so that a
    /// wrong address ends the start of the program and not a call.
    pub base: Setting<Box<str>>,
    /// The `Auth` that says who calls.
    pub auth: Option<LetId>,
    /// The headers that every call has: each is a map of names to values, that
    /// of the client before that of the function.
    pub headers: Box<[LetId]>,
    /// How long one try may take, in microseconds.
    pub timeout: Setting<i64>,
    /// How often a call that failed is tried again. For a `post` or a `patch`
    /// that is not idempotent it is known, and 0.
    pub retries: Setting<i64>,
    /// The option `idempotent`.
    pub idempotent: bool,
    /// What becomes of the answer.
    pub answer: ClientAnswer,
    /// What it takes and gives. If the result is nullable, a 404 is `null`.
    pub signature: Signature,
    /// Where it is declared.
    pub place: Place,
}

/// Where a parameter of a client function goes.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Sent {
    /// The name of the parameter.
    pub name: Box<str>,
    /// Where it goes.
    pub to: SentAs,
    /// How it is written.
    pub codec: CodecId,
}

/// A place in a request that a client function makes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SentAs {
    /// The segment of the path that names it. *Interim:* in a
    /// [`Segment::Param`] it is encoded whole, so a slash in it is one no more.
    /// In a [`Segment::Rest`] it is taken apart at its slashes, and what is
    /// between them is encoded.
    Path,
    /// The key of its name in the query string.
    Query,
    /// The query string: a record, whose fields are the keys. Only a `get` and
    /// a `delete` have it.
    Fields,
    /// The body. A `post`, a `put` or a `patch` has one at most.
    Body,
}

/// What becomes of the answer to a client function.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ClientAnswer {
    /// It is not read.
    Nothing,
    /// It is the result.
    Value(Content),
    /// It is the result, item by item as it arrives.
    Stream(Content),
}

/// A call of `env` (§25.3). The program makes all such calls as it starts, and
/// its `let`s come after.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct EnvPlan {
    /// The name of the variable.
    pub name: Box<str>,
    /// Its type as it is written, for messages.
    pub shape: Box<str>,
    /// How its text is read.
    pub codec: CodecId,
    /// What stands for a variable that is not set. *Interim:* it is a
    /// [`DefaultValue::Constant`], because nothing else is there before the
    /// first `let`. A computed one is refused.
    pub default: Option<DefaultValue>,
    /// The `let` or the option that it is for.
    pub reader: Box<str>,
    /// What it takes and gives.
    pub signature: Signature,
    /// The call.
    pub place: Place,
}
