//! The functions of an `Upload` (§15.5(2)) that need nothing but its body, and
//! the records of these and of the type.
//!
//! `u.stream()` and `u.save()` are not here: they are made of
//! [`Upload::of`] and [`Content::read`], where streams and the configured
//! storage are.

use ryo_rt::abi::{
    Args, Completion, Failure, Fault, FaultKind, Native, NativeCx, NativeFn, NativeSig, OpaqueType,
    Owned, Param, ResultShape, Results, Status, StrBuilder, WriteError,
};
use ryo_rt::bytes::value::new_bytes;
use ryo_rt::desc::{DescId, OpaqueClass};
use ryo_rt::layout::{MAX_LEN, ScalarKind, Slot};
use ryo_rt::text::value::new_str;

use super::file::{failed, internal};
use super::{Content, Upload};

/// The functions, by the symbols that the signatures of the standard library
/// give them.
pub static FUNCTIONS: &[NativeFn] = &[
    NativeFn::new::<Filename>("std_upload_filename"),
    NativeFn::new::<Media>("std_upload_media"),
    NativeFn::new::<Size>("std_upload_size"),
    NativeFn::new::<Bytes>("std_upload_bytes"),
];

/// The type `Upload`. Its objects are those of
/// [`Multipart::files`](super::Multipart::files).
pub static TYPES: &[OpaqueType] = &[OpaqueType::new(
    "std_upload_types_upload",
    OpaqueClass::Handle,
)];

/// How many bytes [`put_bytes`] reads in one job.
const BLOCK: usize = 256 * 1024;

const UPLOAD: &[Param] = &[Param::new(Slot::REF)];

const REF: ResultShape = ResultShape::Value(Slot::REF);

/// The upload that a function is called with.
fn upload(args: &Args<'_, '_>) -> Result<Upload, Fault> {
    let upload = args.val(0).and_then(Upload::of);
    upload.ok_or_else(|| internal("a function of an upload has no open one".into()))
}

/// Ends a native with the object that `made` gives.
fn put<'r>(
    cx: &mut NativeCx<'_, 'r>,
    out: &mut Results<'_, 'r>,
    made: Result<Owned<'r>, Fault>,
) -> Status {
    match made.and_then(|v| out.put(v).map_err(no_fit)) {
        Ok(()) => Status::Done,
        Err(fault) => cx.fail(Failure::Fault(fault)),
    }
}

fn no_fit(e: WriteError) -> Fault {
    internal(format!("a result of an upload does not fit: {e}"))
}

/// `u.filename`, as the client gave it.
#[derive(Debug)]
pub struct Filename;

impl Native for Filename {
    const SIG: NativeSig<'static> = NativeSig::new(UPLOAD, REF);

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let made = upload(args).and_then(|u| new_str(cx, u.filename()));
        put(cx, out, made)
    }
}

/// `u.media`, as the client gave it.
#[derive(Debug)]
pub struct Media;

impl Native for Media {
    const SIG: NativeSig<'static> = NativeSig::new(UPLOAD, REF);

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let made = upload(args).and_then(|u| new_str(cx, u.media()));
        put(cx, out, made)
    }
}

/// `u.size`: the bytes of the file, not those of the form.
#[derive(Debug)]
pub struct Size;

impl Native for Size {
    const SIG: NativeSig<'static> =
        NativeSig::new(UPLOAD, ResultShape::Value(Slot::scalar(ScalarKind::Int)));

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        // No body has 2⁶³ bytes.
        let size = upload(args).map(|u| u.content().len() as i64);
        match size.and_then(|n| out.put_int(n).map_err(no_fit)) {
            Ok(()) => Status::Done,
            Err(fault) => cx.fail(Failure::Fault(fault)),
        }
    }
}

/// `u.bytes()`: the file in one value. It waits if the body is in a file, and
/// reads it again each time (*interim*).
#[derive(Debug)]
pub struct Bytes;

