//! Reads raw health records back from notes shaped `[<label>] <kind> <id>: <json>`.
//! The label is the source name; the neutral default `import-sante` and the legacy `Kalios` label
//! are two names for the same notes and are both read.

use super::ingest::{run_all, Context, Record, Summary, Written};
use super::normalize::KINDS;
use super::table::WriteError;
use arcula_core::{NoteStatus, State};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(super) enum Parsed {
    /// Not a raw record of this source: left alone.
    Other,
    Record(Record),
    /// A reason code and a message.
    Invalid(&'static str, String),
}

/// A reason code and a message.
type Refusal = (&'static str, String);
type Payload = (serde_json::Map<String, Value>, bool);

const SHAPE: &str = "Expected \"[Source] kind id: json\"";

/// Neutral label of the notes written for the imported health source (`ARCULA_NOTE_LABEL` overrides it).
pub(super) const DEFAULT_NOTE_LABEL: &str = "import-sante";
/// Label of the notes already stored under the former name: still read.
const LEGACY_NOTE_LABEL: &str = "kalios";

/// The label used when writing such notes: `ARCULA_NOTE_LABEL`, else the neutral default.
pub(super) fn note_label() -> String {
    std::env::var("ARCULA_NOTE_LABEL")
        .ok()
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| DEFAULT_NOTE_LABEL.to_owned())
}

/// The tag is the source itself, or (for the imported source) either of its two labels.
fn tag_matches(tag: &str, source: &str) -> bool {
    let tag = tag.trim();
    if tag.eq_ignore_ascii_case(source) {
        return true;
    }
    let label = note_label();
    let ours = |name: &str| name.eq_ignore_ascii_case(LEGACY_NOTE_LABEL) || name.eq_ignore_ascii_case(&label);
    ours(source) && ours(tag)
}

/// `[Tag] kind id: {json}` where the tag matches the source, ignoring case.
pub(super) fn parse(text: &str, source: &str) -> Parsed {
    let Some(rest) = text.trim_start().strip_prefix('[') else {
        return Parsed::Other;
    };
    let Some((tag, rest)) = rest.split_once(']') else {
        return Parsed::Other;
    };
    if !tag_matches(tag, source) {
        return Parsed::Other;
    }
    let Some((kind, rest)) = rest.trim_start().split_once(' ') else {
        return Parsed::Invalid("bad_note_shape", SHAPE.into());
    };
    let Some((id, json)) = rest.split_once(": ") else {
        return Parsed::Invalid("bad_note_shape", SHAPE.into());
    };
    match payload(json.trim()) {
        Ok((data, repaired)) => Parsed::Record(Record {
            kind: kind.to_owned(),
            id: id.trim().to_owned(),
            data,
            note: None,
            repaired,
        }),
        Err((reason, message)) => Parsed::Invalid(reason, message),
    }
}

/// The JSON object of a note, and whether stray characters after it were dropped.
///
/// The only repair is for characters left after a complete object. The first JSON value is
/// parsed; if it is an object and the rest holds nothing that could start more data (no letter,
/// digit, `{`, `[` or `"`), the rest is dropped. A second object, a value or text after the
/// object stays an error, and so does a truncated payload: nothing is ever guessed.
fn payload(json: &str) -> Result<Payload, Refusal> {
    let mut stream = serde_json::Deserializer::from_str(json).into_iter::<Value>();
    match stream.next() {
        Some(Ok(Value::Object(data))) => {
            let rest = &json[stream.byte_offset()..];
            if rest.trim().is_empty() {
                Ok((data, false))
            } else if rest
                .chars()
                .all(|c| !c.is_alphanumeric() && !matches!(c, '{' | '[' | '"'))
            {
                Ok((data, true))
            } else {
                Err((
                    "invalid_json",
                    "Invalid JSON: unexpected data after the object".into(),
                ))
            }
        }
        Some(Ok(_)) => Err(("not_object", "The payload must be a JSON object".into())),
        Some(Err(error)) => Err(("invalid_json", format!("Invalid JSON: {error}"))),
        None => Err(("invalid_json", "Invalid JSON: empty payload".into())),
    }
}

/// What a dry run and a write both report, with the notes read.
#[derive(Default, Serialize)]
pub(super) struct Scan {
    pub notes_scanned: u64,
    /// Notes of another source or of another form: never touched.
    pub ignored: u64,
    pub by_kind: BTreeMap<String, u64>,
    #[serde(flatten)]
    pub summary: Summary,
}

pub(super) struct Outcome {
    pub scan: Scan,
    /// Row counts, only when written.
    pub written: Option<Written>,
}

/// Reads every active note of the space, oldest first, and ingests them unless `dry_run`.
pub(super) fn run_notes(ctx: &mut Context<'_>, dry_run: bool) -> Result<Outcome, WriteError> {
    let mut scan = Scan::default();
    let mut records = Vec::new();
    for note in read_notes(ctx.state, ctx.account, ctx.space) {
        scan.notes_scanned += 1;
        match parse(&note.text, ctx.source) {
            Parsed::Other => scan.ignored += 1,
            Parsed::Invalid(reason, message) => {
                scan.summary.fail(
                    reason,
                    json!({"note": note.id, "reason": reason, "error": message}),
                );
            }
            Parsed::Record(mut record) => {
                record.note = Some(note.id);
                if KINDS.contains(&record.kind.as_str()) {
                    *scan.by_kind.entry(record.kind.clone()).or_default() += 1;
                }
                records.push(record);
            }
        }
    }
    let written = run_all(ctx, &records, dry_run, &mut scan.summary)?;
    Ok(Outcome {
        scan,
        written: (!dry_run).then_some(written),
    })
}

struct NoteText {
    id: String,
    text: String,
}

/// The active notes of the space, oldest first, then by id. A note has a title and a body:
/// the text is the body, or the title when the body is empty.
fn read_notes(state: &State, account: &str, space: &str) -> Vec<NoteText> {
    let mut notes: Vec<_> = state
        .notes_in(account, space)
        .into_iter()
        .filter(|note| matches!(note.status, NoteStatus::Active | NoteStatus::Confirmed))
        .map(|note| {
            let text = if note.body.trim().is_empty() {
                note.title.clone()
            } else {
                note.body.clone()
            };
            (
                note.created_at,
                NoteText {
                    id: note.id.clone(),
                    text,
                },
            )
        })
        .collect();
    // Replays must apply notes in one fixed order: oldest first, then by id.
    notes.sort_by(|a, b| (a.0, &a.1.id).cmp(&(b.0, &b.1.id)));
    notes.into_iter().map(|(_, note)| note).collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn data(text: &str) -> Result<(usize, bool), Refusal> {
        payload(text).map(|(map, repaired)| (map.len(), repaired))
    }

    #[test]
    fn a_clean_object_is_not_repaired() {
        assert_eq!(data(r#"{"steps":1}"#), Ok((1, false)));
        assert_eq!(data("{\"steps\":1}  \n"), Ok((1, false)));
    }

    #[test]
    fn stray_characters_after_a_complete_object_are_dropped_and_counted() {
        for text in [
            r#"{"steps":1}}"#,
            r#"{"steps":1} }}"#,
            r#"{"steps":1}```"#,
            r#"{"steps":1};"#,
            "{\"steps\":1}\u{200b}",
        ] {
            assert_eq!(data(text), Ok((1, true)), "{text}");
        }
    }

    #[test]
    fn more_data_or_truncation_stays_an_error() {
        for (text, reason) in [
            (r#"{"steps":1}{"steps":2}"#, "invalid_json"),
            (r#"{"steps":1} extra"#, "invalid_json"),
            (r#"{"steps":1}, 2"#, "invalid_json"),
            (r#"{"steps":1,"heart_ra"#, "invalid_json"),
            (r#"{"steps":"#, "invalid_json"),
            ("", "invalid_json"),
            ("[1]", "not_object"),
        ] {
            assert_eq!(data(text).unwrap_err().0, reason, "{text}");
        }
    }

    #[test]
    fn old_and_neutral_labels_are_both_read() {
        let note = "[Kalios] body 2026-01-05: {\"weight_kg\":70}";
        let neutral = "[import-sante] body 2026-01-05: {\"weight_kg\":70}";
        for (text, source) in [(note, "kalios"), (note, DEFAULT_NOTE_LABEL), (neutral, DEFAULT_NOTE_LABEL), (neutral, "kalios")] {
            assert!(matches!(parse(text, source), Parsed::Record(_)), "{text} / {source}");
        }
        // A label of another source stays untouched.
        assert!(matches!(parse(note, "apple-sante"), Parsed::Other));
        assert!(matches!(parse("[apple-sante] body x: {}", DEFAULT_NOTE_LABEL), Parsed::Other));
    }

    #[test]
    fn parse_flags_a_repaired_record_and_keeps_other_notes_alone() {
        let Parsed::Record(record) =
            parse("[Kalios] body 2026-01-05: {\"weight_kg\":70}}", "kalios")
        else {
            panic!("not a record");
        };
        assert!(record.repaired);
        assert_eq!(record.id, "2026-01-05");
        assert!(matches!(
            parse("[Other] body x: {}", "kalios"),
            Parsed::Other
        ));
        assert!(matches!(
            parse("[Kalios] body 2026-01-05", "kalios"),
            Parsed::Invalid("bad_note_shape", _)
        ));
    }
}
