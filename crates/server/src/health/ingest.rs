//! Idempotent upsert of normalized records into the health bases.

use super::journal;
use super::model::{
    self, ACTIVITIES, ACTIVITY_COLUMNS, DAILY, DAILY_COLUMNS, SYMPTOMS, SYMPTOM_COLUMNS,
};
use super::normalize::{normalize, Delta, Reject, Target, KINDS};
use super::table::{same, Change, Table, WriteError};
use super::view::{compose_day, distinct_sessions, Rules};
use arcula_core::{Base, State, Store};
use serde::ser::{SerializeSeq, Serializer};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Most records one call may carry (also the schema limit of the tool).
pub(super) const MAX_RECORDS: usize = 500;

/// Most rows one health base may hold: beyond it, a new row is refused with an explicit
/// `row_cap` error, so one source cannot grow a base without limit.
pub(super) const MAX_ROWS_PER_BASE: usize = 20_000;

/// The rows of one base, read once per call and indexed by (row key, source), so a big base
/// is not cloned again for every group.
struct BaseIndex {
    rows: usize,
    by_key: HashMap<(String, String), Map<String, Value>>,
}

impl BaseIndex {
    fn key_column(target: Target) -> &'static str {
        match target {
            Target::Daily => "date",
            Target::Activity => "id_seance",
            Target::Symptom => "id_entree",
        }
    }

    fn new(base: Option<&Base>, target: Target) -> Self {
        let Some(base) = base else {
            return Self { rows: 0, by_key: HashMap::new() };
        };
        let column = Self::key_column(target);
        let table = Table::from_base(base);
        let mut index = Self { rows: 0, by_key: HashMap::new() };
        for row in table.rows() {
            index.rows += 1;
            if let (Some(key), Some(source)) = (
                row.get(column).and_then(Value::as_str),
                row.get("source").and_then(Value::as_str),
            ) {
                index
                    .by_key
                    .insert((key.to_owned(), source.to_owned()), row);
            }
        }
        index
    }

    /// The row this source already holds for the key, if any.
    fn stored(&self, key: &str, source: &str) -> Option<&Map<String, Value>> {
        self.by_key.get(&(key.to_owned(), source.to_owned()))
    }

    /// Whether the row exists, without cloning the key.
    fn holds(&self, key: &str, source: &str) -> bool {
        self.by_key.contains_key(&(key.to_owned(), source.to_owned()))
    }
}

/// The explicit refusal written in the summary when a base is full.
fn row_cap_entry(name: &str, key: &str, rows: usize) -> Value {
    json!({
        "reason": "row_cap",
        "base": name,
        "key": key,
        "cap": MAX_ROWS_PER_BASE,
        "rows": rows,
    })
}

#[derive(Deserialize)]
pub(super) struct Record {
    pub kind: String,
    pub id: String,
    pub data: Map<String, Value>,
    /// The note a record was read from, for error messages.
    #[serde(skip)]
    pub note: Option<String>,
    /// The JSON of the note had stray characters after the object, which were dropped.
    #[serde(skip)]
    pub repaired: bool,
}

#[derive(Default, Serialize)]
pub(super) struct Counts {
    pub created: u64,
    pub updated: u64,
    pub unchanged: u64,
}

impl Counts {
    pub(super) fn tally(&mut self, change: Change) {
        match change {
            Change::Created => self.created += 1,
            Change::Updated => self.updated += 1,
            Change::Unchanged => self.unchanged += 1,
        }
    }
}

/// What a write did. Counts are per base row, not per record: records of one day and source
/// share a row.
#[derive(Default, Serialize)]
pub(super) struct Written {
    #[serde(flatten)]
    pub rows: Counts,
    /// Deprecated, kept so that no client breaks: the priority view of the daily base is no
    /// longer stored, it is computed on reading. `unchanged` counts the days composed by this call.
    pub view: Counts,
    /// Deprecated, same reason: the distinct sessions of the workouts of the call, computed on
    /// reading. `retired` counts the sessions that one stronger source covers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workouts_view: Option<SessionCounts>,
}

