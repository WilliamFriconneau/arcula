// SPDX-License-Identifier: AGPL-3.0-only
//! Cartes de tâches : des tables à part du journal, dans la base du compte.
//!
//! Le journal refuse un type d'événement inconnu : y écrire les cartes empêcherait de revenir à la
//! version précédente. Les tables `card*` sont ignorées par elle. Elles vivent dans le même fichier
//! que le journal, donc la sauvegarde, le chiffrement et l'export les emportent ; seul le
//! remplacement par un import frais doit les recopier ([`Store::copy_cards_from`]).
//!
//! Une carte n'a qu'une prise à la fois. Une prise expirée ne compte plus. L'historique et les
//! commentaires ne se modifient ni ne s'effacent.

use std::path::Path;

use rusqlite::{params, OptionalExtension, Row, Transaction, TransactionBehavior};
use serde::Serialize;
use serde_json::{json, Value};

use crate::error::{Error, Result};
use crate::store::{hash_key, Store};

/// Durée d'une prise, en secondes.
pub const CLAIM_SECONDS: i64 = 30 * 60;

const TITLE_MAX: usize = 300;
const BODY_MAX: usize = 64 * 1024;
const COMMENT_MAX: usize = 16 * 1024;

pub(crate) const CARD_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS cards (
    id TEXT PRIMARY KEY,
    account TEXT NOT NULL,
    space TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL DEFAULT '',
    state TEXT NOT NULL DEFAULT 'a_faire'
        CHECK (state IN ('a_faire', 'en_cours', 'a_controler', 'fait')),
    rank INTEGER NOT NULL,
    priority INTEGER NOT NULL DEFAULT 0,
    assignee TEXT,
    due TEXT,
    repeats TEXT,
    version TEXT,
    blocked_reason TEXT,
    waits TEXT CHECK (waits IN ('personne', 'controle')),
    note_id TEXT,
    result TEXT,
    delivered_version TEXT,
    delivered_proof TEXT,
    retired_reason TEXT,
    import_hash TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS cards_by_space ON cards (account, space, state, rank);
CREATE UNIQUE INDEX IF NOT EXISTS cards_by_import ON cards (account, import_hash)
    WHERE import_hash IS NOT NULL;
CREATE TABLE IF NOT EXISTS card_boards (
    account TEXT NOT NULL,
    space TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    mode TEXT NOT NULL DEFAULT 'simple' CHECK (mode IN ('simple', 'developpement')),
    taken_over_at INTEGER,
    PRIMARY KEY (account, space)
);
CREATE TABLE IF NOT EXISTS card_deps (
    account TEXT NOT NULL,
    card_id TEXT NOT NULL,
    depends_on TEXT NOT NULL,
    PRIMARY KEY (card_id, depends_on)
);
CREATE TABLE IF NOT EXISTS card_claims (
    card_id TEXT PRIMARY KEY,
    account TEXT NOT NULL,
    agent TEXT NOT NULL,
    token_hash TEXT NOT NULL,
    claimed_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS card_claims_by_agent ON card_claims (account, agent);
CREATE TABLE IF NOT EXISTS card_comments (
    id INTEGER PRIMARY KEY,
    account TEXT NOT NULL,
    card_id TEXT NOT NULL,
    at INTEGER NOT NULL,
    author TEXT NOT NULL,
    body TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS card_comments_by_card ON card_comments (account, card_id, id);
CREATE TABLE IF NOT EXISTS card_history (
    id INTEGER PRIMARY KEY,
    account TEXT NOT NULL,
    card_id TEXT NOT NULL,
    at INTEGER NOT NULL,
    actor TEXT NOT NULL,
    action TEXT NOT NULL,
    detail TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX IF NOT EXISTS card_history_by_card ON card_history (account, card_id, id);
CREATE TRIGGER IF NOT EXISTS card_history_no_update BEFORE UPDATE ON card_history
    BEGIN SELECT RAISE(ABORT, 'card history is append only'); END;
CREATE TRIGGER IF NOT EXISTS card_history_no_delete BEFORE DELETE ON card_history
    BEGIN SELECT RAISE(ABORT, 'card history is append only'); END;
CREATE TRIGGER IF NOT EXISTS card_comments_no_update BEFORE UPDATE ON card_comments
    BEGIN SELECT RAISE(ABORT, 'card comments are append only'); END;
CREATE TRIGGER IF NOT EXISTS card_comments_no_delete BEFORE DELETE ON card_comments
    BEGIN SELECT RAISE(ABORT, 'card comments are append only'); END;
"#;

/// Les tables des cartes, dans l'ordre de recopie.
const CARD_TABLES: [&str; 6] = [
    "cards",
    "card_boards",
    "card_deps",
    "card_claims",
    "card_comments",
    "card_history",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CardState {
    AFaire,
    EnCours,
    AControler,
    Fait,
}

impl CardState {
    pub fn as_str(self) -> &'static str {
        match self {
            CardState::AFaire => "a_faire",
            CardState::EnCours => "en_cours",
            CardState::AControler => "a_controler",
            CardState::Fait => "fait",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "a_faire" => Some(CardState::AFaire),
            "en_cours" => Some(CardState::EnCours),
            "a_controler" => Some(CardState::AControler),
            "fait" => Some(CardState::Fait),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct NewCard<'a> {
    pub space: &'a str,
    /// Seul champ obligatoire avec l'espace.
    pub title: &'a str,
    pub body: &'a str,
    pub priority: i64,
    pub due: Option<&'a str>,
    pub repeats: Option<&'a str>,
}

/// Qui tient la carte, et jusqu'à quand. Le jeton n'est jamais relu.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CardHolder {
    pub agent: String,
    pub expires_at: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Card {
    pub id: String,
    pub space: String,
    pub title: String,
    pub body: String,
    pub state: CardState,
    pub rank: i64,
    pub priority: i64,
    pub assignee: Option<String>,
    pub due: Option<String>,
    /// « day », « week » ou « month » : la tâche revient quand elle est finie.
    pub repeats: Option<String>,
    pub blocked_reason: Option<String>,
    pub result: Option<String>,
    pub delivered_version: Option<String>,
    pub delivered_proof: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    /// Prise encore valable à l'heure demandée.
    pub holder: Option<CardHolder>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CardEntry {
    pub at: i64,
    pub actor: String,
    pub action: String,
    pub detail: Value,
}

#[derive(Clone, Debug, Serialize)]
pub struct CardComment {
    pub at: i64,
    pub author: String,
    pub body: String,
}

#[derive(Clone, Debug)]
pub enum Claim {
    Won {
        token: String,
        expires_at: i64,
        /// Ancien détenteur dont la prise avait expiré : le relais est à montrer.
        after: Option<String>,
    },
    /// Un autre tient la carte (ou le même nom, sans son jeton : on passe par le renouvellement).
    Held(CardHolder),
    Done,
    Blocked(String),
    /// Des cartes dont elle dépend ne sont pas finies.
    Waiting(Vec<String>),
}

/// Qui écrit sur une carte.
#[derive(Clone, Copy, Debug)]
pub enum Writer<'a> {
    /// La personne du compte : elle passe toujours, la prise tombe si elle change l'état.
    Person(&'a str),
    /// Un agent, avec le jeton de sa prise s'il en a une.
    Agent { name: &'a str, token: Option<&'a str> },
}

impl<'a> Writer<'a> {
    fn name(self) -> &'a str {
        match self {
            Writer::Person(name) | Writer::Agent { name, .. } => name,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Moved {
    Done,
    /// Un autre tient la carte.
    Held(CardHolder),
    /// Le jeton présenté n'est plus celui de la carte : l'agent doit s'arrêter.
    Lost,
}

const CARD_COLUMNS: &str = "c.id, c.space, c.title, c.body, c.state, c.rank, c.priority, c.assignee,
     c.due, c.repeats, c.blocked_reason, c.result, c.created_at, c.updated_at, k.agent, k.expires_at,
     c.delivered_version, c.delivered_proof";

fn card_row(row: &Row<'_>) -> rusqlite::Result<Card> {
    let state: String = row.get(4)?;
    let holder = match (row.get::<_, Option<String>>(14)?, row.get::<_, Option<i64>>(15)?) {
        (Some(agent), Some(expires_at)) => Some(CardHolder { agent, expires_at }),
        _ => None,
    };
    Ok(Card {
        id: row.get(0)?,
        space: row.get(1)?,
        title: row.get(2)?,
        body: row.get(3)?,
        // La contrainte CHECK de la table garantit une des quatre valeurs.
        state: CardState::parse(&state).unwrap_or(CardState::AFaire),
        rank: row.get(5)?,
        priority: row.get(6)?,
        assignee: row.get(7)?,
        due: row.get(8)?,
        repeats: row.get(9)?,
        blocked_reason: row.get(10)?,
        result: row.get(11)?,
        created_at: row.get(12)?,
        updated_at: row.get(13)?,
        holder,
        delivered_version: row.get(16)?,
        delivered_proof: row.get(17)?,
    })
}

fn required<'a>(value: &'a str, what: &str, max: usize) -> Result<&'a str> {
    let value = value.trim();
    if value.is_empty() {
        return Err(Error::Invalid(format!("{what} is required")));
    }
    if value.len() > max {
        return Err(Error::Invalid(format!("{what} is too long (max {max} bytes)")));
    }
    Ok(value)
}

fn record(
    tx: &Transaction<'_>,
    account: &str,
    card_id: &str,
    at: i64,
    actor: &str,
    action: &str,
    detail: Value,
) -> Result<()> {
    tx.execute(
        "INSERT INTO card_history (account, card_id, at, actor, action, detail)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![account, card_id, at, actor, action, detail.to_string()],
    )?;
    Ok(())
}

const WAITING_ON: &str = "SELECT o.id FROM card_deps d JOIN cards o ON o.id = d.depends_on
     WHERE d.account = ?1 AND d.card_id = ?2 AND o.state <> 'fait' AND o.retired_reason IS NULL
     ORDER BY o.created_at, o.id";

/// Pourquoi cet agent ne peut pas écrire sur la carte, ou `None`. La personne passe toujours.
fn refusal(tx: &Transaction<'_>, id: &str, writer: Writer<'_>, now: i64) -> Result<Option<Moved>> {
    let Writer::Agent { token, .. } = writer else {
        return Ok(None);
    };
    let claim: Option<(CardHolder, String)> = tx
        .query_row(
            "SELECT agent, expires_at, token_hash FROM card_claims
             WHERE card_id = ?1 AND expires_at > ?2",
            params![id, now],
            |row| Ok((CardHolder { agent: row.get(0)?, expires_at: row.get(1)? }, row.get(2)?)),
        )
        .optional()?;
    Ok(match (claim, token) {
        (Some((_, hash)), Some(token)) if hash == hash_key(token) => None,
        (_, Some(_)) => Some(Moved::Lost),
        (Some((holder, _)), None) => Some(Moved::Held(holder)),
        (None, None) => None,
    })
}

/// Une dépendance donnée à la création.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Dependency {
    /// Une carte déjà là.
    Card(String),
    /// Une carte de la même création, placée avant.
    Earlier(usize),
}

/// État et raison de blocage d'une carte du compte, non retirée.
fn live_card(tx: &Transaction<'_>, account: &str, id: &str) -> Result<(String, Option<String>)> {
    tx.query_row(
        "SELECT state, blocked_reason FROM cards
         WHERE account = ?1 AND id = ?2 AND retired_reason IS NULL",
        params![account, id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()?
    .ok_or_else(|| Error::NotFound(format!("card {id}")))
}

impl Store {
    /// Une transaction qui prend tout de suite le verrou d'écriture : ce qu'elle lit ne peut plus
    /// changer avant qu'elle écrive, même depuis une autre connexion.
    fn card_tx(&self) -> Result<Transaction<'_>> {
        Ok(Transaction::new_unchecked(self.conn(), TransactionBehavior::Immediate)?)
    }

    pub fn card_add(&self, account: &str, new: &NewCard<'_>, actor: &str, now: i64) -> Result<String> {
        let mut ids = self.card_add_many(account, &[(new.clone(), Vec::new())], actor, now)?;
        Ok(ids.remove(0))
    }

    /// Crée plusieurs cartes d'un coup, toutes ou aucune. Une carte ne dépend que de cartes déjà
    /// là ou placées avant elle dans la liste : aucun cycle possible.
    pub fn card_add_many(
        &self,
        account: &str,
        cards: &[(NewCard<'_>, Vec<Dependency>)],
        actor: &str,
        now: i64,
    ) -> Result<Vec<String>> {
        let tx = self.card_tx()?;
        let mut ids: Vec<String> = Vec::with_capacity(cards.len());
        for (new, deps) in cards {
            let space = required(new.space, "space", TITLE_MAX)?;
            let title = required(new.title, "title", TITLE_MAX)?;
            if new.body.len() > BODY_MAX {
                return Err(Error::Invalid(format!("body is too long (max {BODY_MAX} bytes)")));
            }
            let id = uuid::Uuid::new_v4().simple().to_string();
            tx.execute(
                "INSERT INTO cards
                 (id, account, space, title, body, rank, priority, due, repeats, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5,
                     (SELECT COALESCE(MAX(rank), 0) + 1 FROM cards WHERE account = ?2 AND space = ?3),
                     ?6, ?7, ?9, ?8, ?8)",
                params![id, account, space, title, new.body, new.priority, new.due, now, new.repeats],
            )?;
            for dep in deps {
                let on = match dep {
                    Dependency::Earlier(index) => ids
                        .get(*index)
                        .cloned()
                        .ok_or_else(|| Error::Invalid("a card depends on an earlier one only".into()))?,
                    Dependency::Card(other) => {
                        live_card(&tx, account, other)?;
                        other.clone()
                    }
                };
                tx.execute(
                    "INSERT OR IGNORE INTO card_deps (account, card_id, depends_on) VALUES (?1, ?2, ?3)",
                    params![account, id, on],
                )?;
            }
            record(&tx, account, &id, now, actor, "created", json!({ "space": space, "title": title }))?;
            ids.push(id);
        }
        tx.commit()?;
        Ok(ids)
    }

    /// Les cartes dont celle-ci dépend et qui ne sont pas finies. Une carte retirée ne retient rien.
    pub fn card_waiting_on(&self, account: &str, id: &str) -> Result<Vec<String>> {
        let mut statement = self.conn().prepare(WAITING_ON)?;
        let rows = statement
            .query_map(params![account, id], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(rows)
    }

    /// Les cartes prêtes à être prises par cet agent : à faire ou abandonnées en cours, libres,
    /// non bloquées, dépendances finies. D'abord celles qu'il tenait avant, puis par priorité.
    pub fn card_ready(&self, account: &str, agent: &str, now: i64) -> Result<Vec<Card>> {
        let mut statement = self.conn().prepare(&format!(
            "SELECT {CARD_COLUMNS} FROM cards c
             LEFT JOIN card_claims k ON k.card_id = c.id AND k.expires_at > ?2
             WHERE c.account = ?1 AND c.retired_reason IS NULL AND k.card_id IS NULL
               AND c.state IN ('a_faire', 'en_cours') AND c.blocked_reason IS NULL
               AND NOT EXISTS (SELECT 1 FROM card_deps d JOIN cards o ON o.id = d.depends_on
                   WHERE d.card_id = c.id AND o.state <> 'fait' AND o.retired_reason IS NULL)
             ORDER BY EXISTS (SELECT 1 FROM card_claims p WHERE p.card_id = c.id AND p.agent = ?3) DESC,
                 c.priority DESC, c.created_at, c.rank, c.id"
        ))?;
        let rows = statement
            .query_map(params![account, now, agent], card_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Le nombre de cartes non finies d'un espace : elles empêchent de le retirer.
    pub fn card_open_count(&self, account: &str, space: &str) -> Result<usize> {
        let count: i64 = self.conn().query_row(
            "SELECT COUNT(*) FROM cards
             WHERE account = ?1 AND space = ?2 AND retired_reason IS NULL AND state <> 'fait'",
            params![account, space],
            |row| row.get(0),
        )?;
        Ok(count as usize)
    }

    pub fn card(&self, account: &str, id: &str, now: i64) -> Result<Option<Card>> {
        Ok(self
            .conn()
            .query_row(
                &format!(
                    "SELECT {CARD_COLUMNS} FROM cards c
                     LEFT JOIN card_claims k ON k.card_id = c.id AND k.expires_at > ?3
                     WHERE c.account = ?1 AND c.id = ?2 AND c.retired_reason IS NULL"
                ),
                params![account, id, now],
                card_row,
            )
            .optional()?)
    }

    /// Les cartes d'un espace, ou de tout le compte, dans l'ordre des colonnes. Les droits sur les
    /// espaces sont à vérifier par l'appelant.
    pub fn cards(&self, account: &str, space: Option<&str>, now: i64) -> Result<Vec<Card>> {
        let mut statement = self.conn().prepare(&format!(
            "SELECT {CARD_COLUMNS} FROM cards c
             LEFT JOIN card_claims k ON k.card_id = c.id AND k.expires_at > ?3
             WHERE c.account = ?1 AND (?2 IS NULL OR c.space = ?2) AND c.retired_reason IS NULL
             ORDER BY c.space, c.rank, c.id"
        ))?;
        let rows = statement
            .query_map(params![account, space, now], card_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Prend une carte. L'écriture est conditionnelle : parmi des demandes simultanées, une seule
    /// gagne. Une carte à faire passe en cours.
    pub fn card_claim(&self, account: &str, id: &str, agent: &str, now: i64) -> Result<Claim> {
        let agent = required(agent, "agent", TITLE_MAX)?;
        let tx = self.card_tx()?;
        let (state, blocked) = live_card(&tx, account, id)?;
        if state == CardState::Fait.as_str() {
            return Ok(Claim::Done);
        }
        if let Some(reason) = blocked {
            return Ok(Claim::Blocked(reason));
        }
        let waiting = tx
            .prepare(WAITING_ON)?
            .query_map(params![account, id], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        if !waiting.is_empty() {
            return Ok(Claim::Waiting(waiting));
        }
        let previous: Option<CardHolder> = tx
            .query_row(
                "SELECT agent, expires_at FROM card_claims WHERE card_id = ?1",
                params![id],
                |row| Ok(CardHolder { agent: row.get(0)?, expires_at: row.get(1)? }),
            )
            .optional()?;
        let token = uuid::Uuid::new_v4().simple().to_string();
        let expires_at = now + CLAIM_SECONDS;
        let won = tx.execute(
            "INSERT INTO card_claims (card_id, account, agent, token_hash, claimed_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(card_id) DO UPDATE SET
                agent = excluded.agent, token_hash = excluded.token_hash,
                claimed_at = excluded.claimed_at, expires_at = excluded.expires_at
             WHERE card_claims.expires_at <= excluded.claimed_at",
            params![id, account, agent, hash_key(&token), now, expires_at],
        )?;
        if won == 0 {
            return match previous {
                Some(holder) => Ok(Claim::Held(holder)),
                None => Err(Error::Invalid("claim refused".into())),
            };
        }
        tx.execute(
            "UPDATE cards SET state = CASE state WHEN 'a_faire' THEN 'en_cours' ELSE state END,
                updated_at = ?3
             WHERE account = ?1 AND id = ?2",
            params![account, id, now],
        )?;
        let after = previous.map(|holder| holder.agent);
        record(&tx, account, id, now, agent, "claimed", json!({ "after": after }))?;
        tx.commit()?;
        Ok(Claim::Won { token, expires_at, after })
    }

    /// Prolonge une prise encore valable. `None` : la prise est perdue (expirée ou reprise).
    pub fn card_renew(&self, account: &str, id: &str, token: &str, now: i64) -> Result<Option<i64>> {
        let expires_at = now + CLAIM_SECONDS;
        let renewed = self.conn().execute(
            "UPDATE card_claims SET expires_at = ?4
             WHERE account = ?1 AND card_id = ?2 AND token_hash = ?3 AND expires_at > ?5",
            params![account, id, hash_key(token), expires_at, now],
        )?;
        Ok((renewed == 1).then_some(expires_at))
    }

    /// L'activité d'un agent prolonge ses prises valables dont le premier tiers est passé.
    /// Rend le nombre de prises prolongées.
    pub fn card_touch(&self, account: &str, agent: &str, now: i64) -> Result<usize> {
        Ok(self.conn().execute(
            "UPDATE card_claims SET expires_at = ?3
             WHERE account = ?1 AND agent = ?2 AND expires_at > ?4 AND expires_at <= ?5",
            params![
                account,
                agent,
                now + CLAIM_SECONDS,
                now,
                now + CLAIM_SECONDS * 2 / 3
            ],
        )?)
    }

    /// Rend une carte. `false` : ce jeton ne la tient plus. Une carte en cours repasse à faire.
    pub fn card_release(&self, account: &str, id: &str, token: &str, now: i64) -> Result<bool> {
        let tx = self.card_tx()?;
        let agent: Option<String> = tx
            .query_row(
                "SELECT agent FROM card_claims
                 WHERE account = ?1 AND card_id = ?2 AND token_hash = ?3 AND expires_at > ?4",
                params![account, id, hash_key(token), now],
                |row| row.get(0),
            )
            .optional()?;
        let Some(agent) = agent else {
            return Ok(false);
        };
        tx.execute("DELETE FROM card_claims WHERE card_id = ?1", params![id])?;
        tx.execute(
            "UPDATE cards SET state = CASE state WHEN 'en_cours' THEN 'a_faire' ELSE state END,
                updated_at = ?3
             WHERE account = ?1 AND id = ?2",
            params![account, id, now],
        )?;
        record(&tx, account, id, now, &agent, "released", json!({}))?;
        tx.commit()?;
        Ok(true)
    }

    /// Change l'état d'une carte. Un agent ne touche pas la carte tenue par un autre. Hors
    /// « en cours », la prise tombe.
    pub fn card_move(
        &self,
        account: &str,
        id: &str,
        to: CardState,
        writer: Writer<'_>,
        now: i64,
    ) -> Result<Moved> {
        let actor = required(writer.name(), "actor", TITLE_MAX)?;
        let tx = self.card_tx()?;
        let (from, _) = live_card(&tx, account, id)?;
        if let Some(refused) = refusal(&tx, id, writer, now)? {
            return Ok(refused);
        }
        if from == to.as_str() {
            return Ok(Moved::Done);
        }
        tx.execute(
            "UPDATE cards SET state = ?3, updated_at = ?4 WHERE account = ?1 AND id = ?2",
            params![account, id, to.as_str(), now],
        )?;
        if to != CardState::EnCours {
            tx.execute("DELETE FROM card_claims WHERE card_id = ?1", params![id])?;
        }
        record(&tx, account, id, now, actor, "moved", json!({ "from": from, "to": to.as_str() }))?;
        tx.commit()?;
        Ok(Moved::Done)
    }

    /// Bloque avec une raison, ou débloque avec `None`.
    pub fn card_block(
        &self,
        account: &str,
        id: &str,
        reason: Option<&str>,
        writer: Writer<'_>,
        now: i64,
    ) -> Result<Moved> {
        let reason = reason.map(|text| required(text, "reason", COMMENT_MAX)).transpose()?;
        let action = if reason.is_some() { "blocked" } else { "unblocked" };
        self.card_change(account, id, writer, now, action, json!({ "reason": reason }), |tx| {
            tx.execute("UPDATE cards SET blocked_reason = ?2 WHERE id = ?1", params![id, reason])
        })
    }

    pub fn card_assign(
        &self,
        account: &str,
        id: &str,
        assignee: Option<&str>,
        writer: Writer<'_>,
        now: i64,
    ) -> Result<Moved> {
        let assignee = assignee.map(|text| required(text, "assignee", TITLE_MAX)).transpose()?;
        self.card_change(account, id, writer, now, "assigned", json!({ "to": assignee }), |tx| {
            tx.execute("UPDATE cards SET assignee = ?2 WHERE id = ?1", params![id, assignee])
        })
    }

    /// Note le résultat d'une carte, et pour une livraison sa version et sa preuve.
    #[allow(clippy::too_many_arguments)]
    pub fn card_result(
        &self,
        account: &str,
        id: &str,
        result: Option<&str>,
        version: Option<&str>,
        proof: Option<&str>,
        writer: Writer<'_>,
        now: i64,
    ) -> Result<Moved> {
        for text in [result, version, proof].into_iter().flatten() {
            required(text, "result", COMMENT_MAX)?;
        }
        let detail = json!({ "result": result, "version": version, "proof": proof });
        self.card_change(account, id, writer, now, "result", detail, |tx| {
            tx.execute(
                "UPDATE cards SET result = COALESCE(?2, result),
                    delivered_version = COALESCE(?3, delivered_version),
                    delivered_proof = COALESCE(?4, delivered_proof)
                 WHERE id = ?1",
                params![id, result, version, proof],
            )
        })
    }

    /// Retire une carte avec sa raison : elle disparaît des listes, son historique reste.
    pub fn card_retire(
        &self,
        account: &str,
        id: &str,
        reason: &str,
        writer: Writer<'_>,
        now: i64,
    ) -> Result<Moved> {
        let reason = required(reason, "reason", COMMENT_MAX)?;
        self.card_change(account, id, writer, now, "retired", json!({ "reason": reason }), |tx| {
            tx.execute("DELETE FROM card_claims WHERE card_id = ?1", params![id])?;
            tx.execute("UPDATE cards SET retired_reason = ?2 WHERE id = ?1", params![id, reason])
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn card_change(
        &self,
        account: &str,
        id: &str,
        writer: Writer<'_>,
        now: i64,
        action: &str,
        detail: Value,
        change: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<usize>,
    ) -> Result<Moved> {
        let actor = required(writer.name(), "actor", TITLE_MAX)?;
        let tx = self.card_tx()?;
        live_card(&tx, account, id)?;
        if let Some(refused) = refusal(&tx, id, writer, now)? {
            return Ok(refused);
        }
        change(&tx)?;
        tx.execute("UPDATE cards SET updated_at = ?2 WHERE id = ?1", params![id, now])?;
        record(&tx, account, id, now, actor, action, detail)?;
        tx.commit()?;
        Ok(Moved::Done)
    }

    pub fn card_comment(
        &self,
        account: &str,
        id: &str,
        author: &str,
        body: &str,
        now: i64,
    ) -> Result<()> {
        let author = required(author, "author", TITLE_MAX)?;
        let body = required(body, "comment", COMMENT_MAX)?;
        let tx = self.card_tx()?;
        live_card(&tx, account, id)?;
        tx.execute(
            "INSERT INTO card_comments (account, card_id, at, author, body)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![account, id, now, author, body],
        )?;
        tx.execute("UPDATE cards SET updated_at = ?2 WHERE id = ?1", params![id, now])?;
        record(&tx, account, id, now, author, "commented", json!({}))?;
        tx.commit()?;
        Ok(())
    }

    pub fn card_comments(&self, account: &str, id: &str) -> Result<Vec<CardComment>> {
        let mut statement = self.conn().prepare(
            "SELECT at, author, body FROM card_comments
             WHERE account = ?1 AND card_id = ?2 ORDER BY id",
        )?;
        let rows = statement
            .query_map(params![account, id], |row| {
                Ok(CardComment { at: row.get(0)?, author: row.get(1)?, body: row.get(2)? })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn card_history(&self, account: &str, id: &str) -> Result<Vec<CardEntry>> {
        let mut statement = self.conn().prepare(
            "SELECT at, actor, action, detail FROM card_history
             WHERE account = ?1 AND card_id = ?2 ORDER BY id",
        )?;
        let rows = statement
            .query_map(params![account, id], |row| {
                let detail: String = row.get(3)?;
                Ok(CardEntry {
                    at: row.get(0)?,
                    actor: row.get(1)?,
                    action: row.get(2)?,
                    detail: serde_json::from_str(&detail).unwrap_or(Value::Null),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Recopie les cartes d'une base en clair dans celle-ci, qui n'en a pas encore : le
    /// remplacement par un import frais reconstruit le journal, pas les cartes.
    pub fn copy_cards_from(&self, source: impl AsRef<Path>) -> Result<()> {
        let source = source.as_ref().display().to_string();
        self.conn()
            .execute("ATTACH DATABASE ?1 AS previous KEY ''", params![source])?;
        let copied = self.copy_attached_cards();
        let detached = self.conn().execute_batch("DETACH DATABASE previous");
        copied?;
        Ok(detached?)
    }

    fn copy_attached_cards(&self) -> Result<()> {
        let tx = self.card_tx()?;
        for table in CARD_TABLES {
            // Les noms de colonnes viennent de l'ancienne base : une version plus récente peut en
            // avoir ajouté à la fin. Une base d'avant les cartes n'a pas la table.
            let columns: Vec<String> = tx
                .prepare("SELECT name FROM pragma_table_info(?1, 'previous')")?
                .query_map(params![table], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            if columns.is_empty() {
                continue;
            }
            let columns = columns
                .iter()
                .map(|name| format!("\"{}\"", name.replace('"', "\"\"")))
                .collect::<Vec<_>>()
                .join(", ");
            tx.execute(
                &format!(
                    "INSERT INTO main.{table} ({columns}) SELECT {columns} FROM previous.{table}"
                ),
                [],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blocked_card_is_not_claimed_and_history_cannot_be_rewritten() {
        let store = Store::in_memory().unwrap();
        let new = NewCard { space: "jardin", title: "Tailler la haie", ..Default::default() };
        let id = store.card_add("alice", &new, "alice", 100).unwrap();
        store
            .conn()
            .execute("UPDATE cards SET blocked_reason = 'outil prêté' WHERE id = ?1", [&id])
            .unwrap();
        match store.card_claim("alice", &id, "agent-a", 101).unwrap() {
            Claim::Blocked(reason) => assert_eq!(reason, "outil prêté"),
            other => panic!("{other:?}"),
        }
        assert!(store.conn().execute("DELETE FROM card_history", []).is_err());
        assert!(store.conn().execute("UPDATE card_history SET actor = 'x'", []).is_err());
        assert_eq!(store.card_history("alice", &id).unwrap().len(), 1);
    }
}
