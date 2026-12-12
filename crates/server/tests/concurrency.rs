// SPDX-License-Identifier: AGPL-3.0-only
//! Banc de concurrence : 20 clients HTTP simultanés sur un vrai serveur et une base jetable.
//!
//! Lectures, écritures, idempotence par origine, supersede, retrait, restauration, épingle,
//! étiquettes et janitor en même temps, sur deux comptes. La graine est affichée au lancement
//! (`ARCULA_SEED=<graine>` rejoue les mêmes choix d'opérations ; l'entrelacement des fils
//! reste celui de la machine). `ARCULA_CLIENTS` (20 par défaut, multiple de 20) et
//! `ARCULA_STEPS` (120 par défaut) règlent la charge.
//!
//! Invariants vérifiés à la fin, dans le journal de chaque compte :
//! - chaîne de hachage intacte ;
//! - aucune note perdue (toute création acquittée est dans le journal) ni dupliquée
//!   (aucun événement de création sans acquittement, aucun identifiant ni texte en double) ;
//! - idempotence : une même origine envoyée en même temps par tous les clients donne une
//!   seule note, un seul `created`, les autres `replayed` ;
//! - une note a au plus un successeur vivant (pas de fourche ; une version retirée n'en est pas une), tout supersede acquitté existe ;
//! - le janitor ne retire rien quand tous les textes sont uniques ;
//! - aucun verrou bloquant : pas de `store_unavailable`, d'erreur interne ni de « locked »,
//!   et chaque appel répond en moins de 10 s ;
//! - aucune fuite entre comptes, ni de l'espace privé vers une clé qui ne le lit pas.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use arcula_core::{EventKind, NoteStatus, Store};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Barrier, Mutex};
use std::time::{Duration, Instant};

const ACCOUNTS: [&str; 2] = ["amber", "violet"];
const PAIRS: usize = 6;
const MAX_LATENCY: Duration = Duration::from_secs(10);
const BAD_CODES: [&str; 3] = ["store_unavailable", "internal_error", "janitor_failed"];

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

#[derive(Default)]
struct Log {
    violations: Mutex<Vec<String>>,
    calls: AtomicUsize,
    slowest: Mutex<(Duration, String)>,
    per_tool: Mutex<BTreeMap<String, (usize, usize)>>,
}

impl Log {
    fn violation(&self, message: String) {
        self.violations.lock().unwrap().push(message);
    }
    fn record(&self, tool: &str, elapsed: Duration, failed: bool) {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let mut slowest = self.slowest.lock().unwrap();
        if elapsed > slowest.0 {
            *slowest = (elapsed, tool.to_string());
        }
        if elapsed > MAX_LATENCY {
            self.violation(format!("{tool}: {elapsed:?} de réponse (verrou bloquant ?)"));
        }
        let mut per_tool = self.per_tool.lock().unwrap();
        let entry = per_tool.entry(tool.to_string()).or_default();
        entry.0 += 1;
        entry.1 += usize::from(failed);
    }
}

struct Client<'a> {
    agent: ureq::Agent,
    url: String,
    auth: String,
    log: &'a Log,
    /// Marqueurs qui ne doivent jamais apparaître dans les réponses de cette clé.
    forbidden: Vec<&'static str>,
}

impl<'a> Client<'a> {
    fn new(url: &str, key: &str, log: &'a Log, forbidden: Vec<&'static str>) -> Self {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .into();
        Self { agent, url: format!("{url}/mcp"), auth: format!("Bearer {key}"), log, forbidden }
    }

    /// `Ok(valeur)` ou `Err(code d'erreur de l'outil)`. Toute anomalie de transport ou de
    /// verrou est consignée comme violation.
    fn call(&self, tool: &str, args: Value) -> Result<Value, String> {
        let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":tool,"arguments":args}})
        .to_string();
        let start = Instant::now();
        let sent = self
            .agent
            .post(&self.url)
            .header("Authorization", &self.auth)
            .header("Content-Type", "application/json")
            .send(body);
        let elapsed = start.elapsed();
        let mut response = match sent {
            Ok(response) => response,
            Err(error) => {
                self.log.record(tool, elapsed, true);
                self.log.violation(format!("{tool}: transport ou HTTP : {error}"));
                return Err("transport".into());
            }
        };
        let value: Value = match response.body_mut().read_json() {
            Ok(value) => value,
            Err(error) => {
                self.log.record(tool, elapsed, true);
                self.log.violation(format!("{tool}: réponse illisible : {error}"));
                return Err("illisible".into());
            }
        };
        let text = value["result"]["content"][0]["text"].as_str().unwrap_or("").to_string();
        let lowered = text.to_lowercase();
        if lowered.contains("locked") || lowered.contains("busy") || lowered.contains("occupé") {
            self.log.violation(format!("{tool}: verrou signalé : {text}"));
        }
        for marker in &self.forbidden {
            if text.contains(marker) {
                self.log.violation(format!("{tool}: fuite de « {marker} » : {text}"));
            }
        }
        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if value["result"]["isError"].as_bool() == Some(true) {
            let code = parsed["error"]["code"].as_str().unwrap_or("inconnu").to_string();
            self.log.record(tool, elapsed, true);
            if BAD_CODES.contains(&code.as_str()) {
                self.log.violation(format!("{tool}: erreur {code} : {text}"));
            }
            return Err(code);
        }
        self.log.record(tool, elapsed, false);
        Ok(parsed)
    }

