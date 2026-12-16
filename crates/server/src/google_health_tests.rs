// SPDX-License-Identifier: AGPL-3.0-only
//! The connector against a local stand-in for Google, with invented measures.

use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::Arc;

type Requests = Arc<Mutex<Vec<String>>>;

/// Answers each request with `reply(request line, body)`: a status and a JSON text.
fn google(reply: impl Fn(&str, &str) -> (u16, Value) + Send + 'static) -> (String, Requests) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let seen = Requests::default();
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let body = String::from_utf8(body).unwrap();
            log.lock().unwrap().push(format!("{} {body}", first.trim()));
            let (status, answer) = reply(&first, &body);
            let answer = answer.to_string();
            write!(
                stream,
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                answer.len()
            )
            .unwrap();
        }
    });
    (address, seen)
}

fn client(address: &str) -> Cfg {
    Cfg {
        authorize_url: "https://accounts.example/auth".into(),
        token_url: format!("{address}/token"),
        revoke_url: format!("{address}/revoke"),
        api: format!("{address}/v4"),
        client_id: "client".into(),
        client_secret: "hush".into(),
        redirect_uri: "https://memory.example/sources/google-health/callback".into(),
        space: "docs".into(),
        pace: Duration::ZERO,
    }
}

fn instance() -> (tempfile::TempDir, App) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let mut store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store
        .append_batch(vec![arcula_core::NewEvent {
            account: "alice".into(),
            space: "docs".into(),
            kind: arcula_core::EventKind::SpaceCreated,
            at: 1_700_000_000,
            actor: "test".into(),
            payload: json!({ "name": "docs" }),
        }])
        .unwrap();
    (dir, crate::app_at(store, false, path))
}

fn walk(start: &str, offset: &str, count: Value) -> Value {
    json!({ "steps": { "interval": { "startTime": start, "startUtcOffset": offset }, "count": count } })
}

fn night(end: &str, asleep: &str, meta: Value) -> Value {
    json!({ "sleep": {
        "interval": { "startTime": "2026-01-05T22:30:00Z", "startUtcOffset": "3600s", "endTime": end, "endUtcOffset": "3600s" },
        "metadata": meta,
        "summary": { "minutesAsleep": asleep, "minutesAwake": "30", "stagesSummary": [
            { "type": "DEEP", "minutes": "60" }, { "type": "REM", "minutes": "90" },
            { "type": "LIGHT", "minutes": "270" }, { "type": "AWAKE", "minutes": "30" } ] } } })
}

const NOON: i64 = 1_767_697_200; // 2026-01-06T11:00:00Z

#[test]
fn steps_are_counted_by_local_day_and_hour() {
    let mut days = Days::new();
    let points = [
        walk("2026-01-05T22:59:00Z", "3600s", json!("5")),
        walk("2026-01-05T23:00:00.500Z", "3600s", json!("7")),
        walk("2026-01-06T07:10:00Z", "3600s", json!("100")),
        walk("2026-01-06T07:11:00Z", "3600s", json!(20)),
        walk("2026-01-06T09:00:00Z", "3600s", Value::Null),
        walk("2026-01-06T20:00:00Z", "-18000s", json!("3")),
        walk("wrong", "3600s", json!("900")),
        json!({}),
    ];
    steps(&points, &mut days);
    assert_eq!(days["2026-01-05"]["steps"], 5);
    assert_eq!(days["2026-01-06"]["steps"], 130);
    assert_eq!(days["2026-01-06"]["activity_steps_by_hour"], json!({ "00": 7, "08": 120, "10": 0, "15": 3 }));
}

#[test]
fn the_clock_change_keeps_local_hours_and_preserves_the_total() {
    let mut days = Days::new();
    steps(&[
        walk("2026-03-29T00:30:00Z", "3600s", json!(5)),
        walk("2026-03-29T01:30:00Z", "7200s", json!(7)),
        walk("2026-10-25T00:30:00Z", "7200s", json!(11)),
        walk("2026-10-25T01:30:00Z", "3600s", json!(13)),
    ], &mut days);
    assert_eq!(days["2026-03-29"]["activity_steps_by_hour"], json!({"01": 5, "03": 7}));
    assert_eq!(days["2026-10-25"]["activity_steps_by_hour"], json!({"02": 24}));
    assert_eq!(days["2026-10-25"]["steps"], 24);
}

