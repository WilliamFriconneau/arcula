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
            let answer = if answer.is_null() { String::new() } else { answer.to_string() };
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

fn grant(subject: &str, refresh: &str) -> Grant {
    Grant {
        subject_hash: base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(subject)),
        refresh: refresh.to_owned(),
    }
}

fn link_account(app: &App, subject: &str, refresh: &str) -> Result<(), Failure> {
    let revision = stored_link(app).map_or_else(String::new, |link| link.revision);
    connect(app, "alice", &revision, grant(subject, refresh))
}

fn id_token(nonce: &str, audience: &str, subject: &str, access: &str) -> String {
    let encoder = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let claims = json!({
        "iss": "https://accounts.google.com", "aud": audience,
        "iat": arcula_core::now(), "exp": arcula_core::now() + 300,
        "nonce": nonce, "sub": subject,
        "at_hash": encoder.encode(&Sha256::digest(access)[..16]),
    });
    format!("header.{}.signature", encoder.encode(claims.to_string()))
}

fn walk(start: &str, offset: &str, count: Value) -> Value {
    let end = chrono::DateTime::parse_from_rfc3339(start).map_or_else(
        |_| "invalid".to_owned(),
        |date| (date + chrono::TimeDelta::minutes(1)).to_rfc3339(),
    );
    json!({ "steps": {
        "interval": {"startTime":start,"endTime":end,"startUtcOffset":offset,"endUtcOffset":offset},
        "count": count,
    } })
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
    let url = authorize_url(&client("http://127.0.0.1:1"), "abc", "xyz", "nonce-test");
    assert!(url.contains("access_type=offline") && url.contains("prompt=consent") && url.contains("code_challenge=xyz"));
    assert!(url.contains("redirect_uri=https%3A%2F%2Fmemory.example%2Fsources%2Fgoogle-health%2Fcallback"));
    assert_eq!(url.matches(".readonly").count(), 3);
    assert!(url.contains("scope=openid%20email%20") && url.contains("nonce=nonce-test"));
    assert!(!url.contains("profile"));
    assert!(!url.contains("hush"));
}

#[test]
fn a_code_gives_a_lasting_token_only_with_verified_identity_and_three_rights() {
    let (address, seen) = google(|_, body| {
        let scope = if body.contains("code=partial") { SCOPES[0].to_owned() } else { SCOPES.join(" ") };
        let audience = if body.contains("code=wrong-audience") { "elsewhere" } else { "client" };
        let token = id_token("nonce-test", audience, "subject-a", "access");
        (200, json!({ "access_token": "access", "refresh_token": "lasting", "scope": scope, "id_token": token }))
    });
    let c = client(&address);
    let linked = exchange(&c, "whole", "verif", "nonce-test").unwrap();
    assert!(linked == grant("subject-a", "lasting"));
    assert!(seen.lock().unwrap()[0].contains("code_verifier=verif"));
    for (code, nonce) in [("partial", "nonce-test"), ("wrong-audience", "nonce-test"), ("whole", "wrong-nonce")] {
        assert!(exchange(&c, code, "verif", nonce).is_err());
    }
}

#[test]
fn the_same_google_account_can_reconnect_but_a_different_one_cannot() {
    let (_dir, app) = instance();
    let (address, seen) = google(|_, _| (200, Value::Null));
    let c = client(&address);
    link_account(&app, "subject-a", "initial-token").unwrap();
    let before = load(&app).unwrap();
    update(&app, &before.refresh, |link| {
        link.last_complete = NOON;
        link.last_success = NOON;
    }).unwrap();
    assert_eq!(link_account(&app, "subject-b", "other-token"), Err(Failure::WrongAccount));
    assert_eq!(load(&app).unwrap().refresh, before.refresh);
    let history = json!({"space":"docs","source":SOURCE,"records":[
        {"kind":"vitals_day","id":"2026-01-06","data":{"steps":500}}
    ]});
    let auth = arcula_core::KeyAuth::local("alice");
    crate::health::call(&app, &auth, "health_ingest", &history).unwrap();
    assert_eq!(disconnect_link(&app, "alice", Some(&c)), Ok(true));
    assert!(seen.lock().unwrap()[0].contains("token=initial-token"));
    assert!(!state_of(&app, "alice", true)["revoke_unconfirmed"].as_bool().unwrap());
    assert_eq!(link_account(&app, "subject-b", "other-token"), Err(Failure::WrongAccount));
    assert!(connect(&app, "alice", &before.revision, grant("subject-a", "stale")).is_err());
    assert!(load(&app).is_none());
    link_account(&app, "subject-a", "new-token").unwrap();
    let after = load(&app).unwrap();
    assert_eq!(after.last_success, NOON);
    assert_eq!(after.last_complete, NOON);
    let day = crate::health::statuses::call(&app, &auth, "health_day", &json!({"space":"docs","date":"2026-01-06"})).unwrap();
    assert!(day.to_string().contains("500") && day.to_string().contains(SOURCE));
}

