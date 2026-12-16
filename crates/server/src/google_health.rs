// SPDX-License-Identifier: AGPL-3.0-only
//! Daily measures read from the Google Health API (v4), from server to server.
//!
//! Off unless the server holds an OAuth client (`ARCULA_GOOGLE_HEALTH_CLIENT_ID_FILE` and
//! `ARCULA_GOOGLE_HEALTH_CLIENT_SECRET_FILE`). The owner connects one Google account; the
//! refresh token is stored encrypted, like the provider keys. Every hour the last days are read
//! and stored through `health_ingest` under the source `google-health`: its own rows, never
//! added to those of another source.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use axum::{
    extract::{Form, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Redirect, Response},
    Json,
};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::civil;
use crate::loculus::encode;
use crate::site::{csrf_ok, escape, page};
use crate::App;

pub const SOURCE: &str = "google-health";
const SETTING: &str = "google_health";
const CALLBACK_PATH: &str = "/sources/google-health/callback";
const STATE_COOKIE: &str = "arcula_ghstate";

const SCOPES: [&str; 3] = [
    "https://www.googleapis.com/auth/googlehealth.activity_and_fitness.readonly",
    "https://www.googleapis.com/auth/googlehealth.health_metrics_and_measurements.readonly",
    "https://www.googleapis.com/auth/googlehealth.sleep.readonly",
];

/// The signed-in person, as Google names them in its paths.
const ME: &str = "users/me";
/// Only what a tracker measured: no manual entry, and nothing another app copied to Google.
const FAMILY: &str = "users/me/dataSourceFamilies/google-wearables";

const SYNC_EVERY: i64 = 3_600;
/// Days read again at each run: a tracker may send a day late.
const OVERLAP_DAYS: i64 = 2;
const FIRST_DAYS: i64 = 30;
const LONGEST_GAP_DAYS: i64 = 90;
/// The heart rate roll-up refuses a longer range.
const CHUNK_DAYS: i64 = 14;
/// Margin around the local days, in seconds: the widest UTC offset.
const OFFSET_MARGIN: i64 = 14 * 3_600;
const MAX_PAGES: usize = 50;

struct Cfg {
    authorize_url: String,
    token_url: String,
    revoke_url: String,
    api: String,
    client_id: String,
    client_secret: String,
    redirect_uri: String,
    space: String,
    /// Pause between two reads, under the per-user limit of an unverified client.
    pace: Duration,
}

fn cfg() -> Option<&'static Cfg> {
    static CFG: OnceLock<Option<Cfg>> = OnceLock::new();
    CFG.get_or_init(|| {
        let read = |var: &str| {
            let text = std::fs::read_to_string(std::env::var(var).ok()?).ok()?;
            Some(text.trim().to_owned()).filter(|text| !text.is_empty())
        };
        let public = std::env::var("ARCULA_PUBLIC_URL").ok()?;
        Some(Cfg {
            authorize_url: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token_url: "https://oauth2.googleapis.com/token".into(),
            revoke_url: "https://oauth2.googleapis.com/revoke".into(),
            api: format!("https://health.googleapis.com/v4/{ME}/dataTypes"),
            client_id: read("ARCULA_GOOGLE_HEALTH_CLIENT_ID_FILE")?,
            client_secret: read("ARCULA_GOOGLE_HEALTH_CLIENT_SECRET_FILE")?,
            redirect_uri: format!("{}{CALLBACK_PATH}", public.trim_end_matches('/')),
            space: std::env::var("ARCULA_GOOGLE_HEALTH_SPACE").unwrap_or_else(|_| "health".into()),
            pace: Duration::from_millis(450),
        })
    })
    .as_ref()
}

/// The connection, kept in one setting. `refresh` is encrypted and never leaves the server.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Link {
    account: String,
    refresh: String,
    connected_at: i64,
    last_try: i64,
    last_success: i64,
    /// The last run where every data type answered: the next one starts from there.
    last_complete: i64,
    last_error: String,
    reconnect: bool,
}

fn stored_link(app: &App) -> Option<Link> {
    let text = app.store.read().setting(SETTING).ok().flatten()?;
    serde_json::from_str(&text).ok()
}