#[test]
fn the_main_sleep_is_kept_and_naps_are_not() {
    let mut days = Days::new();
    let points = [
        night("2026-01-06T13:00:00Z", "600", json!({ "nap": true })),
        night("2026-01-06T06:00:00Z", "420", json!({ "mainSleep": true, "processed": true })),
        night("2026-01-06T07:00:00Z", "500", json!({})),
        night("2026-01-07T05:15:00Z", "400", json!({ "processed": false })),
    ];
    sleep(&points, &mut days);
    assert_eq!(
        Value::Object(days["2026-01-06"].clone()),
        json!({ "sleep_total_h": 7.0, "sleep_start_local_h": 23.5, "sleep_end_local_h": 7.0, "sleep_awake_h": 0.5,
                "sleep_deep_h": 1.0, "sleep_rem_h": 1.5, "sleep_core_h": 4.5 })
    );
    let unfinished = &days["2026-01-07"];
    assert_eq!(unfinished["sleep_total_h"], 6.67);
    assert!(!unfinished.contains_key("sleep_deep_h"), "phases still being computed are not kept");
}

#[test]
fn daily_values_and_totals_ignore_zeros() {
    let date = json!({ "year": 2026, "month": 1, "day": 6 });
    let mut days = Days::new();
    let points = [json!({ "dailyRestingHeartRate": { "date": date, "beatsPerMinute": "58" } })];
    daily(&points, "dailyRestingHeartRate", "beatsPerMinute", "resting_heart_rate_bpm", &mut days);
    let points = [json!({ "civilStartTime": { "date": date },
        "heartRate": { "beatsPerMinuteAvg": 71.234, "beatsPerMinuteMin": 0, "beatsPerMinuteMax": 120 } })];
    totals(&points, &HEART_RATE, &mut days);
    let points = [json!({ "civilStartTime": { "date": date }, "distance": { "millimetersSum": "4210000" } })];
    totals(&points, &DISTANCE, &mut days);
    assert_eq!(
        Value::Object(days["2026-01-06"].clone()),
        json!({ "resting_heart_rate_bpm": 58.0, "heart_rate": 71.23, "heart_rate_max": 120.0, "distance_walking_running": 4.21 })
    );
}

#[test]
fn the_consent_link_asks_for_reading_only() {
    let url = authorize_url(&client("http://127.0.0.1:1"), "abc", "xyz");
    assert!(url.contains("access_type=offline") && url.contains("prompt=consent") && url.contains("code_challenge=xyz"));
    assert!(url.contains("redirect_uri=https%3A%2F%2Fmemory.example%2Fsources%2Fgoogle-health%2Fcallback"));
    assert_eq!(url.matches(".readonly").count(), 3);
    assert!(!url.contains("hush"));
}

#[test]
fn a_code_gives_a_lasting_token_only_with_the_three_rights() {
    let (address, seen) = google(|_, body| {
        let scope = if body.contains("code=partial") { SCOPES[0].to_owned() } else { SCOPES.join(" ") };
        (200, json!({ "access_token": "a", "refresh_token": "lasting", "scope": scope }))
    });
    let c = client(&address);
    assert_eq!(exchange(&c, "whole", "verif"), Ok("lasting".into()));
    assert!(seen.lock().unwrap()[0].contains("code_verifier=verif"));
    assert!(matches!(exchange(&c, "partial", "verif"), Err(Failure::Other(_))));
}

/// Two pages of steps, one night, one daily value; the SpO2 is refused.
fn day_of_data(line: &str) -> (u16, Value) {
    let kind = line.split("/v4/").nth(1).and_then(|rest| rest.split('/').next()).unwrap_or("token");
    match kind {
        "token" => (200, json!({ "access_token": "short" })),
        "steps" if line.contains("pageToken=p2") => {
            (200, json!({ "dataPoints": [walk("2026-01-06T08:00:00Z", "3600s", json!("300"))] }))
        }
        "steps" => (200, json!({ "dataPoints": [walk("2026-01-06T07:00:00Z", "3600s", json!("200"))], "nextPageToken": "p2" })),
        "sleep" => (200, json!({ "dataPoints": [night("2026-01-06T06:00:00Z", "420", json!({ "mainSleep": true }))] })),
        "daily-oxygen-saturation" => (403, json!({ "error": { "code": 403, "status": "PERMISSION_DENIED", "message": "private text" } })),
        _ => (200, json!({})),
    }
}