#[test]
fn a_legacy_link_without_identity_is_not_silently_rebound() {
    let (_dir, app) = instance();
    let link = Link { account: "alice".into(), refresh: "legacy".into(), ..Link::default() };
    write_link(&app.store.lock().unwrap(), &link).unwrap();
    assert!(!due(&link, NOON));
    assert_eq!(link_account(&app, "subject-a", "new-token"), Err(Failure::UnboundHistory));
    assert_eq!(load(&app).unwrap().refresh, "legacy");
}

#[test]
fn refresh_rotation_is_durable_before_the_next_request() {
    let (_dir, app) = instance();
    link_account(&app, "subject-a", "old").unwrap();
    let (address, seen) = google(|_, body| {
        if body.contains("refresh_token=old") {
            (200, json!({"access_token":"access", "refresh_token":"rotated"}))
        } else {
            (200, json!({"access_token":"access"}))
        }
    });
    let c = client(&address);
    let mut link = load(&app).unwrap();
    access_token(&app, &c, &mut link).unwrap();
    let mut reloaded = load(&app).unwrap();
    assert_eq!(reloaded.refresh, link.refresh);
    assert!(!reloaded.refresh.contains("rotated"));
    access_token(&app, &c, &mut reloaded).unwrap();
    assert!(seen.lock().unwrap()[1].contains("refresh_token=rotated"));
}

#[test]
fn failed_rotation_write_leaves_the_replacement_available_for_retry() {
    let (_dir, app) = instance();
    link_account(&app, "subject-a", "old").unwrap();
    let mut link = load(&app).unwrap();
    let written = serde_json::to_string(&link).unwrap();
    let mut rotation = Some(Rotation { previous: link.refresh.clone(), next: "sealed-replacement".into() });
    app.store.lock().unwrap().set_setting(SETTING, "{").unwrap();
    assert!(persist_rotation(&app, &mut link, &mut rotation).is_err());
    assert!(rotation.is_some());
    app.store.lock().unwrap().set_setting(SETTING, &written).unwrap();
    persist_rotation(&app, &mut link, &mut rotation).unwrap();
    assert_eq!(load(&app).unwrap().refresh, "sealed-replacement");
    assert!(rotation.is_none());
}

#[test]
fn a_failed_revocation_is_distinct_from_local_disconnection() {
    let (_dir, app) = instance();
    link_account(&app, "subject-a", "lasting").unwrap();
    let (address, seen) = google(|_, _| (503, json!({"error":"private_detail"})));
    let c = client(&address);
    assert_eq!(disconnect_link(&app, "alice", Some(&c)), Ok(false));
    assert_eq!(disconnect_link(&app, "alice", Some(&c)), Ok(false));
    assert_eq!(seen.lock().unwrap().len(), 1);
    let status = state_of(&app, "alice", true);
    assert_eq!(status["connected"], false);
    assert_eq!(status["revoke_unconfirmed"], true);
    assert_eq!(status["last_error"], "Retrait de l’autorisation chez Google non confirmé");
    assert!(!status.to_string().contains("private_detail"));
}