    /// Appel dont une seule famille d'erreurs est normale (concurrence légitime).
    fn call_allowing(&self, tool: &str, args: Value, allowed: &[&str]) -> Option<Value> {
        match self.call(tool, args) {
            Ok(value) => Some(value),
            Err(code) => {
                if !allowed.contains(&code.as_str()) && code != "transport" && code != "illisible" {
                    self.log.violation(format!("{tool}: erreur inattendue {code}"));
                }
                None
            }
        }
    }
}

#[derive(Default)]
struct Ledger {
    /// (id, texte) des créations acquittées, supersedes compris.
    created: Vec<(String, String)>,
    /// (ancien, nouveau) des supersedes acquittés.
    superseded: Vec<(String, String)>,
    /// origine -> (id, issue) de chaque réponse.
    origins: BTreeMap<String, Vec<(String, String)>>,
    /// Tête de la chaîne que tous les éditeurs se disputent.
    head: Option<String>,
}

struct Account {
    name: &'static str,
    admin: String,
    reader: String,
    ledger: Mutex<Ledger>,
    barriers: Vec<Barrier>,
}

impl Account {
    fn pick(&self, rng: &mut Rng) -> Option<String> {
        let ledger = self.ledger.lock().unwrap();
        if ledger.created.is_empty() {
            return None;
        }
        Some(ledger.created[rng.below(ledger.created.len())].0.clone())
    }
    fn created(&self, id: &str, text: &str) {
        self.ledger.lock().unwrap().created.push((id.to_string(), text.to_string()));
    }
}

fn seed() -> u64 {
    std::env::var("ARCULA_SEED").ok().and_then(|value| value.parse().ok()).unwrap_or_else(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        (nanos as u64) ^ u64::from(std::process::id())
    })
}

fn other(account: &str) -> &'static str {
    ACCOUNTS.iter().find(|name| **name != account).unwrap()
}

