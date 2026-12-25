// SPDX-License-Identifier: AGPL-3.0-only
//! Tampon frontal : aucune ecriture perdue ni doublee quand Scribe est coupe, fige ou
//! redemarre. Scribe tourne ici dans son propre runtime pour pouvoir etre vraiment tue.
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use arcula_server::buffer::{router, Buffer, Config};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Arcula {
    runtime: Option<tokio::runtime::Runtime>,
}

impl Arcula {
    fn start(path: &Path, port: u16) -> Arcula {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let store = arcula_core::Store::open(path).unwrap();
        let app = arcula_server::router_at(store, false, path.to_path_buf());
        let listener = bind_retry(port);
        listener.set_nonblocking(true).unwrap();
        runtime.spawn(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            let _ = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await;
        });
        Arcula { runtime: Some(runtime) }
    }

    /// Coupure franche : le runtime entier tombe, sockets comprises.
    fn kill(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

fn bind_retry(port: u16) -> std::net::TcpListener {
    for _ in 0..100 {
        if let Ok(listener) = std::net::TcpListener::bind(("127.0.0.1", port)) {
            return listener;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("port {port} toujours occupe");
}

impl Drop for Arcula {
    fn drop(&mut self) {
        self.kill();
    }
}

fn nonblocking(listener: std::net::TcpListener) -> tokio::net::TcpListener {
    listener.set_nonblocking(true).unwrap();
    tokio::net::TcpListener::from_std(listener).unwrap()
}

fn free_port() -> u16 {
    std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port()
}

struct Reply {
    status: u16,
    head: String,
    body: String,
}

async fn http(addr: &str, method: &str, path: &str, key: Option<&str>, extra: &[(&str, &str)], body: &[u8]) -> Reply {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let mut head = format!("{method} {path} HTTP/1.1\r\nhost: {addr}\r\nconnection: close\r\ncontent-length: {}\r\ncontent-type: application/json\r\n", body.len());
    if let Some(key) = key {
        head.push_str(&format!("authorization: Bearer {key}\r\n"));
    }
    for (name, value) in extra {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(body).await.unwrap();
    let mut raw = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(60), stream.read_to_end(&mut raw)).await;
    let text = String::from_utf8_lossy(&raw).to_string();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    // Corps en transfert chunked : on garde le texte brut, suffisant pour les recherches.
    Reply { status, head: head.to_string(), body: rest.to_string() }
}

fn rpc(id: u64, tool: &str, args: Value) -> Vec<u8> {
    json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": tool, "arguments": args } })
        .to_string()
        .into_bytes()
}

struct Rig {
    _dir: tempfile::TempDir,
    path: PathBuf,
    arcula_port: u16,
    arcula: Arcula,
    buffer: Arc<Buffer>,
    front: String,
    key: String,
}

async fn rig(forward_secs: u64) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let key = store.create_key("alice", None).unwrap();
    drop(store);
    let arcula_port = free_port();
    let arcula = Arcula::start(&path, arcula_port);
    let mut cfg = Config::new(&format!("127.0.0.1:{arcula_port}"), &dir.path().join("buffer"));
    cfg.forward_timeout = Duration::from_secs(forward_secs);
    cfg.replay_every = Duration::from_millis(100);
    let buffer = Buffer::new(cfg).unwrap();
    tokio::spawn(buffer.clone().replay_loop());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let front = listener.local_addr().unwrap().to_string();
    let app = router(buffer.clone());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await;
    });
    // Attend que Scribe reponde.
    for _ in 0..100 {
        if http(&format!("127.0.0.1:{arcula_port}"), "GET", "/healthz", None, &[], b"").await.status == 200 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Rig { _dir: dir, path, arcula_port, arcula, buffer, front, key }
}

/// Titres des notes reellement presentes, tels que les voit un client.
async fn titles(front: &str, key: &str) -> Vec<String> {
    let reply = http(
        front,
        "POST",
        "/mcp",
        Some(key),
        &[],
        &rpc(900, "memory_search", json!({ "query": "tampon", "limit": 5000 })),
    )
    .await;
    let body = dechunk(&reply.body);
    let value: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let text = value["result"]["content"][0]["text"].as_str().unwrap_or("{}");
    let hits: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    let mut titles: Vec<String> = hits["results"]
        .as_array()
        .or_else(|| hits["hits"].as_array())
        .or_else(|| hits["notes"].as_array())
        .map(|list| {
            list.iter()
                .filter_map(|hit| hit["title"].as_str().or_else(|| hit["note"]["title"].as_str()).map(String::from))
                .collect()
        })
        .unwrap_or_default();
    titles.sort();
    titles
}

fn dechunk(raw: &str) -> String {
    if !raw.trim_start().starts_with(|c: char| c.is_ascii_hexdigit()) || raw.trim_start().starts_with('{') {
        return raw.to_string();
    }
    let mut out = String::new();
    let mut rest = raw;
    while let Some((size, tail)) = rest.split_once("\r\n") {
        let Ok(len) = usize::from_str_radix(size.trim(), 16) else { break };
        if len == 0 || tail.len() < len {
            break;
        }
        out.push_str(&tail[..len]);
        rest = tail[len..].trim_start_matches("\r\n");
    }
    out
}

async fn wait_drained(buffer: &Buffer, secs: u64) {
    for _ in 0..(secs * 20) {
        if buffer.queue.stats().pending == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("la file ne s'est pas videe : {:?} {:?}", buffer.queue.stats(), buffer.queue.last_error());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn everything_passes_through_when_arcula_is_up() {
    let rig = rig(5).await;
    let reply = http(&rig.front, "POST", "/mcp", Some(&rig.key), &[], &rpc(1, "memory_write", json!({"space":"inbox","title":"tampon direct","body":"x"}))).await;
    assert_eq!(reply.status, 200);
    assert!(dechunk(&reply.body).contains("tampon direct"), "{}", reply.body);
    assert_eq!(rig.buffer.queue.stats().pending, 0);
    let health = http(&rig.front, "GET", "/healthz", None, &[], b"").await;
    assert_eq!(health.status, 200);
    assert!(health.body.contains("\"buffer\""), "{}", health.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn writes_during_a_cut_are_queued_then_replayed_once_in_order() {
    let mut rig = rig(2).await;
    rig.arcula.kill();
    tokio::time::sleep(Duration::from_millis(200)).await;
    // Lecture pendant la panne : 503 clair avec Retry-After.
    let read = http(&rig.front, "POST", "/mcp", Some(&rig.key), &[], &rpc(1, "memory_search", json!({"query":"tampon"}))).await;
    assert_eq!(read.status, 503, "{}", read.head);
    assert!(read.head.to_ascii_lowercase().contains("retry-after: 5"), "{}", read.head);
    assert!(dechunk(&read.body).contains("arcula_indisponible"));
    // /healthz dit la verite et montre la file.
    let down = http(&rig.front, "GET", "/healthz", None, &[], b"").await;
    assert_eq!(down.status, 503);
    // Ecritures : mises en attente, reponse claire qui ne fait pas reessayer.
    for i in 0..30 {
        let reply = http(&rig.front, "POST", "/mcp", Some(&rig.key), &[], &rpc(10 + i, "memory_write", json!({"space":"inbox","title":format!("tampon {i:03}"),"body":"x"}))).await;
        assert_eq!(reply.status, 200);
        let body = dechunk(&reply.body);
        assert!(body.contains("\"queued\":true"), "{body}");
        assert!(body.contains("\"isError\":false"), "{body}");
    }
    assert_eq!(rig.buffer.queue.stats().pending, 30);
    assert!(http(&rig.front, "GET", "/healthz", None, &[], b"").await.body.contains("\"pending\":30"));
    // Retour de Scribe : rejeu automatique.
    rig.arcula = Arcula::start(&rig.path, rig.arcula_port);
    wait_drained(&rig.buffer, 30).await;
    let stats = rig.buffer.queue.stats();
    assert_eq!((stats.pending, stats.failed), (0, 0));
    let found = titles(&rig.front, &rig.key).await;
    let expected: Vec<String> = (0..30).map(|i| format!("tampon {i:03}")).collect();
    assert_eq!(found, expected, "zero perte, zero doublon");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_anonymous_write_never_keeps_its_body_in_the_buffer() {
    let mut rig = rig(2).await;
    // Serveur debout : le refus vient de Scribe, et rien n'attend en file.
    let refused = http(&rig.front, "POST", "/mcp", None, &[], &rpc(1, "memory_write", json!({"space":"inbox","title":"anonyme","body":"x"}))).await;
    assert_eq!(refused.status, 401, "{}", refused.head);
    assert_eq!(rig.buffer.queue.stats().pending, 0);
    // Serveur coupe : un corps sans jeton n'est jamais lu ni mis en attente.
    rig.arcula.kill();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let down = http(&rig.front, "POST", "/mcp", None, &[], &rpc(2, "memory_write", json!({"space":"inbox","title":"anonyme","body":"x"}))).await;
    assert_eq!(down.status, 503, "{}", down.head);
    assert_eq!(rig.buffer.queue.stats().pending, 0, "une requete anonyme ne doit pas entrer en file");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_frozen_arcula_is_treated_like_a_cut() {
    // Un serveur qui accepte les connexions et ne repond jamais : un processus fige (SIGSTOP).
    let mut rig = rig(1).await;
    rig.arcula.kill();
    let frozen = nonblocking(bind_retry(rig.arcula_port));
    let held = tokio::spawn(async move {
        let mut sockets = Vec::new();
        while let Ok((socket, _)) = frozen.accept().await {
            sockets.push(socket);
        }
    });
    let started = std::time::Instant::now();
    let reply = http(&rig.front, "POST", "/mcp", Some(&rig.key), &[], &rpc(1, "memory_write", json!({"space":"inbox","title":"tampon fige","body":"x"}))).await;
    assert!(dechunk(&reply.body).contains("\"queued\":true"), "{}", reply.body);
    assert!(started.elapsed() < Duration::from_secs(6), "la reponse doit venir vite : {:?}", started.elapsed());
    held.abort();
    tokio::time::sleep(Duration::from_millis(100)).await;
    rig.arcula = Arcula::start(&rig.path, rig.arcula_port);
    wait_drained(&rig.buffer, 30).await;
    assert_eq!(titles(&rig.front, &rig.key).await, vec!["tampon fige".to_string()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restart_in_the_middle_of_a_big_upload_loses_nothing() {
    let mut rig = rig(2).await;
    // Scribe meurt apres avoir lu le debut du corps : l'ecriture n'a pas ete appliquee.
    rig.arcula.kill();
    let dying = nonblocking(bind_retry(rig.arcula_port));
    let dier = tokio::spawn(async move {
        if let Ok((mut socket, _)) = dying.accept().await {
            let mut buf = vec![0u8; 64 * 1024];
            let _ = socket.read(&mut buf).await;
        }
    });
    let big = "A".repeat(20 * 1024 * 1024);
    let reply = http(&rig.front, "POST", "/mcp", Some(&rig.key), &[], &rpc(1, "memory_write", json!({"space":"inbox","title":"tampon gros","body":big}))).await;
    assert!(dechunk(&reply.body).contains("\"queued\":true"), "{}", &reply.body[..reply.body.len().min(300)]);
    let _ = dier.await;
    rig.arcula = Arcula::start(&rig.path, rig.arcula_port);
    wait_drained(&rig.buffer, 60).await;
    assert_eq!(titles(&rig.front, &rig.key).await, vec!["tampon gros".to_string()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replaying_the_same_queue_id_never_applies_twice() {
    let rig = rig(5).await;
    let direct = format!("127.0.0.1:{}", rig.arcula_port);
    let body = rpc(1, "memory_write", json!({"space":"inbox","title":"tampon unique","body":"x"}));
    for _ in 0..3 {
        let reply = http(&direct, "POST", "/mcp", Some(&rig.key), &[("x-arcula-queue-id", "abc-123")], &body).await;
        assert_eq!(reply.status, 200);
    }
    assert_eq!(titles(&direct, &rig.key).await, vec!["tampon unique".to_string()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_queue_survives_a_buffer_restart_and_a_full_queue_refuses_loudly() {
    let mut rig = rig(1).await;
    rig.arcula.kill();
    let reply = http(&rig.front, "POST", "/mcp", Some(&rig.key), &[], &rpc(1, "memory_write", json!({"space":"inbox","title":"tampon survivant","body":"x"}))).await;
    assert!(dechunk(&reply.body).contains("\"queued\":true"));
    // Nouveau tampon sur le meme dossier : la file est relue depuis le disque.
    let again = arcula_server::buffer::Queue::open(&rig.buffer.cfg.dir, 1024, Duration::from_secs(3600)).unwrap();
    assert_eq!(again.stats().pending, 1);
    // Plafond atteint : refus explicite, jamais de perte silencieuse.
    let refused = again.enqueue("zzz", "POST", "/mcp", &[], &vec![0u8; 4096]);
    assert!(matches!(refused, Err(arcula_server::buffer::QueueError::Full(_))));
}
