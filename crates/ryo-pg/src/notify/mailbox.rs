//! What waits for one subscriber.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};

use super::Event;

/// Takes a lock whether or not a holder panicked: nothing here panics between
/// two writes that belong together.
pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The queue between the listener's future and one subscription, which may be
/// on another thread.
pub(super) struct Mailbox {
    /// The events that find a place.
    places: usize,
    mail: Mutex<Mail>,
}

#[derive(Default)]
struct Mail {
    events: VecDeque<Event>,
    ended: bool,
    reader: Option<Waker>,
}

impl Mailbox {
    pub(super) fn new(places: usize) -> Mailbox {
        Mailbox {
            places: places.max(1),
            mail: Mutex::default(),
        }
    }

    /// Adds an event at the end. When every place is taken it is dropped, and
    /// a gap stands where it would have been; that one needs no place. A gap
    /// at the end takes in what is lost after it, and any further gap.
    pub(super) fn push(&self, event: Event) {
        let mut mail = lock(&self.mail);
        if mail.ended {
            return;
        }
        let event = if mail.events.len() < self.places {
            event
        } else {
            Event::Gap
        };
        if matches!((&event, mail.events.back()), (Event::Gap, Some(Event::Gap))) {
            return;
        }
        mail.events.push_back(event);
        let reader = mail.reader.take();
        drop(mail);
        wake(reader);
    }

    #[cfg(test)]
    pub(super) fn has_mail(&self) -> bool {
        !lock(&self.mail).events.is_empty()
    }

    /// Nothing comes any more. What is there can still be read.
    pub(super) fn end(&self) {
        let mut mail = lock(&self.mail);
        mail.ended = true;
        let reader = mail.reader.take();
        drop(mail);
        wake(reader);
    }

    /// Takes the first event; `None` once there is none and the end has come.
    pub(super) fn poll_take(&self, cx: &mut Context<'_>) -> Poll<Option<Event>> {
        let mut mail = lock(&self.mail);
        if let Some(event) = mail.events.pop_front() {
            return Poll::Ready(Some(event));
        }
        if mail.ended {
            return Poll::Ready(None);
        }
        if !matches!(&mail.reader, Some(reader) if reader.will_wake(cx.waker())) {
            let before = mail.reader.replace(cx.waker().clone());
            // It may be the last hold on a task, whose end runs code of
            // others: not under the lock.
            drop(mail);
            drop(before);
        }
        Poll::Pending
    }
}

fn wake(reader: Option<Waker>) {
    if let Some(reader) = reader {
        reader.wake();
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::sync::Arc;
    use std::task::Wake;

    use super::*;

    /// All that can be read now, and whether the end has come.
    pub(in crate::notify) fn read(mailbox: &Mailbox) -> (Vec<Event>, bool) {
        let mut cx = Context::from_waker(Waker::noop());
        let mut events = Vec::new();
        loop {
            match mailbox.poll_take(&mut cx) {
                Poll::Ready(Some(event)) => events.push(event),
                Poll::Ready(None) => return (events, true),
                Poll::Pending => return (events, false),
            }
        }
    }

    pub(in crate::notify) fn said(payload: &str) -> Event {
        Event::Notification {
            payload: payload.into(),
            process_id: 7,
        }
    }

    /// A waker runs code of others, when it wakes and when it ends: its end can
    /// be that of a task, and with it of a subscription. And of two that asked
    /// the last one is woken.
    #[test]
    fn a_waker_wakes_and_ends_outside_the_lock() {
        type Log = Arc<Mutex<Vec<(&'static str, usize)>>>;
        struct Task(usize, Arc<Mailbox>, Log);
        impl Task {
            fn runs(&self, what: &'static str) {
                assert!(self.1.mail.try_lock().is_ok(), "the lock is held");
                lock(&self.2).push((what, self.0));
            }
        }
        impl Wake for Task {
            fn wake(self: Arc<Self>) {
                self.runs("woken");
            }
        }
        impl Drop for Task {
            fn drop(&mut self) {
                self.runs("ended");
            }
        }
        let mailbox = Arc::new(Mailbox::new(1));
        let log = Log::default();
        for number in [1, 2] {
            let task = Task(number, Arc::clone(&mailbox), Arc::clone(&log));
            let waker = Waker::from(Arc::new(task));
            let mut cx = Context::from_waker(&waker);
            // The second time with the waker that is there already.
            for _ in 0..2 {
                assert_eq!(mailbox.poll_take(&mut cx), Poll::Pending);
            }
        }
        assert_eq!(*lock(&log), [("ended", 1)]);
        mailbox.push(Event::Listening);
        assert_eq!(*lock(&log), [("ended", 1), ("woken", 2), ("ended", 2)]);
    }

    #[test]
    fn what_finds_no_place_leaves_one_gap() {
        let mailbox = Mailbox::new(3);
        for payload in ["a", "b", "c", "d", "e"] {
            mailbox.push(said(payload));
        }
        // A loss of the connection meanwhile is in the same gap.
        mailbox.push(Event::Gap);
        let expected = vec![said("a"), said("b"), said("c"), Event::Gap];
        assert_eq!(read(&mailbox), (expected, false));
        // The gap was read, so what is lost from here on is another.
        mailbox.push(Event::Gap);
        mailbox.push(said("f"));
        mailbox.push(said("g"));
        mailbox.push(said("h"));
        let expected = vec![Event::Gap, said("f"), said("g"), Event::Gap];
        assert_eq!(read(&mailbox), (expected, false));
    }

    /// A place that is free again behind a gap is used: what follows the gap is
    /// whole up to the next one.
    #[test]
    fn what_follows_a_gap_has_none_in_it() {
        let mailbox = Mailbox::new(2);
        let mut cx = Context::from_waker(Waker::noop());
        for payload in ["a", "b", "lost"] {
            mailbox.push(said(payload));
        }
        assert_eq!(mailbox.poll_take(&mut cx), Poll::Ready(Some(said("a"))));
        // `b` and the gap have the two places.
        mailbox.push(said("lost too"));
        assert_eq!(mailbox.poll_take(&mut cx), Poll::Ready(Some(said("b"))));
        mailbox.push(said("c"));
        mailbox.push(said("lost as well"));
        let expected = vec![Event::Gap, said("c"), Event::Gap];
        assert_eq!(read(&mailbox), (expected, false));
    }

    #[test]
    fn the_end_comes_after_what_is_there() {
        let mailbox = Mailbox::new(0);
        mailbox.push(said("a"));
        mailbox.end();
        mailbox.push(said("b"));
        assert_eq!(read(&mailbox), (vec![said("a")], true));
        assert_eq!(read(&mailbox), (vec![], true));
    }
}
