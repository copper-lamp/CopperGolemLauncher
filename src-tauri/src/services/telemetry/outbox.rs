use super::{
    posthog::{self, Delivery, Event, Outcome, ResultKind, MAX_BODY_BYTES},
    Record, HOUR_MS,
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::path::Path;
use uuid::Uuid;

const DAY_MS: i64 = 86_400_000;
const RETAIN_MS: i64 = 7 * DAY_MS;
const MAX_ROWS: i64 = 1024;
const MAX_EVENTS: usize = 100;

pub(super) fn beijing_day(now: i64) -> i64 {
    now.saturating_add(8 * HOUR_MS).div_euclid(DAY_MS)
}

pub(super) struct Outbox(Connection);

impl Outbox {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        let db = Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_millis(100))?;
        db.execute_batch("PRAGMA max_page_count = 2048;
            PRAGMA secure_delete = ON;
            CREATE TABLE IF NOT EXISTS pending (
                id TEXT PRIMARY KEY, epoch TEXT NOT NULL, time_ms INTEGER NOT NULL, body TEXT NOT NULL, bucket INTEGER, sealed INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS metadata (key TEXT PRIMARY KEY, value TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS quota (day INTEGER PRIMARY KEY, attempts INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS delivery (
                slot INTEGER PRIMARY KEY CHECK(slot = 1), epoch TEXT NOT NULL, id TEXT NOT NULL,
                created_at INTEGER NOT NULL, attempts INTEGER NOT NULL, not_before INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS delivery_item (id TEXT PRIMARY KEY);")?;
        Ok(Self(db))
    }

    pub fn purge(&mut self, epoch: Option<&str>) -> rusqlite::Result<()> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "DELETE FROM pending WHERE ?1 IS NULL OR epoch <> ?1",
            [epoch],
        )?;
        let key = epoch.map(|key| format!("installation:{key}"));
        tx.execute(
            "DELETE FROM metadata WHERE key LIKE 'installation:%' AND (?1 IS NULL OR key <> ?1)",
            [key],
        )?;
        tx.execute(
            "DELETE FROM delivery WHERE ?1 IS NULL OR epoch <> ?1",
            [epoch],
        )?;
        tx.execute(
            "DELETE FROM delivery_item WHERE NOT EXISTS (SELECT 1 FROM delivery)",
            [],
        )?;
        tx.commit()
    }

    pub fn push_batch(
        &mut self,
        epoch: &str,
        records: impl Iterator<Item = Record>,
    ) -> rusqlite::Result<()> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        for record in records {
            let bucket = record.timestamp_ms.div_euclid(HOUR_MS);
            let existing = {
                let mut stmt = tx.prepare("SELECT body FROM pending WHERE epoch = ?1 AND bucket = ?2 AND sealed = 0 ORDER BY rowid DESC")?;
                let bodies =
                    stmt.query_map(params![epoch, bucket], |row| row.get::<_, String>(0))?;
                let mut matching = None;
                for body in bodies {
                    let mut current = decode(&body?.into_bytes())?;
                    if current.app_version == record.app_version
                        && current.platform == record.platform
                        && current.kind.merge(record.kind)
                    {
                        matching = Some(current);
                        break;
                    }
                }
                matching
            };
            if let Some(current) = existing {
                tx.execute(
                    "UPDATE pending SET body = ?1 WHERE id = ?2",
                    params![encode_record(&current)?, current.id],
                )?;
            } else {
                tx.execute("INSERT INTO pending (id,epoch,time_ms,body,bucket) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![record.id, epoch, record.timestamp_ms, encode_record(&record)?, bucket])?;
            }
        }
        // Protect the active request from the row cap; it is at most MAX_EVENTS rows.
        tx.execute(
            "DELETE FROM pending WHERE rowid IN (
            SELECT rowid FROM pending ORDER BY (id IN (SELECT id FROM delivery_item)) DESC,
            time_ms DESC, rowid DESC LIMIT -1 OFFSET ?1)",
            [MAX_ROWS],
        )?;
        tx.commit()
    }

    /// Reserve one attempt (including retries) durably before doing any network I/O.
    pub fn take_batch(&mut self, epoch: &str, now: i64) -> rusqlite::Result<Option<Delivery>> {
        let day = beijing_day(now);
        // Leave a window wider than the HTTP timeout to avoid carrying a reservation over midnight.
        if beijing_day(now.saturating_add(15_000)) != day {
            return Ok(None);
        }
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let newest: Option<i64> =
            tx.query_row("SELECT MAX(day) FROM quota", [], |row| row.get(0))?;
        let used: i64 = tx
            .query_row("SELECT attempts FROM quota WHERE day = ?1", [day], |row| {
                row.get(0)
            })
            .optional()?
            .unwrap_or(0);
        if newest.is_some_and(|last| day < last) || used >= 2 {
            tx.commit()?;
            return Ok(None);
        }
        tx.execute(
            "DELETE FROM pending WHERE time_ms < ?1 OR time_ms > ?2",
            params![now - RETAIN_MS, now + 300_000],
        )?;
        tx.execute(
            "DELETE FROM delivery_item WHERE id NOT IN (SELECT id FROM pending)",
            [],
        )?;
        tx.execute(
            "DELETE FROM delivery WHERE NOT EXISTS (SELECT 1 FROM delivery_item)",
            [],
        )?;
        let active = tx
            .query_row(
                "SELECT epoch, id, created_at, attempts, not_before FROM delivery WHERE slot = 1",
                [],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, u32>(3)?,
                        row.get::<_, i64>(4)?,
                    ))
                },
            )
            .optional()?;
        let retrying = active.is_some();
        let (request_id, created_at, attempt) = match active {
            Some((owner, id, created_at, attempts, not_before))
                if owner == epoch && now >= not_before =>
            {
                (id, created_at, attempts.saturating_add(1))
            }
            Some(_) => {
                tx.commit()?;
                return Ok(None);
            }
            None => (Uuid::new_v4().to_string(), now, 1),
        };
        let fmt_key = format!("installation:{epoch}");
        let installation: String = tx
            .query_row(
                "SELECT value FROM metadata WHERE key = ?1",
                [&fmt_key],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let distinct_id = format!("coppergolem-install:{installation}");
        let mut body = posthog::begin_batch(created_at);
        let mut ids = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT body FROM pending WHERE epoch = ?1 AND
                ((?2 AND id IN (SELECT id FROM delivery_item)) OR (NOT ?2 AND time_ms < ?3))
                ORDER BY time_ms, rowid LIMIT ?4",
            )?;
            let rows = stmt.query_map(
                params![
                    epoch,
                    retrying,
                    now.div_euclid(HOUR_MS) * HOUR_MS,
                    MAX_EVENTS as u32
                ],
                |row| row.get::<_, String>(0),
            )?;
            for row in rows {
                let record = decode(&row?.into_bytes())?;
                let bytes = encode(&Event::new(&record, &distinct_id))?;
                let comma = usize::from(!ids.is_empty());
                if body.len() + comma + bytes.len() + 2 > MAX_BODY_BYTES {
                    break;
                }
                if comma == 1 {
                    body.push(b',');
                }
                body.extend(bytes);
                ids.push(record.id);
            }
        }
        if ids.is_empty() {
            tx.commit()?;
            return Ok(None);
        }
        body.extend_from_slice(b"]}");
        tx.execute(
            "INSERT OR IGNORE INTO metadata (key, value) VALUES (?1, ?2)",
            params![fmt_key, installation],
        )?;
        if !retrying {
            for id in &ids {
                tx.execute("INSERT INTO delivery_item VALUES (?1)", [id])?;
                tx.execute("UPDATE pending SET sealed = 1 WHERE id = ?1", [id])?;
            }
        }
        // Exponential delay with jitter, persisted even if the process exits during the attempt.
        let backoff = (60_000_i64 << attempt.saturating_sub(1).min(8)).min(6 * HOUR_MS);
        let jitter = i64::from(Uuid::new_v4().as_bytes()[0]) * backoff / 1024;
        tx.execute("INSERT INTO delivery (slot, epoch, id, created_at, attempts, not_before) VALUES (1, ?1, ?2, ?3, ?4, ?5)
            ON CONFLICT(slot) DO UPDATE SET attempts = excluded.attempts, not_before = excluded.not_before",
            params![epoch, request_id, created_at, attempt, now + backoff + jitter])?;
        tx.execute("INSERT INTO quota VALUES (?1, 1) ON CONFLICT(day) DO UPDATE SET attempts = attempts + 1", [day])?;
        tx.execute("DELETE FROM quota WHERE day < ?1", [day - 8])?;
        tx.commit()?;
        Ok(Some(Delivery {
            request_id,
            attempt,
            ids,
            body,
        }))
    }

    pub fn complete(&mut self, delivery: &Delivery, outcome: Outcome) -> rusqlite::Result<()> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = tx
            .query_row(
                "SELECT attempts FROM delivery WHERE id = ?1",
                [&delivery.request_id],
                |row| row.get::<_, u32>(0),
            )
            .optional()?;
        if current.is_none() {
            return Ok(());
        }
        if let Outcome::Retry {
            not_before: Some(until),
        } = &outcome
        {
            tx.execute(
                "UPDATE delivery SET not_before = MAX(not_before, ?2) WHERE id = ?1",
                params![delivery.request_id, until],
            )?;
        }
        for id in &delivery.ids {
            let final_result = match &outcome {
                Outcome::Results(results) => matches!(
                    results.get(id),
                    Some(ResultKind::Ok | ResultKind::Warning | ResultKind::Drop)
                ),
                Outcome::Rejected => current == Some(delivery.attempt),
                Outcome::Retry { .. } => false,
            };
            if final_result {
                tx.execute("DELETE FROM pending WHERE id = ?1", [id])?;
                tx.execute("DELETE FROM delivery_item WHERE id = ?1", [id])?;
            }
        }
        tx.execute(
            "DELETE FROM delivery WHERE NOT EXISTS (SELECT 1 FROM delivery_item)",
            [],
        )?;
        tx.commit()
    }
}

fn encode(value: &impl serde::Serialize) -> rusqlite::Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))
}

fn decode(body: &[u8]) -> rusqlite::Result<Record> {
    serde_json::from_slice(body).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Blob, Box::new(e))
    })
}

fn encode_record(value: &Record) -> rusqlite::Result<String> {
    serde_json::to_string(value).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))
}
