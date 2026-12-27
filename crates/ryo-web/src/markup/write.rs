//! Writing an `html`, with its deferred parts evaluated where they stand.
//!
//! A part gives markup, and that can have parts again (§14.7(6)). So a [`Walk`]
//! has a list of the values that are begun, with how far each has come, in place
//! of calls in calls. It is an owner of all it needs: counts, the output and
//! numbers. That lets a future carry it over a wait, and lets a future that
//! nobody finishes be dropped like any other.
//!
//! Without parts there is no walk: the text is appended, and that is all.

use ryo_rt::abi::{Failure, NativeCx, Output, Owned, WriteNext, WriteStep};
use ryo_rt::desc::Format;

use super::body::Html;
use super::escape;
use super::internal;
use crate::deferred::{InPlace, in_place};

/// In which form the text goes to the output.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Form {
    /// As it is.
    Markup,
    /// As one JSON string, quotes and all.
    Json,
}

impl Form {
    /// What stands before all and after all.
    fn quote(self) -> &'static str {
        match self {
            Form::Markup => "",
            Form::Json => "\"",
        }
    }

    fn push(self, text: &[u8], out: &mut Output) {
        match self {
            Form::Markup => out.push_bytes(text),
            Form::Json => {
                out.reserve(text.len());
                let done: Result<(), std::convert::Infallible> =
                    escape::json_string(text, &mut |piece| {
                        out.push_bytes(piece);
                        Ok(())
                    });
                let Ok(()) = done;
            }
        }
    }
}

/// Appends to `out` what a browser would get for `html`, where each deferred
/// part has been replaced by what it gives (§14.7(7)). There is always such a
/// form, so this is never [`WriteStep::NoForm`]; and it waits only if a part
/// does. A value that is no `html` is the fault `internal`.
///
/// What it writes has no [`DOCTYPE`](super::DOCTYPE): that is for a response.
pub fn write<'r>(cx: &mut NativeCx<'_, 'r>, html: Owned<'r>, out: Output) -> WriteStep<'r> {
    walk(cx, html, out, Form::Markup, in_place)
}

/// The write hook of `html`: §24.3 has a form for it, and nothing else has.
pub(super) fn hook<'r>(
    cx: &mut NativeCx<'_, 'r>,
    html: Owned<'r>,
    format: Format,
    out: Output,
) -> WriteStep<'r> {
    match format {
        Format::Json => walk(cx, html, out, Form::Json, in_place),
        Format::Text | Format::Column => WriteStep::NoForm(out),
    }
}

/// Appends `html`, with `evaluate` for what a deferred part gives. That is given
/// the value and the number of the part.
pub(super) fn walk<'r, E>(
    cx: &mut NativeCx<'_, 'r>,
    html: Owned<'r>,
    mut out: Output,
    form: Form,
    evaluate: E,
) -> WriteStep<'r>
where
    E: FnMut(&mut NativeCx<'_, 'r>, &Owned<'r>, u32) -> InPlace<'r> + 'r,
{
    let Some(read) = Html::of(html.val()) else {
        return no_html();
    };
    out.push_str(form.quote());
    if read.parts() == 0 {
        form.push(read.all_text(), &mut out);
        out.push_str(form.quote());
        return WriteStep::Done(out);
    }
    let walk = Walk {
        open: vec![Open { html, next: 0 }],
        out,
        form,
        evaluate,
    };
    walk.go_on(cx, InPlace::Nothing)
}

/// A value that is being written.
struct Open<'r> {
    html: Owned<'r>,
    /// The part that comes next, and so the text before it.
    next: u32,
}

/// A write of a value that has parts.
struct Walk<'r, E> {
    /// The values in one another, the innermost at the end.
    open: Vec<Open<'r>>,
    out: Output,
    form: Form,
    evaluate: E,
}

impl<'r, E> Walk<'r, E>
where
    E: FnMut(&mut NativeCx<'_, 'r>, &Owned<'r>, u32) -> InPlace<'r> + 'r,
{
    /// Writes on, after the part that was evaluated last has given `found`.
    fn go_on(mut self, cx: &mut NativeCx<'_, 'r>, mut found: InPlace<'r>) -> WriteStep<'r> {
        loop {
            match found {
                InPlace::Html(html) => self.open.push(Open { html, next: 0 }),
                InPlace::Nothing => {}
                InPlace::Failed(failure) => return WriteStep::Failed(failure),
                InPlace::Waiting(future) => {
                    return WriteStep::wait(async move {
                        match future.await {
                            Ok(then) => WriteNext::new(move |cx| {
                                let found = then(cx);
                                self.go_on(cx, found)
                            }),
                            Err(failure) => WriteNext::new(move |_| WriteStep::Failed(failure)),
                        }
                    });
                }
            }
            // The text up to the next part, of whatever value has one.
            found = loop {
                let Some(open) = self.open.last_mut() else {
                    self.out.push_str(self.form.quote());
                    return WriteStep::Done(self.out);
                };
                let Some(read) = Html::of(open.html.val()) else {
                    return no_html();
                };
                let part = open.next;
                self.form.push(read.between(part), &mut self.out);
                if part < read.parts() {
                    open.next += 1;
                    break (self.evaluate)(cx, &open.html, part);
                }
                self.open.pop();
            };
        }
    }
}

fn no_html<'r>() -> WriteStep<'r> {
    WriteStep::Failed(Failure::Fault(internal("what is written is no `html`")))
}
