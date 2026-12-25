// SPDX-License-Identifier: AGPL-3.0-only
//! Cartes de tâches : prise unique, expiration, historique, copies (données inventées).
use std::sync::{Arc, Barrier};

use arcula_core::{CardState, Claim, Moved, NewCard, Store, Writer, CLAIM_SECONDS};

fn card<'a>(space: &'a str, title: &'a str) -> NewCard<'a> {
    NewCard { space, title, ..Default::default() }
}

fn token(claim: Claim) -> String {
    match claim {
        Claim::Won { token, .. } => token,
        other => panic!("{other:?}"),
    }
}

fn actions(store: &Store, id: &str) -> Vec<String> {
    let history = store.card_history("alice", id).unwrap();
    history.into_iter().map(|entry| entry.action).collect()
}

#[test]
fn twenty_simultaneous_claims_have_one_winner() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = Store::open(&path).unwrap();
    for round in 0..10 {
        let id = store.card_add("alice", &card("jardin", "Arroser"), "alice", 1000).unwrap();
        // Une connexion par agent, ouvertes avant le départ commun.
        let stores: Vec<Store> = (0..20).map(|_| Store::open(&path).unwrap()).collect();
        let barrier = Arc::new(Barrier::new(20));
        let handles: Vec<_> = stores
            .into_iter()
            .enumerate()
            .map(|(n, store)| {
                let (barrier, id) = (barrier.clone(), id.clone());
                std::thread::spawn(move || {
                    barrier.wait();
                    store.card_claim("alice", &id, &format!("agent-{n}"), 1001).unwrap()
                })
            })
            .collect();
        let claims: Vec<Claim> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let won = claims.iter().filter(|c| matches!(c, Claim::Won { .. })).count();
        let held = claims.iter().filter(|c| matches!(c, Claim::Held(_))).count();
        assert_eq!((won, held), (1, 19), "tour {round}");
        assert_eq!(actions(&store, &id), ["created", "claimed"]);
    }
}

#[test]
fn a_frozen_agent_loses_its_card_and_the_relay_is_kept() {
    let store = Store::in_memory().unwrap();
    let id = store.card_add("alice", &card("jardin", "Semer"), "alice", 0).unwrap();
    let first = token(store.card_claim("alice", &id, "agent-a", 0).unwrap());
    let held = store.card("alice", &id, 1).unwrap().unwrap();
    assert_eq!(held.state, CardState::EnCours);
    assert_eq!(held.holder.unwrap().agent, "agent-a");
    // Même nom sans le jeton : refusé, une seule prise à la fois.
    assert!(matches!(store.card_claim("alice", &id, "agent-a", 2).unwrap(), Claim::Held(_)));

    let late = CLAIM_SECONDS;
    assert!(store.card("alice", &id, late).unwrap().unwrap().holder.is_none());
    assert_eq!(store.card_renew("alice", &id, &first, late).unwrap(), None);
    let second = match store.card_claim("alice", &id, "agent-b", late).unwrap() {
        Claim::Won { token, after, .. } => {
            assert_eq!(after.as_deref(), Some("agent-a"));
            token
        }
        other => panic!("{other:?}"),
    };
    let lost = Writer::Agent { name: "agent-a", token: Some(&first) };
    assert_eq!(store.card_move("alice", &id, CardState::Fait, lost, late + 1).unwrap(), Moved::Lost);
    let other = Writer::Agent { name: "agent-c", token: None };
    assert!(matches!(
        store.card_move("alice", &id, CardState::Fait, other, late + 1).unwrap(),
        Moved::Held(_)
    ));
    assert!(!store.card_release("alice", &id, &first, late + 1).unwrap());
    let owner = Writer::Agent { name: "agent-b", token: Some(&second) };
    assert_eq!(store.card_move("alice", &id, CardState::Fait, owner, late + 2).unwrap(), Moved::Done);
    assert!(matches!(store.card_claim("alice", &id, "agent-c", late + 3).unwrap(), Claim::Done));
    assert_eq!(actions(&store, &id), ["created", "claimed", "claimed", "moved"]);
}

#[test]
fn activity_extends_a_claim_after_its_first_third() {
    let store = Store::in_memory().unwrap();
    let id = store.card_add("alice", &card("jardin", "Pailler"), "alice", 0).unwrap();
    let held = token(store.card_claim("alice", &id, "agent-a", 0).unwrap());
    assert_eq!(store.card_touch("alice", "agent-a", CLAIM_SECONDS / 3 - 1).unwrap(), 0);
    assert_eq!(store.card_touch("alice", "agent-b", CLAIM_SECONDS / 2).unwrap(), 0);
    assert_eq!(store.card_touch("alice", "agent-a", CLAIM_SECONDS / 2).unwrap(), 1);
    assert!(store.card("alice", &id, CLAIM_SECONDS + 1).unwrap().unwrap().holder.is_some());
    // Une prise expirée ne se réveille pas.
    assert_eq!(store.card_touch("alice", "agent-a", CLAIM_SECONDS * 3).unwrap(), 0);
    assert_eq!(store.card_renew("alice", &id, &held, CLAIM_SECONDS * 3).unwrap(), None);
}