fn load(app: &App) -> Option<Link> {
    stored_link(app).filter(|link| !link.refresh.is_empty())
}

fn save(app: &App, link: Option<&Link>) -> Result<(), String> {
    let text = match link {
        Some(link) => serde_json::to_string(link).map_err(|error| error.to_string())?,
        None => String::new(),
    };
    let store = app.store.lock().map_err(|_| "base indisponible")?;
    store.set_setting(SETTING, &text).map_err(|error| error.to_string())
}

// Order connection changes and deposits without holding a lock during Google requests.
static LINK_CHANGE: Mutex<()> = Mutex::new(());

fn connection_unchanged(app: &App, link: &Link) -> Result<(), Failure> {
    if load(app).is_some_and(|stored| stored.refresh == link.refresh) {
        Ok(())
    } else {
        Err(Failure::Other("connexion modifiée pendant la lecture".into()))
    }
}

/// Change the stored connection, unless it was removed or replaced since `refresh` was read.
fn update(app: &App, refresh: &str, change: impl FnOnce(&mut Link)) {
    let Ok(store) = app.store.lock() else { return };
    let stored = store.setting(SETTING).ok().flatten().and_then(|text| serde_json::from_str::<Link>(&text).ok());
    let Some(mut link) = stored.filter(|link| link.refresh == refresh) else { return };
    change(&mut link);
    if let Ok(text) = serde_json::to_string(&link) {
        let _ = store.set_setting(SETTING, &text);
    }
}

// --- Google -----------------------------------------------------------------------------------

#[derive(Debug, PartialEq)]
enum Failure {
    /// The authorization ended: only the person can give it again.
    Reconnect,
    Other(String),
}

impl Failure {
    fn text(&self) -> String {
        match self {
            Failure::Reconnect => "autorisation Google expirée ou retirée".into(),
            Failure::Other(text) => text.clone(),
        }
    }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .http_status_as_error(false)
        .build()
        .into()
}

type Answer = Result<ureq::http::Response<ureq::Body>, ureq::Error>;

/// The JSON body of a success. A failure keeps the status and the error code, never the message.
fn read_answer(answer: Answer) -> Result<Value, Failure> {
    let mut answer = answer.map_err(|_| Failure::Other("Google injoignable".into()))?;
    let status = answer.status().as_u16();
    let body = answer.body_mut().with_config().limit(32 * 1024 * 1024).read_json::<Value>();
    if status == 200 {
        return body.map_err(|_| Failure::Other("réponse de Google illisible".into()));
    }
    let body = body.unwrap_or_default();
    let error = &body["error"];
    let reason = error["details"].as_array().into_iter().flatten().find_map(|detail| detail["reason"].as_str());
    let code = error.as_str().or(reason).or_else(|| error["status"].as_str()).unwrap_or("");
    if code == "invalid_grant" {
        return Err(Failure::Reconnect);
    }
    let detail = match code {
        "PERMISSION_DENIED" => " PERMISSION_DENIED",
        "RESOURCE_EXHAUSTED" => " RESOURCE_EXHAUSTED",
        "UNAUTHENTICATED" => " UNAUTHENTICATED",
        _ => "",
    };
    Err(Failure::Other(format!("HTTP {status}{detail}")))
}

fn authorize_url(c: &Cfg, state: &str, challenge: &str) -> String {
    format!(
        "{}?client_id={}&redirect_uri={}&response_type=code&scope={}&access_type=offline&prompt=consent&state={state}&code_challenge={challenge}&code_challenge_method=S256",
        c.authorize_url,
        encode(&c.client_id),
        encode(&c.redirect_uri),
        encode(&SCOPES.join(" ")),
    )
}

/// The refresh token given for an authorization code; the three rights must have been granted.
fn exchange(c: &Cfg, code: &str, verifier: &str) -> Result<String, Failure> {
    let body = read_answer(agent().post(&c.token_url).send_form([
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", c.redirect_uri.as_str()),
        ("client_id", c.client_id.as_str()),
        ("client_secret", c.client_secret.as_str()),
        ("code_verifier", verifier),
    ]))?;
    let granted: Vec<&str> = body["scope"].as_str().unwrap_or("").split_whitespace().collect();
    if SCOPES.iter().any(|scope| !granted.contains(scope)) {
        return Err(Failure::Other("les trois droits de lecture demandés n'ont pas tous été acceptés".into()));
    }
    body["refresh_token"]
        .as_str()
        .filter(|token| !token.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| Failure::Other("Google n'a pas donné de jeton durable".into()))
}

