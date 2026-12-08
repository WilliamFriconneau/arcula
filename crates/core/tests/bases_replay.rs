// SPDX-License-Identifier: AGPL-3.0-only
//! Replay of the base events: the legacy snapshot and the row events build the same view.

use arcula_core::{Event, EventKind, RowStatus, State};
use serde_json::{json, Value};

fn event(kind: EventKind, at: i64, payload: Value) -> Event {
    Event::new("alice", "docs", kind, "mcp", payload, at, "")
}

fn legacy(rows: Value) -> Event {
    event(
        EventKind::BaseImported,
        10,
        json!({
            "id": "b1", "name": "Suivi",
            "columns": [{"name": "jour", "kind": "date"}, {"name": "pas", "kind": "integer"}],
            "rows": rows, "created_at": 5,
        }),
    )
}

fn key() -> (String, String, String) {
    ("alice".into(), "docs".into(), "b1".into())
}

#[test]
fn a_legacy_snapshot_replays_with_the_same_rows_and_stable_ids() {
    let rows = json!([["2026-01-01", "100"], ["2026-01-02", "200"], ["2026-01-02", "200"]]);
    let first = State::replay(&[legacy(rows.clone())]).unwrap();
    let again = State::replay(&[legacy(rows)]).unwrap();
    let base = &first.bases[&key()];
    assert_eq!(
        base.rows,
        vec![
            vec!["2026-01-01".to_string(), "100".to_string()],
            vec!["2026-01-02".to_string(), "200".to_string()],
            vec!["2026-01-02".to_string(), "200".to_string()],
        ]
    );
    assert_eq!(base.row_log.len(), 3);
    let ids: Vec<&str> = base.row_log.iter().map(|row| row.id.as_str()).collect();
    assert!(ids.iter().all(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())));
    assert_eq!(ids.iter().collect::<std::collections::BTreeSet<_>>().len(), 3, "identical rows get distinct ids");
    let again: Vec<&str> = again.bases[&key()].row_log.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(ids, again, "ids are deterministic");
    assert_eq!(base.row_log[1].values["pas"], json!(200));
    assert_eq!(base.row_log[0].status, RowStatus::Active);
}

#[test]
fn a_new_snapshot_keeps_the_rows_that_stay_and_retires_the_others() {
    let state = State::replay(&[
        legacy(json!([["2026-01-01", "1"], ["2026-01-02", "2"]])),
        legacy(json!([["2026-01-02", "2"], ["2026-01-03", "3"]])),
    ])
    .unwrap();
    let base = &state.bases[&key()];
    assert_eq!(base.rows.len(), 2);
    assert_eq!(base.row_log.len(), 3);
    assert_eq!(base.row_log[0].status, RowStatus::Retired);
    assert_eq!(base.row_log[1].status, RowStatus::Active);
    assert_eq!(base.row_log[2].status, RowStatus::Active);
    assert_eq!(base.active_count(), 2);
}

#[test]
fn row_events_build_rows_history_and_the_active_view() {
    let columns = json!([{"name": "jour", "kind": "date", "required": true}, {"name": "pas", "kind": "integer"}]);
    let a = "a".repeat(32);
    let b = "b".repeat(32);
    let c = "c".repeat(32);
    let events = [
        event(EventKind::BaseCreated, 1, json!({"id": "b1", "name": "Suivi", "columns": columns, "created_at": 1})),
        event(
            EventKind::RowsAdded,
            2,
            json!({"base": "b1", "rows": [
                {"id": a, "values": {"jour": "2026-01-01", "pas": 10}, "at": 100, "author": "Reader", "source": "mcp", "origin": ["app", "1"]},
                {"id": b, "values": {"jour": "2026-01-02"}, "at": 200, "author": "Reader", "source": "mcp"},
            ]}),
        ),
        event(
            EventKind::RowSuperseded,
            3,
            json!({"base": "b1", "row": a, "reason": "Corrected", "new": {"id": c, "values": {"jour": "2026-01-01", "pas": 11}, "at": 100, "author": "Reader", "source": "mcp"}}),
        ),
        event(EventKind::RowRetired, 4, json!({"base": "b1", "row": b, "reason": "Mistake"})),
    ];
    let state = State::replay(&events).unwrap();
    let base = &state.bases[&key()];
    assert_eq!(base.rows, vec![vec!["2026-01-01".to_string(), "11".to_string()]]);
    assert_eq!(base.active_count(), 1);
    let old = base.row_by_id(&a).unwrap();
    assert_eq!(old.status, RowStatus::Superseded);
    assert_eq!(old.reason.as_deref(), Some("Corrected"));
    let new = base.row_by_id(&c).unwrap();
    assert_eq!(new.replaces.as_deref(), Some(a.as_str()));
    assert_eq!(base.row_by_id(&b).unwrap().status, RowStatus::Retired);
    // The origin answers the current version of its chain.
    assert_eq!(base.origin_row("app", "1").unwrap().id, c);
    assert_eq!(base.dropped, None);

    let mut more = events.to_vec();
    more.push(event(EventKind::RowRetired, 5, json!({"base": "b1", "row": c, "reason": "Gone"})));
    more.push(event(EventKind::BaseDropped, 6, json!({"base": "b1", "reason": "Unused"})));
    let state = State::replay(&more).unwrap();
    assert_eq!(state.bases[&key()].dropped.as_deref(), Some("Unused"));
    assert!(state.bases[&key()].rows.is_empty());
    assert_eq!(state.live_bases("alice").count(), 0);
    more.push(event(EventKind::BaseCreated, 7, json!({"id": "b1", "name": "Suivi", "columns": columns})));
    let state = State::replay(&more).unwrap();
    assert_eq!(state.live_bases("alice").count(), 1);
    assert_eq!(state.bases[&key()].row_log.len(), 3, "the history comes back with the base");
}
