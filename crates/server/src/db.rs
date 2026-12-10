// SPDX-License-Identifier: AGPL-3.0-only
//! Acces a la base meta : un seul ecrivain, un pool de lecteurs WAL.
//!
//! Avant, un unique `Mutex<Store>` servait aux lectures comme aux ecritures : une operation lente
//! (journal relu, import, passe du janitor) bloquait toutes les autres et la sonde du chien de
//! garde. Maintenant :
//! - `lock()` donne l'ecrivain unique (ecritures, reglages) ;
//! - `read()` donne une connexion en lecture seule d'un pool : en mode WAL elle n'attend jamais
//!   l'ecrivain et ne le bloque jamais ;
//! - `probe_read()` sert au chien de garde : il ne touche a aucun verrou du store.
//!
//! Une base en memoire (tests) n'a pas de lecteur distinct : `read()` retombe sur l'ecrivain.

use std::ops::Deref;
use std::sync::{LockResult, Mutex, MutexGuard, TryLockResult};
use std::time::{Duration, Instant};

use arcula_core::Store;

/// Lecteurs gardes au repos.
const POOL_MAX: usize = 8;

pub struct Db {
    writer: Mutex<Store>,
    pool: Mutex<Vec<Store>>,
    /// Lecteur dedie a la sonde du chien de garde : jamais partage avec les requetes.
    probe: Mutex<Option<Store>>,
    /// Modele pour ouvrir de nouveaux lecteurs (une connexion en lecture seule).
    seed: Option<Mutex<Store>>,
}

/// Lecteur emprunte : rendu au pool a la fin, ou simple acces a l'ecrivain (base en memoire).
pub enum Reader<'a> {
    Pooled { db: &'a Db, store: Option<Store> },
    Writer(MutexGuard<'a, Store>),
}

impl Deref for Reader<'_> {
    type Target = Store;
    fn deref(&self) -> &Store {
        match self {
            Reader::Pooled { store, .. } => store.as_ref().expect("reader present until drop"),
            Reader::Writer(guard) => guard,
        }
    }
}

impl Drop for Reader<'_> {
    fn drop(&mut self) {
        if let Reader::Pooled { db, store } = self {
            if let Some(store) = store.take() {
                let mut pool = db.pool.lock().unwrap_or_else(|e| e.into_inner());
                if pool.len() < POOL_MAX {
                    pool.push(store);
                }
            }
        }
    }
}

impl Db {
    pub fn new(store: Store) -> Self {
        let seed = store.open_reader().ok().flatten().map(Mutex::new);
        Db { writer: Mutex::new(store), pool: Mutex::new(Vec::new()), probe: Mutex::new(None), seed }
    }

    /// L'ecrivain unique. A tenir le moins longtemps possible : pas de calcul ni de lecture du
    /// journal sous ce verrou, utiliser `read()`.
    pub fn lock(&self) -> LockResult<MutexGuard<'_, Store>> {
        self.writer.lock()
    }

    pub fn try_lock(&self) -> TryLockResult<MutexGuard<'_, Store>> {
        self.writer.try_lock()
    }

    /// L'ecrivain, avec attente bornee : `None` si le verrou reste pris, l'appelant repond alors
    /// « occupe » (503) au lieu de bloquer indefiniment.
    pub fn lock_for(&self, wait: Duration) -> Option<MutexGuard<'_, Store>> {
        let deadline = Instant::now() + wait;
        loop {
            match self.writer.try_lock() {
                Ok(guard) => return Some(guard),
                Err(std::sync::TryLockError::Poisoned(poisoned)) => return Some(poisoned.into_inner()),
                Err(std::sync::TryLockError::WouldBlock) => {
                    if Instant::now() >= deadline {
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
        }
    }

    /// Une connexion en lecture seule : n'attend jamais l'ecrivain.
    pub fn read(&self) -> Reader<'_> {
        if self.seed.is_none() {
            return Reader::Writer(self.writer.lock().unwrap_or_else(|e| e.into_inner()));
        }
        let pooled = self.pool.lock().unwrap_or_else(|e| e.into_inner()).pop();
        let store = pooled.or_else(|| self.open_reader());
        match store {
            Some(store) => Reader::Pooled { db: self, store: Some(store) },
            None => Reader::Writer(self.writer.lock().unwrap_or_else(|e| e.into_inner())),
        }
    }

    fn open_reader(&self) -> Option<Store> {
        let seed = self.seed.as_ref()?.lock().unwrap_or_else(|e| e.into_inner());
        seed.open_reader().ok().flatten()
    }

    /// Sonde du chien de garde : une vraie lecture sur le lecteur dedie, sans verrou d'ecriture.
    /// Retourne la duree ; `Err(())` si la base ne repond pas dans `limit`.
    pub fn probe_read(&self, limit: Duration) -> Result<Duration, ()> {
        let started = Instant::now();
        if self.seed.is_none() {
            // Base en memoire (tests) : pas de lecteur distinct.
            let guard = self.lock_for(limit).ok_or(())?;
            let _ = guard.accounts();
            return Ok(started.elapsed());
        }
        let mut slot = self.probe.try_lock().map_err(|_| ())?;
        if slot.is_none() {
            *slot = self.open_reader();
        }
        let reader = slot.as_ref().ok_or(())?;
        match reader.accounts() {
            Ok(_) if started.elapsed() <= limit => Ok(started.elapsed()),
            _ => {
                // Connexion suspecte : on la jette, la prochaine sonde en ouvre une neuve.
                *slot = None;
                Err(())
            }
        }
    }
}
