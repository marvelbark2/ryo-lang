//! Planted by `.github/selftest/planted.sh`, proof 2, as a new integration test
//! of one crate in a scratch copy of the repository (never in the repository
//! itself). It fails on purpose: the gate's test job must turn red and report
//! this test as FAILED.

#[test]
fn selftest_planted_failure() {
    let found: Vec<u8> = Vec::new();
    assert_eq!(
        found.len(),
        1,
        "planted failure: the test job must report this test as FAILED"
    );
}
