//! Planted by `.github/selftest/planted.sh`, proof 5 (green half), as a new
//! integration test of `ryo-deps` in a scratch copy of the repository (never in
//! the repository itself). `ryo-deps` already depends on `tokio` and
//! `tokio-postgres`, so the plant changes neither a manifest nor the lock file.
//!
//! The test opens exactly one connection to the database that the postgres
//! job hands to the tests in `RYO_TEST_DATABASE_URL`, and checks that it is a
//! `ryo_ci_` database. When `RYO_SELFTEST_PG_MARK` names a file, the test
//! writes the database's name there, so the self-test can check afterwards
//! that the job dropped it.
//!
//! It follows the convention for database tests (decision D-33,
//! `.github/CI.md`): ignored, under a `needs_database` module, failing loudly
//! when `RYO_TEST_DATABASE_URL` is unset. The postgres job selects it with
//! `--ignored needs_database::`.

mod needs_database {
    #[test]
    #[ignore = "needs PostgreSQL: planted by the gate self-test"]
    fn selftest_planted_pg_connect() {
        let url = std::env::var("RYO_TEST_DATABASE_URL").expect(
            "RYO_TEST_DATABASE_URL is not set: the postgres job hands the tests no database",
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a tokio runtime");
        let name: String = runtime.block_on(async {
            let (client, connection) = tokio_postgres::connect(&url, tokio_postgres::NoTls)
                .await
                .expect("connecting to the database named by RYO_TEST_DATABASE_URL");
            let driver = tokio::spawn(connection);
            let row = client
                .query_one("SELECT current_database()", &[])
                .await
                .expect("SELECT current_database()");
            let name: String = row.get(0);
            drop(client);
            driver
                .await
                .expect("the connection task")
                .expect("the connection closed cleanly");
            name
        });
        assert!(
            name.starts_with("ryo_ci_"),
            "the test connected to `{name}`, which is not a ryo_ci_ database"
        );
        if let Ok(mark) = std::env::var("RYO_SELFTEST_PG_MARK") {
            std::fs::write(&mark, &name).expect("writing the marker file");
        }
    }
}
