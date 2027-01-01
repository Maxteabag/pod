//! What this Host tells a client it can do: its contract number, the oldest iOS contract it still
//! serves, and its features, each with the contract that introduced it.
//!
//! `docs/compatibility.md` has a row for every number here, and
//! `server-rs/tools/tests/test_rust_contract.py` holds the two in step.

use super::App;

mod served;
mod told;
use served::SERVED;
use told::TOLD;

/// The contract this Host speaks. Apps discover available features in `FEATURES`.
pub const HOST_CONTRACT: u64 = 359;
pub const MIN_IOS_CONTRACT: u64 = 1;

/// Advertise optional capabilities only when this Host can serve them.
const CHIP: &str = "live_activity_push";
const SEATS: &str = "hotseat_desk";

/// A feature and the contract that introduced it.
type Feature = (&'static str, u64);

/// Every feature this Host can have, in the order a client is told them.
pub const FEATURES: &[(&str, u64)] = &joined();

const fn joined() -> [Feature; SERVED.len() + TOLD.len()] {
    let mut all = [("", 0); SERVED.len() + TOLD.len()];
    let mut at = 0;
    while at < all.len() {
        all[at] = if at < SERVED.len() {
            SERVED[at]
        } else {
            TOLD[at - SERVED.len()]
        };
        at += 1;
    }
    all
}

/// The features this Host has now: all of [`FEATURES`], without what it cannot do as it is
/// set up.
pub(super) fn features(app: &App) -> impl Iterator<Item = &'static (&'static str, u64)> {
    app.seats.discover();
    let seats = app.seats.told() && !crate::seats::turned_off(app);
    let actions = app.seats.selected() && app.seats.available() && seats;
    let enroll = crate::seats::enroll::available(app);
    let chip = app.chip.pushes();
    let fcm = app.android.configured();
    let skills = crate::managed_skills::keeps(&app.config);
    let search = app.config.modules.search_enabled();
    FEATURES.iter().filter(move |(feature, _)| {
        (*feature != CHIP || chip)
            && (!matches!(*feature, SEATS | "hotseat_desk_read_status") || seats)
            && (*feature != "hotseat_desk_actions" || actions)
            && (*feature != "hotseat_enrollment" || enroll)
            && (*feature != "hotseat_claude_enrollment" || (enroll && cfg!(target_os = "linux")))
            && (*feature != "backend_auth" || crate::logins::sign_in::keeps(app))
            && (!matches!(*feature, "push_fcm" | "live_activity_fcm") || fcm)
            && (*feature != "managed_skills" || skills)
            && (*feature != "oauth_connectors" || crate::oauth_connectors::offered(app))
            && (*feature != "org_front_desk" || app.org.host().front_desk_available())
            && (*feature != "org_skill_content" || app.org.any_verified())
            && (!matches!(*feature, "message_search" | "search_positions") || search)
            && (*feature != "e2e_tunnel_v1" || app.e2e_identity.is_some())
            && (*feature != "managed_pod_v1" || app.managed.is_managed())
            && app.features.advertises(feature)
    })
}
