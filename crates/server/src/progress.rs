// SPDX-License-Identifier: AGPL-3.0-only
//! Where a project stands, read from its public repository: a verdict and what to do.
//!
//! The server reads GitHub (only `GET`, without any key, so only public repositories) and
//! keeps the last reading in `<data>/code/.progress`, apart from the notes and their search.
//! The repositories offered are the ones listed by the owner of the server in
//! `<data>/code/repositories`, one `owner/name` a line. A project is linked per account.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::{Form, Path as UrlPath, Query, State as AxumState};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::codemap::{data_of, reader, switch, Tab};
use crate::i18n::Language;
use crate::site::{csrf_ok, csrf_token, escape, memory_page, unavailable};
use crate::ui::enc;
use crate::App;

const API: &str = "https://api.github.com";
/// A reading older than this is made again when the page opens.
const FRESH: i64 = 15 * 60;
/// "Read again" waits this long after a reading: the host allows few anonymous requests.
const PAUSE: i64 = 60;
/// The longest a reading may take, all requests together.
const DEADLINE: Duration = Duration::from_secs(20);
/// Open work untouched for longer than this is to be followed up.
const IDLE_DAYS: i64 = 7;
const DAY: i64 = 86_400;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Check {
    pub name: String,
    /// `ok`, `red` or `running`.
    pub state: String,
    /// When it turned red, else when it last ran.
    pub at: i64,
    pub url: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Item {
    pub title: String,
    pub at: i64,
    pub url: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Version {
    pub name: String,
    pub at: i64,
    pub url: String,
    /// Usual number of days between versions, known from three versions on.
    pub usual_days: Option<i64>,
    /// Changes not yet published.
    pub waiting: u64,
    /// Where the host lists them.
    #[serde(default)]
    pub all: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Report {
    pub checks: Vec<Check>,
    pub version: Option<Version>,
    pub work: Vec<Item>,
    pub changes: Vec<Item>,
    /// Les taches deja ouvertes dans le depot (les tickets), lues comme le reste : sans cle.
    /// Vide sur une lecture faite avant que ce champ existe.
    #[serde(default)]
    pub tasks: Vec<Item>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Reading {
    pub at: i64,
    pub report: Report,
}

/// What is kept for one repository: the last good reading and the last attempt.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Kept {
    pub read: Option<Reading>,
    pub checked: i64,
    /// Why the last attempt failed: `network`, `quota` or `gone`.
    pub failure: Option<String>,
}

/// The repositories the owner of the server has chosen.
pub fn repositories(data: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(data.join("code").join("repositories")) else { return Vec::new() };
    text.lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#') && crate::repo::name_of(line).is_some())
        .map(str::to_string)
        .collect()
}

fn file_of(data: &Path, repository: &str) -> PathBuf {
    data.join("code").join(".progress").join(format!("{}.json", repository.replace('/', "+")))
}

fn load(data: &Path, repository: &str) -> Kept {
    std::fs::read(file_of(data, repository))
        .ok()
        .and_then(|body| serde_json::from_slice(&body).ok())
        .unwrap_or_default()
}

fn save(data: &Path, repository: &str, kept: &Kept) -> std::io::Result<()> {
    let file = file_of(data, repository);
    std::fs::create_dir_all(file.parent().unwrap_or(data))?;
    let part = file.with_extension(format!("{}.part", uuid::Uuid::new_v4().simple()));
    std::fs::write(&part, serde_json::to_vec(kept)?)?;
    std::fs::rename(part, file)
}

fn time(value: &Value) -> i64 {
    value.as_str().and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()).map_or(0, |t| t.timestamp())
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or("").chars().take(300).collect()
}

/// Only addresses of the host become links.
fn link_of(value: &Value) -> String {
    let url = text(value);
    if url.starts_with("https://github.com/") { url } else { String::new() }
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

/// The state of each workflow, from its runs on the main branch, newest first.
fn checks_of(runs: &[Value], statuses: &[Value]) -> Vec<Check> {
    let mut names: Vec<String> = Vec::new();
    for run in runs {
        let name = text(&run["name"]);
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    let mut checks: Vec<Check> = Vec::new();
    for name in names {
        let mine: Vec<&Value> = runs.iter().filter(|r| text(&r["name"]) == name).collect();
        let red = |r: &Value| matches!(r["conclusion"].as_str(), Some("failure" | "timed_out" | "startup_failure"));
        let green = |r: &Value| r["conclusion"].as_str() == Some("success");
        // A cancelled or skipped run says nothing: the last one that does decides.
        let said: Vec<&&Value> = mine.iter().filter(|r| red(r) || green(r)).collect();
        let (state, run) = match said.first() {
            Some(last) if red(last) => {
                let first = said.iter().take_while(|r| red(r)).last().unwrap_or(last);
                checks.push(Check { name, state: "red".into(), at: time(&first["created_at"]), url: link_of(&last["html_url"]) });
                continue;
            }
            Some(last) => ("ok", **last),
            None if mine.iter().any(|r| r["status"].as_str() != Some("completed")) => ("running", mine[0]),
            None => continue,
        };
        checks.push(Check { name, state: state.into(), at: time(&run["created_at"]), url: link_of(&run["html_url"]) });
    }
    for status in statuses {
        let state = match status["state"].as_str() {
            Some("success") => "ok",
            Some("failure" | "error") => "red",
            _ => "running",
        };
        checks.push(Check {
            name: text(&status["context"]),
            state: state.into(),
            at: time(&status["updated_at"]),
            url: link_of(&status["target_url"]),
        });
    }
    checks.sort_by_key(|c| c.state != "red");
    checks
}

/// Median number of days between the versions, newest first.
fn usual_days(dates: &[i64]) -> Option<i64> {
    if dates.len() < 3 {
        return None;
    }
    let mut gaps: Vec<i64> = dates.windows(2).map(|w| (w[0] - w[1]) / DAY).collect();
    gaps.sort();
    Some(gaps[gaps.len() / 2].max(1))
}

/// Read one repository; `get` answers the path of one request with its JSON.
fn read_with(get: impl Fn(&str) -> Result<Value, String>, repository: &str) -> Result<Report, String> {
    let root = format!("/repos/{repository}");
    let about = get(&root)?;
    if about["private"].as_bool() != Some(false) {
        return Err("gone".into());
    }
    let branch = enc(about["default_branch"].as_str().ok_or("network")?);
    let releases = get(&format!("{root}/releases?per_page=20"))?;
    let published: Vec<&Value> = list(&releases)
        .iter()
        .filter(|r| r["draft"].as_bool() != Some(true) && r["prerelease"].as_bool() != Some(true))
        .collect();
    let version = match published.first() {
        None => None,
        Some(last) => {
            let tag = enc(last["tag_name"].as_str().ok_or("network")?);
            let ahead = get(&format!("{root}/compare/{tag}...{branch}?per_page=1"))?;
            let name = text(&last["name"]);
            let dates: Vec<i64> = published.iter().map(|r| time(&r["published_at"])).collect();
            Some(Version {
                name: if name.is_empty() { text(&last["tag_name"]) } else { name },
                at: dates[0],
                url: link_of(&last["html_url"]),
                usual_days: usual_days(&dates),
                waiting: ahead["ahead_by"].as_u64().ok_or("network")?,
                all: format!("https://github.com/{repository}/compare/{tag}...{branch}"),
            })
        }
    };
    let pulls = get(&format!("{root}/pulls?state=open&sort=updated&direction=desc&per_page=20"))?;
    let work = list(&pulls)
        .iter()
        .map(|p| Item { title: text(&p["title"]), at: time(&p["updated_at"]), url: link_of(&p["html_url"]) })
        .collect();
    let waiting = version.as_ref().map_or(4, |v| v.waiting.min(4));
    let changes = if waiting == 0 {
        Vec::new()
    } else {
        list(&get(&format!("{root}/commits?sha={branch}&per_page={waiting}"))?)
            .iter()
            .map(|c| Item {
                title: text(&c["commit"]["message"]).lines().next().unwrap_or("").to_string(),
                at: time(&c["commit"]["committer"]["date"]),
                url: link_of(&c["html_url"]),
            })
            .collect()
    };
    // GitHub rend les demandes de fusion dans la liste des tickets : on ecarte celles-la,
    // elles sont deja dans `work`.
    let issues = get(&format!("{root}/issues?state=open&per_page=20"))?;
    let tasks = list(&issues)
        .iter()
        .filter(|i| i.get("pull_request").is_none())
        .map(|i| Item { title: text(&i["title"]), at: time(&i["updated_at"]), url: link_of(&i["html_url"]) })
        .collect();
    let runs = get(&format!("{root}/actions/runs?branch={branch}&per_page=60&exclude_pull_requests=true"))?;
    let statuses = get(&format!("{root}/commits/{branch}/status"))?;
    let checks = checks_of(list(&runs["workflow_runs"]), list(&statuses["statuses"]));
    Ok(Report { checks, version, work, changes, tasks })
}

fn read_host(repository: &str) -> Result<Report, String> {
    let started = Instant::now();
    let get = |path: &str| -> Result<Value, String> {
        let left = DEADLINE.saturating_sub(started.elapsed());
        if left.is_zero() {
            return Err("network".into());
        }
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(left.min(Duration::from_secs(8))))
            .build()
            .into();
        let answer = agent
            .get(format!("{API}{path}"))
            .header("user-agent", "scribe")
            .header("accept", "application/vnd.github+json")
            .call();
        match answer {
            Ok(mut response) => response.body_mut().read_json().map_err(|_| "network".to_string()),
            Err(ureq::Error::StatusCode(403 | 429)) => Err("quota".into()),
            Err(ureq::Error::StatusCode(404)) => Err("gone".into()),
            Err(_) => Err("network".into()),
        }
    };
    read_with(get, repository)
}

/// The repositories being read now.
static READING: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);

fn reading(data: &Path, repository: &str) -> bool {
    READING.lock().is_ok_and(|set| set.as_ref().is_some_and(|s| s.contains(&file_of(data, repository))))
}

/// Read in the background, once at a time for one repository.
fn start(data: PathBuf, repository: String) {
    let key = file_of(&data, &repository);
    let Ok(mut set) = READING.lock() else { return };
    if !set.get_or_insert_with(HashSet::new).insert(key.clone()) {
        return;
    }
    drop(set);
    tokio::task::spawn_blocking(move || {
        let found = read_host(&repository);
        let mut kept = load(&data, &repository);
        kept.checked = arcula_core::now();
        match found {
            Ok(report) => {
                kept.read = Some(Reading { at: kept.checked, report });
                kept.failure = None;
            }
            Err(why) => kept.failure = Some(why),
        }
        if save(&data, &repository, &kept).is_err() {
            eprintln!("progress: the reading could not be kept");
        }
        if let Ok(mut set) = READING.lock() {
            set.get_or_insert_with(HashSet::new).remove(&key);
        }
    });
}

fn setting_key(account: &str, space: &str) -> String {
    format!("follow:{account}:{space}")
}

/// The repository a folder follows, when the server still offers it.
fn followed(app: &App, data: &Path, account: &str, space: &str) -> Option<String> {
    let name = app.store.lock().ok()?.setting(&setting_key(account, space)).ok()??;
    repositories(data).contains(&name).then_some(name)
}

/// Whether a folder follows a repository the server still offers.
pub(crate) fn linked(app: &App, account: &str, space: &str) -> bool {
    data_of(app).is_some_and(|data| followed(app, &data, account, space).is_some())
}

/// Whether the explorer offers the page: the server has chosen repositories.
pub(crate) fn offered(app: &App) -> bool {
    data_of(app).is_some_and(|data| !repositories(&data).is_empty())
}

#[derive(Clone, Copy)]
struct Words(Language);

impl Words {
    fn t(self, french: &'static str, english: &'static str) -> &'static str {
        match self.0 {
            Language::French => french,
            Language::English => english,
        }
    }

    fn day(self, at: i64) -> String {
        let (year, month, day) = crate::civil::civil_from_days(crate::civil::paris_today(at));
        let months = self.t(
            "janv. févr. mars avr. mai juin juil. août sept. oct. nov. déc.",
            "Jan Feb Mar Apr May Jun Jul Aug Sep Oct Nov Dec",
        );
        let month = months.split(' ').nth((month - 1) as usize).unwrap_or("");
        // The year only when it is not this one.
        let this = crate::civil::civil_from_days(crate::civil::paris_today(arcula_core::now())).0;
        if year == this { format!("{day}\u{a0}{month}") } else { format!("{day}\u{a0}{month}\u{a0}{year}") }
    }

    fn moment(self, at: i64) -> String {
        let clock = crate::civil::paris_clock(at);
        match self.0 {
            Language::French => format!("{} à {}", self.day(at), clock.replace(':', "\u{a0}h\u{a0}")),
            Language::English => format!("{} at {clock}", self.day(at)),
        }
    }

    fn days(self, n: i64) -> String {
        format!("{n}\u{a0}{}", if n < 2 { self.t("jour", "day") } else { self.t("jours", "days") })
    }
}

/// Whole calendar days between two instants, in the timezone the dates are shown in: two items
/// of the same day always count the same, whatever their hour.
fn days_since(at: i64, now: i64) -> i64 {
    (crate::civil::paris_today(now) - crate::civil::paris_today(at)).max(0)
}

struct Verdict {
    class: &'static str,
    title: String,
    line: String,
    todo: String,
    /// The button that goes to what is wrong.
    button: Option<(String, String)>,
}

/// What the reading says, and what to do about it. A broken check comes first.
fn verdict(words: Words, report: &Report, now: i64) -> Verdict {
    let idle: Vec<&Item> = report.work.iter().filter(|i| days_since(i.at, now) > IDLE_DAYS).collect();
    let see = words.t("Voir sur GitHub", "See on GitHub");
    if let Some(red) = report.checks.iter().find(|c| c.state == "red") {
        let since = words.day(red.at);
        let also = match idle.len() {
            0 => "",
            1 => words.t(" Un travail est aussi à l’arrêt.", " One item is also stalled."),
            _ => words.t(" Des travaux sont aussi à l’arrêt.", " Some items are also stalled."),
        };
        return Verdict {
            class: "ko",
            title: words.t("À corriger", "Needs a fix").into(),
            line: match words.0 {
                Language::French => {
                    let stop = if since.ends_with('.') { "" } else { "." };
                    format!("Le contrôle «\u{a0}{}\u{a0}» est rouge depuis le {since}{stop}{also}", red.name)
                }
                Language::English => format!("The “{}” check has been red since {since}.{also}", red.name),
            },
            todo: match words.0 {
                Language::French => format!("À faire : corriger «\u{a0}{}\u{a0}» avant de publier la prochaine version.", red.name),
                Language::English => format!("To do: fix “{}” before publishing the next version.", red.name),
            },
            button: Some((words.t("Voir l’erreur sur GitHub", "See the error on GitHub").into(), red.url.clone())),
        };
    }
    let running = report.checks.iter().any(|c| c.state == "running");
    let checks = if report.checks.is_empty() {
        words.t("Aucun contrôle : rien ne dit si le code marche.", "No check: nothing says whether the code works.")
    } else if running {
        words.t("Des contrôles sont en cours.", "Some checks are running.")
    } else {
        words.t("Les contrôles sont verts.", "The checks are green.")
    };
    if let Some(first) = idle.last() {
        let days = words.days(days_since(first.at, now));
        return Verdict {
            class: "",
            title: match (words.0, idle.len()) {
                (Language::French, 1) => "Ça va, un travail à relancer".into(),
                (Language::French, n) => format!("Ça va, {n} travaux à relancer"),
                (Language::English, 1) => "All good, one item stalled".into(),
                (Language::English, n) => format!("All good, {n} items stalled"),
            },
            line: match words.0 {
                Language::French if idle.len() > 1 => format!("{checks} Le plus ancien, «\u{a0}{}\u{a0}», n’a pas bougé depuis {days}.", first.title),
                Language::French => format!("{checks} «\u{a0}{}\u{a0}» n’a pas bougé depuis {days}.", first.title),
                Language::English if idle.len() > 1 => format!("{checks} The oldest, “{}”, has not moved for {days}.", first.title),
                Language::English => format!("{checks} “{}” has not moved for {days}.", first.title),
            },
            todo: if idle.len() > 1 {
                words.t("À faire : les reprendre ou les fermer sur GitHub.", "To do: resume or close them on GitHub.")
            } else {
                words.t("À faire : le reprendre ou le fermer sur GitHub.", "To do: resume it or close it on GitHub.")
            }
            .into(),
            button: Some((see.into(), first.url.clone())),
        };
    }
    if report.checks.is_empty() {
        return Verdict {
            class: "unk",
            title: words.t("Impossible de juger", "Cannot tell").into(),
            line: checks.into(),
            todo: words.t("À faire : ajouter un contrôle sur GitHub.", "To do: add a check on GitHub.").into(),
            button: None,
        };
    }
    Verdict {
        class: "ok",
        title: words.t("Ça va", "All good").into(),
        line: if running {
            words.t("Des contrôles sont en cours, rien n’est rouge.", "Some checks are running, none is red.").into()
        } else {
            words.t("Les contrôles sont verts et les travaux avancent.", "The checks are green and work is moving.").into()
        },
        todo: if running {
            words.t("Rien à faire, relisez dans quelques minutes.", "Nothing to do, read again in a few minutes.").into()
        } else {
            words.t("Rien à faire.", "Nothing to do.").into()
        },
        button: None,
    }
}

fn out_link(url: &str, label: &str, class: &str) -> String {
    if url.is_empty() {
        return String::new();
    }
    format!("<a class=\"{class}\" href=\"{}\" rel=\"noreferrer\" target=\"_blank\">{label}</a>", escape(url))
}

/// French quotations joined by a no-break space, so that a mark never lands alone on a line:
/// titles read from the repository come with plain spaces.
fn quoted_spaces(text: &str) -> String {
    text.replace("« ", "«\u{a0}").replace(" »", "\u{a0}»")
}

/// A summary followed by its list, or alone when there is nothing to list.
fn listed(summary: String, rows: &str) -> String {
    if rows.is_empty() { summary } else { format!("{summary}<ul>{rows}</ul>") }
}

/// A to-do with only its first phrase in bold, so that three bold lines do not shout in large text.
fn todo_of(todo: &str) -> String {
    if todo.is_empty() {
        return String::new();
    }
    let text = quoted_spaces(&escape(todo));
    match text.split_once(": ") {
        // French puts a space before the colon, English does not: the gap the label carries says which.
        Some((label, rest)) => {
            let gap = if label.ends_with(" ") { "\u{a0}" } else { "" };
            format!("<p class=\"todo\"><b>{}{gap}:</b> {rest}</p>", label.trim_end())
        }
        None => format!("<p class=\"todo\">{text}</p>"),
    }
}

/// The same line with its first letter in lowercase, for a colon right before it.
fn lowercase_first(line: &str) -> String {
    let mut chars = line.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn row(title: &str, detail: &str, tag: Option<(&str, &str)>, url: &str) -> String {
    let title = quoted_spaces(&escape(title));
    let title = if url.is_empty() { title } else { out_link(url, &title, "") };
    let tag = tag.map(|(class, label)| format!("<span class=\"tag {class}\">{label}</span>")).unwrap_or_default();
    format!("<li><div><b>{title}</b><span>{}</span></div>{tag}</li>", quoted_spaces(detail))
}

fn card(title: &str, hint: &str, body: &str) -> String {
    format!("<section class=\"pg-card\"><h2>{title}</h2><p class=\"hint\">{hint}</p>{body}</section>")
}

/// The four cards. A reading that may be out of date speaks in the past, without colour.
fn cards(words: Words, report: &Report, now: i64, stale: Option<i64>) -> String {
    // A card headed with the day of an old reading counts its days up to that day: 15 to 22
    // December is a week, not nine days up to today.
    let now = stale.unwrap_or(now);
    let before = |line: String| match stale {
        Some(at) => format!(
            "<p class=\"st old\">{} {}{}{}</p>",
            words.t("Au", "On"),
            words.day(at),
            words.t("\u{a0}: ", ": "),
            lowercase_first(&line)
        ),
        None => format!("<p class=\"st\">{line}</p>"),
    };
    let old = stale.is_some();

    let red = report.checks.iter().filter(|c| c.state == "red").count();
    let summary = if report.checks.is_empty() {
        words.t("Aucun contrôle", "No check").to_string()
    } else if red == 0 {
        words.t("Aucun contrôle rouge", "No red check").to_string()
    } else {
        format!("{red} {} {}", words.t("rouge sur", "red out of"), report.checks.len())
    };
    let rows: String = report
        .checks
        .iter()
        .map(|c| {
            let (class, tag) = match (c.state.as_str(), old) {
                ("red", false) => ("ko", words.t("Rouge", "Red")),
                ("red", true) => ("", words.t("Était rouge", "Was red")),
                ("ok", false) => ("ok", words.t("Vert", "Green")),
                ("ok", true) => ("", words.t("Était vert", "Was green")),
                _ => ("", words.t("En cours", "Running")),
            };
            let detail = if c.state == "red" {
                format!("{} {}", words.t("rouge depuis le", "red since"), words.day(c.at))
            } else {
                format!("{} {}", words.t("lancé le", "run on"), words.day(c.at))
            };
            row(&c.name, &detail, Some((class, tag)), &c.url)
        })
        .collect();
    let checks = card(
        words.t("Contrôles", "Checks"),
        words.t("Vérifications faites à chaque changement", "Checks run on every change"),
        &listed(before(summary), &rows),
    );

    let version = match &report.version {
        None => format!(
            "<p>{}</p>",
            words.t("Aucune version publiée. Normal pour un projet neuf.", "No published version. Normal for a new project.")
        ),
        Some(v) => {
            let pace = match v.usual_days {
                None => words.t("Pas encore assez de versions pour juger le rythme.", "Not enough versions yet to judge the pace.").into(),
                Some(1) if days_since(v.at, now) <= 2 => {
                    words.t("Au rythme habituel : environ une version par jour.", "At the usual pace: about one version a day.").into()
                }
                Some(1) if days_since(v.at, now) > 2 => {
                    words.t("Plus lent que d’habitude : une version par jour.", "Slower than usual: one version a day.").into()
                }
                Some(usual) if days_since(v.at, now) > usual * 2 => format!(
                    "{} {}.",
                    words.t("Plus lent que d’habitude : une version tous les", "Slower than usual: one version every"),
                    words.days(usual)
                ),
                Some(usual) => format!(
                    "{} {}.",
                    words.t("Au rythme habituel : une version tous les", "At the usual pace: one version every"),
                    words.days(usual)
                ),
            };
            let waiting = match v.waiting {
                0 => words.t("Tout est publié.", "Everything is published.").to_string(),
                1 => words.t("1 changement pas encore publié.", "1 change not yet published.").to_string(),
                n => format!("{n} {}", words.t("changements pas encore publiés.", "changes not yet published.")),
            };
            format!(
                "<p class=\"big\">{}</p><p class=\"muted\">{} {}</p>{}<p>{waiting}</p><p>{}</p>",
                escape(&v.name),
                words.t("publiée le", "published on"),
                words.day(v.at),
                if old { String::new() } else { format!("<p>{pace}</p>") },
                out_link(&v.url, words.t("Voir sur GitHub ↗", "See on GitHub ↗"), "")
            )
        }
    };
    let version = card(
        words.t("Dernière version publiée sur GitHub", "Latest version published on GitHub"),
        words.t(
            "D’après GitHub : ce n’est pas forcément la version en service.",
            "From GitHub: not necessarily the version in service.",
        ),
        &version,
    );

    let idle = report.work.iter().filter(|i| days_since(i.at, now) > IDLE_DAYS).count();
    let summary = match report.work.len() {
        0 => words.t("Aucun travail ouvert", "No open work").to_string(),
        n => format!("{n} {}, {idle} {}", words.t("en cours", "open"), words.t("à relancer", "stalled")),
    };
    let rows: String = report
        .work
        .iter()
        .map(|i| {
            let quiet = days_since(i.at, now);
            let (detail, tag) = if quiet > IDLE_DAYS {
                (
                    format!("{} {} ({})", words.t("rien depuis le", "nothing since"), words.day(i.at), words.days(quiet)),
                    if old { words.t("Attendait", "Was stalled") } else { words.t("À relancer", "Stalled") },
                )
            } else {
                (
                    format!("{} {}", words.t("dernière activité le", "last activity on"), words.day(i.at)),
                    if old { words.t("Avançait", "Was moving") } else { words.t("Avance", "Moving") },
                )
            };
            row(&i.title, &detail, Some(("", tag)), &i.url)
        })
        .collect();
    let work = card(
        words.t("Travaux en cours", "Work in progress"),
        words.t("Propositions de changement ouvertes", "Open change proposals"),
        &listed(before(summary), &rows),
    );

    let rows: String = report.changes.iter().map(|i| row(&i.title, &words.day(i.at), None, &i.url)).collect();
    let waiting = report.version.as_ref().map(|v| v.waiting);
    let hint = match waiting {
        Some(n) if n > 0 => words.t("Les plus récents pas encore publiés, avec leurs titres d’origine", "The newest not yet published, with their original titles"),
        _ => words.t("Les plus récents, avec leurs titres d’origine", "The newest, with their original titles"),
    };
    let body = if report.changes.is_empty() {
        format!("<p>{}</p>", words.t("Aucun changement enregistré.", "No change recorded yet."))
    } else {
        let shown = report.changes.len() as u64;
        let others = report.version.as_ref().filter(|v| v.waiting > shown).map(|v| {
            let n = v.waiting - shown;
            let label = match (words.0, n) {
                (Language::French, 1) => "Voir l’autre sur GitHub ↗".to_string(),
                (Language::French, _) => format!("Voir les {n} autres sur GitHub ↗"),
                (Language::English, 1) => "See the other one on GitHub ↗".to_string(),
                (Language::English, _) => format!("See the other {n} on GitHub ↗"),
            };
            format!("<p>{}</p>", out_link(&v.all, &label, ""))
        });
        format!("<ul>{rows}</ul>{}", others.unwrap_or_default())
    };
    let changes = card(words.t("Derniers changements", "Latest changes"), hint, &body);

    // Les tâches déjà ouvertes dans le dépôt : les mêmes éléments que le reste, lus pareil.
    let rows: String = report.tasks.iter().map(|i| row(&i.title, &words.day(i.at), None, &i.url)).collect();
    let body = if report.tasks.is_empty() {
        format!("<p>{}</p>", words.t("Aucune tâche ouverte.", "No open task."))
    } else {
        format!("<ul>{rows}</ul>")
    };
    let tasks = card(
        words.t("Tâches ouvertes", "Open tasks"),
        words.t("Tickets ouverts dans le dépôt", "Issues open in the repository"),
        &body,
    );
    format!("<div class=\"pg-grid\">{checks}{version}{work}{tasks}{changes}</div>")
}

const CSS: &str = "<style>
main:has(.pg){max-width:64rem}
.pg-head{display:flex;flex-wrap:wrap;gap:.75rem;align-items:center;justify-content:space-between}
.pg-head h1{margin:0;font-size:1.4rem}
.pg-unlink{margin:1rem 0 0}
.pg-repo{margin:.4rem 0;color:var(--muted);overflow-wrap:anywhere}
.pg-repo.foot{display:none;margin:1rem 0 .2rem}
.verdict{border:1px solid var(--line);border-radius:var(--radius);padding:1.1rem 1.25rem;margin:1rem 0;background:var(--surface)}
.verdict.ok{background:#cdeedd;color:#0b3a26;border-color:transparent}
.verdict.ko{background:#ffd9df;color:#5c1125;border-color:transparent}
.verdict.unk{border-style:dashed}
.verdict h2{margin:0;font-size:1.35rem}
.verdict p{margin:.35rem 0;overflow-wrap:anywhere}
.verdict .read{display:flex;flex-wrap:wrap;gap:.75rem;align-items:center;margin-top:.75rem}
.verdict .read form{margin:0}.verdict .read .btn,.verdict .read button{margin:0}
.verdict .read .soon{color:inherit;opacity:.85;margin:.35rem 0 0;flex-basis:100%}
.verdict.ok button.secondary,.verdict.ko button.secondary{color:inherit;border-color:currentColor}
.pg-grid{display:grid;grid-template-columns:1fr 1fr;gap:1rem;align-items:start;margin-bottom:1rem}
.pg-card{border:1px solid var(--line);border-radius:var(--radius);padding:1rem 1.15rem;background:var(--surface);min-width:0}
.pg-card h2{margin:0;font-size:1.05rem}
.pg-card .hint{margin:0 0 .5rem;color:var(--muted);font-size:.9rem}
.pg-card ul{list-style:none;margin:0;padding:0}
.pg-card li{display:flex;flex-wrap:wrap;gap:.35rem .75rem;justify-content:space-between;align-items:center;padding:.55rem 0;line-height:1.35;border-top:1px solid var(--line)}
.pg-card li div{flex:1 1 10rem;min-width:0;overflow-wrap:break-word}.pg-card li b{display:block;font-weight:600}
.pg-card li span{color:var(--muted);font-size:.9rem}
.pg-card li .tag{flex:none;border:1px solid var(--line);border-radius:999px;padding:0 .6rem}
.pg-card li .tag.ok{background:#cdeedd;color:#0b3a26;border-color:transparent}
.pg-card li .tag.ko{background:#ffd9df;color:#5c1125;border-color:transparent}
.pg-card .big{font-size:1.5rem;font-weight:700;margin:0;overflow-wrap:anywhere}
.pg-card .st{font-weight:650;margin:.25rem 0}.pg-card .st.old{border:1px dashed var(--line);border-radius:8px;padding:.2rem .5rem}
.pg-foot{color:var(--muted);font-size:.9rem}
.pg-empty form:has(select:invalid) button{background:transparent;color:var(--muted);border:1px solid var(--muted);cursor:default}
@media (prefers-color-scheme:dark){.verdict.ok,.pg-card li .tag.ok{background:#1c4a35;color:#c9f2da}.verdict.ko,.pg-card li .tag.ko{background:#5c2431;color:#ffd9df}}
@media (max-width:700px){.pg-grid{grid-template-columns:1fr}.pg-head .pg-repo{display:none}.pg-repo.foot{display:block;margin:1.1rem 0 .2rem}}
</style>";

fn box_of(v: &Verdict, read: &str) -> String {
    format!(
        "<div class=\"verdict {}\" role=\"status\"><h2>{}</h2><p>{}</p>{}{read}</div>",
        v.class,
        quoted_spaces(&escape(&v.title)),
        quoted_spaces(&escape(&v.line)),
        todo_of(&v.todo),
    )
}

fn again(folder: &str, csrf: &str, label: &str) -> String {
    format!(
        "<form method=\"post\" action=\"{folder}/suivi/relire\"><input type=\"hidden\" name=\"csrf\" value=\"{csrf}\"><button class=\"secondary small\" type=\"submit\">{label}</button></form>"
    )
}

fn choose(words: Words, folder: &str, csrf: &str, offered: &[String], button: &str) -> String {
    let options: String = offered.iter().map(|n| format!("<option value=\"{n}\">{n}</option>", n = escape(n))).collect();
    format!(
        "<form method=\"post\" action=\"{folder}/suivi/relier\"><input type=\"hidden\" name=\"csrf\" value=\"{csrf}\"><label for=\"pg-name\">{}</label><select id=\"pg-name\" name=\"name\" required><option value=\"\">{}</option>{options}</select><button type=\"submit\">{button}</button></form>",
        words.t("Dépôt", "Repository"),
        words.t("Choisir un dépôt", "Choose a repository"),
    )
}

/// The part of the page under the head, for a linked repository.
fn state(
    words: Words,
    folder: &str,
    csrf: &str,
    offered: &[String],
    kept: &Kept,
    busy: bool,
    too_soon: bool,
    now: i64,
) -> String {
    if busy {
        let title = words.t("Lecture de GitHub en cours", "Reading GitHub");
        return format!(
            "<meta http-equiv=\"refresh\" content=\"2\"><div class=\"verdict unk\" role=\"status\"><h2>{title}</h2><p>{}</p></div>",
            words.t("Le verdict s’affiche quand la lecture est finie.", "The verdict shows once the reading is done.")
        );
    }
    let why = match kept.failure.as_deref() {
        Some("quota") => words.t("GitHub refuse pour le moment : trop de lectures.", "GitHub refuses for now: too many readings."),
        Some("gone") => words.t("Ce dépôt n’est plus lisible : privé ou supprimé.", "This repository can no longer be read: private or deleted."),
        _ => words.t("GitHub ne répond pas.", "GitHub does not answer."),
    };
    let later = words.t("À faire : réessayer plus tard. Si cela dure, demandez à la personne qui gère le serveur de vérifier sa connexion.", "To do: try again later. If it lasts, ask whoever runs the server to check its connection.");
    let retry = words.t("Réessayer", "Try again");
    match (&kept.read, &kept.failure) {
        (None, _) => {
            let v = Verdict {
                class: "unk",
                title: words.t("Rien n’a encore été lu", "Nothing has been read yet").into(),
                line: why.into(),
                todo: later.into(),
                button: None,
            };
            let read = format!("<div class=\"read\">{}</div>", again(folder, csrf, retry));
            format!(
                "{}<details class=\"pg-empty\"><summary>{}</summary>{}</details>",
                box_of(&v, &read),
                words.t("Choisir un autre dépôt", "Choose another repository"),
                choose(words, folder, csrf, offered, words.t("Relier le dépôt", "Link the repository"))
            )
        }
        (Some(last), Some(_)) => {
            let v = Verdict {
                class: "unk",
                title: words.t("État actuel inconnu", "Current state unknown").into(),
                line: format!("{why} {}", words.t("Ce qui suit date de la dernière lecture et a pu changer depuis.", "What follows dates from the last reading and may have changed since.")),
                todo: later.into(),
                button: None,
            };
            let read = format!(
                "<div class=\"read\">{}<span>{} {}<br>{} {}</span></div>",
                again(folder, csrf, retry),
                words.t("Dernière lecture réussie :", "Last successful reading:"),
                words.moment(last.at),
                words.t("Dernier essai :", "Last attempt:"),
                words.moment(kept.checked),
            );
            format!("{}{}", box_of(&v, &read), cards(words, &last.report, now, Some(last.at)))
        }
        (Some(last), None) => {
            let v = verdict(words, &last.report, now);
            let button = v.button.as_ref().map(|(label, url)| out_link(url, label, "btn")).unwrap_or_default();
            let note = if too_soon {
                format!(
                    "<p class=\"soon\">{}</p>",
                    words.t(
                        "Trop tôt pour relire : GitHub accepte une lecture par minute. La lecture affichée a moins d’une minute.",
                        "Too soon to read again: GitHub allows one reading a minute. The reading shown is less than a minute old.",
                    )
                )
            } else {
                String::new()
            };
            let read = format!(
                "<div class=\"read\">{button}<span>{} {}</span>{}{note}</div>",
                words.t("Lu sur GitHub le", "Read from GitHub on"),
                words.moment(last.at),
                again(folder, csrf, words.t("Relire maintenant", "Read again now")),
            );
            format!("{}{}", box_of(&v, &read), cards(words, &last.report, now, None))
        }
    }
}

/// The page of the progress of one folder.
pub(crate) async fn page(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    UrlPath(space): UrlPath<String>,
    Query(asked): Query<Relu>,
) -> Response {
    let (account, tree) = match reader(&app, &headers, &space) {
        Ok(found) => found,
        Err(answer) => return answer,
    };
    let words = Words(Language::negotiate(&headers));
    let Some(data) = data_of(&app) else { return unavailable() };
    let offered = repositories(&data);
    let csrf = escape(&csrf_token(&headers));
    let folder = format!("/app/explorer/{}", enc(&space));
    let repository = followed(&app, &data, &account, &space);
    let label = escape(tree.label(&space));
    let heading = repository
        .as_ref()
        .map(|r| format!("{} {}", words.t("Dépôt", "Repository"), escape(r)))
        .unwrap_or_default();
    let nav = switch(words.0, &folder, Tab::Progress, crate::codemap::offered(&app, &account), true);
    let mut out = format!("{CSS}<div class=\"pg\"><div class=\"pg-head\"><div><h1>{label}</h1><p class=\"pg-repo\">{heading}</p></div>{nav}</div>");
    let apart = words.t(
        "Lecture seule : Scribe ne modifie ni le dépôt ni vos tâches, et ne recopie rien dans vos notes ni leur recherche.",
        "Read only: Scribe changes neither the repository nor your tasks, and copies nothing into your notes or their search.",
    );
    match &repository {
        None => {
            out.push_str(&format!(
                "<div class=\"pg-empty\"><h2>{}</h2><p>{}</p>",
                words.t("Aucun dépôt relié à ce projet", "No repository linked to this project"),
                words.t("Reliez un dépôt de code pour voir où en est le projet, sans rien saisir.", "Link a code repository to see where the project stands, without typing anything."),
            ));
            if !offered.is_empty() {
                out.push_str(&choose(words, &folder, &csrf, &offered, words.t("Relier le dépôt", "Link the repository")));
            }
            out.push_str(&format!(
                "<p class=\"pg-foot\">{}</p></div>",
                words.t("La liste ne contient que les dépôts choisis pour ce serveur. Il en manque un ? Demandez à la personne qui le gère de l’ajouter.", "The list only holds the repositories chosen for this server. One is missing? Ask whoever runs it to add it.")
            ));
        }
        Some(repository) => {
            let kept = load(&data, repository);
            let now = arcula_core::now();
            if now - kept.checked >= FRESH {
                start(data.clone(), repository.clone());
            }
            let busy = now - kept.checked >= FRESH || reading(&data, repository);
            out.push_str(&state(words, &folder, &csrf, &offered, &kept, busy, asked.relu.is_some(), now));
            out.push_str(&format!(
                "<p class=\"pg-repo foot\">{heading}</p><form class=\"pg-unlink\" method=\"post\" action=\"{folder}/suivi/relier\"><input type=\"hidden\" name=\"csrf\" value=\"{csrf}\"><input type=\"hidden\" name=\"name\" value=\"\"><button class=\"secondary small\" type=\"submit\">{}</button></form>",
                words.t("Délier le dépôt", "Unlink the repository")
            ));
        }
    }
    out.push_str(&format!("<p class=\"pg-foot\">{apart}</p></div>"));
    memory_page(words.0, tree.label(&space), &out)
}

#[derive(Deserialize)]
pub(crate) struct Asked {
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    name: String,
}

fn back(space: &str, too_soon: bool) -> Response {
    let note = if too_soon { "?relu=trop" } else { "" };
    Redirect::to(&format!("/app/explorer/{}/suivi{note}", enc(space))).into_response()
}

/// What the page knows from its address: `relu=trop` after a click for which GitHub was not asked.
#[derive(Deserialize)]
pub(crate) struct Relu {
    #[serde(default)]
    relu: Option<String>,
}

/// Link a folder to one of the server's repositories, or unlink it (empty name).
pub(crate) async fn link(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    UrlPath(space): UrlPath<String>,
    Form(asked): Form<Asked>,
) -> Response {
    let (account, _) = match reader(&app, &headers, &space) {
        Ok(found) => found,
        Err(answer) => return answer,
    };
    if !csrf_ok(&headers, &asked.csrf) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let offered = data_of(&app).map(|d| repositories(&d)).unwrap_or_default();
    if !asked.name.is_empty() && !offered.contains(&asked.name) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let saved = app.store.lock().ok().map(|store| store.set_setting(&setting_key(&account, &space), &asked.name).is_ok());
    if saved != Some(true) {
        return unavailable();
    }
    back(&space, false)
}

/// Read the repository again, unless it was just read.
pub(crate) async fn refresh(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    UrlPath(space): UrlPath<String>,
    Form(asked): Form<Asked>,
) -> Response {
    let (account, _) = match reader(&app, &headers, &space) {
        Ok(found) => found,
        Err(answer) => return answer,
    };
    if !csrf_ok(&headers, &asked.csrf) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut too_soon = false;
    if let Some(data) = data_of(&app) {
        if let Some(repository) = followed(&app, &data, &account, &space) {
            if arcula_core::now() - load(&data, &repository).checked >= PAUSE {
                start(data, repository);
            } else {
                too_soon = true;
            }
        }
    }
    back(&space, too_soon)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn iso(at: i64) -> String {
        chrono::DateTime::from_timestamp(at, 0).unwrap().to_rfc3339()
    }

    fn host(private: bool, last_run: &'static str, pull_at: i64, now: i64) -> impl Fn(&str) -> Result<Value, String> {
        move |path: &str| {
            Ok(if path == "/repos/someone/thing" {
                json!({"private": private, "default_branch": "main"})
            } else if path.contains("/releases") {
                json!([{"tag_name": "v3", "name": "", "published_at": iso(now - DAY), "html_url": "https://github.com/someone/thing/releases/v3"},
                       {"tag_name": "v2", "published_at": iso(now - 3 * DAY)},
                       {"tag_name": "v1", "published_at": iso(now - 5 * DAY)}])
            } else if path.contains("/compare/v3...main") {
                json!({"ahead_by": 1})
            } else if path.contains("/pulls") {
                json!([{"title": "A proposal", "updated_at": iso(pull_at), "html_url": "javascript:alert(1)"}])
            } else if path.contains("/issues") {
                json!([
                    {"title": "Tache deja ouverte", "updated_at": iso(now - 2 * DAY), "html_url": "https://github.com/someone/thing/issues/7"},
                    {"title": "Une demande de fusion, pas une tache", "updated_at": iso(now - DAY),
                     "html_url": "https://github.com/someone/thing/pull/8", "pull_request": {"url": "x"}}
                ])
            } else if path.contains("/commits?") {
                assert!(path.ends_with("per_page=1"), "{path}");
                json!([{"commit": {"message": "A change\n\nlong story", "committer": {"date": iso(now)}}}])
            } else if path.contains("/actions/runs") {
                json!({"workflow_runs": [
                    {"name": "Tests", "status": "completed", "conclusion": "cancelled", "created_at": iso(now)},
                    {"name": "Tests", "status": "completed", "conclusion": last_run, "created_at": iso(now - DAY)},
                    {"name": "Tests", "status": "completed", "conclusion": last_run, "created_at": iso(now - 2 * DAY)}]})
            } else {
                json!({"statuses": []})
            })
        }
    }

    #[test]
    fn the_reader_never_writes_to_a_repository() {
        // Décision de William, 23/12 : « aucun git, pas de ticket ». Ce module lit GitHub,
        // il ne crée, ne ferme, ne commente et ne coche rien. Cet essai le tient pour la suite.
        let source = include_str!("progress.rs");
        // Assembled so that this test does not find its own list in the file.
        let verbes = [
            concat!(".", "post("),
            concat!(".", "put("),
            concat!(".", "patch("),
            concat!(".", "delete("),
            concat!("Method::", "POST"),
            concat!("Method::", "PUT"),
        ];
        for verbe in verbes {
            assert!(
                !source.contains(verbe),
                "la lecture d'un dépôt ne doit jamais écrire : {verbe} est apparu dans progress.rs"
            );
        }
    }

    #[test]
    fn existing_tasks_are_read_and_a_pull_request_is_not_counted_twice() {
        let now = 1_800_000_000;
        let report = read_with(host(false, "success", now, now), "someone/thing").unwrap();
        let titles: Vec<&str> = report.tasks.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, vec!["Tache deja ouverte"], "un ticket ouvert, et pas la demande de fusion : {:?}", titles);
        assert_eq!(report.tasks[0].url, "https://github.com/someone/thing/issues/7");
        assert_eq!(report.work.len(), 1, "la demande de fusion reste dans le travail ouvert");
        // Une lecture d'avant ce champ se relit sans erreur, avec une liste vide.
        let old = r#"{"checks":[],"version":null,"work":[],"changes":[]}"#;
        let kept: Report = serde_json::from_str(old).unwrap();
        assert!(kept.tasks.is_empty());
    }

    #[test]
    fn the_reading_and_its_verdict() {
        let now = 1_800_000_000;
        let words = Words(Language::French);
        let fine = read_with(host(false, "success", now, now), "someone/thing").unwrap();
        let version = fine.version.as_ref().unwrap();
        assert_eq!((version.name.as_str(), version.usual_days, version.waiting), ("v3", Some(2), 1));
        assert_eq!(fine.changes[0].title, "A change");
        assert_eq!(fine.work[0].url, "");
        assert_eq!(verdict(words, &fine, now).title, "Ça va");

        let broken = read_with(host(false, "failure", now - 9 * DAY, now), "someone/thing").unwrap();
        assert_eq!((broken.checks[0].state.as_str(), broken.checks[0].at), ("red", now - 2 * DAY));
        assert_eq!(verdict(words, &broken, now).title, "À corriger");

        let idle = read_with(host(false, "success", now - 9 * DAY, now), "someone/thing").unwrap();
        assert_eq!(verdict(words, &idle, now).title, "Ça va, un travail à relancer");

        assert_eq!(read_with(host(true, "success", now, now), "someone/thing").unwrap_err(), "gone");
    }

    #[test]
    fn a_card_never_promises_a_version_it_does_not_have() {
        let now = 1_800_000_000;
        let empty = Report::default();
        let page = cards(Words(Language::French), &empty, now, None);
        assert!(page.contains("Aucun changement enregistré") && !page.contains("depuis la dernière version"));
        assert!(!page.contains("<ul></ul>"), "une liste vide sous un résumé");
        assert!(cards(Words(Language::English), &empty, now, None).contains("No change recorded yet"));
    }

    #[test]
    fn a_daily_pace_that_slows_down_says_so() {
        let now = 1_800_000_000;
        let at = |days_ago: i64| Report {
            version: Some(Version {
                name: "v3".into(),
                at: now - days_ago * DAY,
                url: String::new(),
                usual_days: Some(1),
                waiting: 0,
                all: String::new(),
            }),
            ..Report::default()
        };
        let regular = cards(Words(Language::French), &at(1), now, None);
        assert!(regular.contains("Au rythme habituel : environ une version par jour."), "{regular}");
        let slower = cards(Words(Language::French), &at(3), now, None);
        assert!(slower.contains("Plus lent que d’habitude : une version par jour."), "{slower}");
        assert!(!slower.contains("environ"), "{slower}");
        assert!(cards(Words(Language::English), &at(3), now, None).contains("Slower than usual: one version a day."));
    }

    #[test]
    fn a_title_from_the_repository_keeps_its_quotation_marks_together() {
        assert_eq!(
            quoted_spaces("Finances : carte « Solde la veille »"),
            "Finances : carte «\u{a0}Solde la veille\u{a0}»"
        );
        let todo = todo_of("À faire : corriger « Tests » avant de publier.");
        assert!(todo.contains("<b>À faire\u{a0}:</b> corriger"), "{todo}");
        assert!(todo.contains("«\u{a0}Tests\u{a0}»"), "{todo}");
    }

    #[test]
    fn two_items_of_the_same_day_count_the_same() {
        // Paris: 24 December 2026 at 22 h 30, against two items read on 10 December, 23 h 30 and 08 h.
        let at = |text: &str| chrono::DateTime::parse_from_rfc3339(text).unwrap().timestamp();
        let now = at("2026-12-24T21:30:00Z");
        assert_eq!(days_since(at("2026-12-10T22:30:00Z"), now), 14);
        assert_eq!(days_since(at("2026-12-10T07:00:00Z"), now), 14);
        assert_eq!(days_since(now, now), 0);
        assert_eq!(days_since(now + 3_600, now), 0);
        assert_eq!(lowercase_first("Aucun contrôle"), "aucun contrôle");
    }

    #[test]
    fn a_card_dated_by_its_reading_counts_up_to_that_day() {
        let now = 1_800_000_000;
        let words = Words(Language::French);
        let report = Report {
            work: vec![Item { title: "Un travail".into(), at: now - 10 * DAY, url: String::new() }],
            ..Report::default()
        };
        // Read two days ago: the header says that day, and the work then counts eight days, not ten.
        let page = cards(words, &report, now, Some(now - 2 * DAY));
        assert!(page.contains("(8\u{a0}jours)"), "{page}");
        assert!(!page.contains("(10\u{a0}jours)"), "{page}");
        assert!(cards(words, &report, now, None).contains("(10\u{a0}jours)"));
    }

    #[test]
    fn an_old_reading_has_no_colour() {
        let now = 1_800_000_000;
        let words = Words(Language::French);
        let report = read_with(host(false, "failure", now, now), "someone/thing").unwrap();
        let old = cards(words, &report, now, Some(now - DAY));
        assert!(old.contains("Était rouge") && old.contains("st old"));
        assert!(!old.contains("tag ok") && !old.contains("tag ko"));
        let failed = Kept { read: Some(Reading { at: now - DAY, report }), checked: now, failure: Some("network".into()) };
        let page = state(words, "/f", "c", &[], &failed, false, false, now);
        assert!(page.contains("État actuel inconnu") && !page.contains("verdict ko"));
    }
}
