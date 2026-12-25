// SPDX-License-Identifier: AGPL-3.0-only
//! Une requete qui attend le verrou du store ne fige pas l'executeur.
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use axum::body::Body;
use axum::extract::connect_info::ConnectInfo;
use axum::http::Request;
use tower::ServiceExt;

/// Un seul fil d'executeur, le verrou tenu ailleurs : un autre travail doit continuer d'avancer.
fn ticks_while_blocked(replayed: bool) -> (usize, u16) {
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let cookie = format!("arcula_session={}; arcula_csrf=c", store.create_session("alice", 3600).unwrap());
    let app = arcula_server::app_at(store, false, path);
    let router = arcula_server::router_with_app(app.clone())
        .layer(axum::Extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4242)))));

    let (held, is_held) = mpsc::channel();
    let holder = std::thread::spawn(move || {
        let _store = app.store.lock().unwrap();
        held.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(1500));
    });
    is_held.recv().unwrap();

    let mut request = Request::post("/voice/settings/web")
        .header("cookie", cookie)
        .header("content-type", "application/x-www-form-urlencoded");
    if replayed {
        request = request.header("x-arcula-queue-id", "essai-1");
    }
    let mut request = request.body(Body::from("engine=local&csrf=c")).unwrap();
    request.extensions_mut().insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4242))));
    let call = runtime.spawn(async move { router.oneshot(request).await.unwrap().status().as_u16() });
    std::thread::sleep(Duration::from_millis(200));

    let ticks = Arc::new(AtomicUsize::new(0));
    let counter = ticks.clone();
    let ticker = runtime.spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(20)).await;
            counter.fetch_add(1, Ordering::SeqCst);
        }
    });
    std::thread::sleep(Duration::from_millis(600));
    let seen = ticks.load(Ordering::SeqCst);
    holder.join().unwrap();
    let status = runtime.block_on(call).unwrap();
    ticker.abort();
    (seen, status)
}

#[test]
fn a_request_waiting_for_the_store_leaves_the_executor_running() {
    let (ticks, status) = ticks_while_blocked(false);
    assert!(ticks >= 5, "executeur fige : {ticks} tours en 600 ms");
    assert_eq!(status, 303);
}

#[test]
fn a_replayed_write_leaves_the_executor_running_too() {
    let (ticks, status) = ticks_while_blocked(true);
    assert!(ticks >= 5, "executeur fige : {ticks} tours en 600 ms");
    assert_eq!(status, 303);
}