#[derive(Default, Serialize)]
pub(super) struct SessionCounts {
    #[serde(flatten)]
    pub rows: Counts,
    /// Sessions that the read-time view leaves out, counted under another one.
    pub retired: u64,
}

/// The warning that goes with the deprecated `view` and `workouts_view` fields.
pub(super) const VIEW_DEPRECATED: &str =
    "view and workouts_view are deprecated: the priority views are computed on reading, nothing is stored in them; the fields will be removed";

/// Most error entries and most unknown keys or types a summary lists.
pub(super) const MAX_LISTED: usize = 50;

/// What a run found, the same for a dry run and for a write.
#[derive(Default, Serialize)]
pub(super) struct Summary {
    /// Records that passed validation (written, or planned in a dry run).
    pub records_ok: u64,
    /// Records whose kind and row key (the date of a day, the id of a workout) are already
    /// stored for the source, or already seen earlier in the batch, whatever their `id`.
    pub duplicates: u64,
    /// Duplicates that change no value: a plain replay.
    pub identical: u64,
    /// Records that replace a value different from the one before it, earlier in the batch or
    /// in the base. The last record wins. A duplicate that does so is not `identical`.
    pub overwritten: u64,
    /// A sample of the replaced values, at most [`MAX_LISTED`]:
    /// `{type, key, field, old, new, note | index}`.
    pub overwrites: Vec<Value>,
    /// Integer fields given as a decimal and rounded to the nearest whole number.
    pub rounded: u64,
    /// Notes whose JSON had stray characters after a complete object, and was accepted.
    pub repaired: u64,
    /// Every error, not only the listed ones.
    pub errors_total: u64,
    /// Count of errors per reason code, over all the errors.
    pub errors_by_kind: BTreeMap<String, u64>,
    /// A sample of the errors: at most [`MAX_LISTED`], with the note id when read from notes.
    pub errors: Vec<Value>,
    /// `[{key, count}]`, most frequent first then by name, at most [`MAX_LISTED`].
    #[serde(serialize_with = "ranked_keys")]
    pub unknown_keys: BTreeMap<String, u64>,
    /// Keys of a day left out (identity or of no use), by name and count. Their values are never stored.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub dropped_keys: BTreeMap<String, u64>,
    /// What the caller should know: a retired kind that was redirected, for instance.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// `[{type, count}]` for the kinds that are not health kinds, same order and limit.
    #[serde(serialize_with = "ranked_types")]
    pub unknown_types: BTreeMap<String, u64>,
}

impl Summary {
    pub(super) fn warn(&mut self, message: String) {
        if !self.warnings.contains(&message) {
            self.warnings.push(message);
        }
    }

    fn take(&mut self, stats: Stats) {
        self.duplicates += stats.duplicates;
        self.identical += stats.identical;
        self.overwritten += stats.overwritten;
        let room = MAX_LISTED.saturating_sub(self.overwrites.len());
        self.overwrites
            .extend(stats.overwrites.into_iter().take(room));
    }

    pub(super) fn fail(&mut self, reason: &str, entry: Value) {
        self.errors_total += 1;
        *self.errors_by_kind.entry(reason.to_owned()).or_default() += 1;
        if self.errors.len() < MAX_LISTED {
            self.errors.push(entry);
        }
    }
}

fn ranked<S: Serializer>(
    counts: &BTreeMap<String, u64>,
    label: &str,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let mut sorted: Vec<_> = counts.iter().collect();
    sorted.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
    sorted.truncate(MAX_LISTED);
    let mut seq = serializer.serialize_seq(Some(sorted.len()))?;
    for (name, count) in sorted {
        seq.serialize_element(&json!({label: name, "count": count}))?;
    }
    seq.end()
}

fn ranked_keys<S: Serializer>(counts: &BTreeMap<String, u64>, s: S) -> Result<S::Ok, S::Error> {
    ranked(counts, "key", s)
}

fn ranked_types<S: Serializer>(counts: &BTreeMap<String, u64>, s: S) -> Result<S::Ok, S::Error> {
    ranked(counts, "type", s)
}