#[test]
fn release_person_move_comments_and_account_separation() {
    let store = Store::in_memory().unwrap();
    let id = store.card_add("alice", &card("jardin", "Tondre"), "alice", 0).unwrap();
    let second = store.card_add("alice", &card("jardin", "Ratisser"), "alice", 0).unwrap();
    assert!(store.card_add("alice", &card("jardin", "  "), "alice", 0).is_err());
    let held = token(store.card_claim("alice", &id, "agent-a", 1).unwrap());
    assert!(store.card_release("alice", &id, &held, 2).unwrap());
    assert_eq!(store.card("alice", &id, 2).unwrap().unwrap().state, CardState::AFaire);

    token(store.card_claim("alice", &id, "agent-a", 3).unwrap());
    let person = Writer::Person("alice");
    assert_eq!(store.card_move("alice", &id, CardState::Fait, person, 4).unwrap(), Moved::Done);
    assert!(store.card("alice", &id, 4).unwrap().unwrap().holder.is_none());
    store.card_comment("alice", &id, "alice", "Fait avant la pluie", 5).unwrap();
    assert_eq!(store.card_comments("alice", &id).unwrap().len(), 1);

    let ranks: Vec<(String, i64)> = store
        .cards("alice", Some("jardin"), 6)
        .unwrap()
        .into_iter()
        .map(|card| (card.id, card.rank))
        .collect();
    assert_eq!(ranks, [(id.clone(), 1), (second, 2)]);

    assert!(store.card("bruno", &id, 6).unwrap().is_none());
    assert!(store.cards("bruno", None, 6).unwrap().is_empty());
    assert!(store.card_claim("bruno", &id, "agent-z", 6).is_err());
    assert!(store.card_comment("bruno", &id, "bruno", "x", 6).is_err());
    assert!(store.card_history("bruno", &id).unwrap().is_empty());
}

#[test]
fn encrypted_copy_export_and_replacement_keep_the_cards() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("arcula.db")).unwrap();
    let id = store.card_add("alice", &card("jardin", "Bouturer"), "alice", 0).unwrap();
    store.card_comment("alice", &id, "alice", "Trois pots", 1).unwrap();
    token(store.card_claim("alice", &id, "agent-a", 2).unwrap());
    let check = |copy: &Store| {
        let card = copy.card("alice", &id, 3).unwrap().unwrap();
        assert_eq!(card.title, "Bouturer");
        assert_eq!(card.holder.unwrap().agent, "agent-a");
        assert_eq!(copy.card_comments("alice", &id).unwrap().len(), 1);
        assert_eq!(copy.card_history("alice", &id).unwrap().len(), 3);
    };

    // Chiffrement de la mémoire, puis retour en clair.
    let cipher = dir.path().join("cipher.db");
    store.export_encrypted(&cipher, "0123abcd").unwrap();
    let encrypted = Store::open_with_key(&cipher, "0123abcd").unwrap();
    check(&encrypted);
    let plain = dir.path().join("plain.db");
    encrypted.export_plain(&plain).unwrap();
    check(&Store::open(&plain).unwrap());

    // Base reconstruite par un import.
    let fresh = Store::open(dir.path().join("fresh.db")).unwrap();
    fresh.copy_cards_from(dir.path().join("arcula.db")).unwrap();
    check(&fresh);

    // Une base d'avant les cartes n'a rien à recopier.
    let older = dir.path().join("older.db");
    rusqlite::Connection::open(&older).unwrap().execute_batch("CREATE TABLE t (x)").unwrap();
    let other = Store::open(dir.path().join("other.db")).unwrap();
    other.copy_cards_from(&older).unwrap();
    assert!(other.cards("alice", None, 3).unwrap().is_empty());
}

/// Une base d'avant la répétition : la colonne manque, l'ouverture l'ajoute et les cartes
/// restent lisibles. C'est le cas de la base en service, pas un cas d'école.
#[test]
fn a_database_without_the_repeat_column_gains_it_and_keeps_its_cards() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    {
        let store = Store::open(&path).unwrap();
        store.card_add("alice", &card("jardin", "Arroser"), "alice", 1000).unwrap();
    }
    // La base telle qu'elle était avant : la colonne retirée à la main.
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute("ALTER TABLE cards DROP COLUMN repeats", []).unwrap();
    }
    let store = Store::open(&path).unwrap();
    let cards = store.cards("alice", None, 1000).unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].title, "Arroser");
    assert!(cards[0].repeats.is_none());
    // Et une carte qui revient s'écrit maintenant sans erreur.
    let new = NewCard { space: "jardin", title: "Sortir les poubelles", repeats: Some("week"), ..Default::default() };
    let id = store.card_add("alice", &new, "alice", 1000).unwrap();
    assert_eq!(store.card("alice", &id, 1000).unwrap().unwrap().repeats.as_deref(), Some("week"));
}
