// SPDX-License-Identifier: AGPL-3.0-only
//! Une clé restreinte ne lit dans le journal des refus que ses propres lignes.

mod common;

use common::{fixture, tool, tool_with};
use serde_json::{json, Value};

fn clients(report: &Value) -> Vec<&str> {
    report["items"].as_array().unwrap().iter().map(|i| i["client"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn a_restricted_key_reads_only_its_own_refusals() {
    let f = fixture().await;
    let table = json!({ "space": "docs", "name": "Essai", "columns": [{ "name": "a", "kind": "text" }] });
    for key in [&f.other, &f.read] {
        tool_with(&f.app, key, "base_create", table.clone()).await.unwrap_err();
    }
    let all = tool(&f, "anomalies", json!({})).await.unwrap();
    assert_eq!(clients(&all), ["lecteur", "autre"]);
    let own = tool_with(&f.app, &f.other, "anomalies", json!({})).await.unwrap();
    assert_eq!(clients(&own), ["autre"]);
    // La limite porte sur ses lignes à elle, pas sur celles du compte.
    let latest = tool_with(&f.app, &f.other, "anomalies", json!({ "limit": 1 })).await.unwrap();
    assert_eq!(clients(&latest), ["autre"]);
}