/// A fresh access token, and the new refresh token when Google replaces it.
fn renew(c: &Cfg, refresh: &str) -> Result<(String, Option<String>), Failure> {
    let body = read_answer(agent().post(&c.token_url).send_form([
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh),
        ("client_id", c.client_id.as_str()),
        ("client_secret", c.client_secret.as_str()),
    ]))?;
    let access = body["access_token"].as_str().ok_or_else(|| Failure::Other("jeton absent".into()))?;
    let next = body["refresh_token"].as_str().filter(|token| !token.is_empty() && *token != refresh);
    Ok((access.to_owned(), next.map(str::to_owned)))
}

struct Reader<'a> {
    c: &'a Cfg,
    agent: ureq::Agent,
    bearer: String,
}

impl Reader<'_> {
    fn points(&self, kind: &str, filter: &str, size: usize) -> Result<Vec<Value>, Failure> {
        let base = format!(
            "{}/{kind}/dataPoints:reconcile?pageSize={size}&dataSourceFamily={}&filter={}",
            self.c.api,
            encode(FAMILY),
            encode(filter),
        );
        self.pages("dataPoints", |token| {
            let url = if token.is_empty() { base.clone() } else { format!("{base}&pageToken={}", encode(token)) };
            self.agent.get(&url).header("Authorization", &self.bearer).call()
        })
    }

    /// One total per civil day of `from..to` (day numbers, `to` excluded).
    fn days(&self, kind: &str, from: i64, to: i64) -> Result<Vec<Value>, Failure> {
        let date = |days: i64| {
            let (year, month, day) = civil::civil_from_days(days);
            json!({ "date": { "year": year, "month": month, "day": day } })
        };
        let url = format!("{}/{kind}/dataPoints:dailyRollUp", self.c.api);
        self.pages("rollupDataPoints", |token| {
            let mut body = json!({
                "range": { "start": date(from), "end": date(to) },
                "windowSizeDays": 1,
                "dataSourceFamily": FAMILY,
            });
            if !token.is_empty() {
                body["pageToken"] = token.into();
            }
            self.agent.post(&url).header("Authorization", &self.bearer).send_json(body)
        })
    }

    fn pages(&self, list: &str, fetch: impl Fn(&str) -> Answer) -> Result<Vec<Value>, Failure> {
        let mut all = Vec::new();
        let mut token = String::new();
        for _ in 0..MAX_PAGES {
            std::thread::sleep(self.c.pace);
            let mut body = read_answer(fetch(&token))?;
            if let Value::Array(points) = body[list].take() {
                all.extend(points);
            }
            let next = body["nextPageToken"].as_str().unwrap_or("").to_owned();
            if next.is_empty() {
                return Ok(all);
            }
            if next == token {
                break;
            }
            token = next;
        }
        Err(Failure::Other("trop de pages".into()))
    }
}

// --- Mapping, pure ----------------------------------------------------------------------------

/// The raw keys of `vitals_day`, per local day.
type Days = BTreeMap<String, Map<String, Value>>;

/// A number that Google writes as a number or as text.
fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.parse().ok()).filter(|number| number.is_finite())
}

fn rounded(value: f64) -> Value {
    json!((value * 100.0).round() / 100.0)
}

fn seconds(value: &Value) -> Option<i64> {
    let text = value.as_str()?.strip_suffix('s')?;
    text.split('.').next()?.parse().ok()
}

/// The local time of an instant, in seconds since 1970 on the wall clock of the person.
fn local(interval: &Value, at: &str, offset: &str) -> Option<i64> {
    let instant = chrono::DateTime::parse_from_rfc3339(interval[at].as_str()?).ok()?.timestamp();
    Some(instant + seconds(&interval[offset])?)
}

fn day_of(local: i64) -> String {
    civil::format_date(local.div_euclid(86_400))
}

