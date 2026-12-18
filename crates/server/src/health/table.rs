//! A base of the memory seen as typed rows: the cells of a row are text in the journal and
//! come back as numbers or text according to the column kind.

use arcula_core::{cell_text, typed_values, Base, BaseColumn, EventKind, NewEvent};
use serde_json::{json, Map, Value};

#[derive(Clone, Copy)]
pub(super) enum Change {
    Created,
    Updated,
    Unchanged,
}

pub(super) enum WriteError {
    /// A refusal the caller can read, like a base that lacks a column.
    Invalid(String),
    Internal,
}

/// A change waiting for the next flush.
enum Op {
    Add {
        id: String,
        values: Map<String, Value>,
        origin: Option<(String, String)>,
    },
    Supersede { old: String, id: String, values: Map<String, Value> },
}

pub(super) struct Table {
    id: String,
    name: String,
    columns: Vec<BaseColumn>,
    /// The id of each active row (rows not yet journaled have the id they will get) and its cells.
    rows: Vec<(String, Vec<String>)>,
    created_at: i64,
    /// Whether the base is already in the journal.
    stored: bool,
    pending: Vec<Op>,
}

/// Same value, comparing numbers by value (a stored 70 and a sent 70.0 are the same).
pub(super) fn same(old: &Value, new: &Value) -> bool {
    match (old.as_f64(), new.as_f64()) {
        (Some(old), Some(new)) if old.is_finite() && new.is_finite() => old == new,
        _ => old == new,
    }
}

/// An empty text and a missing cell are the same thing: a base does not keep empty cells.
fn blank(value: &Value) -> bool {
    value.is_null() || value.as_str().is_some_and(str::is_empty)
}

/// Whether two rows hold the same values, so that writing the second changes nothing.
pub(super) fn same_row(old: &Map<String, Value>, new: &Map<String, Value>) -> bool {
    let kept = |row: &Map<String, Value>| row.values().filter(|value| !blank(value)).count();
    kept(old) == kept(new)
        && new
            .iter()
            .filter(|(_, value)| !blank(value))
            .all(|(key, value)| old.get(key).is_some_and(|before| same(before, value)))
}

fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

impl Table {
    pub(super) fn new(name: &str, columns: Vec<BaseColumn>) -> Self {
        Self {
            id: new_id(),
            name: name.to_owned(),
            columns,
            rows: Vec::new(),
            created_at: arcula_core::now(),
            stored: false,
            pending: Vec::new(),
        }
    }

    pub(super) fn from_base(base: &Base) -> Self {
        Self {
            id: base.id.clone(),
            name: base.name.clone(),
            columns: base.columns.clone(),
            rows: base
                .active_rows()
                .map(|row| row.id.clone())
                .zip(base.rows.iter().cloned())
                .collect(),
            created_at: base.created_at,
            // A dropped base is brought back with its first new row.
            stored: !base.is_dropped(),
            pending: Vec::new(),
        }
    }

    fn typed(&self, cells: &[String]) -> Map<String, Value> {
        typed_values(&self.columns, cells)
    }

    fn cells(&self, values: &Map<String, Value>) -> Vec<String> {
        self.columns
            .iter()
            .map(|column| values.get(&column.name).map(cell_text).unwrap_or_default())
            .collect()
    }

