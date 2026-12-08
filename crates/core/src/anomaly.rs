// SPDX-License-Identifier: AGPL-3.0-only
//! Journal of refused accesses, one hash chain per account.
//!
//! Each entry holds the hash of the one before it, so an edited or removed line
//! shows as a broken chain. The last sequence number and hash of each account are
//! kept apart (`anomaly_tips`): a chain cut at its end is reported as truncated.

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::Result;
use crate::store::{now, Store};

const ZERO: &str = "0000000000000000000000000000000000000000000000000000000000000000";

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AnomalyKind {
    RevokedCredential,
    ForbiddenSpace,
    ForbiddenWrite,
    ForbiddenAlias,
}

impl AnomalyKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RevokedCredential => "revoked_credential",
            Self::ForbiddenSpace => "forbidden_space",
            Self::ForbiddenWrite => "forbidden_write",
            Self::ForbiddenAlias => "forbidden_alias",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "revoked_credential" => Self::RevokedCredential,
            "forbidden_space" => Self::ForbiddenSpace,
            "forbidden_write" => Self::ForbiddenWrite,
            "forbidden_alias" => Self::ForbiddenAlias,
            _ => return None,
        })
    }

    pub fn reason(self) -> &'static str {
        match self {
            Self::RevokedCredential => "Credential revoked",
            Self::ForbiddenSpace => "Space access refused",
            Self::ForbiddenWrite => "Write access required",
            Self::ForbiddenAlias => "Alias access refused",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Anomaly {
    pub seq: u64,
    pub at: i64,
    pub kind: AnomalyKind,
    pub account: String,
    pub alias: String,
    pub client: String,
    pub tool: Option<String>,
    pub space: Option<String>,
    pub reason: String,
    pub count: u64,
    pub prev: String,
    pub hash: String,
}

impl Anomaly {
    fn calculate_hash(&self) -> String {
        // The map serializes its keys in lexical order, whatever the field order.
        let fields = serde_json::json!({
            "seq": self.seq, "at": self.at, "kind": self.kind, "account": self.account,
            "alias": self.alias, "client": self.client, "tool": self.tool, "space": self.space,
            "reason": self.reason, "count": self.count,
        });
        let mut digest = Sha256::new();
        digest.update(self.prev.as_bytes());
        digest.update(fields.to_string().as_bytes());
        crate::event::hex(&digest.finalize())
    }
}

#[derive(Debug, Default)]
pub struct AnomalyReport {
    /// Entries of the whole chain.
    pub total: u64,
    /// First sequence number that does not verify.
    pub broken_at: Option<u64>,
    /// The chain ends before the last entry ever recorded.
    pub truncated: bool,
    /// Newest first.
    pub items: Vec<Anomaly>,
}

impl Store {
    /// Appends one refusal to the chain of `account`.
    pub fn record_anomaly(
        &mut self,
        account: &str,
        client: &str,
        kind: AnomalyKind,
        tool: Option<&str>,
        space: Option<&str>,
    ) -> Result<()> {
        let tx = self.conn_mut().transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let tip: Option<(i64, String)> = tx
            .query_row(
                "SELECT seq, hash FROM anomaly_tips WHERE account = ?1",
                [account],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let (seq, prev) = match tip {
            Some((seq, hash)) => (seq as u64 + 1, hash),
            None => (1, ZERO.to_string()),
        };
        let mut entry = Anomaly {
            seq,
            at: now(),
            kind,
            account: account.to_string(),
            // An account has no other name than its identifier here.
            alias: account.to_string(),
            client: client.to_string(),
            tool: tool.map(str::to_string),
            space: space.map(str::to_string),
            reason: kind.reason().to_string(),
            count: 1,
            prev,
            hash: String::new(),
        };
        entry.hash = entry.calculate_hash();
        tx.execute(
            "INSERT INTO anomalies (account, seq, at, kind, alias, client, tool, space, reason, count, prev, hash)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                entry.account,
                entry.seq as i64,
                entry.at,
                entry.kind.as_str(),
                entry.alias,
                entry.client,
                entry.tool,
                entry.space,
                entry.reason,
                entry.count as i64,
                entry.prev,
                entry.hash
            ],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO anomaly_tips (account, seq, hash) VALUES (?1, ?2, ?3)",
            params![account, entry.seq as i64, entry.hash],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The entries of `account` at or after `since`, newest first, at most `limit`, with the
    /// result of verifying the whole chain.
    pub fn anomalies(
        &self,
        account: &str,
        since: Option<i64>,
        limit: usize,
    ) -> Result<AnomalyReport> {
        let mut statement = self.conn().prepare(
            "SELECT seq, at, kind, alias, client, tool, space, reason, count, prev, hash
             FROM anomalies WHERE account = ?1 ORDER BY seq ASC",
        )?;
        let rows = statement.query_map([account], |row| {
            Ok((
                row.get::<_, String>(2)?,
                Anomaly {
                    seq: row.get::<_, i64>(0)? as u64,
                    at: row.get(1)?,
                    kind: AnomalyKind::RevokedCredential,
                    account: account.to_string(),
                    alias: row.get(3)?,
                    client: row.get(4)?,
                    tool: row.get(5)?,
                    space: row.get(6)?,
                    reason: row.get(7)?,
                    count: row.get::<_, i64>(8)? as u64,
                    prev: row.get(9)?,
                    hash: row.get(10)?,
                },
            ))
        })?;
        let mut report = AnomalyReport::default();
        let mut previous = ZERO.to_string();
        let mut chain: Vec<Anomaly> = Vec::new();
        for row in rows {
            let (kind, mut entry) = row?;
            let parsed = AnomalyKind::parse(&kind);
            if let Some(kind) = parsed {
                entry.kind = kind;
            }
            let expected = report.total + 1;
            if report.broken_at.is_none()
                && (parsed.is_none()
                    || entry.seq != expected
                    || entry.prev != previous
                    || entry.calculate_hash() != entry.hash)
            {
                report.broken_at = Some(expected);
            }
            previous = entry.hash.clone();
            report.total += 1;
            if since.is_none_or(|since| entry.at >= since) {
                chain.push(entry);
            }
        }
        let tip: Option<(i64, String)> = self
            .conn()
            .query_row(
                "SELECT seq, hash FROM anomaly_tips WHERE account = ?1",
                [account],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((seq, hash)) = tip {
            if seq as u64 != report.total || hash != previous {
                report.truncated = true;
                report.broken_at.get_or_insert(report.total + 1);
            }
        }
        report.items = chain.into_iter().rev().take(limit).collect();
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> Store {
        Store::in_memory().unwrap()
    }

    #[test]
    fn entries_are_chained_and_isolated_by_account() {
        let mut store = store();
        store.record_anomaly("alice", "poste", AnomalyKind::ForbiddenSpace, Some("read"), Some("a")).unwrap();
        store.record_anomaly("alice", "poste", AnomalyKind::ForbiddenWrite, None, None).unwrap();
        store.record_anomaly("bob", "autre", AnomalyKind::ForbiddenAlias, None, None).unwrap();
        let report = store.anomalies("alice", None, 10).unwrap();
        assert_eq!(report.total, 2);
        assert_eq!(report.broken_at, None);
        assert_eq!(report.items[0].seq, 2);
        assert_eq!(report.items[0].prev, report.items[1].hash);
        assert_eq!(report.items[1].prev, ZERO);
        assert_eq!(store.anomalies("bob", None, 10).unwrap().items.len(), 1);
        assert_eq!(store.anomalies("alice", None, 1).unwrap().items.len(), 1);
    }

    #[test]
    fn an_edited_middle_entry_breaks_the_chain_at_its_sequence() {
        let mut store = store();
        for client in ["un", "deux", "trois"] {
            store.record_anomaly("alice", client, AnomalyKind::ForbiddenSpace, None, None).unwrap();
        }
        store
            .conn()
            .execute("UPDATE anomalies SET client = 'modifie' WHERE seq = 2", [])
            .unwrap();
        assert_eq!(store.anomalies("alice", None, 10).unwrap().broken_at, Some(2));
    }

    #[test]
    fn a_chain_cut_at_its_end_is_reported_truncated() {
        let mut store = store();
        for client in ["un", "deux"] {
            store.record_anomaly("alice", client, AnomalyKind::ForbiddenSpace, None, None).unwrap();
        }
        store.conn().execute("DELETE FROM anomalies WHERE seq = 2", []).unwrap();
        let report = store.anomalies("alice", None, 10).unwrap();
        assert!(report.truncated);
        assert!(report.broken_at.is_some());
    }

    #[test]
    fn since_keeps_entries_at_or_after_the_given_time() {
        let mut store = store();
        store.record_anomaly("alice", "un", AnomalyKind::ForbiddenSpace, None, None).unwrap();
        let at = store.anomalies("alice", None, 10).unwrap().items[0].at;
        assert_eq!(store.anomalies("alice", Some(at), 10).unwrap().items.len(), 1);
        assert!(store.anomalies("alice", Some(at + 1), 10).unwrap().items.is_empty());
    }
}