/// Two pages of steps, one night, one daily value; the SpO2 is refused.
fn day_of_data(line: &str) -> (u16, Value) {
    let kind = line.split("/v4/").nth(1).and_then(|rest| rest.split('/').next()).unwrap_or("token");
    match kind {
        "token" => (200, json!({ "access_token": "short" })),
        "steps" if line.contains(":dailyRollUp") => {
            (200, json!({"rollupDataPoints":[{"civilStartTime":{"date":{"year":2026,"month":1,"day":6}}, "steps":{"countSum":"505"}}]}))
        }
        "steps" if line.contains("pageToken=p2") => {
            (200, json!({"dataPoints": [
                walk("2026-01-06T07:00:00Z", "3600s", json!("200")),
                walk("2026-01-06T08:00:00Z", "3600s", json!("300"))
            ]}))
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
    link_account(&app, "subject-a", "lasting").unwrap();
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
    let mut measurements = Days::new();
    let reader = Reader { c: &c, agent: agent(), bearer: "Bearer simulated".into() };
    steps(&reader.points("steps", "steps", "", 25).unwrap(), &mut measurements);
    assert_eq!(measurements["2026-01-06"]["steps"], 500);
    step_totals(&reader.days("steps", &STEP_TOTAL, 20_459, 20_460).unwrap(), &mut measurements);
    assert_eq!(measurements["2026-01-06"]["steps"], 505);
    assert_eq!(measurements["2026-01-06"]["activity_steps_by_hour"], json!({"08":200,"09":300}));
    assert!(text.contains("google-health"), "{text}");

    sync(&app, &c, NOON + SYNC_EVERY);
    let replay = crate::health::statuses::call(&app, &auth, "health_day", &json!({ "space": "docs", "date": "2026-01-06" })).unwrap();
    assert_eq!(replay, day, "replaying both pages leaves the same composed day");

    let link = load(&app).unwrap();
    assert_eq!(link.last_complete, 0, "a refused type is asked again from the same day");
    assert_eq!(first_day(&link, 1_000), 1_000 - FIRST_DAYS);
}

#[test]
fn a_malformed_success_cannot_advance_the_catch_up_cursor() {
    let (_dir, app) = instance();
    link_account(&app, "subject-a", "lasting").unwrap();
    let (address, _) = google(|line, _| {
        if line.contains("/token") {
            (200, json!({"access_token":"short"}))
        } else if line.contains("/steps/") && line.contains(":reconcile") {
            (200, json!({"dataPoints": {"unexpected": true}}))
        } else {
            (200, json!({}))
        }
    });
    sync(&app, &client(&address), NOON);
    let link = load(&app).unwrap();
    assert_eq!(link.last_complete, 0);
    assert_eq!(link.last_error, "pas : page de résultats Google inexploitable");
}

#[test]
fn named_points_are_unique_and_conflicting_repeats_are_refused() {
    for second_count in [200, 201] {
        let (address, _) = google(move |line, _| {
            let next = line.contains("pageToken=p2");
            let mut point = walk("2026-01-06T07:00:00Z", "3600s", json!(if next { second_count } else { 200 }));
            point["dataPointName"] = json!("users/me/dataTypes/steps/dataPoints/example");
            let mut page = json!({"dataPoints":[point]});
            if !next {
                page["nextPageToken"] = json!("p2");
            }
            (200, page)
        });
        let config = client(&address);
        let reader = Reader {c: &config, agent: agent(), bearer: "Bearer simulated".into()};
        let result = reader.points("steps", "steps", "", 25);
        if second_count == 200 {
            assert_eq!(result.unwrap().len(), 1);
        } else {
            assert_eq!(result, Err(Failure::Other("points Google contradictoires".into())));
        }
    }
}

#[test]
fn an_ended_authorization_stops_the_reading_and_asks_to_reconnect() {
    let (_dir, app) = instance();
    link_account(&app, "subject-a", "lasting").unwrap();
    let (address, seen) = google(|_, _| (400, json!({ "error": "invalid_grant" })));
    let c = client(&address);
    sync(&app, &c, NOON);
    sync(&app, &c, NOON + SYNC_EVERY);
    assert_eq!(seen.lock().unwrap().len(), 1, "no new try before a new consent");
    let state = state_of(&app, "alice", true);
    assert_eq!((&state["connected"], &state["reconnect"], &state["last_success"]), (&json!(false), &json!(true), &Value::Null));
    link_account(&app, "subject-a", "new").unwrap();
    assert_eq!(state_of(&app, "alice", true)["connected"], true);
}

#[test]
fn a_failure_of_google_is_not_an_ended_authorization() {
    let (_dir, app) = instance();
    link_account(&app, "subject-a", "lasting").unwrap();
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
    link_account(&app, "subject-a", "lasting").unwrap();
    let link = load(&app).unwrap();
    clear_test_link(&app);
    assert!(connection_unchanged(&app, &link).is_err());
    assert!(update(&app, &link.refresh, |link| link.last_success = NOON).is_err());
    assert!(load(&app).is_none());
    assert_eq!(state_of(&app, "alice", false)["connected"], false);
}

#[test]
fn an_answer_is_accepted_once_for_the_same_browser_and_account() {
    let put = |state: &str, expires: i64| {
        let entry = Pending { account: "alice".into(), verifier: "v".into(), nonce: "n".into(), revision: String::new(), expires };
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

    link_account(&app, "subject-a", "simulated").unwrap();
    let refresh = load(&app).unwrap().refresh;
    update(&app, &refresh, |link| {
        link.last_success = NOON;
        link.last_error = "private-error-text".into();
    }).unwrap();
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