fn worker(account: &Account, client: &Client, role: usize, seed: u64, steps: usize) {
    let mut rng = Rng(seed);
    let name = account.name;
    let serial = |step: usize, rng: &mut Rng| format!("probe {name} r{role} s{step} {:x}", rng.next());
    if role < 2 {
        // Idempotence : tous les clients de ce rôle envoient la même origine au même instant.
        for pair in 0..PAIRS {
            account.barriers[pair].wait();
            let origin = format!("{name}-pair{pair}");
            let text = format!("probe {name} {origin}");
            let args = json!({"space":"shared","notes":[{"text":text,"origin":["queue",origin]}]});
            if let Some(reply) = client.call_allowing("remember_many", args, &[]) {
                let id = reply[0]["fact"]["id"].as_str().unwrap_or("").to_string();
                let outcome = reply[0]["outcome"].as_str().unwrap_or("").to_string();
                let mut ledger = account.ledger.lock().unwrap();
                if outcome == "created" {
                    ledger.created.push((id.clone(), text));
                }
                ledger.origins.entry(origin).or_default().push((id, outcome));
            }
        }
    }
    for step in 0..steps {
        match role {
            0..=3 => {
                let choice = rng.below(10);
                match choice {
                    0..=5 => {
                        let space = if choice == 5 { "private" } else { "shared" };
                        let text = if choice == 5 {
                            format!("{} PRIV", serial(step, &mut rng))
                        } else {
                            serial(step, &mut rng)
                        };
                        let args = json!({"space":space,"text":text,"tags":["one"]});
                        if let Some(reply) = client.call_allowing("remember", args, &[]) {
                            account.created(reply["fact"]["id"].as_str().unwrap_or(""), &text);
                        }
                    }
                    6 => {
                        let (a, b) = (serial(step, &mut rng), serial(step, &mut rng));
                        let args = json!({"space":"shared","notes":[{"text":a},{"text":b}]});
                        if let Some(reply) = client.call_allowing("remember_many", args, &[]) {
                            for (item, text) in reply.as_array().unwrap().iter().zip([a, b]) {
                                account.created(item["fact"]["id"].as_str().unwrap_or(""), &text);
                            }
                        }
                    }
                    7 | 8 => {
                        if let Some(id) = account.pick(&mut rng) {
                            client.call_allowing("tags_set", json!({"id":id,"tags":["mixed"]}), &["note_replaced", "note_not_active"]);
                        }
                    }
                    _ => {
                        if let Some(id) = account.pick(&mut rng) {
                            client.call_allowing(
                                "pin",
                                json!({"id":id,"pinned":rng.below(2) == 0}),
                                &["note_not_active"],
                            );
                        }
                    }
                }
            }
            4..=6 => {
                let choice = rng.below(10);
                let head = account.ledger.lock().unwrap().head.clone();
                match (choice, head) {
                    (0..=3, Some(head)) => {
                        // Course sur la tête commune : un seul supersede peut gagner.
                        let text = serial(step, &mut rng);
                        let args = json!({"id":head,"text":text,"reason":"edit"});
                        if let Some(reply) = client.call_allowing("supersede", args, &["note_not_active"]) {
                            let new = reply["fact"]["id"].as_str().unwrap_or("").to_string();
                            let mut ledger = account.ledger.lock().unwrap();
                            ledger.created.push((new.clone(), text));
                            ledger.superseded.push((head.clone(), new.clone()));
                            if ledger.head.as_deref() == Some(head.as_str()) {
                                ledger.head = Some(new);
                            }
                        }
                    }
                    (0..=3, None) => {
                        let text = serial(step, &mut rng);
                        let args = json!({"space":"shared","text":text});
                        if let Some(reply) = client.call_allowing("remember", args, &[]) {
                            let id = reply["fact"]["id"].as_str().unwrap_or("").to_string();
                            let mut ledger = account.ledger.lock().unwrap();
                            ledger.created.push((id.clone(), text));
                            ledger.head.get_or_insert(id);
                        }
                    }
                    (4 | 5, _) => {
                        if let Some(id) = account.pick(&mut rng) {
                            client.call_allowing("retire", json!({"id":id,"reason":"banc"}), &[]);
                        }
                    }
                    (6, _) => {
                        if let Some(id) = account.pick(&mut rng) {
                            client.call_allowing("restore", json!({"id":id}), &["note_not_retired", "note_replaced"]);
                        }
                    }
                    (7, _) => {
                        if let Some(id) = account.pick(&mut rng) {
                            let text = serial(step, &mut rng);
                            let args = json!({"id":id,"text":text,"reason":"edit"});
                            if let Some(reply) = client.call_allowing("supersede", args, &["note_not_active"]) {
                                let new = reply["fact"]["id"].as_str().unwrap_or("").to_string();
                                let mut ledger = account.ledger.lock().unwrap();
                                ledger.created.push((new.clone(), text));
                                ledger.superseded.push((id, new));
                            }
                        }
                    }
                    _ => {
                        if let Some(id) = account.pick(&mut rng) {
                            client.call_allowing("history", json!({"id":id}), &[]);
                        }
                    }
                }
            }
            7 => {
                if step % 4 == 0 {
                    client.call_allowing("janitor_status", json!({}), &[]);
                    client.call_allowing("janitor_review", json!({}), &[]);
                    if let Some(report) = client.call_allowing("janitor_run", json!({"apply":true}), &[]) {
                        if report["applied"].as_u64() != Some(0) {
                            client.log.violation(format!(
                                "janitor_run a retiré des notes alors que tous les textes sont uniques : {report}"
                            ));
                        }
                    }
                } else {
                    client.call_allowing("list", json!({"limit":20}), &[]);
                }
            }
            _ => {
                match rng.below(8) {
                    0 => {
                        client.call_allowing("list", json!({"space":"shared","limit":20}), &[]);
                    }
                    1 => {
                        client.call_allowing("recall", json!({"query":"probe","limit":10}), &[]);
                    }
                    2 => {
                        client.call_allowing("spaces", json!({}), &[]);
                    }
                    3 => {
                        client.call_allowing("stats", json!({}), &[]);
                    }
                    4 => {
                        client.call_allowing("memory_search", json!({"query":"probe"}), &[]);
                    }
                    5 => {
                        if let Some(id) = account.pick(&mut rng) {
                            // Une note de l'espace privé est refusée à la clé lecteur : c'est normal.
                            client.call_allowing("read", json!({"id":id}), &["not_found", "space_not_allowed", "note_not_found"]);
                        }
                    }
                    6 => {
                        // Le lecteur n'écrit pas.
                        let args = json!({"space":"shared","text":"probe interdit"});
                        match client.call("remember", args) {
                            Ok(_) => client.log.violation("la clé lecteur a écrit".into()),
                            Err(code) if code == "transport" => {}
                            Err(_) => {}
                        }
                    }
                    _ => {
                        client.call_allowing("list", json!({"limit":50}), &[]);
                    }
                }
            }
        }
    }
}

