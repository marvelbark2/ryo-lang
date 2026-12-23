//! A pool behind a [`Recorder`]: what only a pool has a use for gets there.

use ryo_pg::api::fake::{Exchange, Recorder};
use ryo_pg::api::{Database, Deadline, Lease};

use crate::stage::{End, Stage};
use crate::*;

const NONE: Deadline = Deadline::NONE;

#[tokio::test]
async fn a_recorder_passes_on_what_the_pool_is_told() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let recorder = std::rc::Rc::new(Recorder::new(pool.worker()));
        // How long it waited for the connection.
        let single = SingleStatement::new(&statement("READ"), &Params::new()).unwrap();
        let reading = {
            let (recorder, single) = (std::rc::Rc::clone(&recorder), single.clone());
            tokio::task::spawn_local(async move { recorder.run_shared_timed(&single, NONE).await })
        };
        let mut session = stage.knock().await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        session.let_in().await;
        session.serve("READ", 1).await;
        let (result, waited) = soon(reading).await.unwrap();
        assert!(result.is_ok());
        assert!(waited >= Duration::from_millis(20), "{waited:?}");

        // The word that the session is as it was: nothing is discarded.
        until(|| pool.stats().free == 1).await;
        let mut leased = recorder.lease(NONE).await.unwrap();
        let first = flight(&["LEASED"]);
        let (reply, ()) = tokio::join!(leased.send(&first, NONE), async {
            let heard = session.expect(&["LEASED"]).await;
            session.answer(&heard, &[End::Row(2)]).await;
        });
        assert!(reply.is_ok());
        leased.keep_session();
        drop(leased);
        assert_eq!((pool.stats().free, pool.stats().discards), (1, 0));

        let recording = recorder.recording();
        let [shared, _, sent, _] = recording.exchanges() else {
            panic!("{recording:?}");
        };
        assert!(matches!(shared, Exchange::Shared { .. }), "{shared:?}");
        assert!(matches!(sent, Exchange::Flight { .. }), "{sent:?}");
    })
    .await;
}
