// SPDX-License-Identifier: AGPL-3.0-only
#[test]
fn inactivity_trigger_decides_correctly() {
    use arcula_server::janitor::should_run;
    let now = 1_000_000i64;
    // Enabled, 30 minutes idle, never run: runs.
    assert!(should_run(true, 30, now - 31 * 60, 0, now));
    // Disabled: never.
    assert!(!should_run(false, 30, now - 31 * 60, 0, now));
    // Recent activity: waits.
    assert!(!should_run(true, 30, now - 10 * 60, 0, now));
    // Already ran after the last activity: does not loop.
    assert!(!should_run(true, 30, now - 60 * 60, now - 10 * 60, now));
    // A new activity re-arms the trigger.
    assert!(should_run(true, 30, now - 5 * 60, now - 10 * 60, now - 5 * 60 + 31 * 60));
}

#[test]
fn ingest_trigger_waits_for_the_end_of_a_batch_and_is_rate_limited() {
    use arcula_server::janitor::{should_run_after_ingest, INGEST_MIN_GAP, INGEST_QUIET};
    let now = 1_000_000i64;
    // A batch just landed: wait for quiet time.
    assert!(!should_run_after_ingest(true, now - 10, 0, now));
    // Quiet for long enough, never run: runs.
    assert!(should_run_after_ingest(true, now - INGEST_QUIET, 0, now));
    // Janitor disabled: never.
    assert!(!should_run_after_ingest(false, now - INGEST_QUIET, 0, now));
    // Already ran after the last batch: does not loop.
    assert!(!should_run_after_ingest(true, now - 3600, now - 1800, now));
    // New batch but the last run is too recent: rate limited.
    assert!(!should_run_after_ingest(true, now - INGEST_QUIET, now - INGEST_QUIET - 1, now));
    assert!(should_run_after_ingest(true, now - INGEST_QUIET, now - INGEST_MIN_GAP, now));
}

#[test]
fn ingest_trigger_survives_a_clock_that_goes_back() {
    use arcula_server::janitor::{should_run_after_ingest, INGEST_QUIET};
    let now = 1_000_000i64;
    // A last run stamped in the future must not block the trigger for ever.
    assert!(!should_run_after_ingest(true, now - INGEST_QUIET, now + 5_000, now));
    assert!(should_run_after_ingest(true, now + 5_000 - INGEST_QUIET, 0, now + 5_000));
}