fn hour_of(local: i64) -> Value {
    rounded(local.rem_euclid(86_400) as f64 / 3_600.0)
}

fn civil_day(date: &Value) -> Option<String> {
    let text = format!("{:04}-{:02}-{:02}", date["year"].as_i64()?, date["month"].as_i64()?, date["day"].as_i64()?);
    civil::parse_date(&text).map(|_| text)
}

/// Steps of the day and of each local hour. An hour without any reading is left out: it is
/// unknown, not still.
fn steps(points: &[Value], days: &mut Days) {
    let mut hours: BTreeMap<String, BTreeMap<String, f64>> = BTreeMap::new();
    for point in points {
        let steps = &point["steps"];
        let Some(start) = local(&steps["interval"], "startTime", "startUtcOffset") else { continue };
        let count = if steps["count"].is_null() { 0.0 } else { number(&steps["count"]).unwrap_or(0.0) };
        let hour = format!("{:02}", start.rem_euclid(86_400) / 3_600);
        *hours.entry(day_of(start)).or_default().entry(hour).or_default() += count.max(0.0);
    }
    for (day, hours) in hours {
        let total: f64 = hours.values().sum();
        let hours: Map<String, Value> =
            hours.into_iter().map(|(hour, count)| (hour, json!(count.round() as i64))).collect();
        let row = days.entry(day).or_default();
        row.insert("steps".into(), json!(total.round() as i64));
        row.insert("activity_steps_by_hour".into(), Value::Object(hours));
    }
}

/// The main sleep that ends on each day: the one Google marks, else the longest. Naps are left out.
fn sleep(points: &[Value], days: &mut Days) {
    let mut nights: BTreeMap<String, (bool, f64, Map<String, Value>)> = BTreeMap::new();
    for point in points {
        let sleep = &point["sleep"];
        let (meta, summary) = (&sleep["metadata"], &sleep["summary"]);
        let start = local(&sleep["interval"], "startTime", "startUtcOffset");
        let end = local(&sleep["interval"], "endTime", "endUtcOffset");
        let (Some(start), Some(end), Some(asleep)) = (start, end, number(&summary["minutesAsleep"])) else { continue };
        if meta["nap"] == true || asleep <= 0.0 {
            continue;
        }
        let mut night = Map::new();
        night.insert("sleep_total_h".into(), rounded(asleep / 60.0));
        night.insert("sleep_start_local_h".into(), hour_of(start));
        night.insert("sleep_end_local_h".into(), hour_of(end));
        if let Some(awake) = number(&summary["minutesAwake"]) {
            night.insert("sleep_awake_h".into(), rounded(awake / 60.0));
        }
        if meta["processed"] != false {
            for stage in summary["stagesSummary"].as_array().into_iter().flatten() {
                let key = match stage["type"].as_str() {
                    Some("DEEP") => "sleep_deep_h",
                    Some("REM") => "sleep_rem_h",
                    Some("LIGHT") => "sleep_core_h",
                    _ => continue,
                };
                if let Some(minutes) = number(&stage["minutes"]) {
                    night.insert(key.into(), rounded(minutes / 60.0));
                }
            }
        }
        let main = meta["mainSleep"] == true;
        let best = nights.get(&day_of(end)).is_none_or(|(kept, length, _)| (main, asleep) > (*kept, *length));
        if best {
            nights.insert(day_of(end), (main, asleep, night));
        }
    }
    for (day, (_, _, night)) in nights {
        days.entry(day).or_default().extend(night);
    }
}

/// Measures Google computes once a day: data type, its JSON key, the value, the raw key here.
const DAILY: [(&str, &str, &str, &str); 4] = [
    ("daily-resting-heart-rate", "dailyRestingHeartRate", "beatsPerMinute", "resting_heart_rate_bpm"),
    ("daily-oxygen-saturation", "dailyOxygenSaturation", "averagePercentage", "spo2_pct"),
    ("daily-respiratory-rate", "dailyRespiratoryRate", "breathsPerMinute", "respiratory_rate_per_min"),
    // An RMSSD: never written in the SDNN column.
    (
        "daily-heart-rate-variability",
        "dailyHeartRateVariability",
        "averageHeartRateVariabilityMilliseconds",
        "heart_rate_variability_rmssd_avg",
    ),
];

