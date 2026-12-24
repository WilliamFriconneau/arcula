//! Priority among sources, computed when read: one row per day, one row per distinct workout.
//!
//! Several devices may measure the same night or the same walk. Nothing is copied to a second
//! base: the source rows are the only ones stored, and the choice is made on reading. It
//! never adds two sources together.

#![allow(dead_code)] // the workout composition is kept for the read side (day views)
use super::normalize::parse_instant;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::sync::OnceLock;

type Row = Map<String, Value>;

/// Strongest first. `ARCULA_HEALTH_PRIORITY` (comma separated) replaces it.
const DEFAULT_ORDER: &[&str] = &["apple-sante", "google-health", "open-wearables", "kalios"];

/// Joins the sources of a composed day. A source name cannot hold this sign.
const JOIN: &str = "+";

/// Key of `extra` that names the source of each group of a composed day.
const SOURCES_KEY: &str = "vue_sources";

/// Key of `extra` that lists the sessions a kept workout stands for.
const DUPLICATES_KEY: &str = "doublons";

/// Same rule as Open Wearables: half of the duration of a session.
const DUPLICATE_OVERLAP: f64 = 0.5;

/// A duration above one week, in seconds, is an error of the source: it is not compared.
const LONGEST_SESSION: f64 = 7.0 * 86_400.0;

/// Share of the best night, or of the most steps, under which a source only saw a part of it.
const DEFAULT_COMPLETE: f64 = 0.8;

/// How the sources are chosen.
pub(super) struct Rules {
    order: Vec<String>,
    complete: f64,
}

impl Rules {
    /// `order` is a comma separated list and `complete` a share between 0 and 1; an empty or
    /// wrong value gives the default.
    pub(super) fn parse(order: &str, complete: &str) -> Self {
        let mut names: Vec<String> = order
            .split(',')
            .map(|name| name.trim().to_lowercase())
            .filter(|name| !name.is_empty())
            .collect();
        if names.is_empty() {
            names = DEFAULT_ORDER.iter().map(|name| (*name).to_owned()).collect();
        }
        let share = complete.trim().parse().ok().filter(|share| (0.0..=1.0).contains(share));
        Self { order: names, complete: share.unwrap_or(DEFAULT_COMPLETE) }
    }

    /// The rules of this server, read once.
    pub(super) fn configured() -> &'static Self {
        static RULES: OnceLock<Rules> = OnceLock::new();
        RULES.get_or_init(|| {
            let read = |name: &str| std::env::var(name).unwrap_or_default();
            Self::parse(&read("ARCULA_HEALTH_PRIORITY"), &read("ARCULA_HEALTH_COMPLETE"))
        })
    }

    /// Lower is stronger. The sources not listed come last, alphabetically.
    fn rank(&self, source: &str) -> (usize, String) {
        let place = self.order.iter().position(|name| name == source);
        (place.unwrap_or(self.order.len()), source.to_owned())
    }
}

/// Measures that only make sense together: a group comes whole from one source.
struct Group {
    name: &'static str,
    columns: &'static [&'static str],
    /// Beginnings of the keys of `extra` that belong to the group.
    extras: &'static [&'static str],
}

const SLEEP: &str = "sommeil";
const SLEEP_TOTAL: &str = "sommeil_total_h";
const SLEEP_PHASES: [&str; 3] = ["sommeil_profond_h", "sommeil_paradoxal_h", "sommeil_leger_h"];
const ACTIVITY: &str = "activite";
const STEPS: &str = "pas";
const TEMPERATURE: &str = "temperature";

