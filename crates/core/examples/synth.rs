// Banc d essai : ajoute N notes fictives au journal d une base jetable.
use arcula_core::event::EventKind;
use arcula_core::store::{NewEvent, Store};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut store = Store::open(&args[1]).unwrap();
    let account = args[2].clone();
    let count: usize = args[3].parse().unwrap();
    let filler = "Note fictive de volume realiste pour le banc de mesure. ".repeat(24);
    let mut batch = Vec::new();
    for i in 0..count {
        batch.push(NewEvent {
            account: account.clone(),
            space: "bench".into(),
            kind: EventKind::NoteCreated,
            at: 1_700_000_000 + i as i64,
            actor: "bench".into(),
            payload: serde_json::json!({"note_id": format!("n{i}"), "title": format!("Note {i}"), "body": format!("{filler}{i}"), "tags": ["bench"]}),
        });
        if batch.len() == 2000 {
            store.append_batch(std::mem::take(&mut batch)).unwrap();
        }
    }
    store.append_batch(batch).unwrap();
}
