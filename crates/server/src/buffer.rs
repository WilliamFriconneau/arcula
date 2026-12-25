//! Tampon frontal de Scribe : un processus distinct qui reste debout quand Scribe est fige,
//! redemarre ou en deploiement. Tout passe tel quel quand Scribe repond. Quand il ne repond
//! pas, les ecritures sont mises en attente sur disque (SQLite synchronous=FULL + fichiers
//! fsyncs, ordre conserve) puis rejouees dans l'ordre des son retour, avec un identifiant de
//! file que le serveur utilise pour ne jamais appliquer deux fois la meme ecriture.
//! Les lectures recoivent un 503 clair : jamais de donnees perimees servies sans le dire.

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::{connect_info::ConnectInfo, Request, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::response::Response;
use hyper_util::client::legacy::{connect::HttpConnector, Client};
use hyper_util::rt::TokioExecutor;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

pub const QUEUE_ID_HEADER: &str = "x-arcula-queue-id";
const MAX_BODY: usize = 110 * 1024 * 1024;
const HOP: [&str; 9] = [
    "connection", "keep-alive", "proxy-authenticate", "proxy-authorization", "te", "trailer",
    "transfer-encoding", "upgrade", "proxy-connection",
];

#[derive(Clone)]
pub struct Config {
    /// Adresse de Scribe, par exemple `127.0.0.1:8792`.
    pub upstream: String,
    pub dir: PathBuf,
    pub max_bytes: u64,
    pub max_age: Duration,
    /// Delai de reponse de Scribe pour une ecriture avant de la mettre en attente.
    pub forward_timeout: Duration,
    pub replay_every: Duration,
    /// Commande lancee (sh -c) quand la file approche de ses plafonds ou qu'un rejeu echoue.
    pub alert_cmd: Option<String>,
}

impl Config {
    pub fn new(upstream: &str, dir: &Path) -> Config {
        Config {
            upstream: upstream.to_string(),
            dir: dir.to_path_buf(),
            max_bytes: 5 * 1024 * 1024 * 1024,
            max_age: Duration::from_secs(7 * 24 * 3600),
            forward_timeout: Duration::from_secs(30),
            replay_every: Duration::from_millis(1000),
            alert_cmd: None,
        }
    }
}

// ------------------------------------------------------------------ file sur disque

#[derive(Debug)]
pub enum QueueError {
    Full(String),
    Io(String),
}

pub struct Job {
    pub seq: i64,
    pub id: String,
    pub method: String,
    pub uri: String,
    pub headers: Vec<(String, String)>,
    pub attempts: i64,
}

#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub pending: i64,
    pub failed: i64,
    pub done: i64,
    pub pending_bytes: i64,
    pub oldest_pending_age_s: i64,
}

pub struct Queue {
    conn: Mutex<Connection>,
    bodies: PathBuf,
    max_bytes: u64,
    max_age: Duration,
}

