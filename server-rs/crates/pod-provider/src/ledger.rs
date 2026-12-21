//! A single journal is the source of both spendable balances and receipts.
//! No SQLite transaction is held over a network call.
use crate::{Error, Result};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Clone, Copy, Default, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub tts_chars: u64,
    pub stt_seconds: u64,
    pub realtime_seconds: u64,
}
impl Usage {
    pub(crate) fn units(self) -> [u64; 5] {
        [
            self.input_tokens,
            self.output_tokens,
            self.tts_chars,
            self.stt_seconds,
            self.realtime_seconds,
        ]
    }
}

pub struct CreditLedger(PathBuf);
pub(crate) struct Hold {
    account: String,
    id: i64,
    amount: i64,
}

#[derive(Serialize)]
pub struct Receipt {
    pub usage: Usage,
    pub cost_micros: i64,
}
#[derive(Serialize)]
pub struct Balance {
    pub balance_micros: i64,
    pub recent: Vec<Receipt>,
}

impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Self::Storage
    }
}

impl CreditLedger {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let ledger = Self(path.as_ref().to_owned());
        ledger.connect()?.execute_batch("
 CREATE TABLE IF NOT EXISTS journal(
 id INTEGER PRIMARY KEY, account TEXT NOT NULL, kind TEXT NOT NULL,
 tx TEXT UNIQUE, delta INTEGER NOT NULL, balance INTEGER NOT NULL CHECK(balance>=0),
 hold INTEGER UNIQUE REFERENCES journal(id), cost INTEGER, usage TEXT
 ) STRICT;
 CREATE INDEX IF NOT EXISTS history ON journal(account,id DESC);
 CREATE TRIGGER IF NOT EXISTS immutable BEFORE UPDATE ON journal BEGIN SELECT RAISE(ABORT,'immutable'); END;
 CREATE TRIGGER IF NOT EXISTS permanent BEFORE DELETE ON journal BEGIN SELECT RAISE(ABORT,'immutable'); END;
 ")?;
        Ok(ledger)
    }
    fn connect(&self) -> Result<Connection> {
        let db = Connection::open(&self.0)?;
        db.busy_timeout(Duration::from_secs(30))?;
        Ok(db)
    }
    fn available(db: &Connection, account: &str) -> Result<i64> {
        Ok(db
            .query_row(
                "SELECT balance FROM journal WHERE account=? ORDER BY id DESC LIMIT 1",
                [account],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(0))
    }
    pub fn credit(&self, account: &str, tx: &str, amount: i64) -> Result<bool> {
        if amount <= 0 || tx.is_empty() || account.is_empty() {
            return Err(Error::Invalid);
        }
        let mut db = self.connect()?;
        let t = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some((owner, prior)) = t
            .query_row("SELECT account,delta FROM journal WHERE tx=?", [tx], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })
            .optional()?
        {
            return if owner == account && prior == amount {
                Ok(false)
            } else {
                Err(Error::Conflict)
            };
        }
        let balance = Self::available(&t, account)?
            .checked_add(amount)
            .ok_or(Error::Invalid)?;
        t.execute(
            "INSERT INTO journal(account,kind,tx,delta,balance) VALUES(?,'credit',?,?,?)",
            params![account, tx, amount, balance],
        )?;
        t.commit()?;
        Ok(true)
    }
    pub(crate) fn reserve(&self, account: &str, amount: i64) -> Result<Hold> {
        let mut db = self.connect()?;
        // Reject depleted accounts without contending for the writer lock.
        // Only the check inside the transaction may authorize a debit.
        if Self::available(&db, account)? < amount {
            return Err(Error::Payment);
        }
        let t = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let available = Self::available(&t, account)?;
        if amount <= 0 || available < amount {
            return Err(Error::Payment);
        }
        t.execute(
            "INSERT INTO journal(account,kind,delta,balance) VALUES(?,'reserve',?,?)",
            params![account, -amount, available - amount],
        )?;
        let id = t.last_insert_rowid();
        t.commit()?;
        Ok(Hold {
            account: account.into(),
            amount,
            id,
        })
    }
    pub(crate) fn settle(&self, hold: Hold, cost: i64, usage: Option<Usage>) -> Result<()> {
        if !(0..=hold.amount).contains(&cost) {
            return Err(Error::Upstream);
        }
        let mut db = self.connect()?;
        let t = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let refund = hold.amount - cost;
        let balance = Self::available(&t, &hold.account)?
            .checked_add(refund)
            .ok_or(Error::Storage)?;
        let kind = if usage.is_some() { "usage" } else { "cancel" };
        let counts = usage
            .map(|u| serde_json::to_string(&u))
            .transpose()
            .map_err(|_| Error::Storage)?;
        t.execute(
            "INSERT INTO journal(account,kind,delta,balance,hold,cost,usage) VALUES(?,?,?,?,?,?,?)",
            params![hold.account, kind, refund, balance, hold.id, cost, counts],
        )?;
        t.commit()?;
        Ok(())
    }
    pub fn balance(&self, account: &str) -> Result<Balance> {
        let mut db = self.connect()?;
        let t = db.transaction()?;
        let balance_micros = Self::available(&t, account)?;
        let mut stmt=t.prepare("SELECT cost,usage FROM journal WHERE account=? AND kind='usage' ORDER BY id DESC LIMIT 50")?;
        let mut recent = vec![];
        let mut rows = stmt.query([account])?;
        while let Some(row) = rows.next()? {
            recent.push(Receipt {
                cost_micros: row.get(0)?,
                usage: serde_json::from_str(&row.get::<_, String>(1)?)
                    .map_err(|_| Error::Storage)?,
            });
        }
        Ok(Balance {
            balance_micros,
            recent,
        })
    }
}
