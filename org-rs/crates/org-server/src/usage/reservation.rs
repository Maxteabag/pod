//! Reserve the entire remaining balance of each applicable hard budget.
//! The upstream price is unknown until settlement. No database lock spans I/O.
use super::{budgets, exhausted, ledger};
use org_core::{now_ms, ApiError, Db};
use rusqlite::Connection;
use std::time::Duration;

mod clock;
use clock::Clock;

pub(crate) struct Reservation {
    db: Db,
    id: String,
}

impl Reservation {
    pub(crate) fn acquire(db: &Db, user: &str, lifetime: Duration) -> Result<Self, ApiError> {
        let id = uuid::Uuid::new_v4().to_string();
        db.write(|conn| {
            let now = now_ms();
            ledger::permitted(conn, user)?;
            let clock = Clock::at(now);
            let month = budgets::month(conn, super::receipt_time(conn, now)?)?;
            let accounts = budgets::accounts(conn, user, &month)?;
            if accounts.iter().any(budgets::Account::hard_exhausted) || held_at(conn, user, &clock)?
            {
                return Err(exhausted());
            }
            // Include uncapped calls so a newly enabled cap sees pending bills.
            clock.insert(conn, &id, user, lifetime)?;
            Ok(())
        })?;
        Ok(Self { db: db.clone(), id })
    }
}

// Called inside the same immediate transaction as the reservation or direct
// charge. Use current membership, just as the monthly spend projection does.
pub(super) fn held(conn: &Connection, user: &str) -> Result<bool, ApiError> {
    if !conn.query_row("SELECT EXISTS(SELECT 1 FROM usage_inflight)", [], |row| {
        row.get::<_, bool>(0)
    })? {
        return Ok(false);
    }
    held_at(conn, user, &Clock::at(now_ms()))
}

fn held_at(conn: &Connection, user: &str, clock: &Clock) -> Result<bool, ApiError> {
    clock.expire(conn)?;
    Ok(conn.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM usage_budgets b
            JOIN usage_inflight i ON i.user_id=b.user_id
            WHERE b.user_id=?1 AND b.enforcement='hard'
            UNION ALL
            SELECT 1 FROM group_members m
            JOIN usage_budgets b ON b.group_id=m.group_id
            JOIN group_members peer ON peer.group_id=m.group_id
            JOIN usage_inflight i ON i.user_id=peer.user_id
            WHERE m.user_id=?1 AND b.enforcement='hard'
        )",
        [user],
        |row| row.get(0),
    )?)
}

impl Drop for Reservation {
    fn drop(&mut self) {
        // The last call reference survives cancellation and asynchronous billing.
        // A failed cleanup or process crash leaves a conservative expiring hold.
        let release = || {
            self.db.with_conn(|conn| {
                conn.execute(
                    "DELETE FROM usage_inflight WHERE reservation_id=?1",
                    [&self.id],
                )?;
                Ok(())
            })
        };
        // SQLite may wait for another writer. Let the multi-thread runtime
        // replace this worker while preserving release-before-return ordering.
        if tokio::runtime::Handle::try_current().is_ok_and(|handle| {
            handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread
        }) {
            let _ = tokio::task::block_in_place(release);
        } else {
            let _ = release();
        }
    }
}