    pub(super) fn rows(&self) -> impl Iterator<Item = Map<String, Value>> + '_ {
        self.rows.iter().map(|(_, cells)| self.typed(cells))
    }

    pub(super) fn insert(
        &mut self,
        values: Map<String, Value>,
        origin: Option<(String, String)>,
    ) {
        let cells = self.cells(&values);
        let id = new_id();
        self.pending.push(Op::Add { id: id.clone(), values: self.typed(&cells), origin });
        self.rows.push((id, cells));
    }

    /// Adds the row, or replaces the first row `found` accepts when the values differ.
    pub(super) fn upsert(
        &mut self,
        found: impl Fn(&Map<String, Value>) -> bool,
        desired: impl Fn(Option<&Map<String, Value>>) -> Map<String, Value>,
    ) -> Change {
        let position = self.rows.iter().position(|(_, cells)| found(&self.typed(cells)));
        let Some(position) = position else {
            self.insert(desired(None), None);
            return Change::Created;
        };
        let existing = self.typed(&self.rows[position].1);
        let next = desired(Some(&existing));
        if same_row(&existing, &next) {
            return Change::Unchanged;
        }
        let cells = self.cells(&next);
        let id = new_id();
        let old = std::mem::replace(&mut self.rows[position], (id.clone(), cells.clone())).0;
        self.pending.push(Op::Supersede { old, id, values: self.typed(&cells) });
        Change::Updated
    }

    /// The events that write what changed since the last call, in order: the base when it
    /// is new, then the rows added and superseded. Empty when nothing changed.
    pub(super) fn take_events(&mut self, account: &str, space: &str, author: &str) -> Vec<NewEvent> {
        let pending = std::mem::take(&mut self.pending);
        if pending.is_empty() {
            return Vec::new();
        }
        let now = arcula_core::now();
        let event = |kind: EventKind, payload: Value| NewEvent {
            account: account.to_owned(),
            space: space.to_owned(),
            kind,
            at: now,
            actor: author.to_owned(),
            payload,
        };
        let row = |id: &str, values: &Map<String, Value>| {
            json!({"id": id, "values": values, "at": now, "author": author, "source": "health_ingest"})
        };
        let mut events = Vec::new();
        if !self.stored {
            self.stored = true;
            events.push(event(
                EventKind::BaseCreated,
                json!({"id": self.id, "name": self.name, "columns": self.columns, "created_at": self.created_at}),
            ));
        }
        let mut added: Vec<Value> = Vec::new();
        let flush_added = |added: &mut Vec<Value>, events: &mut Vec<NewEvent>, base: &str| {
            if !added.is_empty() {
                events.push(event(EventKind::RowsAdded, json!({"base": base, "rows": std::mem::take(added)})));
            }
        };
        for op in pending {
            match op {
                Op::Add { id, values, origin } => {
                    let mut item = row(&id, &values);
                    if let Some((app, id)) = origin {
                        item["origin"] = json!([app, id]);
                    }
                    added.push(item);
                }
                Op::Supersede { old, id, values } => {
                    flush_added(&mut added, &mut events, &self.id);
                    events.push(event(
                        EventKind::RowSuperseded,
                        json!({"base": self.id, "row": old, "reason": "Changed by health_ingest", "new": row(&id, &values)}),
                    ));
                }
            }
        }
        flush_added(&mut added, &mut events, &self.id);
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn column(name: &str) -> BaseColumn {
        BaseColumn { name: name.into(), kind: "text".into(), required: false }
    }

    fn values(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn an_empty_cell_and_a_missing_one_are_the_same_so_nothing_is_rewritten() {
        let mut table = Table::new("t", vec![column("k"), column("note")]);
        table.insert(values(json!({ "k": "a", "note": "" })), None);
        let found = |row: &Map<String, Value>| row.get("k") == Some(&json!("a"));
        // The stored row has no note; the new one carries an empty one.
        let change = table.upsert(found, |_| values(json!({ "k": "a", "note": "" })));
        assert!(matches!(change, Change::Unchanged));
        let change = table.upsert(found, |_| values(json!({ "k": "a" })));
        assert!(matches!(change, Change::Unchanged));
        let change = table.upsert(found, |_| values(json!({ "k": "a", "note": "x" })));
        assert!(matches!(change, Change::Updated));
        // A value that comes back to empty is a real change.
        let change = table.upsert(found, |_| values(json!({ "k": "a", "note": "" })));
        assert!(matches!(change, Change::Updated));
    }

    #[test]
    fn rows_with_the_same_numbers_written_differently_are_the_same() {
        assert!(same_row(&values(json!({ "pas": 70 })), &values(json!({ "pas": 70.0, "extra": "" }))));
        assert!(!same_row(&values(json!({ "pas": 70 })), &values(json!({ "pas": 71 }))));
    }
}