impl Native for Bytes {
    const SIG: NativeSig<'static> = NativeSig::new(UPLOAD, REF);

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        match upload(args) {
            Ok(upload) => put_bytes(cx, upload.content(), out),
            Err(fault) => cx.fail(Failure::Fault(fault)),
        }
    }
}

/// Ends a native with all of `content` as a `bytes`: `u.bytes()`, and
/// `req.body()` with [`Multipart::body`](super::Multipart::body).
///
/// What is in memory is copied at once. Otherwise the value gets its full
/// length first and then one block after the other, each of which is waited
/// for; so there is never more than the value and a block of it.
///
/// The fault `overflow` if a `bytes` cannot be so long, before anything is
/// allocated, and `internal` if the file cannot be read (both *interim*).
pub fn put_bytes<'r>(
    cx: &mut NativeCx<'_, 'r>,
    content: &Content,
    out: &mut Results<'_, 'r>,
) -> Status {
    if content.len() > u64::from(MAX_LEN) {
        return cx.fault(FaultKind::Overflow, "the content is too long for a `bytes`");
    }
    if let Some(bytes) = content.in_memory() {
        let made = new_bytes(cx, bytes);
        return put(cx, out, made);
    }
    let desc = &cx.descs()[DescId::BYTES];
    match StrBuilder::new(cx, desc, content.len() as usize) {
        Ok(value) => fill(cx, content.clone(), value, out),
        Err(e) => cx.fail(Failure::Fault(no_fit(e))),
    }
}

/// Reads on at the end of `value`, or gives it if it has all of `content`.
fn fill<'r>(
    cx: &mut NativeCx<'_, 'r>,
    content: Content,
    mut value: StrBuilder<'r>,
    out: &mut Results<'_, 'r>,
) -> Status {
    let at = value.len() as u64;
    if at == content.len() {
        let value = value.finish(cx);
        return put(cx, out, Ok(value));
    }
    cx.wait(Box::pin(async move {
        let block = match content.read(at, BLOCK).await {
            Ok(block) => block,
            Err(e) => return Completion::Failed(Failure::Fault(failed("read", &e))),
        };
        Completion::Finish(Box::new(move |cx, out| {
            match value.push_bytes(cx, &block) {
                Ok(()) => {
                    drop(block);
                    fill(cx, content, value, out)
                }
                Err(e) => cx.fail(Failure::Fault(no_fit(e))),
            }
        }))
    }))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ryo_rt::abi::testing::TestHost;
    use ryo_rt::abi::{CallTypes, Called};
    use ryo_rt::desc::DescTable;
    use ryo_rt::region::Region;

    use super::super::kept::Place;
    use super::*;

    /// A native whose content claims one byte more than a value can have, and
    /// has none at all: whoever looked would panic.
    struct TooLong;

    impl Native for TooLong {
        const SIG: NativeSig<'static> = NativeSig::new(&[], REF);

        fn run<'r>(
            cx: &mut NativeCx<'_, 'r>,
            _: &Args<'_, 'r>,
            out: &mut Results<'_, 'r>,
        ) -> Status {
            let place = Place::Memory(Arc::default());
            let content = Content::whole(place, u64::from(MAX_LEN) + 1);
            put_bytes(cx, &content, out)
        }
    }

    #[test]
    fn a_content_that_no_value_can_have_is_an_overflow() {
        let descs = DescTable::builder().build().unwrap();
        let region = Region::new();
        let mut host = TestHost::over(&region, &descs);
        let mut cx = NativeCx::new(&mut host);
        let types = CallTypes::NONE.with_result(DescId::BYTES);
        let called = cx.call_native_with::<TooLong>(&[], types);
        let Ok(Called::Failed(Failure::Fault(fault))) = called else {
            panic!("{called:?}");
        };
        assert_eq!(fault.kind, FaultKind::Overflow);
        assert_eq!(region.stats().allocated, 0);
    }
}
