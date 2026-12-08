//! A base of the memory seen as typed rows: the cells of a row are text in the journal and
//! come back as numbers or text according to the column kind.

use super::model::ColumnKind;
use arcula_core::{Base, BaseColumn};
use serde_json::{json, Map, Number, Value};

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

pub(super) struct Table {
    id: String,
    name: String,
    columns: Vec<BaseColumn>,
    rows: Vec<Vec<String>>,
    created_at: i64,
    dirty: bool,
}

fn kind_of(column: &BaseColumn) -> Option<ColumnKind> {
    match column.kind.as_str() {
        "date" => Some(ColumnKind::Date),
        "integer" => Some(ColumnKind::Integer),
        "number" => Some(ColumnKind::Number),
        "text" => Some(ColumnKind::Text),
        _ => None,
    }
}

/// Same value, comparing numbers by value (a stored 70 and a sent 70.0 are the same).
pub(super) fn same(old: &Value, new: &Value) -> bool {
    match (old.as_f64(), new.as_f64()) {
        (Some(old), Some(new)) if old.is_finite() && new.is_finite() => old == new,
        _ => old == new,
    }
}

fn cell(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Number(number) => match number.as_i64() {
            Some(whole) => whole.to_string(),
            None => match number.as_f64() {
                Some(float) if float.fract() == 0.0 && float.abs() < 1e15 => {
                    (float as i64).to_string()
                }
                _ => number.to_string(),
            },
        },
        other => other.to_string(),
    }
}

impl Table {
    pub(super) fn new(name: &str, columns: Vec<BaseColumn>) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name: name.to_owned(),
            columns,
            rows: Vec::new(),
            created_at: arcula_core::now(),
            dirty: false,
        }
    }

    pub(super) fn from_base(base: &Base) -> Self {
        Self {
            id: base.id.clone(),
            name: base.name.clone(),
            columns: base.columns.clone(),
            rows: base.rows.clone(),
            created_at: base.created_at,
            dirty: false,
        }
    }

    fn typed(&self, cells: &[String]) -> Map<String, Value> {
        let mut values = Map::new();
        for (column, text) in self.columns.iter().zip(cells) {
            if text.is_empty() {
                continue;
            }
            let value = match kind_of(column) {
                Some(ColumnKind::Integer) => text.parse::<i64>().map(Value::from).ok(),
                Some(ColumnKind::Number) => text
                    .parse::<f64>()
                    .ok()
                    .and_then(Number::from_f64)
                    .map(Value::Number),
                _ => None,
            };
            values.insert(column.name.clone(), value.unwrap_or_else(|| json!(text)));
        }
        values
    }

    fn cells(&self, values: &Map<String, Value>) -> Vec<String> {
        self.columns
            .iter()
            .map(|column| values.get(&column.name).map(cell).unwrap_or_default())
            .collect()
    }

    pub(super) fn rows(&self) -> impl Iterator<Item = Map<String, Value>> + '_ {
        self.rows.iter().map(|cells| self.typed(cells))
    }

    /// Adds the row, or replaces the first row `found` accepts when the values differ.
    pub(super) fn upsert(
        &mut self,
        found: impl Fn(&Map<String, Value>) -> bool,
        desired: impl Fn(Option<&Map<String, Value>>) -> Map<String, Value>,
    ) -> Change {
        let position = self.rows.iter().position(|cells| found(&self.typed(cells)));
        let Some(position) = position else {
            let row = self.cells(&desired(None));
            self.rows.push(row);
            self.dirty = true;
            return Change::Created;
        };
        let existing = self.typed(&self.rows[position]);
        let next = desired(Some(&existing));
        let unchanged = next.len() == existing.len()
            && next
                .iter()
                .all(|(key, value)| existing.get(key).is_some_and(|old| same(old, value)));
        if unchanged {
            return Change::Unchanged;
        }
        self.rows[position] = self.cells(&next);
        self.dirty = true;
        Change::Updated
    }

    /// Whether something changed since the last call, then clears the mark.
    pub(super) fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    /// The payload of the `base_imported` event that writes the whole table.
    pub(super) fn payload(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "columns": self.columns,
            "rows": self.rows,
            "created_at": self.created_at,
        })
    }
}
