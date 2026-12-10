//! Chien de garde integre : le service prouve a systemd qu'il fonctionne vraiment.
//!
//! Sous `Type=notify` avec `WatchdogSec=`, systemd tue et relance le processus s'il cesse
//! d'envoyer `WATCHDOG=1`. Ici le battement n'est envoye que si une sonde reelle reussit :
//! le verrou du store se prend en moins de 2 s, une lecture aboutit, et l'executeur async
//! tourne encore. Un interblocage ou un verrou tenu trop longtemps coupe donc le battement.
//! Sans `NOTIFY_SOCKET` (tests, lancement a la main), tout est inerte.

use std::os::unix::net::UnixDatagram;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use arcula_core::Store;
use axum::{extract::Request, middleware::Next, response::Response};

const NEVER: u64 = u64::MAX;
/// Attente maximale du verrou du store pour la sonde.
pub const LOCK_LIMIT: Duration = Duration::from_secs(2);
/// Age maximal du dernier tour de l'executeur async avant de couper le battement.
pub const RUNTIME_LIMIT: Duration = Duration::from_secs(5);

static ENABLED: AtomicBool = AtomicBool::new(false);
static LAST_BEAT: AtomicU64 = AtomicU64::new(NEVER);
static LAST_RUNTIME: AtomicU64 = AtomicU64::new(NEVER);
static LOCK_WAIT_MS: AtomicU64 = AtomicU64::new(0);
static FAILURES: AtomicU64 = AtomicU64::new(0);
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);
/// Nombre de travaux de fond declares en cours, et date (ms) du plus ancien declare.
static BACKGROUND: AtomicUsize = AtomicUsize::new(0);
static BACKGROUND_SINCE: AtomicU64 = AtomicU64::new(NEVER);
static TOLERATED: AtomicU64 = AtomicU64::new(0);
/// Debut (ms) de la serie en cours d'echecs toleres pour cause de saturation d'E/S de l'hote.
static STALL_SINCE: AtomicU64 = AtomicU64::new(NEVER);
static IO_TOLERATED: AtomicU64 = AtomicU64::new(0);
/// Un echec cause par la saturation d'E/S de l'hote est tolere ce temps au plus : redemarrer
/// n'accelere pas un disque sature, mais un vrai interblocage doit finir par etre tue.
pub const IO_STALL_LIMIT: Duration = Duration::from_secs(300);
/// Un verrou tenu par un travail de fond declare est tolere ce temps au plus : au-dela,
/// c'est un vrai blocage et le battement est coupe.
pub const BACKGROUND_LIMIT: Duration = Duration::from_secs(300);

/// Garde d'un travail de fond long et sain (ex. passage du janitor).
pub struct Background;

/// Declare un travail de fond : tant que la garde vit (et au plus `BACKGROUND_LIMIT`),
/// un verrou du store occupe n'est pas pris pour un blocage.
pub fn background() -> Background {
    if BACKGROUND.fetch_add(1, Ordering::SeqCst) == 0 {
        BACKGROUND_SINCE.store(now_ms(), Ordering::SeqCst);
    }
    Background
}

impl Drop for Background {
    fn drop(&mut self) {
        if BACKGROUND.fetch_sub(1, Ordering::SeqCst) == 1 {
            BACKGROUND_SINCE.store(NEVER, Ordering::SeqCst);
        }
    }
}

/// Lit une ligne de `/proc/pressure/io` (`some avg10=1.2 ...` / `full avg10=...`) : vrai si
/// l'hote est a ce point sature en E/S que le processus est vraisemblablement bloque dans
/// un acces disque (un redemarrage n'y changerait rien).
pub fn io_pressure_saturated(text: &str) -> bool {
    let avg10 = |kind: &str| {
        text.lines()
            .find(|line| line.starts_with(kind))
            .and_then(|line| line.split_whitespace().find_map(|field| field.strip_prefix("avg10=")))
            .and_then(|value| value.parse::<f64>().ok())
            .unwrap_or(0.0)
    };
    avg10("full") >= 10.0 || avg10("some") >= 40.0
}

static IO_TOLERANCE: AtomicBool = AtomicBool::new(true);

/// Desactive la tolerance de saturation d'E/S (tests deterministes sur un hote charge).
pub fn set_io_tolerance(enabled: bool) {
    IO_TOLERANCE.store(enabled, Ordering::Relaxed);
}

fn host_io_saturated() -> bool {
    IO_TOLERANCE.load(Ordering::Relaxed)
        && std::fs::read_to_string("/proc/pressure/io").is_ok_and(|text| io_pressure_saturated(&text))
}

