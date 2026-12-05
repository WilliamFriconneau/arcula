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