/// A key of `extra` belongs to the first group that claims it.
const GROUPS: &[Group] = &[
    Group {
        name: SLEEP,
        columns: &[
            SLEEP_TOTAL,
            "sommeil_profond_h",
            "sommeil_paradoxal_h",
            "sommeil_leger_h",
            "sommeil_eveil_h",
            "coucher_h",
            "lever_h",
        ],
        extras: &["sleep_", "nap", "apple_sleeping_breathing", "ow_sleep_"],
    },
    Group {
        name: ACTIVITY,
        columns: &[
            STEPS,
            "distance_km",
            "kcal_actives",
            "kcal_repos",
            "minutes_exercice",
            "heures_debout",
        ],
        extras: &["flights_climbed", "activity_", "apple_stand_time", "distance_", "ow_activity_"],
    },
    // SDNN and RMSSD are two measures: each has its own place, and none replaces the other.
    Group { name: "vfc_sdnn", columns: &["vfc_ms"], extras: &["heart_rate_variability_sdnn", "hrv_sdnn"] },
    Group { name: "vfc_rmssd", columns: &[], extras: &["heart_rate_variability_rmssd", "hrv_rmssd"] },
    Group { name: "fc_repos", columns: &["fc_repos"], extras: &["resting_heart_rate"] },
    Group { name: "fc_marche", columns: &["fc_marche"], extras: &["walking_heart_rate"] },
    Group { name: "fc_jour", columns: &["fc_moy", "fc_min", "fc_max"], extras: &["heart_rate"] },
    Group { name: "spo2", columns: &["spo2_pct"], extras: &["oxygen_saturation"] },
    Group { name: "respiration", columns: &["frequence_respiratoire"], extras: &["respiratory_rate"] },
    Group {
        name: TEMPERATURE,
        columns: &["temp_poignet_c"],
        extras: &["apple_sleeping_wrist", "skin_temperature"],
    },
    Group { name: "lumiere_jour", columns: &["lumiere_jour_min"], extras: &[] },
    Group { name: "vitesse_marche", columns: &["vitesse_marche_kmh"], extras: &[] },
    Group { name: "asymetrie_marche", columns: &["asymetrie_marche_pct"], extras: &[] },
    Group { name: "poids", columns: &["poids_kg"], extras: &[] },
];

fn text<'a>(row: &'a Row, column: &str) -> &'a str {
    row.get(column).and_then(Value::as_str).unwrap_or("")
}

fn number(row: &Row, column: &str) -> f64 {
    row.get(column).and_then(Value::as_f64).unwrap_or(0.0)
}

fn extra(row: &Row) -> Row {
    serde_json::from_str(text(row, "extra")).unwrap_or_default()
}

/// Whether a group of the day claims this raw key.
pub(super) fn claims_extra(key: &str) -> bool {
    group_of(key).is_some()
}

fn group_of(key: &str) -> Option<usize> {
    GROUPS.iter().position(|group| group.extras.iter().any(|start| key.starts_with(start)))
}

/// One source of a day: its row and its `extra`, read.
struct Source<'a> {
    row: &'a Row,
    extra: Row,
}

impl Source<'_> {
    /// A column of the group says something. Zero means "not measured", except for a
    /// temperature, which may be a difference from the usual one.
    fn has_column(&self, group: &Group) -> bool {
        group.columns.iter().any(|column| {
            let value = self.row.get(*column).and_then(Value::as_f64);
            value.is_some_and(|value| value != 0.0 || group.name == TEMPERATURE)
        })
    }

    /// Extra measures of a group, without the names of the devices.
    fn has_extra(&self, place: usize) -> bool {
        self.extra.iter().any(|(key, value)| {
            let empty = value.is_null() || value.as_f64() == Some(0.0);
            !empty && !key.starts_with("ow_") && group_of(key) == Some(place)
        })
    }

    /// Hours asleep: the total, or the phases together when they are longer or alone.
    fn asleep(&self) -> f64 {
        let phases: f64 = SLEEP_PHASES.iter().map(|phase| number(self.row, phase)).sum();
        number(self.row, SLEEP_TOTAL).max(phases)
    }

    fn has_phases(&self) -> bool {
        SLEEP_PHASES.iter().any(|phase| number(self.row, phase) > 0.0)
    }
}