fn daily(points: &[Value], object: &str, field: &str, key: &str, days: &mut Days) {
    for point in points {
        let value = number(&point[object][field]).filter(|value| *value > 0.0);
        if let (Some(day), Some(value)) = (civil_day(&point[object]["date"]), value) {
            days.entry(day).or_default().insert(key.into(), rounded(value));
        }
    }
}

/// Totals of a civil day: JSON key, field, raw key here, divisor. A zero is a day without data.
type Total = (&'static str, &'static str, &'static str, f64);
const HEART_RATE: [Total; 3] = [
    ("heartRate", "beatsPerMinuteAvg", "heart_rate", 1.0),
    ("heartRate", "beatsPerMinuteMin", "heart_rate_min", 1.0),
    ("heartRate", "beatsPerMinuteMax", "heart_rate_max", 1.0),
];
const DISTANCE: [Total; 1] = [("distance", "millimetersSum", "distance_walking_running", 1_000_000.0)];

fn totals(points: &[Value], wanted: &[Total], days: &mut Days) {
    for point in points {
        let Some(day) = civil_day(&point["civilStartTime"]["date"]) else { continue };
        for (object, field, key, divisor) in wanted {
            if let Some(value) = number(&point[*object][*field]).filter(|value| *value > 0.0) {
                days.entry(day.clone()).or_default().insert((*key).into(), rounded(value / divisor));
            }
        }
    }
}

// --- One run ----------------------------------------------------------------------------------

/// Read `from..to` (day numbers, `to` excluded). One refused data type does not hide the others:
/// its name and error come back beside the days.
fn read_days(reader: &Reader, from: i64, to: i64) -> Result<(Days, Vec<String>), Failure> {
    let mut days = Days::new();
    let mut errors = Vec::new();
    let mut keep = |name: &str, read: Result<Vec<Value>, Failure>| match read {
        Ok(points) => Ok(points),
        Err(Failure::Reconnect) => Err(Failure::Reconnect),
        Err(error) => {
            errors.push(format!("{name} : {}", error.text()));
            Ok(Vec::new())
        }
    };
    let instant = |at: i64| {
        let (day, time) = (at.div_euclid(86_400), at.rem_euclid(86_400));
        format!("{}T{:02}:{:02}:{:02}Z", civil::format_date(day), time / 3_600, time % 3_600 / 60, time % 60)
    };
    let (low, high) = (instant(from * 86_400 - OFFSET_MARGIN), instant(to * 86_400 + OFFSET_MARGIN));
    let between = |member: &str, low: &str, high: &str| format!("{member} >= \"{low}\" AND {member} < \"{high}\"");

    let points = keep("pas", reader.points("steps", &between("steps.interval.start_time", &low, &high), 10_000))?;
    steps(&points, &mut days);
    let points = keep("sommeil", reader.points("sleep", &between("sleep.interval.end_time", &low, &high), 25))?;
    sleep(&points, &mut days);
    let (first, last) = (civil::format_date(from), civil::format_date(to));
    for (kind, object, field, key) in DAILY {
        let filter = between(&format!("{}.date", kind.replace('-', "_")), &first, &last);
        let points = keep(kind, reader.points(kind, &filter, 1_000))?;
        daily(&points, object, field, key, &mut days);
    }
    let points = keep("heart-rate", reader.days("heart-rate", from, to))?;
    totals(&points, &HEART_RATE, &mut days);
    let points = keep("distance", reader.days("distance", from, to))?;
    totals(&points, &DISTANCE, &mut days);

    if errors.len() == DAILY.len() + 4 {
        return Err(Failure::Other(errors.swap_remove(0)));
    }
    // The margin reads parts of the days around the range: a partial total is never stored.
    days.retain(|day, _| *day >= first && *day < last);
    Ok((days, errors))
}

fn first_day(link: &Link, today: i64) -> i64 {
    if link.last_complete == 0 {
        return today - FIRST_DAYS;
    }
    (civil::paris_today(link.last_complete) - OVERLAP_DAYS).clamp(today - LONGEST_GAP_DAYS, today)
}

/// Read and store the missing days. Returns the number of days stored, and the types that failed.
fn run(app: &App, c: &Cfg, link: &mut Link, now: i64) -> Result<(usize, Vec<String>), Failure> {
    let base = crate::providers::base_dir(&app.db_path);
    let refresh = crate::providers::decrypt(&base, &link.refresh)
        .ok_or_else(|| Failure::Other("jeton illisible : reconnectez la source".into()))?;
    let (access, replaced) = renew(c, &refresh)?;
    if let Some(next) = replaced {
        let sealed = crate::providers::encrypt_checked(&base, &next).map_err(Failure::Other)?;
        update(app, &link.refresh, |stored| stored.refresh = sealed.clone());
        link.refresh = sealed;
    }
    let reader = Reader { c, agent: agent(), bearer: format!("Bearer {access}") };
    let mut auth = arcula_core::KeyAuth::local(&link.account);
    auth.name = SOURCE.into();
    let end = civil::paris_today(now) + 1;
    let mut from = first_day(link, end - 1);
    let (mut stored, mut errors) = (0, Vec::new());
    while from < end {
        connection_unchanged(app, link)?;
        let to = (from + CHUNK_DAYS).min(end);
        let (days, failed) = read_days(&reader, from, to)?;
        errors.extend(failed);
        if !days.is_empty() {
            let records: Vec<Value> =
                days.into_iter().map(|(day, data)| json!({ "kind": "vitals_day", "id": day, "data": data })).collect();
            stored += records.len();
            let args = json!({ "space": c.space, "source": SOURCE, "records": records });
            let _guard = LINK_CHANGE.lock().unwrap_or_else(|error| error.into_inner());
            connection_unchanged(app, link)?;
            let answer = crate::health::call(app, &auth, "health_ingest", &args)
                .map_err(|(code, _)| Failure::Other(format!("dépôt refusé ({code})")))?;
            if answer["errors_total"].as_u64().unwrap_or(0) > 0 {
                errors.push("dépôt : relevé refusé".into());
            }
        }
        from = to;
    }
    errors.sort();
    errors.dedup();
    Ok((stored, errors))
}

fn due(link: &Link, now: i64) -> bool {
    !link.reconnect && now - link.last_try >= SYNC_EVERY
}

/// One run at a time: a second caller waits, then finds nothing due.
fn sync(app: &App, c: &Cfg, now: i64) {
    static ONE: Mutex<()> = Mutex::new(());
    let _alone = ONE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(mut link) = load(app).filter(|link| due(link, now)) else { return };
    let outcome = run(app, c, &mut link, now);
    let line = match &outcome {
        Ok((days, errors)) if errors.is_empty() => format!("{days} jours lus"),
        Ok((days, errors)) => format!("{days} jours lus, en partie : {}", errors.join(" ; ")),
        Err(error) => error.text(),
    };
    eprintln!("google-health: {line}");
    update(app, &link.refresh, |stored| {
        stored.last_try = now;
        match outcome {
            Ok((_, errors)) => {
                stored.last_success = now;
                if errors.is_empty() {
                    stored.last_complete = now;
                }
                stored.last_error = errors.join(" ; ");
            }
            Err(error) => {
                stored.reconnect = error == Failure::Reconnect;
                stored.last_error = error.text();
            }
        }
    });
}

/// Called every minute; reads once an hour, and only when a Google account is connected.
pub fn tick(app: &App) {
    let Some(c) = cfg() else { return };
    let now = arcula_core::now();
    if load(app).is_some_and(|link| due(&link, now)) {
        sync(app, c, now);
    }
}

// --- Pages ------------------------------------------------------------------------------------

struct Pending {
    account: String,
    verifier: String,
    expires: i64,
}

fn pending() -> &'static Mutex<HashMap<String, Pending>> {
    static PENDING: OnceLock<Mutex<HashMap<String, Pending>>> = OnceLock::new();
    PENDING.get_or_init(|| Mutex::new(HashMap::new()))
}