#[derive(Default, Serialize)]
pub(super) struct Report {
    #[serde(flatten)]
    pub summary: Summary,
    #[serde(flatten)]
    pub written: Written,
    /// What was kept for each record of kind `status_period`: the state read back.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub statuses: Vec<Value>,
}

pub(super) struct Context<'a> {
    pub store: &'a mut Store,
    /// The state of the memory when the call started.
    pub state: &'a State,
    pub account: &'a str,
    pub space: &'a str,
    pub source: &'a str,
    pub author: &'a str,
}

struct Group {
    target: Target,
    key: String,
    kinds: BTreeSet<&'static str>,
    values: Map<String, Value>,
    extra: Map<String, Value>,
    members: Vec<Member>,
    stats: Stats,
}

pub(super) fn error_entry(index: usize, record: &Record, reject: &Reject) -> Value {
    let mut entry = json!({
        "kind": record.kind,
        "id": record.id,
        "reason": reject.reason,
        "error": reject.message,
    });
    match &record.note {
        Some(note) => entry["note"] = json!(note),
        None => entry["index"] = json!(index),
    }
    entry
}

pub(super) fn run(ctx: &mut Context<'_>, records: &[Record]) -> Result<Report, WriteError> {
    if records.len() > MAX_RECORDS {
        return Err(WriteError::Invalid(format!(
            "records holds 1 to {MAX_RECORDS} items"
        )));
    }
    let mut report = Report::default();
    super::statuses::check_base(ctx, records)?;
    report.written = run_model(ctx, records, false, &mut report.summary, true)?;
    journal::run(ctx, records, &mut report.summary, &mut report.written)?;
    super::statuses::run(ctx, records, &mut report.summary, &mut report.written, &mut report.statuses)?;
    Ok(report)
}

/// Most groups (rows) written between two view refreshes. A slice is not one transaction: the
/// store commits each row on its own. A failure leaves the earlier slices written.
pub(super) const GROUP_SLICE: usize = 500;

/// Validates every record, counts what it found in `summary`, and writes unless `dry_run`.
/// The counters come from the state of the bases before the call, so a dry run and a write
/// report the same. The caller bounds the number of records.
pub(super) fn run_all(
    ctx: &mut Context<'_>,
    records: &[Record],
    dry_run: bool,
    summary: &mut Summary,
) -> Result<Written, WriteError> {
    run_model(ctx, records, dry_run, summary, false)
}