fn verify(account: &Account, dir: &std::path::Path, client: &Client, log: &Log) {
    let name = account.name;
    let store = Store::open(dir.join("accounts").join(name).join("arcula.db")).unwrap();
    let events = store.events().unwrap();
    let verified = store.verify_chain().unwrap_or_else(|error| panic!("{name}: chaîne de hachage rompue : {error}"));
    assert_eq!(verified, events.len(), "{name}: chaîne partielle");

    let state = store.state().unwrap();
    let ledger = account.ledger.lock().unwrap();

    // Créations : ni perdues, ni dupliquées, ni sans acquittement.
    let mut created_events = Vec::new();
    for event in &events {
        if event.kind == EventKind::NoteCreated {
            created_events.push((
                event.payload["note_id"].as_str().unwrap_or("").to_string(),
                event.payload["body"].as_str().unwrap_or("").to_string(),
            ));
        }
    }
    let ids: BTreeSet<&String> = created_events.iter().map(|(id, _)| id).collect();
    assert_eq!(ids.len(), created_events.len(), "{name}: identifiant de note en double");
    let bodies: BTreeSet<&String> = created_events.iter().map(|(_, body)| body).collect();
    if bodies.len() != created_events.len() {
        let mut seen = BTreeSet::new();
        let duplicates: Vec<_> = created_events.iter().filter(|(_, body)| !seen.insert(body)).collect();
        log.violation(format!("{name}: {} note(s) dupliquée(s) : {duplicates:?}", duplicates.len()));
    }
    for (id, text) in &ledger.created {
        if !ids.contains(id) {
            log.violation(format!("{name}: création acquittée absente du journal : {id} ({text})"));
        }
    }
    let acknowledged: BTreeSet<&String> = ledger.created.iter().map(|(id, _)| id).collect();
    for (id, body) in &created_events {
        if !acknowledged.contains(id) {
            log.violation(format!("{name}: création dans le journal sans acquittement : {id} ({body})"));
        }
    }

    // Idempotence par origine.
    for (origin, replies) in &ledger.origins {
        let first = &replies[0].0;
        if replies.iter().any(|(id, _)| id != first) {
            log.violation(format!("{name}: origine {origin} : identifiants différents {replies:?}"));
        }
        let created = replies.iter().filter(|(_, outcome)| outcome == "created").count();
        if created != 1 {
            log.violation(format!("{name}: origine {origin} : {created} « created » au lieu d'un : {replies:?}"));
        }
        let source = format!("mcp origin queue:{origin}");
        let notes = state.notes.values().filter(|note| note.account == name && note.source.as_deref() == Some(source.as_str())).count();
        if notes != 1 {
            log.violation(format!("{name}: origine {origin} : {notes} notes dans le journal"));
        }
    }

    // Chaînes : au plus un successeur, tout supersede acquitté existe.
    let mut successors: BTreeMap<&str, usize> = BTreeMap::new();
    for note in state.notes.values().filter(|note| note.account == name) {
        // A retired successor is a rolled-back version, not a fork: only live ones count.
        if let (Some(previous), false) = (&note.replaces, note.status == NoteStatus::Retracted) {
            *successors.entry(previous.as_str()).or_default() += 1;
        }
    }
    for (previous, count) in &successors {
        if *count > 1 {
            log.violation(format!("{name}: la note {previous} a {count} successeurs (fourche)"));
        }
    }
    for (old, new) in &ledger.superseded {
        let found = state.notes.values().find(|note| note.account == name && note.id == *new);
        match found {
            Some(note) if note.replaces.as_deref() == Some(old.as_str()) => {}
            other => log.violation(format!("{name}: supersede acquitté {old} -> {new} absent ou incohérent : {:?}", other.map(|n| &n.replaces))),
        }
    }

    // Les comptes servis par l'outil stats concordent avec le journal.
    let active = state.notes.values().filter(|note| note.account == name && matches!(note.status, NoteStatus::Active | NoteStatus::Confirmed)).count();
    match client.call("stats", json!({})) {
        Ok(stats) => {
            if stats["active"].as_u64() != Some(active as u64) {
                log.violation(format!("{name}: stats.active={} mais {active} notes actives dans le journal", stats["active"]));
            }
        }
        Err(code) => log.violation(format!("{name}: stats en erreur {code}")),
    }
    eprintln!("{name}: {} événements, {} créations, {active} notes actives, chaîne ok", events.len(), created_events.len());
}