fn random() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

fn message(status: StatusCode, text: &str) -> Response {
    let body = format!("<h1>Google Health</h1><p>{}</p><p><a href=\"/sources\">Retour aux sources</a></p>", escape(text));
    (status, page("Google Health", &body)).into_response()
}

fn enabled() -> Result<&'static Cfg, Response> {
    cfg().ok_or_else(|| message(StatusCode::NOT_FOUND, "Google Health n'est pas configuré sur ce serveur."))
}

pub async fn start(State(app): State<App>, headers: HeaderMap, Form(form): Form<SourceForm>) -> Response {
    start_with_config(&app, &headers, &form.csrf, cfg())
}

fn start_with_config(app: &App, headers: &HeaderMap, csrf: &str, config: Option<&Cfg>) -> Response {
    let account = match crate::sources::owner(app, headers) {
        Ok(account) => account,
        Err(response) => return response,
    };
    if !csrf_ok(headers, csrf) {
        return message(StatusCode::FORBIDDEN, "Session expirée. Rechargez la page Sources.");
    }
    let Some(c) = config else {
        return message(StatusCode::NOT_FOUND, "Google Health n'est pas configuré sur ce serveur.");
    };
    let (state, verifier) = (random(), random());
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    {
        let mut waiting = pending().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let now = arcula_core::now();
        waiting.retain(|_, entry| entry.expires > now);
        if waiting.len() >= 20 {
            return message(StatusCode::TOO_MANY_REQUESTS, "Trop de demandes en cours. Réessayez dans dix minutes.");
        }
        waiting.insert(state.clone(), Pending { account, verifier, expires: now + 600 });
    }
    let secure = if app.public { "; Secure" } else { "" };
    let mut response = Redirect::to(&authorize_url(c, &state, &challenge)).into_response();
    let cookie = format!("{STATE_COOKIE}={state}; HttpOnly; SameSite=Lax; Path={CALLBACK_PATH}; Max-Age=600{secure}");
    if let Ok(cookie) = HeaderValue::from_str(&cookie) {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    response
}

/// Take the pending request of this answer: same state, same browser, same account.
fn claim(headers: &HeaderMap, state: &str, account: &str) -> Option<Pending> {
    let cookies = headers.get(header::COOKIE).and_then(|value| value.to_str().ok()).unwrap_or("");
    let wanted = format!("{STATE_COOKIE}={state}");
    if state.is_empty() || !cookies.split(';').any(|part| part.trim() == wanted) {
        return None;
    }
    let entry = pending().lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(state)?;
    (entry.expires > arcula_core::now() && entry.account == account).then_some(entry)
}

pub async fn callback(
    State(app): State<App>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let (account, c) = match crate::sources::owner(&app, &headers).and_then(|account| Ok((account, enabled()?))) {
        Ok(ready) => ready,
        Err(response) => return response,
    };
    let state = query.get("state").map_or("", String::as_str);
    let Some(entry) = claim(&headers, state, &account) else {
        return message(StatusCode::BAD_REQUEST, "Cette demande a expiré. Recommencez la connexion.");
    };
    let Some(code) = query.get("code").cloned() else {
        return message(StatusCode::BAD_REQUEST, "Connexion annulée : rien n'a changé.");
    };
    let worker = app.clone();
    let linked = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let refresh = exchange(c, &code, &entry.verifier).map_err(|error| error.text())?;
        connect(&worker, &account, &refresh)
    })
    .await;
    match linked {
        Ok(Ok(())) => {
            tokio::task::spawn_blocking(move || sync(&app, c, arcula_core::now()));
            message(StatusCode::OK, "Compte Google connecté. La première lecture est en cours.")
        }
        Ok(Err(_)) => {
            eprintln!("google-health: connexion refusée");
            message(StatusCode::BAD_GATEWAY, "Connexion Google impossible. Retournez aux sources pour réessayer.")
        }
        Err(_) => message(StatusCode::INTERNAL_SERVER_ERROR, "Connexion impossible : erreur interne."),
    }
}

