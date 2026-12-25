// SPDX-License-Identifier: AGPL-3.0-only
//! Le travail bloquant d'une requete (verrou du store, Argon2, fichiers) ne doit pas retenir un
//! fil de l'executeur : sinon le chien de garde voit un executeur fige et tue le service.

use std::future::Future;

use axum::{extract::Request, middleware::Next, response::Response};
use tokio::runtime::{Handle, RuntimeFlavor};

/// Deroule `future` en cedant le fil de l'executeur a chaque tour (`block_in_place`) : les autres
/// taches continuent, meme si le gestionnaire attend un verrou. Une attente (`await`) ne retient
/// aucun fil. Sans executeur multi-fils (tests a un seul fil), la tache est deroulee telle quelle.
pub async fn off_executor<F: Future>(future: F) -> F::Output {
    if Handle::current().runtime_flavor() != RuntimeFlavor::MultiThread {
        return future.await;
    }
    let mut future = std::pin::pin!(future);
    std::future::poll_fn(|context| tokio::task::block_in_place(|| future.as_mut().poll(context))).await
}

pub async fn middleware(request: Request, next: Next) -> Response {
    off_executor(next.run(request)).await
}
