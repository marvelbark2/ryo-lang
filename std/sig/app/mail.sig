module std.mail

# Mail (§26.13). T-OT-03 binds `send` and writes the body of `queue`; `sent` is
# T-TL-09's.
#
# `body` is one of two types (SFI-74): markup, which `render` turns into the
# mail, or a text, which is sent as it is.

# SFI-68: it does I/O and renders markup. SF-12: an address that is malformed; a
# line break in `subject`; a deferred part of `body` that fails.
/// Hands a mail to the mail server and waits for its answer. Throws Upstream if
/// the server cannot be reached or refuses. A transaction may not hold this;
/// it has `queue` instead.
fn send(to: str, subject: str, body: html | str, cc: [str] = [], bcc: [str] = [], reply_to: str? = null) -> void
    effects net.write
    errors Upstream
    marks waits
    native std_mail_send

# T-OT-03 writes the body, in `std/prelude/mail/queue.ryo` (D-53(10)). SF-12: an
# address that is malformed; a line break in `subject`; the mail cannot be
# stored; a deferred part of `body` that fails.
/// Has a job send the mail after the commit, and again if the server is down.
/// In rare cases it arrives twice.
fn queue(to: str, subject: str, body: html | str, cc: [str] = [], bcc: [str] = [], reply_to: str? = null) -> void
    effects emit
    errors none
    prelude

# T-TL-09 binds it. SFI-73: a result cannot be one of two types, so `body` is
# the text of the mail, also where it was given as markup.
# SFI-183: when a mail given to `queue` is in the list. §29.6(3) does not say.
# It is there once `jobs.run_all()` has run the job that sends it, and never if
# the turn that queued it was undone.
/// The mails that the test has caused, by `send` or by `queue`. None of them
/// left the machine.
fn sent() -> [{ to: str, subject: str, body: str }]
    effects none
    errors none
    marks member test
    native std_mail_sent