fn connect(app: &App, account: &str, refresh: &str) -> Result<(), String> {
    let sealed = crate::providers::encrypt_checked(&crate::providers::base_dir(&app.db_path), refresh)?;
    let _guard = LINK_CHANGE.lock().unwrap_or_else(|error| error.into_inner());
    // A new consent of the same person goes on from the last reading.
    let before = load(app).filter(|link| link.account == account).unwrap_or_default();
    let link = Link {
        account: account.into(),
        refresh: sealed,
        connected_at: arcula_core::now(),
        last_success: before.last_success,
        last_complete: before.last_complete,
        ..Link::default()
    };
    save(app, Some(&link))
}

#[derive(Deserialize)]
pub struct SourceForm {
    #[serde(default)]
    csrf: String,
}

/// Forget the authorization here and at Google. The days already read stay.
pub async fn disconnect(State(app): State<App>, headers: HeaderMap, Form(form): Form<SourceForm>) -> Response {
    let account = match crate::sources::owner(&app, &headers) {
        Ok(account) => account,
        Err(response) => return response,
    };
    if !csrf_ok(&headers, &form.csrf) {
        return message(StatusCode::FORBIDDEN, "Session expirée. Rechargez la page Sources.");
    }
    let done = tokio::task::spawn_blocking(move || {
        let refresh = {
            let _guard = LINK_CHANGE.lock().unwrap_or_else(|error| error.into_inner());
            let store = app.store.lock().map_err(|_| "base indisponible".to_string())?;
            let text = store.setting(SETTING).map_err(|error| error.to_string())?;
            let Some(mut link) = text.and_then(|text| serde_json::from_str::<Link>(&text).ok())
                .filter(|link| link.account == account && !link.refresh.is_empty()) else {
                return Ok(());
            };
            let refresh = std::mem::take(&mut link.refresh);
            link.reconnect = false;
            link.last_complete = 0;
            let text = serde_json::to_string(&link).map_err(|error| error.to_string())?;
            store.set_setting(SETTING, &text).map_err(|error| error.to_string())?;
            refresh
        };
        let refresh = crate::providers::decrypt(&crate::providers::base_dir(&app.db_path), &refresh);
        if let (Some(c), Some(refresh)) = (cfg(), refresh) {
            if let Err(error) = read_answer(agent().post(&c.revoke_url).send_form([("token", refresh.as_str())])) {
                eprintln!("google-health: retrait chez Google non confirmé ({})", error.text());
            }
        }
        Ok::<(), String>(())
    })
    .await;
    match done {
        Ok(Ok(())) => message(StatusCode::OK, "Compte Google déconnecté. Les relevés déjà lus sont gardés."),
        _ => message(StatusCode::INTERNAL_SERVER_ERROR, "Déconnexion impossible. Réessayez."),
    }
}