impl Queue {
    pub fn open(dir: &Path, max_bytes: u64, max_age: Duration) -> Result<Queue, String> {
        let bodies = dir.join("bodies");
        std::fs::create_dir_all(&bodies).map_err(|e| e.to_string())?;
        let conn = Connection::open(dir.join("queue.db")).map_err(|e| e.to_string())?;
        conn.busy_timeout(Duration::from_secs(5)).map_err(|e| e.to_string())?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;
             CREATE TABLE IF NOT EXISTS jobs (
                 seq INTEGER PRIMARY KEY AUTOINCREMENT,
                 id TEXT NOT NULL UNIQUE,
                 ts INTEGER NOT NULL,
                 method TEXT NOT NULL,
                 uri TEXT NOT NULL,
                 headers TEXT NOT NULL,
                 body_len INTEGER NOT NULL,
                 state TEXT NOT NULL DEFAULT 'pending',
                 attempts INTEGER NOT NULL DEFAULT 0,
                 last_status INTEGER,
                 last_error TEXT,
                 done_at INTEGER);
             CREATE INDEX IF NOT EXISTS jobs_state ON jobs(state, seq);",
        )
        .map_err(|e| e.to_string())?;
        Ok(Queue { conn: Mutex::new(conn), bodies, max_bytes, max_age })
    }

    fn body_path(&self, id: &str) -> PathBuf {
        self.bodies.join(format!("{id}.bin"))
    }

    fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn stats(&self) -> Stats {
        let conn = self.db();
        let now = chrono::Utc::now().timestamp();
        let count = |state: &str| -> i64 {
            conn.query_row("SELECT count(*) FROM jobs WHERE state = ?1", [state], |r| r.get(0)).unwrap_or(0)
        };
        let (bytes, oldest): (i64, Option<i64>) = conn
            .query_row(
                "SELECT COALESCE(SUM(body_len), 0), MIN(ts) FROM jobs WHERE state = 'pending'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap_or((0, None));
        Stats {
            pending: count("pending"),
            failed: count("failed"),
            done: count("done"),
            pending_bytes: bytes,
            oldest_pending_age_s: oldest.map(|ts| (now - ts).max(0)).unwrap_or(0),
        }
    }

    pub fn has_pending(&self) -> bool {
        let conn = self.db();
        conn.query_row("SELECT 1 FROM jobs WHERE state = 'pending' LIMIT 1", [], |_| Ok(()))
            .optional()
            .ok()
            .flatten()
            .is_some()
    }

    /// Met une ecriture en attente. Le corps est ecrit et fsynce avant la ligne SQL : une ligne
    /// pending a toujours son corps.
    pub fn enqueue(
        &self,
        id: &str,
        method: &str,
        uri: &str,
        headers: &[(String, String)],
        body: &[u8],
    ) -> Result<i64, QueueError> {
        let stats = self.stats();
        if stats.pending_bytes as u64 + body.len() as u64 > self.max_bytes {
            return Err(QueueError::Full("la file d'attente a atteint sa taille maximale".into()));
        }
        if stats.pending > 0 && stats.oldest_pending_age_s as u64 > self.max_age.as_secs() {
            return Err(QueueError::Full("la plus ancienne ecriture en attente depasse l'age maximal".into()));
        }
        use std::io::Write;
        let path = self.body_path(id);
        let tmp = path.with_extension("tmp");
        let io = |e: std::io::Error| QueueError::Io(e.to_string());
        {
            let mut file = std::fs::File::create(&tmp).map_err(io)?;
            file.write_all(body).map_err(io)?;
            file.sync_all().map_err(io)?;
        }
        std::fs::rename(&tmp, &path).map_err(io)?;
        if let Ok(dir) = std::fs::File::open(&self.bodies) {
            let _ = dir.sync_all();
        }
        let headers = serde_json::to_string(headers).unwrap_or_else(|_| "[]".into());
        let conn = self.db();
        conn.execute(
            "INSERT INTO jobs (id, ts, method, uri, headers, body_len) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, chrono::Utc::now().timestamp(), method, uri, headers, body.len() as i64],
        )
        .map_err(|e| QueueError::Io(e.to_string()))?;
        Ok(conn.last_insert_rowid())
    }

    pub fn next_pending(&self) -> Option<Job> {
        let conn = self.db();
        conn.query_row(
            "SELECT seq, id, method, uri, headers, attempts FROM jobs WHERE state = 'pending' ORDER BY seq LIMIT 1",
            [],
            |r| {
                let headers: String = r.get(4)?;
                Ok(Job {
                    seq: r.get(0)?,
                    id: r.get(1)?,
                    method: r.get(2)?,
                    uri: r.get(3)?,
                    headers: serde_json::from_str(&headers).unwrap_or_default(),
                    attempts: r.get(5)?,
                })
            },
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn last_error(&self) -> Option<(Option<i64>, Option<String>, i64)> {
        let conn = self.db();
        conn.query_row("SELECT last_status, last_error, attempts FROM jobs ORDER BY seq DESC LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok()
    }

    pub fn read_body(&self, id: &str) -> std::io::Result<Vec<u8>> {
        std::fs::read(self.body_path(id))
    }

    pub fn mark_done(&self, job: &Job) {
        let _ = std::fs::remove_file(self.body_path(&job.id));
        let conn = self.db();
        let _ = conn.execute(
            "UPDATE jobs SET state = 'done', done_at = ?2, last_status = NULL, last_error = NULL WHERE seq = ?1",
            params![job.seq, chrono::Utc::now().timestamp()],
        );
        // Les lignes terminees se gardent un jour pour audit.
        let _ = conn.execute(
            "DELETE FROM jobs WHERE state = 'done' AND done_at < ?1",
            [chrono::Utc::now().timestamp() - 24 * 3600],
        );
    }

    /// File d'echecs visible : la ligne et son corps restent, jamais supprimes.
    pub fn mark_failed(&self, job: &Job, status: Option<u16>, error: &str) {
        let conn = self.db();
        let _ = conn.execute(
            "UPDATE jobs SET state = 'failed', last_status = ?2, last_error = ?3, attempts = attempts + 1 WHERE seq = ?1",
            params![job.seq, status.map(i64::from), error],
        );
    }

    pub fn bump(&self, job: &Job, status: Option<u16>, error: &str) {
        let conn = self.db();
        let _ = conn.execute(
            "UPDATE jobs SET attempts = attempts + 1, last_status = ?2, last_error = ?3 WHERE seq = ?1",
            params![job.seq, status.map(i64::from), error],
        );
    }
}

// ------------------------------------------------------------------ tampon

#[derive(Debug)]
pub enum Failure {
    Unreachable(String),
    Timeout,
}

pub struct Buffer {
    pub cfg: Config,
    pub queue: Queue,
    client: Client<HttpConnector, Body>,
    pub upstream_up: AtomicBool,
    last_alert: Mutex<Option<Instant>>,
}

impl Buffer {
    pub fn new(cfg: Config) -> Result<Arc<Buffer>, String> {
        let queue = Queue::open(&cfg.dir, cfg.max_bytes, cfg.max_age)?;
        let mut connector = HttpConnector::new();
        connector.set_connect_timeout(Some(Duration::from_secs(2)));
        connector.set_nodelay(true);
        let client = Client::builder(TokioExecutor::new())
            .pool_idle_timeout(Duration::from_secs(30))
            .build(connector);
        Ok(Arc::new(Buffer {
            cfg,
            queue,
            client,
            upstream_up: AtomicBool::new(true),
            last_alert: Mutex::new(None),
        }))
    }

    fn copy_headers(&self, from: &[(String, String)], peer: Option<IpAddr>, id: Option<&str>) -> HeaderMap {
        let mut out = HeaderMap::new();
        for (name, value) in from {
            let lower = name.to_ascii_lowercase();
            if HOP.contains(&lower.as_str()) || lower == QUEUE_ID_HEADER {
                continue;
            }
            if let (Ok(name), Ok(value)) = (HeaderName::from_bytes(name.as_bytes()), HeaderValue::from_str(value)) {
                out.append(name, value);
            }
        }
        if let Some(id) = id.and_then(|id| HeaderValue::from_str(id).ok()) {
            out.insert(HeaderName::from_static(QUEUE_ID_HEADER), id);
        }
        if let Some(peer) = peer.filter(|p| !p.is_loopback()) {
            if !out.contains_key("x-forwarded-for") {
                if let Ok(value) = HeaderValue::from_str(&peer.to_string()) {
                    out.insert(HeaderName::from_static("x-forwarded-for"), value);
                }
            }
        }
        out
    }

    async fn send(
        &self,
        method: &str,
        uri: &str,
        headers: HeaderMap,
        body: Body,
        limit: Duration,
    ) -> Result<Response, Failure> {
        let mut request = axum::http::Request::builder()
            .method(Method::from_bytes(method.as_bytes()).map_err(|e| Failure::Unreachable(e.to_string()))?)
            .uri(format!("http://{}{}", self.cfg.upstream, uri))
            .body(body)
            .map_err(|e| Failure::Unreachable(e.to_string()))?;
        *request.headers_mut() = headers;
        match tokio::time::timeout(limit, self.client.request(request)).await {
            Err(_) => {
                self.upstream_up.store(false, Ordering::Relaxed);
                Err(Failure::Timeout)
            }
            Ok(Err(error)) => {
                self.upstream_up.store(false, Ordering::Relaxed);
                Err(Failure::Unreachable(error.to_string()))
            }
            Ok(Ok(response)) => {
                self.upstream_up.store(true, Ordering::Relaxed);
                let (mut parts, body) = response.into_parts();
                for name in HOP {
                    parts.headers.remove(name);
                }
                Ok(Response::from_parts(parts, Body::new(body)))
            }
        }
    }

    pub async fn upstream_healthy(&self) -> bool {
        let headers = HeaderMap::new();
        match self.send("GET", "/healthz", headers, Body::empty(), Duration::from_secs(2)).await {
            Ok(response) => response.status() == StatusCode::OK,
            Err(_) => false,
        }
    }

    fn stats_json(&self) -> Value {
        let s = self.queue.stats();
        json!({
            "upstream_up": self.upstream_up.load(Ordering::Relaxed),
            "pending": s.pending,
            "failed": s.failed,
            "pending_bytes": s.pending_bytes,
            "oldest_pending_age_s": s.oldest_pending_age_s,
            "max_bytes": self.cfg.max_bytes,
            "max_age_s": self.cfg.max_age.as_secs(),
        })
    }

    /// Rejoue la file dans l'ordre. S'arrete au premier echec temporaire (Scribe de nouveau
    /// indisponible) ; un refus definitif va dans la file d'echecs et le rejeu continue.
    pub async fn drain(&self) {
        while let Some(job) = self.queue.next_pending() {
            let body = match self.queue.read_body(&job.id) {
                Ok(body) => body,
                Err(error) => {
                    self.queue.mark_failed(&job, None, &format!("corps illisible : {error}"));
                    continue;
                }
            };
            let headers = self.copy_headers(&job.headers, None, Some(&job.id));
            let sent = self.send(&job.method, &job.uri, headers, Body::from(body), Duration::from_secs(300)).await;
            match sent {
                Ok(response) => {
                    let status = response.status().as_u16();
                    let _ = axum::body::to_bytes(response.into_body(), 8 * 1024 * 1024).await;
                    match status {
                        200..=399 => self.queue.mark_done(&job),
                        502..=504 => {
                            self.queue.bump(&job, Some(status), "Scribe indisponible");
                            return;
                        }
                        400..=499 => self.queue.mark_failed(&job, Some(status), "refuse par Scribe au rejeu"),
                        _ if job.attempts >= 4 => {
                            self.queue.mark_failed(&job, Some(status), "erreur serveur persistante au rejeu")
                        }
                        _ => {
                            self.queue.bump(&job, Some(status), "erreur serveur au rejeu");
                            return;
                        }
                    }
                }
                Err(failure) => {
                    self.queue.bump(&job, None, &format!("{failure:?}"));
                    return;
                }
            }
        }
    }

    /// Boucle de rejeu : au retour de /healthz, dans l'ordre.
    pub async fn replay_loop(self: Arc<Self>) {
        loop {
            tokio::time::sleep(self.cfg.replay_every).await;
            let stats = self.queue.stats();
            self.maybe_alert(&stats);
            if stats.pending == 0 {
                continue;
            }
            if self.upstream_healthy().await {
                self.drain().await;
            }
        }
    }

    fn maybe_alert(&self, stats: &Stats) {
        let Some(command) = &self.cfg.alert_cmd else { return };
        let near_bytes = stats.pending_bytes as f64 > self.cfg.max_bytes as f64 * 0.8;
        let near_age = stats.pending > 0 && stats.oldest_pending_age_s as f64 > self.cfg.max_age.as_secs_f64() * 0.8;
        let reason = if stats.failed > 0 {
            "echecs au rejeu"
        } else if near_bytes {
            "file proche de sa taille maximale"
        } else if near_age {
            "file proche de son age maximal"
        } else if stats.pending > 0 && stats.oldest_pending_age_s > 600 {
            "ecritures en attente depuis plus de 10 minutes"
        } else {
            return;
        };
        let mut last = self.last_alert.lock().unwrap_or_else(|p| p.into_inner());
        if last.is_some_and(|at| at.elapsed() < Duration::from_secs(3600)) {
            return;
        }
        *last = Some(Instant::now());
        let _ = std::process::Command::new("sh")
            .arg("-c")
            .arg(command)
            .env("ARCULA_BUFFER_REASON", reason)
            .env("ARCULA_BUFFER_PENDING", stats.pending.to_string())
            .env("ARCULA_BUFFER_FAILED", stats.failed.to_string())
            .spawn();
    }
}

// ------------------------------------------------------------------ requetes

fn json_response(status: StatusCode, value: Value, retry_after: Option<u32>) -> Response {
    let mut response = Response::new(Body::from(value.to_string()));
    *response.status_mut() = status;
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Some(seconds) = retry_after {
        if let Ok(value) = HeaderValue::from_str(&seconds.to_string()) {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
    }
    response
}

fn unavailable() -> Response {
    json_response(
        StatusCode::SERVICE_UNAVAILABLE,
        json!({
            "error": "arcula_indisponible",
            "message": "Scribe est momentanément indisponible (redémarrage ou maintenance). Réessayez dans quelques secondes. Aucune donnée périmée n'est servie.",
            "retry_after": 5
        }),
        Some(5),
    )
}

fn queue_full(reason: &str) -> Response {
    json_response(
        StatusCode::SERVICE_UNAVAILABLE,
        json!({
            "error": "file_pleine",
            "message": format!("Scribe est indisponible et l'écriture n'a PAS été enregistrée : {reason}. Réessayez plus tard."),
            "retry_after": 60
        }),
        Some(60),
    )
}

fn queued_http(id: &str) -> Response {
    json_response(
        StatusCode::ACCEPTED,
        json!({
            "queued": true,
            "queue_id": id,
            "message": "Scribe est momentanément indisponible : votre écriture est mise en attente et sera appliquée automatiquement, dans l'ordre, dès son retour. Ne la renvoyez pas."
        }),
        None,
    )
}

fn queued_mcp(id: &str, rpc_id: &Value) -> Response {
    let text = format!(
        "Scribe est momentanément indisponible : l'écriture est mise en attente (identifiant {id}) et sera appliquée automatiquement, dans l'ordre, dès son retour. Ne la renvoyez pas."
    );
    json_response(
        StatusCode::OK,
        json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "result": {
                "content": [{ "type": "text", "text": text }],
                "isError": false,
                "structuredContent": { "queued": true, "queue_id": id }
            }
        }),
        None,
    )
}

enum Kind {
    /// Ecriture a mettre en attente si Scribe ne repond pas ; porte l'id JSON-RPC pour MCP.
    Write(Option<Value>),
    Other,
}

/// Un appelant qui peut etre reconnu : jeton (`/mcp`) ou session (pages).
/// Le tampon ne lit un corps en memoire que pour ceux-la : une requete
/// anonyme de 100 Mo ne doit pas tenir la place avant tout controle d'identite.
fn carries_credentials(headers: &HeaderMap) -> bool {
    headers.contains_key(header::AUTHORIZATION) || headers.contains_key(header::COOKIE)
}

fn is_app_write(path: &str) -> bool {
    path.starts_with("/app/") && (path.ends_with("/api") || path.ends_with("/saisie"))
}

fn classify(path: &str, body: &[u8]) -> Kind {
    if path == "/mcp" {
        let Ok(value) = serde_json::from_slice::<Value>(body) else { return Kind::Other };
        if value.get("method").and_then(Value::as_str) != Some("tools/call") {
            return Kind::Other;
        }
        let name = value.pointer("/params/name").and_then(Value::as_str).unwrap_or_default();
        if crate::mcp::READ_ONLY.contains(&name) {
            return Kind::Other;
        }
        return Kind::Write(Some(value.get("id").cloned().unwrap_or(Value::Null)));
    }
    if is_app_write(path) {
        return Kind::Write(None);
    }
    Kind::Other
}

fn header_pairs(headers: &HeaderMap) -> Vec<(String, String)> {
    headers
        .iter()
        .filter_map(|(name, value)| value.to_str().ok().map(|v| (name.as_str().to_string(), v.to_string())))
        .collect()
}

pub async fn handle(State(buffer): State<Arc<Buffer>>, request: Request) -> Response {
    let peer = request.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip());
    let (parts, body) = request.into_parts();
    let path = parts.uri.path().to_string();
    let uri = parts.uri.path_and_query().map(|p| p.as_str().to_string()).unwrap_or_else(|| path.clone());
    let method = parts.method.to_string();

    if parts.method == Method::GET && path == "/healthz" {
        return health(&buffer).await;
    }

    let candidate =
        parts.method == Method::POST && (path == "/mcp" || is_app_write(&path)) && carries_credentials(&parts.headers);
    if !candidate {
        let headers = buffer.copy_headers(&header_pairs(&parts.headers), peer, None);
        return match buffer.send(&method, &uri, headers, body, Duration::from_secs(300)).await {
            Ok(response) => response,
            Err(_) => unavailable(),
        };
    }

    let Ok(bytes) = axum::body::to_bytes(body, MAX_BODY).await else {
        return json_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "corps_trop_gros", "message": "La requête dépasse la taille acceptée." }),
            None,
        );
    };
    let pairs = header_pairs(&parts.headers);
    match classify(&path, &bytes) {
        Kind::Other => {
            let headers = buffer.copy_headers(&pairs, peer, None);
            match buffer.send(&method, &uri, headers, Body::from(bytes), Duration::from_secs(300)).await {
                Ok(response) => response,
                Err(_) => unavailable(),
            }
        }
        Kind::Write(rpc_id) => {
            let id = uuid::Uuid::new_v4().to_string();
            let job = Pending { id: id.clone(), method: method.clone(), uri: uri.clone(), pairs: pairs.clone(), rpc_id, bytes: bytes.clone() };
            // L'ordre prime : tant qu'il reste des ecritures en attente, les nouvelles les suivent.
            let backlog = {
                let b = buffer.clone();
                tokio::task::spawn_blocking(move || b.queue.has_pending()).await.unwrap_or(true)
            };
            if backlog {
                return enqueue_response(buffer.clone(), job).await;
            }
            let headers = buffer.copy_headers(&pairs, peer, Some(&id));
            match buffer.send(&method, &uri, headers, Body::from(bytes), buffer.cfg.forward_timeout).await {
                Ok(response) if !matches!(response.status().as_u16(), 502..=504) => response,
                _ => enqueue_response(buffer.clone(), job).await,
            }
        }
    }
}