// Vert depuis le correctif (verrou par compte, transaction immédiate, versions remplacées intouchables).
// Rejeu d une graine : ARCULA_SEED=<graine> cargo test -p arcula-server --test concurrency -- --nocapture
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn twenty_concurrent_clients_keep_every_invariant() {
    let seed = seed();
    let clients: usize = std::env::var("ARCULA_CLIENTS").ok().and_then(|v| v.parse().ok()).unwrap_or(20);
    let steps: usize = std::env::var("ARCULA_STEPS").ok().and_then(|v| v.parse().ok()).unwrap_or(120);
    assert!(clients >= 20 && clients % 20 == 0, "ARCULA_CLIENTS doit être un multiple de 20");
    eprintln!("banc de concurrence seed={seed} clients={clients} steps={steps} (rejeu : ARCULA_SEED={seed})");

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let meta = Store::open(&path).unwrap();
    let mut accounts = Vec::new();
    for name in ACCOUNTS {
        meta.create_account(name, None).unwrap();
        let admin = meta.create_key(name, None).unwrap();
        let reader = meta.create_key_full(name, "lecteur", "memory", None, Some("shared:read")).unwrap().0;
        // Rôles 0 et 1 : tous leurs clients se retrouvent à chaque rendez-vous.
        let participants = clients / 20 * 2;
        accounts.push(Account {
            name,
            admin,
            reader,
            ledger: Mutex::default(),
            barriers: (0..PAIRS).map(|_| Barrier::new(participants)).collect(),
        });
    }
    let app = arcula_server::router_at(meta, false, path);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await.unwrap();
    });

    let log = Log::default();
    tokio::task::block_in_place(|| {
        for account in &accounts {
            let admin = Client::new(&url, &account.admin, &log, vec![other(account.name)]);
            for space in ["shared", "private"] {
                admin.call("space_create", json!({"name":space})).unwrap();
            }
        }
        let start = Instant::now();
        std::thread::scope(|scope| {
            for index in 0..clients {
                let (log, url, accounts) = (&log, &url, &accounts);
                scope.spawn(move || {
                    let account = &accounts[index % 2];
                    let role = index / 2 % 10;
                    let (key, mut forbidden) = if role >= 8 { (&account.reader, vec!["PRIV"]) } else { (&account.admin, Vec::new()) };
                    forbidden.push(other(account.name));
                    let client = Client::new(url, key, log, forbidden);
                    worker(account, &client, role, seed.wrapping_add(index as u64), steps);
                });
            }
        });
        let elapsed = start.elapsed().as_secs_f64();
        let calls = log.calls.load(Ordering::Relaxed);
        eprintln!("{calls} appels en {elapsed:.2}s ({:.0} appels/s)", calls as f64 / elapsed);
        let slowest = log.slowest.lock().unwrap();
        eprintln!("appel le plus lent : {} en {:?}", slowest.1, slowest.0);
        for (tool, (count, failed)) in log.per_tool.lock().unwrap().iter() {
            eprintln!("  {tool}: {count} appels, {failed} refus ou erreurs");
        }
        drop(slowest);
        for account in &accounts {
            let admin = Client::new(&url, &account.admin, &log, vec![other(account.name)]);
            verify(account, dir.path(), &admin, &log);
        }
    });
    let violations = log.violations.lock().unwrap();
    // Regroupées par famille (texte avant le premier « : » suivi d'un détail), 2 exemples chacune.
    let mut families: BTreeMap<String, Vec<&String>> = BTreeMap::new();
    for violation in violations.iter() {
        let key: String = violation.split(" : ").next().unwrap_or(violation).chars().take(60).collect();
        families.entry(key).or_default().push(violation);
    }
    let mut report = String::new();
    for (family, items) in &families {
        report.push_str(&format!("[{} x] {family}\n", items.len()));
        for item in items.iter().take(2) {
            report.push_str(&format!("      ex. {}\n", item.chars().take(300).collect::<String>()));
        }
    }
    assert!(violations.is_empty(), "seed={seed} : {} violation(s) :\n{report}", violations.len());
}