/// State of the source, without any secret.
pub async fn status(State(app): State<App>, headers: HeaderMap) -> Response {
    let account = match crate::sources::owner(&app, &headers) {
        Ok(account) => account,
        Err(response) => return response,
    };
    Json(state_of(&app, &account, cfg().is_some())).into_response()
}

fn state_of(app: &App, account: &str, configured: bool) -> Value {
    let shown = stored_link(app).filter(|link| link.account == account).unwrap_or_default();
    let linked = !shown.refresh.is_empty();
    let at = |time: i64| if time > 0 { json!(time) } else { Value::Null };
    json!({
        "source": SOURCE,
        "configured": configured,
        "connected": linked && !shown.reconnect,
        "reconnect": shown.reconnect,
        "connected_at": at(shown.connected_at),
        "last_try": at(shown.last_try),
        "last_success": at(shown.last_success),
        "last_error": safe_error(&shown),
    })
}

fn safe_error(link: &Link) -> &'static str {
    if link.reconnect {
        "Autorisation Google expirée ou retirée"
    } else if link.last_error.is_empty() {
        ""
    } else {
        "La dernière lecture Google a échoué ou est incomplète"
    }
}

pub(crate) struct SourceState {
    pub configured: bool,
    pub linked: bool,
    pub reconnect: bool,
    pub last_success: i64,
    pub last_error: &'static str,
}

pub(crate) fn source_state(app: &App, account: &str) -> SourceState {
    let link = stored_link(app).filter(|link| link.account == account).unwrap_or_default();
    SourceState {
        configured: cfg().is_some(),
        linked: !link.refresh.is_empty(),
        reconnect: link.reconnect,
        last_success: link.last_success,
        last_error: safe_error(&link),
    }
}

#[cfg(test)]
#[path = "google_health_tests.rs"]
mod tests;
