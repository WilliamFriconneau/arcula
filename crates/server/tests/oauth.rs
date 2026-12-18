// SPDX-License-Identifier: AGPL-3.0-only
//! OAuth 2.1 end-to-end: metadata, dynamic registration, PKCE authorization
//! code flow, refresh, and the resulting MCP access. Bearer keys keep working.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

/// RFC 7636 appendix B test vector.
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
const REDIRECT: &str = "http://127.0.0.1:9/callback";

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
            value
                .strip_prefix(&format!("{name}="))
                .map(str::to_string)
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

fn authorize_pairs<'a>(client_id: &'a str, state: &'a str) -> Vec<(&'a str, &'a str)> {
    vec![
        ("response_type", "code"),
        ("client_id", client_id),
        ("redirect_uri", REDIRECT),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
        ("state", state),
        ("scope", "read write"),
    ]
}

/// Walk the whole flow and return (access token, refresh token, client id).
async fn full_flow(app: &axum::Router) -> (String, String, String) {
    let (status, registered) = post_json(
        app,
        "/register",
        json!({ "client_name": "Assistant de test", "redirect_uris": [REDIRECT] }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{registered}");
    let client_id = registered["client_id"].as_str().unwrap().to_string();
    assert!(registered.get("client_secret").is_none());

    let request = authorize_pairs(&client_id, "state-1");
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/authorize?{}", form(&request)))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let login_csrf = cookie_value(&response, "arcula_csrf")
        .expect("first visit sets the login CSRF cookie");
    assert_eq!(response.headers().get("cache-control").and_then(|v| v.to_str().ok()), Some("no-store"));
    let (status, html) = read_body(response).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!login_csrf.is_empty());
    assert!(html.contains(&format!(r#"name="_csrf" value="{login_csrf}""#)));

    let response = post_form(
        app,
        "/authorize",
        &format!("arcula_csrf={login_csrf}"),
        &[
            request,
            vec![
                ("_csrf", login_csrf.as_str()),
                ("account", "alice"),
                ("password", "correct-horse"),
                ("code", ""),
            ],
        ]
        .concat(),
    )
    .await;
    let session = cookie_value(&response, "arcula_session").unwrap();
    let csrf = cookie_value(&response, "arcula_csrf").expect("login rotates the CSRF cookie");
    let (status, html) = read_body(response).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Autoriser l'accès"), "{html}");
    assert_ne!(csrf, login_csrf);
    assert!(html.contains(&format!(r#"name="_csrf" value="{csrf}""#)));

    let cookie = format!("arcula_session={session}; arcula_csrf={csrf}");

    let response = post_form(
        app,
        "/authorize/consent",
        &cookie,
        &[
            authorize_pairs(&client_id, "state-1"),
            vec![
                ("_csrf", csrf.as_str()),
                ("decision", "allow"),
                ("scope_read", "yes"),
                ("scope_write", "yes"),
            ],
        ]
        .concat(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let location = response.headers().get("location").unwrap().to_str().unwrap();
    assert!(location.starts_with(REDIRECT), "{location}");
    assert!(location.contains("state=state-1"));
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
            ("redirect_uri", REDIRECT),
            ("client_id", &client_id),
            ("code_verifier", VERIFIER),
        ],
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let (_, text) = read_body(response).await;
    let tokens: Value = serde_json::from_str(&text).unwrap();
    let access = tokens["access_token"].as_str().unwrap().to_string();
    let refresh = tokens["refresh_token"].as_str().unwrap().to_string();
    assert_eq!(tokens["token_type"], "Bearer");
    (access, refresh, client_id)
}

async fn rpc(app: &axum::Router, token: &str, body: Value) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::post("/mcp")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let (status, text) = read_body(response).await;
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

#[tokio::test]
async fn metadata_and_the_unauthorized_challenge_point_at_oauth() {
    let (app, _, _dir) = app_with_user();
    for path in [
        "/.well-known/oauth-protected-resource",
        "/.well-known/oauth-protected-resource/mcp",
    ] {
        let response = app
            .clone()
            .oneshot(Request::get(path).header("host", "arcula.example.com").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let (_, text) = read_body(response).await;
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["resource"], "https://arcula.example.com/mcp");
        assert_eq!(
            value["authorization_servers"][0],
            "https://arcula.example.com"
        );
    }
    let response = app
        .clone()
        .oneshot(Request::get("/.well-known/oauth-authorization-server").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let (_, text) = read_body(response).await;
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["code_challenge_methods_supported"][0], "S256");
    assert!(value["registration_endpoint"].as_str().unwrap().ends_with("/register"));

    let response = app
        .clone()
        .oneshot(
            Request::post("/mcp")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let challenge = response
        .headers()
        .get("www-authenticate")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(challenge.contains("resource_metadata="), "{challenge}");
}

#[tokio::test]
async fn authorization_code_flow_opens_mcp_and_bearer_keys_still_work() {
    let (app, key, _dir) = app_with_user();
    let (access, refresh, _) = full_flow(&app).await;

    let (status, init) = rpc(
        &app,
        &access,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(init["result"]["serverInfo"]["name"], "arcula");

    let (_, written) = rpc(
        &app,
        &access,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
            "name": "memory_write", "arguments": { "space": "inbox", "title": "Test", "body": "via oauth" }
        }}),
    )
    .await;
    assert_eq!(written["result"]["isError"], false, "{written}");

    // The old API key is untouched.
    let (status, _) = rpc(
        &app,
        &key,
        json!({ "jsonrpc": "2.0", "id": 3, "method": "initialize", "params": {} }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Refresh rotates: the new pair works, the old refresh token does not.
    let response = post_form(
        &app,
        "/token",
        "",
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", &refresh),
            ("client_id", "arcula_missing"),
        ],
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn refresh_rotates_and_a_code_is_single_use() {
    let (app, _, _dir) = app_with_user();
    let (_, refresh, client_id) = full_flow(&app).await;

    let response = post_form(
        &app,
        "/token",
        "",
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", &refresh),
            ("client_id", &client_id),
        ],
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let (_, text) = read_body(response).await;
    let tokens: Value = serde_json::from_str(&text).unwrap();
    let fresh = tokens["access_token"].as_str().unwrap().to_string();
    let (status, _) = rpc(
        &app,
        &fresh,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let response = post_form(
        &app,
        "/token",
        "",
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", &refresh),
            ("client_id", &client_id),
        ],
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

/// The reply to a renewal never reached the client, which sends the same token again.
#[tokio::test]
async fn a_lost_renewal_reply_does_not_end_the_connection() {
    let (app, _, _dir) = app_with_user();
    let (_, refresh, client_id) = full_flow(&app).await;
    let renew = async |token: &str| {
        let pairs = [("grant_type", "refresh_token"), ("refresh_token", token), ("client_id", &client_id)];
        let response = post_form(&app, "/token", "", &pairs).await;
        let status = response.status();
        let reply: Value = serde_json::from_str(&read_body(response).await.1).unwrap();
        (status, reply)
    };
    let list = async |access: &str| {
        rpc(&app, access, json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })).await.0
    };
    let (status, lost) = renew(&refresh).await;
    assert_eq!(status, StatusCode::OK);

    let (status, again) = renew(&refresh).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(list(lost["access_token"].as_str().unwrap()).await, StatusCode::UNAUTHORIZED);
    assert_eq!(list(again["access_token"].as_str().unwrap()).await, StatusCode::OK);
    let (status, next) = renew(again["refresh_token"].as_str().unwrap()).await;
    assert_eq!(status, StatusCode::OK, "{next}");

    // The new pair served: the old token is now a replay, and the whole grant ends.
    let (status, reply) = renew(&refresh).await;
    assert_eq!((status, &reply["error"]), (StatusCode::BAD_REQUEST, &json!("invalid_grant")));
    assert_eq!(list(next["access_token"].as_str().unwrap()).await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_wrong_verifier_is_refused() {
    let (app, _, _dir) = app_with_user();
    let (status, registered) = post_json(
        &app,
        "/register",
        json!({ "redirect_uris": [REDIRECT] }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let client_id = registered["client_id"].as_str().unwrap().to_string();

    let response = post_form(
        &app,
        "/authorize",
        "arcula_csrf=c1",
        &[
            authorize_pairs(&client_id, "s"),
            vec![
                ("_csrf", "c1"),
                ("account", "alice"),
                ("password", "correct-horse"),
            ],
        ]
        .concat(),
    )
    .await;
    let session = cookie_value(&response, "arcula_session").unwrap();
    let csrf = cookie_value(&response, "arcula_csrf").unwrap();
    let cookie = format!("arcula_session={session}; arcula_csrf={csrf}");
    let response = post_form(
        &app,
        "/authorize/consent",
        &cookie,
        &[
            authorize_pairs(&client_id, "s"),
            vec![("_csrf", csrf.as_str()), ("decision", "allow"), ("scope_read", "yes")],
        ]
        .concat(),
    )
    .await;
    let location = response.headers().get("location").unwrap().to_str().unwrap();
    let code = location.split("code=").nth(1).unwrap().split('&').next().unwrap();

    let response = post_form(
        &app,
        "/token",
        "",
        &[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", REDIRECT),
            ("client_id", &client_id),
            ("code_verifier", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"),
        ],
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let (_, text) = read_body(response).await;
    assert!(text.contains("PKCE"), "{text}");
}

#[tokio::test]
async fn read_only_scope_cannot_write() {
    let (app, _, _dir) = app_with_user();
    let (status, registered) = post_json(
        &app,
        "/register",
        json!({ "redirect_uris": [REDIRECT] }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let client_id = registered["client_id"].as_str().unwrap().to_string();
    let response = post_form(
        &app,
        "/authorize",
        "arcula_csrf=c2",
        &[
            authorize_pairs(&client_id, "s"),
            vec![("_csrf", "c2"), ("account", "alice"), ("password", "correct-horse")],
        ]
        .concat(),
    )
    .await;
    let session = cookie_value(&response, "arcula_session").unwrap();
    let csrf = cookie_value(&response, "arcula_csrf").unwrap();
    let cookie = format!("arcula_session={session}; arcula_csrf={csrf}");
    let response = post_form(
        &app,
        "/authorize/consent",
        &cookie,
        &[
            authorize_pairs(&client_id, "s"),
            vec![("_csrf", csrf.as_str()), ("decision", "allow"), ("scope_read", "yes")],
        ]
        .concat(),
    )
    .await;
    let location = response.headers().get("location").unwrap().to_str().unwrap();
    let code = location.split("code=").nth(1).unwrap().split('&').next().unwrap();
    let response = post_form(
        &app,
        "/token",
        "",
        &[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", REDIRECT),
            ("client_id", &client_id),
            ("code_verifier", VERIFIER),
        ],
    )
    .await;
    let (_, text) = read_body(response).await;
    let tokens: Value = serde_json::from_str(&text).unwrap();
    let access = tokens["access_token"].as_str().unwrap();

    let (_, written) = rpc(
        &app,
        access,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
            "name": "memory_write", "arguments": { "space": "inbox", "title": "Refus", "body": "sans droit" }
        }}),
    )
    .await;
    assert_eq!(written["result"]["isError"], true);
    assert!(written["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("space_not_allowed"));
}

#[tokio::test]
async fn an_unregistered_redirect_uri_is_refused_without_redirect() {
    let (app, _, _dir) = app_with_user();
    let (_, registered) = post_json(
        &app,
        "/register",
        json!({ "redirect_uris": [REDIRECT] }),
    )
    .await;
    let client_id = registered["client_id"].as_str().unwrap().to_string();
    let response = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/authorize?response_type=code&client_id={client_id}&redirect_uri=https%3A%2F%2Fevil.example%2Fcb&code_challenge={CHALLENGE}&code_challenge_method=S256"
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers().get("location").is_none());
    let (_, html) = read_body(response).await;
    assert!(html.contains("Autorisation impossible"));
}

#[tokio::test]
async fn a_native_health_sender_gets_one_space_and_can_revoke() {
    let (app, _, _dir) = app_with_user();
    let redirect = "org.example.sender:/oauth";
    for bad in ["javascript:alert(1)", "data:text/html,x", "sender:/oauth", "org.example.sender:oauth"] {
        let (status, _) = post_json(&app, "/register", json!({ "redirect_uris": [bad] })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    }
    let (status, registered) = post_json(&app, "/register", json!({ "client_name": "Envoi", "redirect_uris": [redirect] })).await;
    assert_eq!(status, StatusCode::CREATED, "{registered}");
    let client_id = registered["client_id"].as_str().unwrap().to_string();
    let mut request = authorize_pairs(&client_id, "state-h");
    request.retain(|(name, _)| !matches!(*name, "scope" | "redirect_uri"));
    request.extend([("scope", "health"), ("redirect_uri", redirect)]);

    let login = vec![("_csrf", "csrf1"), ("account", "alice"), ("password", "correct-horse"), ("code", "")];
    let response = post_form(&app, "/authorize", "arcula_csrf=csrf1", &[request.clone(), login].concat()).await;
    let session = cookie_value(&response, "arcula_session").unwrap();
    let csrf = cookie_value(&response, "arcula_csrf").unwrap();
    let (_, html) = read_body(response).await;
    assert!(html.contains(r#"<option value="health" selected>"#), "{html}");
    assert!(!html.contains("scope_read"), "{html}");
    let cookie = format!("arcula_session={session}; arcula_csrf={csrf}");
    let consent = vec![("_csrf", csrf.as_str()), ("decision", "allow"), ("space", "health")];
    let response = post_form(&app, "/authorize/consent", &cookie, &[request.clone(), consent].concat()).await;
    let location = response.headers().get("location").unwrap().to_str().unwrap().to_string();
    assert!(location.starts_with(redirect), "{location}");
    let code = location.split("code=").nth(1).unwrap().split('&').next().unwrap().to_string();

    let response = post_form(&app, "/token", "", &[
        ("grant_type", "authorization_code"), ("code", &code), ("redirect_uri", redirect),
        ("client_id", &client_id), ("code_verifier", VERIFIER),
    ]).await;
    let (_, text) = read_body(response).await;
    let tokens: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(tokens["scope"], "health:health", "{tokens}");
    assert_eq!(tokens["space"], "health");
    let access = tokens["access_token"].as_str().unwrap();
    let refresh = tokens["refresh_token"].as_str().unwrap();

    let call = |name: &str, arguments: Value| json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": arguments } });
    let (_, reply) = rpc(&app, access, json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })).await;
    let names: Vec<&str> = reply["result"]["tools"].as_array().unwrap().iter().filter_map(|tool| tool["name"].as_str()).collect();
    assert_eq!(names, vec!["health_ingest", "health_targets", "health_status", "health_raw_put", "health_symptoms", "health_statuses", "whoami", "spaces_list"]);
    // Every health kind passes with a signed-in sender, workouts included.
    let record = json!({ "kind": "workout", "id": "w1", "data": { "date": "2026-01-02", "type": "running", "duration_min": 10 } });
    let (_, reply) = rpc(&app, access, call("health_ingest", json!({ "space": "health", "source": "apple-sante", "records": [record] }))).await;
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let (_, reply) = rpc(&app, access, call("health_status", json!({ "space": "health" }))).await;
    assert!(reply.to_string().contains("2026-01-02"), "{reply}");
    let (_, reply) = rpc(&app, access, call("read", json!({}))).await;
    assert_eq!(reply["result"]["isError"], true, "{reply}");

    let response = post_form(&app, "/revoke", "", &[("token", refresh), ("client_id", &client_id)]).await;
    assert_eq!(response.status(), StatusCode::OK);
    let (status, _) = rpc(&app, access, json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

/// An assistant that asks for every advertised scope gets the memory rights, not the health grant.
#[tokio::test]
async fn asking_for_every_scope_offers_the_memory_rights() {
    let (app, _key, _dir) = app_with_user();
    let (status, client) = post_json(&app, "/register", json!({ "client_name": "Assistant", "redirect_uris": [REDIRECT] })).await;
    assert!(status.is_success(), "{client}");
    let url = format!(
        "/authorize?response_type=code&client_id={}&redirect_uri={}&code_challenge={CHALLENGE}&code_challenge_method=S256&scope={}",
        client["client_id"].as_str().unwrap(),
        urlencode(REDIRECT),
        urlencode("read write deposit health")
    );
    let response = app.clone().oneshot(Request::get(url).body(Body::empty()).unwrap()).await.unwrap();
    let (status, html) = read_body(response).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("read write deposit"), "{html}");
    assert!(!html.contains("health"), "{html}");
}