#[test]
fn a_run_stores_a_separate_source_and_keeps_the_token_secret() {
    let (_dir, app) = instance();
    let apple = json!({ "space": "docs", "source": "apple-sante", "records": [
        { "kind": "vitals_day", "id": "2026-01-06", "data": { "steps": 900 } }] });
    crate::health::call(&app, &arcula_core::KeyAuth::local("alice"), "health_ingest", &apple).unwrap();
    connect(&app, "alice", "lasting").unwrap();
    let stored = app.store.read().setting(SETTING).unwrap().unwrap();
    assert!(!stored.contains("lasting"), "the token is stored encrypted");

    let (address, seen) = google(|line, _| day_of_data(line));
    let c = client(&address);
    sync(&app, &c, NOON);
    let state = state_of(&app, "alice", true);
    assert_eq!((&state["connected"], &state["last_success"]), (&json!(true), &json!(NOON)));
    assert_eq!(load(&app).unwrap().last_error, "daily-oxygen-saturation : HTTP 403 PERMISSION_DENIED");
    assert_eq!(state["last_error"], "La dernière lecture Google a échoué ou est incomplète");
    assert!(state.get("refresh").is_none() && !state.to_string().contains("lasting"));
    let requests = seen.lock().unwrap().clone();
    assert!(requests.iter().filter(|line| line.contains(":reconcile")).all(|line| line.contains("google-wearables")));

    let auth = arcula_core::KeyAuth::local("alice");
    let day = crate::health::statuses::call(&app, &auth, "health_day", &json!({ "space": "docs", "date": "2026-01-06" })).unwrap();
    let text = day.to_string();
    // The steps of the watch stay, never added to the 500 of the other source; the night is new.
    assert!(text.contains("900") && !text.contains("1400"), "{text}");
    assert!(text.contains("google-health"), "{text}");

    sync(&app, &c, NOON + SYNC_EVERY);
    let replay = crate::health::statuses::call(&app, &auth, "health_day", &json!({ "space": "docs", "date": "2026-01-06" })).unwrap();
    assert_eq!(replay, day, "replaying both pages leaves the same composed day");

    let link = load(&app).unwrap();
    assert_eq!(link.last_complete, 0, "a refused type is asked again from the same day");
    assert_eq!(first_day(&link, 1_000), 1_000 - FIRST_DAYS);
}

#[test]
fn an_ended_authorization_stops_the_reading_and_asks_to_reconnect() {
    let (_dir, app) = instance();
    connect(&app, "alice", "lasting").unwrap();
    let (address, seen) = google(|_, _| (400, json!({ "error": "invalid_grant" })));
    let c = client(&address);
    sync(&app, &c, NOON);
    sync(&app, &c, NOON + SYNC_EVERY);
    assert_eq!(seen.lock().unwrap().len(), 1, "no new try before a new consent");
    let state = state_of(&app, "alice", true);
    assert_eq!((&state["connected"], &state["reconnect"], &state["last_success"]), (&json!(false), &json!(true), &Value::Null));
    connect(&app, "alice", "new").unwrap();
    assert_eq!(state_of(&app, "alice", true)["connected"], true);
}

#[test]
fn a_failure_of_google_is_not_an_ended_authorization() {
    let (_dir, app) = instance();
    connect(&app, "alice", "lasting").unwrap();
    let (address, _) = google(|line, _| {
        if line.contains("/token") { (200, json!({ "access_token": "short" })) } else { (503, json!({})) }
    });
    sync(&app, &client(&address), NOON);
    let state = state_of(&app, "alice", true);
    assert_eq!((&state["connected"], &state["last_success"]), (&json!(true), &Value::Null));
    assert_eq!(load(&app).unwrap().last_error, "pas : HTTP 503");
}

#[test]
fn a_run_never_brings_back_a_removed_connection() {
    let (_dir, app) = instance();
    connect(&app, "alice", "lasting").unwrap();
    let link = load(&app).unwrap();
    save(&app, None).unwrap();
    assert!(connection_unchanged(&app, &link).is_err());
    update(&app, &link.refresh, |link| link.last_success = NOON);
    assert!(load(&app).is_none());
    assert_eq!(state_of(&app, "alice", false)["connected"], false);
}

#[test]
fn an_answer_is_accepted_once_for_the_same_browser_and_account() {
    let put = |state: &str, expires: i64| {
        let entry = Pending { account: "alice".into(), verifier: "v".into(), expires };
        pending().lock().unwrap().insert(state.into(), entry);
    };
    let cookie = |state: &str| {
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, format!("a=b; {STATE_COOKIE}={state}").parse().unwrap());
        headers
    };
    let later = arcula_core::now() + 60;
    put("one", later);
    assert!(claim(&HeaderMap::new(), "one", "alice").is_none());
    assert!(claim(&cookie("other"), "one", "alice").is_none());
    assert!(claim(&cookie("one"), "one", "alice").is_some());
    assert!(claim(&cookie("one"), "one", "alice").is_none(), "single use");
    put("two", later);
    assert!(claim(&cookie("two"), "two", "bob").is_none());
    put("three", 1);
    assert!(claim(&cookie("three"), "three", "alice").is_none());
    assert!(claim(&cookie(""), "", "alice").is_none());
}