/// `journals`: the records of the two journals are left to `journal::run`, not counted as unknown.
fn run_model(
    ctx: &mut Context<'_>,
    records: &[Record],
    dry_run: bool,
    summary: &mut Summary,
    journals: bool,
) -> Result<Written, WriteError> {
    let mut groups: Vec<Group> = Vec::new();
    let mut positions: HashMap<(Target, String), usize> = HashMap::new();
    // The identity of a record is its kind and the key of its row: the date of a day, the id of
    // a workout. Two records with the same one are the same record, whatever their `id`.
    let mut seen: HashSet<(&'static str, Target, String)> = HashSet::new();
    for (index, record) in records.iter().enumerate() {
        if journals && (journal::handles(&record.kind) || super::statuses::handles(&record.kind)) {
            continue;
        }
        if !KINDS.contains(&record.kind.as_str()) {
            *summary
                .unknown_types
                .entry(record.kind.clone())
                .or_default() += 1;
        }
        let delta = match normalize(&record.kind, &record.id, &record.data) {
            Ok(delta) => delta,
            Err(reject) => {
                summary.fail(reject.reason, error_entry(index, record, &reject));
                continue;
            }
        };
        summary.records_ok += 1;
        summary.repaired += u64::from(record.repaired);
        summary.rounded += delta.rounded;
        for key in &delta.dropped {
            *summary.dropped_keys.entry(key.clone()).or_default() += 1;
        }
        for key in &delta.unknown {
            *summary.unknown_keys.entry(key.clone()).or_default() += 1;
        }
        let repeat = !seen.insert((delta.kind, delta.target, delta.key.clone()));
        let position = *positions
            .entry((delta.target, delta.key.clone()))
            .or_insert_with(|| {
                groups.push(Group::new(&delta));
                groups.len() - 1
            });
        groups[position].merge(delta, index, repeat);
    }

    // Read before any write: what the bases held when the call started. Each base is read
    // once and indexed, whatever the number of groups.
    let found_daily = find_base(ctx.state, ctx.account, ctx.space, DAILY);
    let found_activities = find_base(ctx.state, ctx.account, ctx.space, ACTIVITIES);
    let found_symptoms = find_base(ctx.state, ctx.account, ctx.space, SYMPTOMS);
    // Each base is indexed only when the call touches it.
    let daily_index = groups.iter().any(|group| group.target == Target::Daily)
        .then(|| BaseIndex::new(found_daily.as_ref(), Target::Daily));
    let activities_index = groups.iter().any(|group| group.target == Target::Activity)
        .then(|| BaseIndex::new(found_activities.as_ref(), Target::Activity));
    let symptoms_index = groups.iter().any(|group| group.target == Target::Symptom)
        .then(|| BaseIndex::new(found_symptoms.as_ref(), Target::Symptom));
    let index = |target: Target| match target {
        Target::Daily => daily_index.as_ref().unwrap(),
        Target::Activity => activities_index.as_ref().unwrap(),
        Target::Symptom => symptoms_index.as_ref().unwrap(),
    };
    for group in &mut groups {
        let stored = index(group.target).stored(&group.key, ctx.source);
        group.stats = group.analyze(stored, records);
    }
    if dry_run {
        for group in &mut groups {
            let index = index(group.target);
            if !index.holds(&group.key, ctx.source) && index.rows >= MAX_ROWS_PER_BASE {
                let name = match group.target {
                    Target::Daily => DAILY,
                    Target::Activity => ACTIVITIES,
                    Target::Symptom => SYMPTOMS,
                };
                summary.fail("row_cap", row_cap_entry(name, &group.key, index.rows));
                continue;
            }
            summary.take(std::mem::take(&mut group.stats));
        }
        return Ok(Written::default());
    }

    let mut written = Written::default();
    // Created, or checked against the model, when first written.
    let mut daily: Option<Table> = None;
    let mut activities: Option<Table> = None;
    let mut symptoms: Option<Table> = None;
    let mut dates = BTreeSet::new();
    // New rows of this call, per base, on top of the rows the base already held.
    let mut created_daily = 0usize;
    let mut created_activities = 0usize;
    let mut created_symptoms = 0usize;
    for slice in groups.chunks_mut(GROUP_SLICE) {
        for group in slice {
            let (slot, name, model_columns, index_rows, created) = match group.target {
                Target::Daily => (
                    &mut daily, DAILY, DAILY_COLUMNS, daily_index.as_ref().unwrap().rows, &mut created_daily,
                ),
                Target::Activity => (
                    &mut activities, ACTIVITIES, ACTIVITY_COLUMNS, activities_index.as_ref().unwrap().rows,
                    &mut created_activities,
                ),
                Target::Symptom => (
                    &mut symptoms, SYMPTOMS, SYMPTOM_COLUMNS, symptoms_index.as_ref().unwrap().rows,
                    &mut created_symptoms,
                ),
            };
            // A new row is refused once the base holds the cap, with an explicit error.
            let held = index(group.target).holds(&group.key, ctx.source);
            if !held && index_rows + *created >= MAX_ROWS_PER_BASE {
                summary.fail("row_cap", row_cap_entry(name, &group.key, index_rows + *created));
                continue;
            }
            let table = lazy(slot, ctx, name, model_columns)?;
            let change = table.upsert(
                |row| {
                    row.get(BaseIndex::key_column(group.target)).and_then(Value::as_str) == Some(group.key.as_str())
                        && row.get("source").and_then(Value::as_str) == Some(ctx.source)
                },
                |existing| group.apply(existing, ctx.source),
            );
            if let Change::Created = change {
                *created += 1;
            }
            written.rows.tally(change);
            summary.take(std::mem::take(&mut group.stats));
            if group.target == Target::Daily {
                dates.insert(group.key.clone());
            }
        }
        flush(ctx, daily.as_mut())?;
        flush(ctx, activities.as_mut())?;
        flush(ctx, symptoms.as_mut())?;
    }
    // Read-time views, for the clients that still look for the old fields: nothing is written.
    if let Some(daily) = &daily {
        for date in &dates {
            let rows: Vec<Map<String, Value>> =
                daily.rows().filter(|row| row.get("date").and_then(Value::as_str) == Some(date.as_str())).collect();
            if compose_day(Rules::configured(), &rows).is_some() {
                written.view.tally(Change::Unchanged);
            }
        }
    }
    if let Some(activities) = &activities {
        let all: Vec<Map<String, Value>> = activities.rows().collect();
        let kept = distinct_sessions(Rules::configured(), all.iter().cloned()).len();
        let mut counts = SessionCounts::default();
        counts.rows.unchanged = kept as u64;
        counts.retired = (all.len() - kept) as u64;
        written.workouts_view = Some(counts);
    }
    if !dates.is_empty() || activities.is_some() {
        summary.warn(VIEW_DEPRECATED.to_owned());
    }
    Ok(written)
}

/// Journals the base (when new) and the rows added or replaced since the last flush.
pub(super) fn flush(ctx: &mut Context<'_>, table: Option<&mut Table>) -> Result<(), WriteError> {
    let Some(table) = table else { return Ok(()) };
    let events = table.take_events(ctx.account, ctx.space, ctx.author);
    if events.is_empty() {
        return Ok(());
    }
    ctx.store
        .append_batch(events)
        .map_err(|_| WriteError::Internal)?;
    Ok(())
}

/// What one group adds to the summary, held back until the group is known to be kept.
#[derive(Default)]
struct Stats {
    duplicates: u64,
    identical: u64,
    overwritten: u64,
    overwrites: Vec<Value>,
}

/// One record of a group, with the values it carries.
struct Member {
    index: usize,
    kind: &'static str,
    /// Its kind and key were already in the batch.
    repeat: bool,
    values: Map<String, Value>,
    extra: Map<String, Value>,
}

impl Group {
    fn new(delta: &Delta) -> Self {
        Self {
            target: delta.target,
            key: delta.key.clone(),
            kinds: BTreeSet::new(),
            values: Map::new(),
            extra: Map::new(),
            members: Vec::new(),
            stats: Stats::default(),
        }
    }

    /// Duplicates and overwrites, replaying the records of the group in batch order on the row
    /// the source already holds (if any). The last record wins, so a value that differs from the
    /// one before it, in the batch or in the base, is an overwrite.
    fn analyze(&self, stored: Option<&Map<String, Value>>, records: &[Record]) -> Stats {
        let mut stats = Stats::default();
        let mut state = stored.cloned().unwrap_or_default();
        // A symptom is replaced whole: a stored label or note that the record omits is dropped,
        // which counts as a change for the first record of the group.
        let mut dropped = self.target == Target::Symptom
            && ["libelle", "note"]
                .iter()
                .any(|column| state.contains_key(*column) && !self.values.contains_key(*column));
        let mut extra: Map<String, Value> = state
            .remove("extra")
            .and_then(|text| {
                text.as_str()
                    .and_then(|text| serde_json::from_str(text).ok())
            })
            .unwrap_or_default();
        let held: BTreeSet<&str> = stored
            .and_then(|row| row.get("origine"))
            .and_then(Value::as_str)
            .and_then(|text| text.split_once(':'))
            .map(|(_, kinds)| kinds.split(',').collect())
            .unwrap_or_default();
        for member in &self.members {
            let record = &records[member.index];
            let mut changed = std::mem::take(&mut dropped);
            for (target, fields) in [(&mut state, &member.values), (&mut extra, &member.extra)] {
                for (field, new) in fields {
                    let old = target.get(field).cloned();
                    if let Some(old) = old.filter(|old| !same(old, new)) {
                        changed = true;
                        let mut entry = json!({
                            "type": member.kind,
                            "key": self.key,
                            "field": field,
                            "old": old,
                            "new": new,
                        });
                        match &record.note {
                            Some(note) => entry["note"] = json!(note),
                            None => entry["index"] = json!(member.index),
                        }
                        if stats.overwrites.len() < MAX_LISTED {
                            stats.overwrites.push(entry);
                        }
                    }
                    if new.is_null() {
                        target.remove(field);
                    } else {
                        target.insert(field.clone(), new.clone());
                    }
                }
            }
            if member.repeat || held.contains(member.kind) {
                stats.duplicates += 1;
                stats.identical += u64::from(!changed);
            }
            stats.overwritten += u64::from(changed);
        }
        stats
    }

    /// Later records win on a shared column, in batch order.
    fn merge(&mut self, delta: Delta, index: usize, repeat: bool) {
        self.members.push(Member {
            index,
            kind: delta.kind,
            repeat,
            values: delta.values.clone(),
            extra: delta.extra.clone(),
        });
        self.kinds.insert(delta.kind);
        self.values.extend(delta.values);
        self.extra.extend(delta.extra);
    }

    /// The full row after applying this group on the current row, if any.
    fn apply(&self, existing: Option<&Map<String, Value>>, source: &str) -> Map<String, Value> {
        // A symptom entry is replaced whole: an omitted label or note is cleared, not kept.
        let mut values = if self.target == Target::Symptom {
            Map::new()
        } else {
            existing.cloned().unwrap_or_default()
        };
        for (column, value) in &self.values {
            if value.is_null() {
                values.remove(column);
            } else {
                values.insert(column.clone(), value.clone());
            }
        }
        let mut extra: Map<String, Value> = values
            .get("extra")
            .and_then(Value::as_str)
            .and_then(|text| serde_json::from_str(text).ok())
            .unwrap_or_default();
        for (key, value) in &self.extra {
            if value.is_null() {
                extra.remove(key);
            } else {
                extra.insert(key.clone(), value.clone());
            }
        }
        match serde_json::to_string(&extra) {
            Ok(text) if !extra.is_empty() => values.insert("extra".into(), text.into()),
            _ => values.remove("extra"),
        };
        // The kinds that fed a row, sorted: replaying in any order gives the same text.
        let prefix = format!("{source}:");
        let mut kinds: BTreeSet<String> = self.kinds.iter().map(|kind| (*kind).into()).collect();
        if let Some(known) = values
            .get("origine")
            .and_then(Value::as_str)
            .and_then(|text| text.strip_prefix(&prefix))
        {
            kinds.extend(known.split(',').map(str::to_owned));
        }
        let kinds: Vec<_> = kinds.into_iter().collect();
        values.insert(
            "origine".into(),
            format!("{prefix}{}", kinds.join(",")).into(),
        );
        values.insert("source".into(), source.into());
        values
    }
}

fn lazy<'a>(
    slot: &'a mut Option<Table>,
    ctx: &Context<'_>,
    name: &str,
    columns: &model::ColumnTable,
) -> Result<&'a mut Table, WriteError> {
    if slot.is_none() {
        *slot = Some(ensure_table(ctx, name, columns)?);
    }
    slot.as_mut().ok_or(WriteError::Internal)
}

/// Finds a base of the space by name, ignoring case.
fn find_base(state: &State, account: &str, space: &str, name: &str) -> Option<Base> {
    state
        .bases
        .values()
        .find(|base| {
            base.account == account
                && base.space == space
                && base.name.to_lowercase() == name.to_lowercase()
        })
        .cloned()
}

/// Finds a base of the space by name (ignoring case) and checks its columns, or starts a
/// new one: it is journaled with its first row.
pub(super) fn ensure_table(
    ctx: &Context<'_>,
    name: &str,
    columns: &model::ColumnTable,
) -> Result<Table, WriteError> {
    let Some(base) = find_base(ctx.state, ctx.account, ctx.space, name) else {
        return Ok(Table::new(name, model::columns(columns)));
    };
    for (column, kind, _) in columns {
        if !base
            .columns
            .iter()
            .any(|held| held.name == *column && held.kind == kind.as_str())
        {
            return Err(WriteError::Invalid(format!(
                "Base \"{}\" lacks the column \"{column}\" of kind {kind:?}",
                base.name
            )));
        }
    }
    Ok(Table::from_base(&base))
}
