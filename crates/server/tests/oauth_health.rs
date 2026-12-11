// SPDX-License-Identifier: AGPL-3.0-only
//! Health grant through OAuth: native app return address, loopback port, one chosen space,
//! deposit and status with the token, nothing else.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

/// RFC 7636 appendix B test vector.
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
const NATIVE: &str = "fr.exemple.appli:/oauth";

fn app_with_user() -> (axum::Router, String, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let hashed = arcula_server::site::hash_password("correct-horse").unwrap();
    store.set_password("alice", &hashed).unwrap();
    let key = store.create_key("alice", Some("assistant")).unwrap();
    (arcula_server::router_at(store, true, path), key, dir)
}

async fn read_body(response: axum::response::Response) -> (StatusCode, String) {
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(name, value)| format!("{name}={}", urlencode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

fn urlencode(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

fn cookie_value(response: &axum::response::Response, name: &str) -> Option<String> {
    response
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|value| {
            let value = value.split(';').next()?.trim();
            value.strip_prefix(&format!("{name}=")).map(str::to_string)
        })
}

async fn post_json(app: &axum::Router, path: &str, body: Value) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::post(path)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let (status, text) = read_body(response).await;
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

async fn post_form(
    app: &axum::Router,
    path: &str,
    cookie: &str,
    pairs: &[(&str, &str)],
) -> axum::response::Response {
    app.clone()
        .oneshot(
            Request::post(path)
                .header("content-type", "application/x-www-form-urlencoded")
                .header("cookie", cookie)
                .body(Body::from(form(pairs)))
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn mcp(app: &axum::Router, token: &str, name: &str, arguments: Value) -> Value {
    let response = app
        .clone()
        .oneshot(
            Request::post("/mcp")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(
                    json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}})
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let (_, text) = read_body(response).await;
    let value: Value = serde_json::from_str(&text).unwrap();
    let inner = value["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or("{}");
    let mut out: Value = serde_json::from_str(inner).unwrap_or(Value::Null);
    out["_is_error"] = value["result"]["isError"].clone();
    out
}

/// Signs in and returns the cookie and csrf of the session, after checking the health screen.
async fn session(app: &axum::Router, client_id: &str, redirect: &str) -> (String, String) {
    let pairs = vec![
        ("response_type", "code"),
        ("client_id", client_id),
        ("redirect_uri", redirect),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
        ("state", "s1"),
        ("scope", "health"),
        ("_csrf", "csrf1"),
        ("account", "alice"),
        ("password", "correct-horse"),
        ("code", ""),
    ];
    let response = post_form(app, "/authorize", "arcula_csrf=csrf1", &pairs).await;
    assert_eq!(response.status(), StatusCode::OK);
    let session = cookie_value(&response, "arcula_session").unwrap();
    let csrf = cookie_value(&response, "arcula_csrf").unwrap_or_else(|| "csrf1".into());
    let (_, html) = read_body(response).await;
    assert!(html.contains("Envoi des données de bien-être"), "{html}");
    assert!(
        html.contains("carnet-a") && html.contains("carnet-b"),
        "{html}"
    );
    assert!(!html.contains("scope_read"), "{html}");
    (
        format!("arcula_session={session}; arcula_csrf={csrf}"),
        csrf,
    )
}

fn consent_pairs<'a>(
    client_id: &'a str,
    redirect: &'a str,
    csrf: &'a str,
    space: &'a str,
) -> Vec<(&'a str, &'a str)> {
    vec![
        ("response_type", "code"),
        ("client_id", client_id),
        ("redirect_uri", redirect),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
        ("state", "s1"),
        ("scope", "health"),
        ("_csrf", csrf),
        ("decision", "allow"),
        ("space", space),
    ]
}

async fn grant(
    app: &axum::Router,
    cookie: &str,
    csrf: &str,
    client_id: &str,
    redirect: &str,
    space: &str,
) -> String {
    let response = post_form(
        app,
        "/authorize/consent",
        cookie,
        &consent_pairs(client_id, redirect, csrf, space),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let location = response
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(location.starts_with(redirect), "{location}");
    let code = location
        .split("code=")
        .nth(1)
        .and_then(|rest| rest.split('&').next())
        .unwrap()
        .to_string();
    let response = post_form(
        app,
        "/token",
        "",
        &[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", redirect),
            ("client_id", client_id),
            ("code_verifier", VERIFIER),
        ],
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let (_, text) = read_body(response).await;
    let tokens: Value = serde_json::from_str(&text).unwrap();
    tokens["access_token"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn native_app_gets_a_deposit_token_limited_to_one_chosen_space() {
    let (app, key, _dir) = app_with_user();
    for space in ["carnet-a", "carnet-b"] {
        let made = mcp(&app, &key, "space_create", json!({ "name": space })).await;
        assert_ne!(made["_is_error"], json!(true), "{made}");
    }
    let (status, registered) = post_json(
        &app,
        "/register",
        json!({ "client_name": "Application de test", "redirect_uris": [NATIVE] }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{registered}");
    let client_id = registered["client_id"].as_str().unwrap().to_string();

    let (cookie, csrf) = session(&app, &client_id, NATIVE).await;
    // A choice outside the account is refused: the screen comes back instead of a code.
    let response = post_form(
        &app,
        "/authorize/consent",
        &cookie,
        &consent_pairs(&client_id, NATIVE, &csrf, "inconnu"),
    )
    .await;
    let (_, html) = read_body(response).await;
    assert!(html.contains("Choisissez un autre espace."), "{html}");

    let token = grant(&app, &cookie, &csrf, &client_id, NATIVE, "carnet-a").await;

    let who = mcp(&app, &token, "whoami", json!({})).await;
    assert_eq!(who["scope"], "health", "{who}");
    assert_eq!(who["spaces"], json!(["carnet-a"]));
    let listed = mcp(&app, &token, "spaces_list", json!({})).await;
    assert_eq!(listed["spaces"], json!(["carnet-a"]));
    let targets = mcp(&app, &token, "health_targets", json!({})).await;
    assert_eq!(targets["spaces"], json!(["carnet-a"]));

    let records = json!([
        { "kind": "vitals_day", "id": "2026-01-05", "data": { "date": "2026-01-05", "steps": 100 } },
        { "kind": "vitals_day", "id": "2026-01-06", "data": { "date": "2026-01-06", "steps": 200 } },
        { "kind": "sleep_night", "id": "2026-01-06", "data": { "date": "2026-01-06", "sleep_total_h": 7.0 } },
        { "kind": "workout", "id": "w1", "data": { "start": "2026-01-06T07:00:00+01:00", "type": "Marche" } },
    ]);
    let stored = mcp(
        &app,
        &token,
        "health_ingest",
        json!({ "space": "carnet-a", "source": "essai", "records": records }),
    )
    .await;
    assert_eq!(stored["records_ok"], 4, "{stored}");
    let elsewhere = mcp(
        &app,
        &token,
        "health_ingest",
        json!({ "space": "carnet-b", "source": "essai", "records": [records[0].clone()] }),
    )
    .await;
    assert_eq!(elsewhere["_is_error"], json!(true), "{elsewhere}");

    let status = mcp(
        &app,
        &token,
        "health_status",
        json!({ "space": "carnet-a" }),
    )
    .await;
    assert_eq!(
        status["kinds"]["vitals_day"]["last"], "2026-01-06",
        "{status}"
    );
    assert_eq!(status["kinds"]["vitals_day"]["first"], "2026-01-05");
    assert_eq!(
        status["kinds"]["vitals_day"]["series"]["sommeil_total_h"], "2026-01-06",
        "{status}"
    );
    assert_eq!(status["kinds"]["workout"]["last"], "2026-01-06");
    assert_eq!(status["kinds"]["workout"]["count"], 1);
    assert_eq!(status["kinds"]["symptom"], Value::Null);
    let other = mcp(
        &app,
        &token,
        "health_status",
        json!({ "space": "carnet-b" }),
    )
    .await;
    assert_eq!(other["_is_error"], json!(true), "{other}");

    // Replaying the same records changes nothing: no duplicate.
    mcp(
        &app,
        &token,
        "health_ingest",
        json!({ "space": "carnet-a", "source": "essai", "records": records }),
    )
    .await;
    let status = mcp(
        &app,
        &token,
        "health_status",
        json!({ "space": "carnet-a" }),
    )
    .await;
    assert_eq!(status["kinds"]["vitals_day"]["days"], 2, "{status}");
    assert_eq!(status["kinds"]["workout"]["count"], 1, "{status}");

    // Nothing else of the memory is reachable with this token.
    for tool in ["memory_search", "stats", "keys_list", "list"] {
        let refused = mcp(&app, &token, tool, json!({ "query": "x" })).await;
        assert_eq!(refused["_is_error"], json!(true), "{tool}: {refused}");
    }
}

#[tokio::test]
async fn loopback_app_may_change_port_at_each_sign_in() {
    let (app, key, _dir) = app_with_user();
    for space in ["carnet-a", "carnet-b"] {
        mcp(&app, &key, "space_create", json!({ "name": space })).await;
    }
    let (status, registered) = post_json(
        &app,
        "/register",
        json!({ "client_name": "Application de test", "redirect_uris": ["http://127.0.0.1:5000/callback"] }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{registered}");
    let client_id = registered["client_id"].as_str().unwrap().to_string();
    let other_port = "http://127.0.0.1:61234/callback";
    let (cookie, csrf) = session(&app, &client_id, other_port).await;
    let token = grant(&app, &cookie, &csrf, &client_id, other_port, "carnet-b").await;
    let who = mcp(&app, &token, "whoami", json!({})).await;
    assert_eq!(who["spaces"], json!(["carnet-b"]), "{who}");
    // Another path is still refused.
    let response = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/authorize?response_type=code&client_id={client_id}&redirect_uri={}&code_challenge={CHALLENGE}&code_challenge_method=S256&scope=health",
                urlencode("http://127.0.0.1:61234/ailleurs")
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    let (_, html) = read_body(response).await;
    assert!(html.contains("non déclarée"), "{html}");
}

#[tokio::test]
async fn a_signed_in_app_deposits_signs_and_moods_in_the_existing_journals_only() {
    let (app, key, _dir) = app_with_user();
    for space in ["carnet-a", "carnet-b"] {
        mcp(&app, &key, "space_create", json!({ "name": space })).await;
    }
    let made = mcp(
        &app,
        &key,
        "base_create",
        json!({ "space": "carnet-a", "name": "Journal des signes v2", "columns": [
            { "name": "date", "kind": "date", "required": true },
            { "name": "heure", "kind": "text" },
            { "name": "signe", "kind": "text", "required": true },
            { "name": "code_snomed", "kind": "text" },
            { "name": "statut_code", "kind": "text" },
            { "name": "severite", "kind": "text" },
            { "name": "intensite", "kind": "number" },
            { "name": "source", "kind": "text" },
            { "name": "origine_id", "kind": "text" },
        ] }),
    )
    .await;
    assert_ne!(made["_is_error"], json!(true), "{made}");
    let made = mcp(
        &app,
        &key,
        "base_create",
        json!({ "space": "carnet-a", "name": "Humeur (\u{e9}tat d'esprit)", "columns": [
            { "name": "date", "kind": "date", "required": true },
            { "name": "heure", "kind": "text" },
            { "name": "type", "kind": "text", "required": true },
            { "name": "valence", "kind": "integer", "required": true },
            { "name": "remarque", "kind": "text" },
            { "name": "source", "kind": "text" },
        ] }),
    )
    .await;
    assert_ne!(made["_is_error"], json!(true), "{made}");

    let (_, registered) = post_json(
        &app,
        "/register",
        json!({ "client_name": "Application de test", "redirect_uris": [NATIVE] }),
    )
    .await;
    let client_id = registered["client_id"].as_str().unwrap().to_string();
    let (cookie, csrf) = session(&app, &client_id, NATIVE).await;
    let token = grant(&app, &cookie, &csrf, &client_id, NATIVE, "carnet-a").await;

    let who = mcp(&app, &token, "whoami", json!({})).await;
    assert!(
        who["kinds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|kind| kind == "sign_v2"),
        "{who}"
    );
    // The generic write tool stays out of reach of this token.
    let refused = mcp(&app, &token, "base_add", json!({ "base": "x", "rows": [] })).await;
    assert_eq!(refused["_is_error"], json!(true), "{refused}");

    let records = json!([
        { "kind": "sign_v2", "id": "e1", "data": { "date": "2026-01-05", "heure": "08:30", "signe": "fatigue", "code_snomed": "84229001", "statut_code": "verifie", "severite": "modere" } },
        { "kind": "sign_v2", "id": "e2", "data": { "date": "2026-01-05", "signe": "fatigue, stress" } },
        { "kind": "mood", "id": "m1", "data": { "date": "2026-01-05", "heure": "09:00", "type": "moment", "valence": 2 } },
        { "kind": "mood", "id": "m2", "data": { "date": "2026-01-05", "type": "moment" } },
    ]);
    let stored = mcp(
        &app,
        &token,
        "health_ingest",
        json!({ "space": "carnet-a", "source": "essai", "records": records }),
    )
    .await;
    assert_ne!(stored["_is_error"], json!(true), "{stored}");
    assert_eq!(stored["records_ok"], 2, "{stored}");
    assert_eq!(stored["errors_total"], 2, "{stored}");
    assert_eq!(stored["errors_by_kind"]["sign_not_single"], 1, "{stored}");
    assert_eq!(stored["errors_by_kind"]["missing_field"], 1, "{stored}");
    assert_eq!(stored["stored"], 2, "{stored}");

    // A replay writes nothing more.
    let again = mcp(&app, &token, "health_ingest", json!({ "space": "carnet-a", "source": "essai", "records": [records[0].clone(), records[2].clone()] })).await;
    assert_eq!(again["records_ok"], 2, "{again}");
    for name in ["Journal des signes v2", "Humeur (\u{e9}tat d'esprit)"] {
        let base = mcp(
            &app,
            &key,
            "base_rows",
            json!({ "base": name, "limit": 50 }),
        )
        .await;
        assert_eq!(base["items"].as_array().unwrap().len(), 1, "{name}: {base}");
    }
    // A distinct event at the same minute must be stored, including when retried in its batch.
    let another_mood = json!({
        "kind": "mood", "id": "m3",
        "data": { "date": "2026-01-05", "heure": "09:00", "type": "moment", "valence": 6 }
    });
    let moods = mcp(
        &app,
        &token,
        "health_ingest",
        json!({ "space": "carnet-a", "source": "essai", "records": [
            records[2].clone(), another_mood.clone(), another_mood
        ] }),
    )
    .await;
    assert_eq!(moods["errors_total"], 0, "{moods}");
    let mood_rows = mcp(
        &app,
        &key,
        "base_rows",
        json!({ "base": "Humeur (\u{e9}tat d'esprit)", "limit": 50 }),
    )
    .await;
    let items = mood_rows["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{mood_rows}");
    let mut valences: Vec<_> = items.iter()
        .map(|row| row["values"]["valence"].as_i64().unwrap())
        .collect();
    valences.sort_unstable();
    assert_eq!(valences, [2, 6], "{mood_rows}");

    let rows = mcp(
        &app,
        &key,
        "base_rows",
        json!({ "base": "Journal des signes v2", "limit": 5 }),
    )
    .await;
    let values = &rows["items"][0]["values"];
    assert_eq!(values["origine_id"], "e1", "{rows}");
    assert_eq!(values["source"], "essai");
    assert_eq!(values["severite"], "mod\u{e9}r\u{e9}");

    // A retirement is final: replaying the retired entry does not bring it back.
    let row_id = rows["items"][0]["id"].as_str().unwrap().to_owned();
    let retired = mcp(
        &app,
        &key,
        "base_retire",
        json!({ "row": row_id, "reason": "essai" }),
    )
    .await;
    assert_ne!(retired["_is_error"], json!(true), "{retired}");
    let replay = mcp(&app, &token, "health_ingest", json!({ "space": "carnet-a", "source": "essai", "records": [records[0].clone()] })).await;
    assert_eq!(replay["records_ok"], 1, "{replay}");
    let after = mcp(&app, &key, "base_rows", json!({ "base": "Journal des signes v2", "limit": 50 })).await;
    assert_eq!(after["items"].as_array().unwrap().len(), 0, "{after}");
    let out_of_range = json!([{ "kind": "mood", "id": "m9", "data": { "date": "2026-01-05", "heure": "10:00", "type": "moment", "valence": 9 } }]);
    let refused = mcp(&app, &token, "health_ingest", json!({ "space": "carnet-a", "source": "essai", "records": out_of_range })).await;
    assert_eq!(refused["errors_total"], 1, "{refused}");
    assert_eq!(refused["errors_by_kind"]["bad_valence"], 1, "{refused}");

    // Two identical entries in one batch make one row.
    let twins = json!([
        { "kind": "sign_v2", "id": "t1", "data": { "date": "2026-01-06", "signe": "fatigue" } },
        { "kind": "sign_v2", "id": "t1", "data": { "date": "2026-01-06", "signe": "fatigue" } },
    ]);
    mcp(&app, &token, "health_ingest", json!({ "space": "carnet-a", "source": "essai", "records": twins })).await;
    let twin_rows = mcp(&app, &key, "base_rows", json!({ "base": "Journal des signes v2", "limit": 50 })).await;
    assert_eq!(twin_rows["items"].as_array().unwrap().len(), 1, "{twin_rows}");

    // A journal that does not exist is never created by a deposit.
    let (cookie, csrf) = session(&app, &client_id, NATIVE).await;
    let other = grant(&app, &cookie, &csrf, &client_id, NATIVE, "carnet-b").await;
    let missing = mcp(
        &app,
        &other,
        "health_ingest",
        json!({ "space": "carnet-b", "source": "essai", "records": [records[0].clone()] }),
    )
    .await;
    assert_eq!(missing["errors_by_kind"]["base_missing"], 1, "{missing}");
}
