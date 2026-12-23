//! A pipe with many flights: each caller has the answer to its own statement,
//! or the right failure.

use ryo_pg::api::{Deadline, ErrorKind};

use crate::server::{error, message, parameter};
use crate::stage::{End, Stage};
use crate::storm::Dice;
use crate::*;

const NONE: Deadline = Deadline::NONE;
const FLIGHTS: usize = 16;
/// Longer than any buffer on the way.
const LONG: usize = 3 << 20;

/// What a server may say at any time, on its own account.
fn asides() -> [Vec<u8>; 3] {
    let mut notification = 7_i32.to_be_bytes().to_vec();
    notification.extend(b"channel\0payload\0");
    [
        error(b'N', "NOTICE", "00000", "by the way"),
        message(b'A', &notification),
        parameter("application_name", "other"),
    ]
}

/// A full pipe, of which some callers go at any point while the answers come,
/// some statements fail and some have long results. The names and columns of
/// the first round are used in the others.
#[tokio::test]
async fn every_answer_of_a_full_pipe_goes_to_its_caller() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let mut dice = Dice::new(1);
        let texts: Vec<String> = (0..FLIGHTS).map(|n| format!("S{n}")).collect();
        let warm = shared(&db, "WARM", NONE);
        let mut session = stage.session().await;
        session.serve("WARM", 0).await;
        assert_eq!(number(warm).await, 0);
        for round in 0..30_i64 {
            let run = |text: &String| Some(shared(&db, text, NONE));
            let mut callers: Vec<_> = texts.iter().map(run).collect();
            let mut heard = Vec::new();
            for text in &texts {
                heard.push(session.expect(&[text]).await);
            }
            let value = |n: usize| round * 100 + n as i64;
            let mut fails = [false; FLIGHTS];
            for n in 0..FLIGHTS {
                while dice.once_in(4) {
                    // Answered already, or not.
                    let goes = dice.below(FLIGHTS as u64) as usize;
                    if let Some(caller) = callers[goes].take() {
                        caller.abort();
                        settle().await;
                    }
                }
                if dice.once_in(3) {
                    session.say(&asides()[dice.below(3) as usize]).await;
                }
                fails[n] = dice.once_in(5);
                let end = match n {
                    _ if fails[n] => End::Error("22012"),
                    5 => End::Text(value(n).to_string().repeat(LONG / 4)),
                    _ => End::Row(value(n)),
                };
                session.answer(&heard[n], &[end]).await;
            }
            for (n, caller) in callers.into_iter().enumerate() {
                let Some(caller) = caller else { continue };
                match soon(caller).await.unwrap() {
                    Err(failure) => {
                        assert!(fails[n], "{failure:?}");
                        let code = failure.error().code().unwrap().as_str().to_owned();
                        assert_eq!((code.as_str(), failure.is_in_doubt()), ("22012", false));
                    }
                    Ok(result) => {
                        assert!(!fails[n]);
                        let got = result.rows().row(0).unwrap().get(0).unwrap();
                        if n == 5 {
                            let expected = value(n).to_string().repeat(LONG / 4);
                            assert!(got == expected.as_bytes(), "another's, or a part");
                        } else {
                            assert_eq!(got, value(n).to_be_bytes());
                        }
                    }
                }
            }
        }
        until(|| pool.stats().free == 1).await;
        let stats = pool.stats();
        let sent = 30 * FLIGHTS as u64 + 1;
        assert_eq!((stats.opened, stats.shared_statements), (1, sent));
        assert!((1..sent).contains(&stats.shared_abandoned));
        assert_eq!((stats.cancel_requests, stats.sent_again), (0, 0));
        stage.nobody_else().await;
    })
    .await;
}

/// The server goes after each byte of the answers to four flights. What was
/// answered to the end stands; of the rest nobody can say whether it ran.
#[tokio::test]
async fn a_loss_after_each_byte() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let texts = ["A", "B", "C", "D"];
        let mut cut = 0;
        loop {
            let callers = texts.map(|text| shared(&db, text, NONE));
            let mut session = stage.session().await;
            let mut answer = Vec::new();
            // Where each answer ends.
            let mut ends = Vec::new();
            for (n, text) in texts.iter().enumerate() {
                let heard = session.expect(&[text]).await;
                answer.extend(asides()[n % 3].clone());
                answer.extend(session.reply(&heard, &[End::Row(n as i64)]));
                ends.push(answer.len());
            }
            if cut > answer.len() {
                for caller in callers {
                    caller.abort();
                }
                break;
            }
            session.say(&answer[..cut]).await;
            drop(session);
            for ((caller, end), n) in callers.into_iter().zip(ends).zip(0..) {
                if end <= cut {
                    assert_eq!(number(caller).await, n, "cut after {cut}");
                } else {
                    let failure = failure(caller).await;
                    let found = (failure.kind(), failure.step(), failure.is_in_doubt());
                    assert_eq!(found, (ErrorKind::ConnectionLost, 0, true), "after {cut}");
                }
            }
            cut += 1;
        }
        assert!(cut > 300);
        assert_eq!(pool.stats().sent_again, 0);
    })
    .await;
}
