// SPDX-License-Identifier: AGPL-3.0-only
//! Un travail de fond déclaré tolère un verrou occupé ; un verrou nu reste un blocage.
use std::sync::{Arc, Mutex};
use std::time::Duration;

use arcula_core::Store;
use arcula_server::watchdog::{background, beat_once};


    #[test]
    fn a_declared_background_job_keeps_the_heartbeat_but_a_plain_lock_does_not() {
    arcula_server::watchdog::set_io_tolerance(false);
        let store = Arc::new(Mutex::new(Store::in_memory().unwrap()));
        let held = store.clone();
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            let _guard = held.lock().unwrap();
            locked_tx.send(()).unwrap();
            let _ = release_rx.recv();
        });
        locked_rx.recv().unwrap();
        assert!(!beat_once(&store, None, Duration::from_millis(100)), "verrou nu = blocage");
        {
            let _job = background();
            assert!(beat_once(&store, None, Duration::from_millis(100)), "travail de fond declare = tolere");
        }
        assert!(!beat_once(&store, None, Duration::from_millis(100)), "garde relachee = blocage de nouveau");
        release_tx.send(()).unwrap();
        holder.join().unwrap();
    }