/// The first source (strongest first) that reaches the share of the largest `amount`.
fn complete(
    rules: &Rules,
    sources: &[Source<'_>],
    amount: impl Fn(&Source<'_>) -> f64,
    sound: impl Fn(&Source<'_>) -> bool,
) -> Option<usize> {
    let most = sources.iter().map(&amount).fold(0.0, f64::max);
    sources.iter().position(|source| {
        let held = amount(source);
        // The margin absorbs the rounding of decimals: 6.8 h is 80 % of 8.5 h.
        held > 0.0 && held + 1e-9 >= rules.complete * most && sound(source)
    })
}

/// The source with the largest positive `amount`; the strongest one when equal.
fn largest(sources: &[Source<'_>], amount: impl Fn(&Source<'_>) -> f64) -> Option<usize> {
    let mut best: Option<(usize, f64)> = None;
    for (at, source) in sources.iter().enumerate() {
        let held = amount(source);
        if held > best.map_or(0.0, |(_, most)| most) {
            best = Some((at, held));
        }
    }
    best.map(|(at, _)| at)
}

/// The source of a group, none when no source has it.
///
/// A night is the strongest source with phases and a complete duration, else the longest one
/// with phases, else the longest. The activity is the strongest source with nearly the most
/// steps: one with clearly fewer was worn a part of the day only. Any other measure is the
/// strongest source that has it, zeros last.
fn choose(rules: &Rules, sources: &[Source<'_>], place: usize) -> Option<usize> {
    let group = &GROUPS[place];
    let chosen = match group.name {
        SLEEP => {
            let asleep = |source: &Source<'_>| source.asleep();
            complete(rules, sources, asleep, |source| source.has_phases())
                .or_else(|| largest(sources, |source| if source.has_phases() { source.asleep() } else { 0.0 }))
                .or_else(|| largest(sources, asleep))
        }
        ACTIVITY => complete(rules, sources, |source| number(source.row, STEPS), |_| true),
        _ => None,
    };
    let any = |test: &dyn Fn(&Source<'_>) -> bool| sources.iter().position(test);
    chosen
        .or_else(|| any(&|source| source.has_column(group)))
        .or_else(|| any(&|source| source.has_extra(place)))
        .or_else(|| any(&|source| group.columns.iter().any(|column| source.row.contains_key(*column))))
}

/// The day of the view, from the rows of the sources for one date. A day that one source
/// fills alone is the row of that source, unchanged.
pub(super) fn compose_day(rules: &Rules, rows: &[Row]) -> Option<Row> {
    let mut sources: Vec<Source<'_>> =
        rows.iter().map(|row| Source { row, extra: extra(row) }).collect();
    sources.sort_by_key(|source| rules.rank(text(source.row, "source")));
    let strongest = sources.first()?;
    let mut day = Row::new();
    let mut more = Row::new();
    let mut chosen = Row::new();
    let mut used: BTreeSet<usize> = BTreeSet::new();
    day.insert("date".into(), text(strongest.row, "date").into());
    for (place, group) in GROUPS.iter().enumerate() {
        let Some(at) = choose(rules, &sources, place) else { continue };
        let source = &sources[at];
        used.insert(at);
        chosen.insert(group.name.into(), text(source.row, "source").into());
        for column in group.columns {
            if let Some(value) = source.row.get(*column) {
                day.insert((*column).into(), value.clone());
            }
        }
        for (key, value) in source.extra.iter().filter(|(key, _)| group_of(key) == Some(place)) {
            more.insert(key.clone(), value.clone());
        }
    }
    // What belongs to no group follows the strongest source, as a whole.
    for (key, value) in strongest.extra.iter().filter(|(key, _)| group_of(key).is_none()) {
        used.insert(0);
        more.insert(key.clone(), value.clone());
    }
    if used.len() < 2 {
        let only = used.first().copied().unwrap_or(0);
        return Some(sources[only].row.clone());
    }
    // The name of the device behind the recovery measures follows its source.
    for at in &used {
        for (key, value) in sources[*at].extra.iter().filter(|(key, _)| key.starts_with("ow_recovery_")) {
            more.insert(key.clone(), value.clone());
        }
    }
    let joined = |column: &str, sign: &str| {
        let parts: Vec<&str> = used.iter().map(|at| text(sources[*at].row, column)).collect();
        Value::from(parts.join(sign))
    };
    day.insert("source".into(), joined("source", JOIN));
    day.insert("origine".into(), joined("origine", " + "));
    more.insert(SOURCES_KEY.into(), Value::Object(chosen));
    day.insert("extra".into(), Value::Object(more).to_string().into());
    Some(day)
}

/// When a session took place, in Unix seconds. `zoned` is false for a local time without an
/// offset, which cannot be compared with the others.
#[derive(Clone, Copy)]
struct Span {
    start: i64,
    end: i64,
    zoned: bool,
}

fn span(row: &Row) -> Option<Span> {
    let zoned = |at: &str| at.len() > 19;
    let debut = text(row, "debut");
    let (_, start) = parse_instant(debut).ok()?;
    let fin = text(row, "fin");
    let end = match parse_instant(fin) {
        Ok((_, end)) if zoned(fin) == zoned(debut) => end,
        _ => {
            let seconds = row.get("duree_min").and_then(Value::as_f64)? * 60.0;
            start + (seconds <= LONGEST_SESSION).then_some(seconds.round() as i64)?
        }
    };
    (end > start).then_some(Span { start, end, zoned: zoned(debut) })
}

fn shared(a: Span, b: Span) -> i64 {
    if a.zoned == b.zoned {
        (a.end.min(b.end) - a.start.max(b.start)).max(0)
    } else {
        0
    }
}

/// Seconds of `of` covered by these spans together, an instant counting once.
fn covered(of: Span, mut by: Vec<Span>) -> i64 {
    by.retain(|span| shared(of, *span) > 0);
    by.sort_by_key(|span| span.start);
    let mut reached = of.start;
    let mut total = 0;
    for span in by {
        let (start, end) = (span.start.max(reached), span.end.min(of.end));
        total += (end - start).max(0);
        reached = reached.max(end);
    }
    total
}

/// Identity of a workout row: its source and its id.
pub(super) fn session_key(row: &Row) -> (String, String) {
    (text(row, "source").to_owned(), text(row, "id_seance").to_owned())
}

/// The distinct workouts. A session is left out when one stronger source covers at least half
/// of its duration; the kept session lists it. Two sessions of one source are never compared,
/// and a session without a start, or without an end and a duration, is always kept.
///
/// Only the kept sessions count: what a left out session covered alone may come from another.
pub(super) fn distinct_sessions(rules: &Rules, rows: impl Iterator<Item = Row>) -> Vec<Row> {
    struct Kept {
        row: Row,
        place: (usize, String),
        span: Option<Span>,
        duplicates: Vec<Value>,
    }
    let mut sessions: Vec<_> = rows
        .map(|row| (rules.rank(text(&row, "source")), span(&row), row))
        .collect();
    sessions.sort_by_cached_key(|(place, span, row)| {
        (place.clone(), span.map(|span| span.start), text(row, "id_seance").to_owned())
    });
    let mut kept: Vec<Kept> = Vec::new();
    for (place, span, row) in sessions {
        let twin = span.and_then(|span| {
            let stronger: Vec<(usize, Span)> = kept
                .iter()
                .enumerate()
                .filter(|(_, other)| other.place != place)
                .filter_map(|(at, other)| Some((at, other.span?)))
                .filter(|(_, other)| shared(span, *other) > 0)
                .collect();
            let names: BTreeSet<_> = stronger.iter().map(|(at, _)| &kept[*at].place).collect();
            names.into_iter().find_map(|name| {
                let same: Vec<_> =
                    stronger.iter().filter(|(at, _)| kept[*at].place == *name).copied().collect();
                let seconds = covered(span, same.iter().map(|(_, other)| *other).collect());
                let enough = seconds as f64 >= DUPLICATE_OVERLAP * (span.end - span.start) as f64;
                let closest = same.iter().max_by_key(|(_, other)| shared(span, *other));
                closest.filter(|_| enough).map(|(at, _)| *at)
            })
        });
        match twin {
            Some(at) => {
                let (source, id) = session_key(&row);
                kept[at].duplicates.push(json!({ "source": source, "id_seance": id }));
            }
            None => kept.push(Kept { row, place, span, duplicates: Vec::new() }),
        }
    }
    kept.into_iter()
        .map(|mut session| {
            if !session.duplicates.is_empty() {
                let mut more = extra(&session.row);
                more.insert(DUPLICATES_KEY.into(), Value::Array(session.duplicates));
                session.row.insert("extra".into(), Value::Object(more).to_string().into());
            }
            session.row
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(value: Value) -> Row {
        value.as_object().unwrap().clone()
    }

    fn day(source: &str, values: Value) -> Row {
        let mut out = row(values);
        out.insert("date".into(), "2026-01-05".into());
        out.insert("source".into(), source.into());
        out.insert("origine".into(), format!("{source}:vitals_day").into());
        out
    }

    fn compose(rows: &[Row]) -> Row {
        let rules = Rules::parse("", "");
        let forward = compose_day(&rules, rows).unwrap();
        let backward: Vec<Row> = rows.iter().rev().cloned().collect();
        assert_eq!(forward, compose_day(&rules, &backward).unwrap(), "the order of arrival changes nothing");
        forward
    }

    fn more(row: &Row) -> Value {
        Value::Object(extra(row))
    }

    /// A whole day of the bracelet.
    fn band() -> Row {
        day(
            "open-wearables",
            json!({ "pas": 8100, "distance_km": 5.9, "sommeil_total_h": 7.5, "sommeil_profond_h": 1.0,
                    "sommeil_leger_h": 5.0, "coucher_h": 23.5, "lever_h": 7.2, "fc_repos": 55, "spo2_pct": 97,
                    "extra": r#"{"heart_rate_variability_rmssd_avg":31.0,"ow_sleep_provider":"x","ow_recovery_provider":"x","other":1}"# }),
        )
    }

    #[test]
    fn a_complete_watch_wins_and_the_rmssd_of_the_band_stays_beside_the_sdnn() {
        let watch = day(
            "apple-sante",
            json!({ "pas": 8000, "distance_km": 5.5, "sommeil_total_h": 7.0, "sommeil_profond_h": 1.2,
                    "coucher_h": 23.6, "fc_repos": 52, "vfc_ms": 45.0, "spo2_pct": 96 }),
        );
        let view = compose(&[watch, band()]);
        assert_eq!((&view["pas"], &view["distance_km"]), (&json!(8000), &json!(5.5)));
        assert_eq!((&view["sommeil_total_h"], &view["coucher_h"]), (&json!(7.0), &json!(23.6)));
        assert!(!view.contains_key("lever_h") && !view.contains_key("sommeil_leger_h"), "nothing is mixed in");
        assert_eq!((&view["fc_repos"], &view["spo2_pct"], &view["vfc_ms"]), (&json!(52), &json!(96), &json!(45.0)));
        assert_eq!(view["source"], "apple-sante+open-wearables");
        assert_eq!(view["origine"], "apple-sante:vitals_day + open-wearables:vitals_day");
        assert_eq!(
            more(&view),
            json!({ "heart_rate_variability_rmssd_avg": 31.0, "ow_recovery_provider": "x",
                    "vue_sources": { "sommeil": "apple-sante", "activite": "apple-sante", "fc_repos": "apple-sante",
                                     "spo2": "apple-sante", "vfc_sdnn": "apple-sante", "vfc_rmssd": "open-wearables" } })
        );
    }

    #[test]
    fn a_watch_without_phases_leaves_the_night_to_the_band() {
        let watch = day(
            "apple-sante",
            json!({ "pas": 8000, "sommeil_total_h": 8.0, "sommeil_profond_h": 0, "sommeil_leger_h": 0,
                    "sommeil_paradoxal_h": 0, "coucher_h": 22.0 }),
        );
        let view = compose(&[watch.clone(), band()]);
        assert_eq!((&view["sommeil_total_h"], &view["coucher_h"]), (&json!(7.5), &json!(23.5)));
        assert_eq!(more(&view)["vue_sources"]["sommeil"], "open-wearables");
        assert_eq!(more(&view)["ow_sleep_provider"], "x");
        // No phases on either side: the longest night.
        let short = day("open-wearables", json!({ "sommeil_total_h": 6.0 }));
        assert_eq!(compose(&[watch.clone(), short])["sommeil_total_h"], 8.0);
        let long = day("open-wearables", json!({ "sommeil_total_h": 8.5 }));
        assert_eq!(compose(&[watch, long])["sommeil_total_h"], 8.5);
    }

    #[test]
    fn a_night_the_watch_missed_comes_from_the_band() {
        let watch = day("apple-sante", json!({ "pas": 8000, "vfc_ms": 45.0, "sommeil_total_h": 0 }));
        let view = compose(&[watch, band()]);
        assert_eq!((&view["pas"], &view["sommeil_total_h"]), (&json!(8000), &json!(7.5)));
        assert_eq!((&view["vfc_ms"], &view["fc_repos"]), (&json!(45.0), &json!(55)));
    }

    #[test]
    fn a_watch_with_steps_only_hides_nothing_and_an_rmssd_is_never_the_sdnn() {
        let view = compose(&[day("apple-sante", json!({ "pas": 8000 })), band()]);
        assert_eq!(view["pas"], 8000);
        assert!(!view.contains_key("distance_km"), "the activity comes whole from one source");
        assert_eq!((&view["sommeil_total_h"], &view["spo2_pct"]), (&json!(7.5), &json!(97)));
        assert!(!view.contains_key("vfc_ms"));
        assert_eq!(more(&view)["heart_rate_variability_rmssd_avg"], 31.0);
        assert!(more(&view).get("other").is_none(), "what has no group follows the strongest source");
    }

    #[test]
    fn a_source_is_complete_from_four_fifths_of_the_best_and_the_share_can_change() {
        let watch = |total: f64, steps: u64| {
            day("apple-sante", json!({ "sommeil_total_h": total, "sommeil_profond_h": 1.0, "pas": steps, "kcal_actives": 9 }))
        };
        let other = day("open-wearables", json!({ "sommeil_total_h": 10.0, "sommeil_profond_h": 2.0, "pas": 1000 }));
        let just = compose(&[watch(8.0, 800), other.clone()]);
        assert_eq!((&just["sommeil_total_h"], &just["pas"]), (&json!(8.0), &json!(800)));
        assert_eq!(just["source"], "apple-sante", "a day filled by one source is its row");
        let under = compose(&[watch(7.9, 799), other.clone()]);
        assert_eq!(under, other);
        let rules = Rules::parse("", "0.5");
        assert_eq!(compose_day(&rules, &[watch(7.9, 799), other.clone()]).unwrap()["sommeil_total_h"], 7.9);
        for wrong in ["", "2", "-1", "NaN", "x"] {
            assert_eq!(compose_day(&Rules::parse("", wrong), &[watch(7.9, 799), other.clone()]).unwrap(), other);
        }
    }

    #[test]
    fn the_order_can_change_and_zeros_hide_nothing() {
        let rows =
            ["kalios", "open-wearables", "apple-sante", "zzz", "aaa"].map(|name| day(name, json!({ "pas": 5 })));
        assert_eq!(compose(&rows)["source"], "apple-sante");
        let google = day("google-health", json!({ "pas": 5 }));
        assert_eq!(compose(&[rows[1].clone(), google.clone()])["source"], "google-health");
        assert_eq!(compose(&[google, rows[2].clone()])["source"], "apple-sante");
        assert_eq!(compose(&rows[..2])["source"], "open-wearables");
        assert_eq!(compose(&rows[3..])["source"], "aaa");
        let rules = Rules::parse(" open-wearables , apple-sante ", "");
        assert_eq!(compose_day(&rules, &rows).unwrap()["source"], "open-wearables");
        assert!(compose_day(&rules, &[]).is_none());

        let empty = day("apple-sante", json!({ "pas": 0, "kcal_actives": 0, "spo2_pct": 0, "poids_kg": 70.0 }));
        let view = compose(&[empty, day("kalios", json!({ "pas": 50, "spo2_pct": 95, "poids_kg": 71.0 }))]);
        assert_eq!((&view["pas"], &view["spo2_pct"], &view["poids_kg"]), (&json!(50), &json!(95), &json!(70.0)));
        assert!(!view.contains_key("kcal_actives"));
    }

    #[test]
    fn an_empty_measure_hides_nothing_and_a_negative_temperature_is_one() {
        let watch = day(
            "apple-sante",
            json!({ "temp_poignet_c": -0.4, "extra": r#"{"heart_rate_variability_rmssd_avg":null}"# }),
        );
        let other = day(
            "open-wearables",
            json!({ "temp_poignet_c": 0.2, "extra": r#"{"heart_rate_variability_rmssd_avg":42}"# }),
        );
        let view = compose(&[watch, other.clone()]);
        assert_eq!(view["temp_poignet_c"], -0.4);
        assert_eq!(more(&view)["heart_rate_variability_rmssd_avg"], 42);
        let usual = day("apple-sante", json!({ "temp_poignet_c": 0.0 }));
        assert_eq!(compose(&[usual, other])["temp_poignet_c"], 0.0);
    }

    #[test]
    fn a_night_of_phases_without_a_total_still_counts() {
        let watch = day("apple-sante", json!({ "sommeil_profond_h": 1.5 }));
        let other = day("kalios", json!({ "sommeil_total_h": 8.0 }));
        assert_eq!(compose(&[watch.clone(), other])["sommeil_profond_h"], 1.5);
        let exact = |source: &str, total: f64| day(source, json!({ "sommeil_total_h": total, "sommeil_profond_h": 1.0 }));
        let view = compose(&[exact("apple-sante", 6.8), exact("open-wearables", 8.5)]);
        assert_eq!(view["sommeil_total_h"], 6.8, "exactly four fifths");
    }

    #[test]
    fn every_daily_column_has_one_place() {
        let placed: Vec<&str> = GROUPS
            .iter()
            .flat_map(|group| group.columns.iter().copied())
            .chain(["date", "source", "origine", "extra"])
            .collect();
        for (column, _, _) in super::super::model::DAILY_COLUMNS {
            assert_eq!(placed.iter().filter(|name| *name == column).count(), 1, "{column}");
        }
    }

    fn session(source: &str, id: &str, start: &str, end: &str) -> Row {
        row(json!({ "source": source, "id_seance": id, "date": start[..10],
                    "debut": format!("{start}+01:00"), "fin": format!("{end}+01:00") }))
    }

    fn ids(rows: &[Row]) -> Vec<&str> {
        rows.iter().map(|row| text(row, "id_seance")).collect()
    }

    fn distinct(rows: &[Row]) -> Vec<Row> {
        let rules = Rules::parse("", "");
        let forward = distinct_sessions(&rules, rows.iter().cloned());
        let backward = distinct_sessions(&rules, rows.iter().rev().cloned());
        assert_eq!(forward, backward, "the order of arrival changes nothing");
        forward
    }

    #[test]
    fn half_covered_sessions_count_once() {
        let walk = session("apple-sante", "a", "2026-01-06T12:00:00", "2026-01-06T13:00:00");
        let half = session("open-wearables", "b", "2026-01-06T12:30:00", "2026-01-06T13:30:00");
        let less = session("open-wearables", "c", "2026-01-06T12:31:00", "2026-01-06T13:31:00");
        let kept = distinct(&[walk.clone(), half]);
        assert_eq!(ids(&kept), ["a"]);
        assert_eq!(more(&kept[0])["doublons"], json!([{ "source": "open-wearables", "id_seance": "b" }]));
        assert_eq!(ids(&distinct(&[walk, less])), ["a", "c"]);
    }

    #[test]
    fn sessions_are_compared_across_sources_only_and_across_midnight() {
        let late = session("apple-sante", "a", "2026-01-06T23:40:00", "2026-01-07T00:20:00");
        let next = session("open-wearables", "b", "2026-01-07T00:00:00", "2026-01-07T00:21:00");
        assert_eq!(ids(&distinct(&[late.clone(), next])), ["a"]);
        let again = session("apple-sante", "z", "2026-01-06T23:40:00", "2026-01-07T00:20:00");
        assert_eq!(distinct(&[late, again]).len(), 2, "one source is trusted about its own sessions");
    }

    #[test]
    fn several_sessions_of_one_source_cover_a_long_one_but_two_sources_do_not() {
        let long = session("kalios", "long", "2026-01-06T10:00:00", "2026-01-06T11:00:00");
        let first = session("apple-sante", "a", "2026-01-06T10:00:00", "2026-01-06T10:16:00");
        let second = session("apple-sante", "b", "2026-01-06T10:20:00", "2026-01-06T10:36:00");
        assert_eq!(ids(&distinct(&[long.clone(), first.clone(), second])), ["a", "b"]);
        let other = session("open-wearables", "c", "2026-01-06T10:20:00", "2026-01-06T10:36:00");
        assert_eq!(distinct(&[long, first, other]).len(), 3);
    }

    #[test]
    fn unknown_times_are_kept_and_the_duration_replaces_a_missing_end() {
        let walk = session("apple-sante", "a", "2026-01-06T12:00:00", "2026-01-06T13:00:00");
        let mut open = session("open-wearables", "b", "2026-01-06T12:10:00", "2026-01-06T12:20:00");
        open.remove("fin");
        assert_eq!(distinct(&[walk.clone(), open.clone()]).len(), 2);
        open.insert("duree_min".into(), json!(30.0));
        assert_eq!(distinct(&[walk.clone(), open.clone()]).len(), 1);
        open.insert("duree_min".into(), json!(1e18));
        assert_eq!(distinct(&[walk.clone(), open.clone()]).len(), 2, "an absurd duration is not compared");
        open.insert("duree_min".into(), json!(30.0));
        open.insert("debut".into(), "2026-01-06T12:10:00".into());
        assert_eq!(distinct(&[walk.clone(), open.clone()]).len(), 2, "a time without offset is not compared");
        open.remove("debut");
        assert_eq!(distinct(&[walk, open]).len(), 2);
    }
}
