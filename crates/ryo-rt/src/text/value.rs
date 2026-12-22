//! From the results of [`super`] to runtime values: `str`, `[str]`, `Match`
//! and `[Match]`.
//!
//! `str` has a built-in descriptor. The other three do not: the caller, who
//! knows the static type of the call's result, passes theirs
//! ([`crate::abi::NativeCx::result_type`]). Nothing here decides anything
//! about text.
//!
//! Every function allocates the objects it returns in the call's region.
//! When one fails, what it made is given back.

use crate::abi::{Fault, FaultKind, NativeCx, NewObj, Owned, StrBuilder, WriteError};
use crate::desc::{DescId, DescTable, Kind, TypeDesc};
use crate::layout::Scalar;

use super::{Match, Matches, TextFault};

/// A `str` that could not be made. Too long is a fault of the program; any
/// other reason is a descriptor of the wrong type.
pub(crate) fn refused(e: WriteError) -> Fault {
    match e {
        WriteError::TooLong => TextFault::TooLong.fault(),
        e => Fault::new(FaultKind::Internal, e.to_string()),
    }
}

/// A new `str`.
pub fn new_str<'r>(cx: &mut NativeCx<'_, 'r>, s: &str) -> Result<Owned<'r>, Fault> {
    let desc = &cx.descs()[DescId::STR];
    // Not `NewObj::byte_string`, which would check that a `&str` is UTF-8.
    let mut out = StrBuilder::new(cx, desc, s.len()).map_err(refused)?;
    out.push_str(cx, s).map_err(refused)?;
    Ok(out.finish(cx))
}

/// The `str` for a result that may be the whole of the text it was made
/// from, as `trim` and `lower` often return: then another count of
/// `whole`, without a copy, and a new `str` otherwise.
pub fn same_or_new<'r>(
    cx: &mut NativeCx<'_, 'r>,
    whole: &Owned<'r>,
    s: &str,
) -> Result<Owned<'r>, Fault> {
    let is_whole = whole
        .val()
        .str()
        .is_some_and(|w| w.len() == s.len() && std::ptr::eq(w.as_ptr(), s.as_ptr()));
    if is_whole {
        Ok(whole.clone())
    } else {
        new_str(cx, s)
    }
}

/// A `[str]` of `list`'s type holding `parts`, in order. They are gone
/// through twice: a list is made with its final capacity.
pub fn new_strs<'a, 'r>(
    cx: &mut NativeCx<'_, 'r>,
    list: &'r TypeDesc,
    parts: impl Iterator<Item = &'a str> + Clone,
) -> Result<Owned<'r>, Fault> {
    let mut out = NewObj::list(cx, list, parts.clone().count()).map_err(refused)?;
    for part in parts {
        let part = new_str(cx, part)?;
        out.push(part).map_err(refused)?;
    }
    out.finish().map_err(refused)
}

/// What is needed to make values of the type `Match`: its descriptor, that
/// of its `groups`, and the places of its fields. Found once for a call.
#[derive(Clone, Copy, Debug)]
pub struct MatchType<'r> {
    desc: &'r TypeDesc,
    groups: &'r TypeDesc,
    /// The indexes of `text`, `start`, `end` and `groups`.
    fields: [usize; 4],
}

impl<'r> MatchType<'r> {
    /// Reads the descriptor of `Match`. `None` if it has not the four
    /// fields, or `groups` is not a list.
    pub fn new(descs: &'r DescTable, desc: &'r TypeDesc) -> Option<MatchType<'r>> {
        let mut fields = [0; 4];
        for (i, name) in ["text", "start", "end", "groups"].into_iter().enumerate() {
            fields[i] = desc.field_index(name)?;
        }
        let groups = descs.get(desc.field_decls()[fields[3]].ty.desc)?;
        matches!(groups.kind(), Kind::List { .. }).then_some(MatchType {
            desc,
            groups,
            fields,
        })
    }
}

/// A `Match`.
pub fn new_match<'r>(
    cx: &mut NativeCx<'_, 'r>,
    ty: &MatchType<'r>,
    m: &Match<'_>,
) -> Result<Owned<'r>, Fault> {
    let mut groups = NewObj::list(cx, ty.groups, m.groups.len()).map_err(refused)?;
    for group in &m.groups {
        match group {
            Some(s) => {
                let s = new_str(cx, s)?;
                groups.push(s)
            }
            None => groups.push_null(),
        }
        .map_err(refused)?;
    }
    let groups = groups.finish().map_err(refused)?;
    let text = new_str(cx, m.text)?;
    let mut out = NewObj::fields(cx, ty.desc).map_err(refused)?;
    let [text_at, start_at, end_at, groups_at] = ty.fields;
    out.set(text_at, text)
        .and_then(|()| out.set_scalar(start_at, Scalar::Int(m.start)))
        .and_then(|()| out.set_scalar(end_at, Scalar::Int(m.end)))
        .and_then(|()| out.set(groups_at, groups))
        .map_err(refused)?;
    out.finish().map_err(refused)
}

/// A `[Match]` of `list`'s type holding all of `matches`.
pub fn new_matches<'r>(
    cx: &mut NativeCx<'_, 'r>,
    list: &'r TypeDesc,
    ty: &MatchType<'r>,
    matches: Matches<'_, '_>,
) -> Result<Owned<'r>, Fault> {
    // Their number is known only once they are found.
    let mut found = Vec::new();
    for m in matches {
        found.push(new_match(cx, ty, &m)?);
    }
    let mut out = NewObj::list(cx, list, found.len()).map_err(refused)?;
    for m in found {
        out.push(m).map_err(refused)?;
    }
    out.finish().map_err(refused)
}
