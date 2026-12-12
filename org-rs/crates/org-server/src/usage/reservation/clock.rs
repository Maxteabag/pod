//! A provider lease measures elapsed time. Receipts and legacy leases
//! have only wall time. A forward adjustment must not admit a second
//! request, and a rollback must not leave a crashed request holding funds.

use org_core::ApiError;
use rusqlite::{params, Connection};
use std::time::Duration;

pub(super) struct Clock {
    wall: i64,
    elapsed: Option<(String, i64)>,
}

impl Clock {
    pub(super) fn at(wall: i64) -> Self {
        Self {
            wall,
            elapsed: since_boot(),
        }
    }

    pub(super) fn insert(
        &self,
        conn: &Connection,
        id: &str,
        user: &str,
        lifetime: Duration,
    ) -> Result<(), ApiError> {
        // Allow final ledger writes to settle after the transport deadline.
        let duration = i64::try_from(lifetime.as_millis())
            .unwrap_or(i64::MAX)
            .saturating_add(60_000);
        conn.execute(
            "INSERT INTO usage_inflight(reservation_id,user_id,expires_ms) VALUES (?1,?2,?3)",
            params![id, user, self.wall.saturating_add(duration)],
        )?;
        if let Some((clock, at)) = &self.elapsed {
            conn.execute(
                "INSERT INTO usage_inflight_clock(reservation_id,clock_id,deadline_ms) VALUES (?1,?2,?3)",
                params![id, clock, at.saturating_add(duration)],
            )?;
        }
        Ok(())
    }

    pub(super) fn expire(&self, conn: &Connection) -> Result<(), ApiError> {
        // Both queries use the same writer transaction as admission. Zero
        // explicitly revokes a hold. A different boot, an old database or a
        // platform without an elapsed clock keeps the original wall deadline.
        let (clock, at) = self
            .elapsed
            .as_ref()
            .map(|(id, t)| (id.as_str(), *t))
            .unzip();
        // A transient /proc failure is not evidence of a different boot.
        // Protect previously stamped rows until the clock can be identified.
        let unknown = cfg!(target_os = "linux") && clock.is_none();
        conn.execute(
            "DELETE FROM usage_inflight
             WHERE expires_ms <= 0 OR (
                 expires_ms <= ?1 AND NOT EXISTS(
                     SELECT 1 FROM usage_inflight_clock c
                     WHERE c.reservation_id=usage_inflight.reservation_id AND (c.clock_id=?2 OR ?4)
                 )
             ) OR reservation_id IN (
                 SELECT reservation_id FROM usage_inflight_clock
                 WHERE clock_id=?2 AND deadline_ms<=?3
             )",
            params![self.wall, clock, at, unknown],
        )?;
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn since_boot() -> Option<(String, i64)> {
    use rustix::time::{clock_gettime, ClockId};
    use std::sync::OnceLock;

    // The service stays in one time namespace. Cache a successful read, but
    // retry a missing identity on the next admission.
    static ID: OnceLock<String> = OnceLock::new();
    let id = if let Some(id) = ID.get() {
        id
    } else {
        let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
        let boot = uuid::Uuid::parse_str(boot.trim()).ok()?;
        let ns = match std::fs::read_link("/proc/self/ns/time") {
            Ok(ns) => ns,
            // Kernels before time namespaces share the host clock.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Default::default(),
            Err(_) => return None,
        };
        ID.get_or_init(|| format!("{boot}/{}", ns.display()))
    };
    // The same clock as the transport timeouts. It excludes suspend and
    // its readings are comparable across processes in this namespace.
    let now = clock_gettime(ClockId::Monotonic);
    let elapsed = Duration::new(now.tv_sec.try_into().ok()?, now.tv_nsec.try_into().ok()?);
    Some((id.clone(), i64::try_from(elapsed.as_millis()).ok()?))
}

#[cfg(not(target_os = "linux"))]
fn since_boot() -> Option<(String, i64)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use org_core::{create_test_user_and_token, AppState, Role};

    #[test]
    fn elapsed_leases_resist_clock_jumps_and_reap_only_after_the_deadline() {
        let state = AppState::new_in_memory("gateway").unwrap();
        let (user, _) = create_test_user_and_token(
            &state,
            "test@example.invalid",
            "Member",
            Role::Member,
            &[],
            &[],
        )
        .unwrap();
        let stamp = |wall, id: &str, ms| Clock {
            wall,
            elapsed: Some((id.to_owned(), ms)),
        };
        state
            .db
            .write(|conn| {
                let lifetime = Duration::from_secs(120);
                stamp(10_000, "a", 100).insert(conn, "active", &user, lifetime)?;
                stamp(10_000, "b", 100).insert(conn, "different-boot", &user, lifetime)?;
                Clock {
                    wall: 10_000,
                    elapsed: None,
                }
                .insert(conn, "legacy", &user, lifetime)?;
                let remaining = || {
                    conn.query_row("SELECT COUNT(*) FROM usage_inflight", [], |row| {
                        row.get::<_, i64>(0)
                    })
                };
                stamp(189_999, "a", 180_099).expire(conn)?;
                assert_eq!(remaining()?, 3);
                #[cfg(target_os = "linux")]
                {
                    Clock {
                        wall: 310_000,
                        elapsed: None,
                    }
                    .expire(conn)?;
                    // Only the legacy hold has a known deadline without a clock ID.
                    assert_eq!(remaining()?, 2);
                }
                stamp(310_000, "a", 180_099).expire(conn)?;
                assert_eq!(remaining()?, 1);
                let active: String =
                    conn.query_row("SELECT reservation_id FROM usage_inflight", [], |r| {
                        r.get(0)
                    })?;
                assert_eq!(active, "active");
                stamp(1_000, "a", 180_100).expire(conn)?;
                assert_eq!(remaining()?, 0);
                assert_eq!(
                    conn.query_row("SELECT COUNT(*) FROM usage_inflight_clock", [], |r| r
                        .get::<_, i64>(0))?,
                    0
                );
                Ok(())
            })
            .unwrap();
    }
}