struct Pending {
    id: String,
    method: String,
    uri: String,
    pairs: Vec<(String, String)>,
    rpc_id: Option<Value>,
    bytes: axum::body::Bytes,
}

async fn enqueue_response(buffer: Arc<Buffer>, job: Pending) -> Response {
    tokio::task::spawn_blocking(move || {
        match buffer.queue.enqueue(&job.id, &job.method, &job.uri, &job.pairs, &job.bytes) {
            Ok(_) => match &job.rpc_id {
                Some(rpc) => queued_mcp(&job.id, rpc),
                None => queued_http(&job.id),
            },
            Err(QueueError::Full(reason)) => queue_full(&reason),
            Err(QueueError::Io(error)) => queue_full(&format!("disque indisponible ({error})")),
        }
    })
    .await
    .unwrap_or_else(|_| unavailable())
}

async fn health(buffer: &Arc<Buffer>) -> Response {
    let stats = {
        let b = buffer.clone();
        tokio::task::spawn_blocking(move || b.stats_json()).await.unwrap_or(Value::Null)
    };
    match buffer.send("GET", "/healthz", HeaderMap::new(), Body::empty(), Duration::from_millis(1500)).await {
        Ok(response) => {
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024).await.unwrap_or_default();
            let mut value: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
            if let Some(object) = value.as_object_mut() {
                object.insert("buffer".into(), stats);
            }
            json_response(status, value, None)
        }
        Err(_) => json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "status": "indisponible", "service": "arcula", "buffer": stats,
                    "message": "Scribe ne répond pas ; les écritures sont mises en attente." }),
            Some(5),
        ),
    }
}

pub fn router(buffer: Arc<Buffer>) -> axum::Router {
    axum::Router::new().fallback(handle).with_state(buffer)
}