#[tokio::test]
async fn sources_requires_loculus_and_actions_require_csrf() {
    use tower::ServiceExt;
    use http_body_util::BodyExt;

    let (_dir, app) = instance();
    let (local, loculus, other) = {
        let store = app.store.lock().unwrap();
        store.create_account("bob", None).unwrap();
        (
            store.create_session("alice", 600).unwrap(),
            store.create_loculus_session("alice", 600).unwrap(),
            store.create_loculus_session("bob", 600).unwrap(),
        )
    };
    let router = crate::router_with_app(app.clone());
    let ask = |method: &str, path: &str, session: &str, data: &'static str| {
        let request = axum::http::Request::builder()
            .method(method)
            .uri(path)
            .header("cookie", format!("arcula_session={session}; arcula_csrf=csrf-test"))
            .header("content-type", "application/x-www-form-urlencoded");
        router.clone().oneshot(request.body(axum::body::Body::from(data)).unwrap())
    };
    for session in ["", &local, &other] {
        assert!(!ask("GET", "/sources", session, "").await.unwrap().status().is_success());
        assert!(!ask("GET", "/sources/google-health/status", session, "").await.unwrap().status().is_success());
        for path in ["start", "disconnect"] {
            assert!(!ask("POST", &format!("/sources/google-health/{path}"), session, "csrf=csrf-test")
                .await.unwrap().status().is_success());
        }
    }
    let linked = ask("GET", "/connexions", &loculus, "").await.unwrap().into_body().collect().await.unwrap().to_bytes();
    assert!(String::from_utf8_lossy(&linked).contains("href=\"/sources\""));

    let inputs = json!({"space":"docs","source":"apple-sante","records":[
        {"kind":"vitals_day","id":"2026-01-06","data":{"steps":900}}
    ]});
    let auth = arcula_core::KeyAuth::local("alice");
    crate::health::call(&app, &auth, "health_ingest", &inputs).unwrap();
    let response = ask("GET", "/sources", &loculus, "").await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let html = response.into_body().collect().await.unwrap().to_bytes();
    let html = String::from_utf8_lossy(&html);
    assert!(html.contains("Apple Santé") && html.contains("Envoi reçu") && html.contains("Kalios"));
    assert!(html.contains("État inconnu") && !html.contains("Open Wearables"));

    let mut headers = HeaderMap::new();
    headers.insert(header::COOKIE, format!("arcula_session={loculus}; arcula_csrf=csrf-test").parse().unwrap());
    let (address, _) = google(|_, _| (200, json!({"refresh_token": "simulated", "scope": SCOPES.join(" ")})));
    let config = client(&address);
    let response = start_with_config(&app, &headers, "csrf-test", Some(&config));
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(response.headers()[header::LOCATION].to_str().unwrap().contains("code_challenge_method=S256"));
    assert_eq!(start_with_config(&app, &headers, "wrong", Some(&config)).status(), StatusCode::FORBIDDEN);
    assert_eq!(start_with_config(&app, &headers, "csrf-test", None).status(), StatusCode::NOT_FOUND);

    connect(&app, "alice", "simulated").unwrap();
    let refresh = load(&app).unwrap().refresh;
    update(&app, &refresh, |link| {
        link.last_success = NOON;
        link.last_error = "private-error-text".into();
    });
    let google_input = json!({"space":"docs","source":"google-health","records":[
        {"kind":"vitals_day","id":"2026-01-06","data":{"sleep_total_h":7}}
    ]});
    crate::health::call(&app, &auth, "health_ingest", &google_input).unwrap();
    let page = ask("GET", "/sources", &loculus, "").await.unwrap().into_body().collect().await.unwrap().to_bytes();
    let page = String::from_utf8_lossy(&page);
    assert!(page.contains("La dernière lecture Google a échoué ou est incomplète"));
    assert!(!page.contains("private-error-text") && !page.contains("simulated"));

    let denied = ask("POST", "/sources/google-health/disconnect", &loculus, "csrf=wrong").await.unwrap();
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    assert!(load(&app).is_some());
    let removed = ask("POST", "/sources/google-health/disconnect", &loculus, "csrf=csrf-test").await.unwrap();
    assert_eq!(removed.status(), StatusCode::OK);
    assert!(load(&app).is_none());
    assert_eq!(state_of(&app, "alice", false)["last_success"], NOON);
    let day = crate::health::statuses::call(&app, &auth, "health_day", &json!({"space":"docs", "date":"2026-01-06"})).unwrap();
    assert!(day.to_string().contains("google-health"));
    assert!(day.to_string().contains("900"));
}
