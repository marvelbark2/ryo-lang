//! Thousands of streams in one turn, each left before its end: nothing of them
//! stays behind.

mod stream_support;
mod task_support;

use ryo_rt::abi::Owned;
use ryo_rt::stream::Reader;
use ryo_rt::task::{Task, TurnEnd};
use stream_support::*;
use task_support::ms;

/// A sequence that looks random and is the same each time.
struct Dice(u64);

impl Dice {
    /// A number below `n`.
    fn roll(&mut self, n: u64) -> u64 {
        // The generator of Numerical Recipes; its upper bits are the good ones.
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 16) % n
    }
}

struct Kinds {
    quick: u32,
    slow: u32,
    fails: u32,
    each: u32,
    test: u32,
}

impl Kinds {
    fn make<'r>(&self, w: &World, task: &Task<'r>, dice: &mut Dice) -> Owned<'r> {
        let s = |f| w.stream(task, f);
        match dice.roll(8) {
            0 => s(self.quick),
            1 => s(self.slow),
            2 => s(self.fails),
            3 => w.map(task, &s(self.quick), self.each).unwrap(),
            4 => w.filter(task, &s(self.slow), self.test).unwrap(),
            5 => w.take(task, &s(self.quick), dice.roll(6) as i64).unwrap(),
            6 => w.merge(task, &s(self.slow), &s(self.quick)).unwrap(),
            _ => w
                .merge(task, &w.source(task, Counts(0)), &s(self.fails))
                .unwrap(),
        }
    }
}

#[test]
fn abandoned_streams_leave_nothing() {
    let streams = if cfg!(miri) { 20 } else { 10_000 };
    let w = World::new();
    let endless = |sleeps: u64| {
        w.code(move |task, given| {
            Box::pin(async move {
                for n in 1.. {
                    send(&task, &sink_of(&given), number(n)).await?;
                    if sleeps > 0 {
                        nap(&task, sleeps).await?;
                    }
                }
                Ok(())
            })
        })
    };
    let v = w.clone();
    let fails = w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            for n in 1..=3 {
                send(&task, &sink_of(&given), number(n)).await?;
            }
            Err(v.bad(&task))
        })
    });
    let kinds = Kinds {
        quick: endless(0),
        slow: endless(1),
        fails,
        each: w.each(|n| n + 1),
        test: w.test(|n| n % 3 == 0),
    };
    let sim = w.sim();
    let end = w.turn(&sim, async |task| {
        let mut dice = Dice(16);
        let mut open: Vec<Reader<'_>> = Vec::new();
        let (mut items, mut most, mut left_unread) = (0_u64, 0, 0);
        for n in 0..streams {
            // The object goes first in half of the cases, and the reader in the
            // others.
            let s = kinds.make(&w, task, &mut dice);
            let kept = (dice.roll(2) == 0).then(|| s.clone());
            if dice.roll(20) == 0 {
                left_unread += 1;
                continue;
            }
            open.push(Reader::open(s));
            for _ in 0..dice.roll(4) {
                let at = dice.roll(open.len() as u64) as usize;
                // One that has ended stays open a while, and is read again perhaps.
                if let Ok(Some(_)) = open[at].read(task).await {
                    items += 1;
                }
            }
            drop(kept);
            while open.len() > dice.roll(50) as usize {
                let at = dice.roll(open.len() as u64) as usize;
                drop(open.swap_remove(at));
            }
            if n % 16 == 0 {
                task.sleep(ms(1)).await;
            }
            most = most.max(open.len());
        }
        assert!(most <= 50);
        if !cfg!(miri) {
            assert!(
                items > streams / 4 && left_unread > streams / 40,
                "{items} {left_unread}"
            );
        }
        // Those that are open yet go with the frame.
        Ok(())
    });
    assert_eq!(end, TurnEnd::Value(()));
    // Each producer that has failed after its reader had left, and no other, is
    // in the log.
    let logged = w.lines.take();
    assert!(logged.iter().all(|l| l == "logged error Bad"), "{logged:?}");
}