/// Echec LockBusy/Runtime pendant une saturation d'E/S de l'hote, dans la limite de duree.
fn io_stall_tolerated() -> bool {
    if !host_io_saturated() {
        return false;
    }
    let since = match STALL_SINCE.compare_exchange(NEVER, now_ms(), Ordering::SeqCst, Ordering::SeqCst) {
        Ok(_) => now_ms(),
        Err(previous) => previous,
    };
    now_ms().saturating_sub(since) <= IO_STALL_LIMIT.as_millis() as u64
}

fn background_tolerates_lock() -> bool {
    BACKGROUND.load(Ordering::SeqCst) > 0
        && age_ms(&BACKGROUND_SINCE).is_some_and(|age| age <= BACKGROUND_LIMIT.as_millis() as u64)
}

fn now_ms() -> u64 {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    ORIGIN.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn age_ms(stamp: &AtomicU64) -> Option<u64> {
    match stamp.load(Ordering::Relaxed) {
        NEVER => None,
        at => Some(now_ms().saturating_sub(at)),
    }
}

/// Pourquoi la sonde a refuse de battre.
#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    LockBusy,
    Read,
    Runtime,
}

/// Sonde reelle : prise du verrou du store (bornee), lecture, executeur async vivant.
/// Renvoie l'attente du verrou.
pub fn probe(store: &Mutex<Store>, lock_limit: Duration, runtime_limit: Duration) -> Result<Duration, Failure> {
    let started = Instant::now();
    let guard = loop {
        match store.try_lock() {
            Ok(guard) => break guard,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => break poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                if started.elapsed() >= lock_limit {
                    return Err(Failure::LockBusy);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    };
    let waited = started.elapsed();
    guard.accounts().map_err(|_| Failure::Read)?;
    drop(guard);
    if age_ms(&LAST_RUNTIME).is_some_and(|age| age > runtime_limit.as_millis() as u64) {
        return Err(Failure::Runtime);
    }
    Ok(waited)
}

/// Envoie un message au socket de notification de systemd (`@` = espace abstrait).
pub fn notify_to(socket: &str, message: &str) -> std::io::Result<()> {
    let datagram = UnixDatagram::unbound()?;
    if let Some(name) = socket.strip_prefix('@') {
        use std::os::linux::net::SocketAddrExt;
        let address = std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes())?;
        datagram.send_to_addr(message.as_bytes(), &address)?;
    } else {
        datagram.send_to(message.as_bytes(), socket)?;
    }
    Ok(())
}

fn notify(message: &str) {
    if let Ok(socket) = std::env::var("NOTIFY_SOCKET") {
        let _ = notify_to(&socket, message);
    }
}

/// `READY=1` apres l'ouverture des ports (unite `Type=notify`).
pub fn ready() {
    notify("READY=1");
}

/// Un battement : sonde puis `WATCHDOG=1` seulement si elle reussit. `true` si battu.
pub fn beat_once(store: &Mutex<Store>, socket: Option<&str>, lock_limit: Duration) -> bool {
    match probe(store, lock_limit, RUNTIME_LIMIT) {
        Ok(waited) => {
            STALL_SINCE.store(NEVER, Ordering::SeqCst);
            LOCK_WAIT_MS.store(waited.as_millis() as u64, Ordering::Relaxed);
            LAST_BEAT.store(now_ms(), Ordering::Relaxed);
            if let Some(socket) = socket {
                let _ = notify_to(socket, "WATCHDOG=1");
            }
            true
        }
        Err(Failure::LockBusy) if background_tolerates_lock() => {
            // Verrou pris par un travail de fond declare : la sonde ne prouve pas un blocage.
            TOLERATED.fetch_add(1, Ordering::Relaxed);
            LAST_BEAT.store(now_ms(), Ordering::Relaxed);
            if let Some(socket) = socket {
                let _ = notify_to(socket, "WATCHDOG=1");
            }
            true
        }
        Err(failure @ (Failure::LockBusy | Failure::Runtime)) if io_stall_tolerated() => {
            // Hote sature en E/S : le processus attend le disque, il n'est pas interbloque.
            IO_TOLERATED.fetch_add(1, Ordering::Relaxed);
            eprintln!("watchdog: sonde en echec ({failure:?}) pendant une saturation d'E/S de l'hote, toleree");
            LAST_BEAT.store(now_ms(), Ordering::Relaxed);
            if let Some(socket) = socket {
                let _ = notify_to(socket, "WATCHDOG=1");
            }
            true
        }
        Err(failure) => {
            FAILURES.fetch_add(1, Ordering::Relaxed);
            eprintln!("watchdog: sonde en echec ({failure:?}), battement coupe");
            false
        }
    }
}

/// Demarre le battement si systemd a arme le chien de garde (`WATCHDOG_USEC`).
/// Le fil tourne hors de l'executeur async, donc il survit a son etouffement.
pub fn start(store: Arc<Mutex<Store>>) -> bool {
    let Some(micros) = std::env::var("WATCHDOG_USEC").ok().and_then(|v| v.parse::<u64>().ok()) else {
        return false;
    };
    if let Ok(pid) = std::env::var("WATCHDOG_PID") {
        if pid.parse::<u32>().ok() != Some(std::process::id()) {
            return false;
        }
    }
    let Ok(socket) = std::env::var("NOTIFY_SOCKET") else {
        return false;
    };
    let every = Duration::from_micros(micros / 3).max(Duration::from_secs(1));
    ENABLED.store(true, Ordering::Relaxed);
    let _ = std::thread::Builder::new().name("watchdog".into()).spawn(move || loop {
        beat_once(&store, Some(&socket), LOCK_LIMIT);
        std::thread::sleep(every);
    });
    true
}

/// Tache async qui date chaque tour de l'executeur ; la sonde coupe le battement si elle se tait.
pub fn spawn_runtime_tick() {
    LAST_RUNTIME.store(now_ms(), Ordering::Relaxed);
    tokio::spawn(async {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            LAST_RUNTIME.store(now_ms(), Ordering::Relaxed);
        }
    });
}

/// Compte les requetes en cours (file d'attente vue de l'exterieur).
pub async fn track(request: Request, next: Next) -> Response {
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            IN_FLIGHT.fetch_sub(1, Ordering::Relaxed);
        }
    }
    IN_FLIGHT.fetch_add(1, Ordering::Relaxed);
    let _guard = Guard;
    next.run(request).await
}

/// Etat detaille pour `/healthz` : jamais de verrou, seulement des compteurs.
pub fn report() -> serde_json::Value {
    serde_json::json!({
        "armed": ENABLED.load(Ordering::Relaxed),
        "last_beat_age_ms": age_ms(&LAST_BEAT),
        "store_lock_wait_ms": LOCK_WAIT_MS.load(Ordering::Relaxed),
        "runtime_tick_age_ms": age_ms(&LAST_RUNTIME),
        "probe_failures": FAILURES.load(Ordering::Relaxed),
        "background_tolerated": TOLERATED.load(Ordering::Relaxed),
        "io_stall_tolerated": IO_TOLERATED.load(Ordering::Relaxed),
        "background_jobs": BACKGROUND.load(Ordering::Relaxed),
        "requests_in_flight": IN_FLIGHT.load(Ordering::Relaxed),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_pressure_is_read_from_the_kernel_format() {
        let calm = "some avg10=1.18 avg60=0.89 avg300=0.58 total=1\nfull avg10=0.95 avg60=0.69 avg300=0.45 total=2\n";
        let stalled = "some avg10=55.00 avg60=25.06 avg300=22.66 total=1\nfull avg10=30.00 avg60=19.29 avg300=18.20 total=2\n";
        assert!(!io_pressure_saturated(calm));
        assert!(io_pressure_saturated(stalled));
        assert!(!io_pressure_saturated(""));
    }

    fn receiver() -> (UnixDatagram, String) {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "wd-{}-{}.sock",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_file(&path);
        let socket = UnixDatagram::bind(&path).unwrap();
        socket.set_read_timeout(Some(Duration::from_millis(1500))).unwrap();
        (socket, path.to_string_lossy().into_owned())
    }

    #[test]
    fn a_healthy_store_sends_the_heartbeat() {
        let store = Mutex::new(Store::in_memory().unwrap());
        let (socket, path) = receiver();
        assert!(beat_once(&store, Some(&path), Duration::from_millis(200)));
        let mut buffer = [0u8; 32];
        let size = socket.recv(&mut buffer).unwrap();
        assert_eq!(&buffer[..size], b"WATCHDOG=1");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_store_lock_held_too_long_cuts_the_heartbeat() {
        set_io_tolerance(false);
        let store = Arc::new(Mutex::new(Store::in_memory().unwrap()));
        let (socket, path) = receiver();
        let held = store.clone();
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            let _guard = held.lock().unwrap();
            locked_tx.send(()).unwrap();
            let _ = release_rx.recv();
        });
        locked_rx.recv().unwrap();
        // Interblocage simule : le verrou reste pris, la sonde echoue et rien n'est envoye.
        assert!(!beat_once(&store, Some(&path), Duration::from_millis(150)));
        let mut buffer = [0u8; 32];
        assert!(socket.recv(&mut buffer).is_err(), "aucun battement attendu");
        assert_eq!(probe(&store, Duration::from_millis(50), RUNTIME_LIMIT), Err(Failure::LockBusy));
        // Le verrou est libere : le battement reprend.
        release_tx.send(()).unwrap();
        holder.join().unwrap();
        assert!(beat_once(&store, Some(&path), Duration::from_millis(500)));
        let size = socket.recv(&mut buffer).unwrap();
        assert_eq!(&buffer[..size], b"WATCHDOG=1");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn the_report_never_takes_a_lock() {
        let value = report();
        assert!(value.get("requests_in_flight").is_some());
        assert!(value.get("last_beat_age_ms").is_some());
    }
}

