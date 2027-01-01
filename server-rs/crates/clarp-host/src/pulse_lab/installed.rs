//! Preserve the Pulse Lab controls when the owner hands a tier to a plugin.
use super::*;
use crate::features::plugins::dashboard;

pub(crate) fn owns_timer(id: &str) -> bool {
    find_tier_spec(id).is_some_and(|t| t.dashboard_id == id) && systemd_timer_is_active(id)
}
pub(crate) fn retire_timer(id: &str) -> Result<bool, ApiError> {
    if !owns_timer(id) {
        return Ok(false);
    }
    sync_systemd_timer(id, false)?;
    if systemd_timer_is_active(id) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "The previous dashboard timer is still active",
        ));
    }
    Ok(true)
}
pub(crate) fn restore_timer(id: &str) -> bool {
    find_tier_spec(id).is_some_and(|t| t.dashboard_id == id)
        && sync_systemd_timer(id, true).is_ok()
        && systemd_timer_is_active(id)
}

pub(super) async fn overlay(app: &App, response: &mut PulseLabResponse) -> Result<(), ApiError> {
    for page in dashboard::managed(app).await? {
        let Some(spec) = find_tier_spec(&page.id) else {
            continue;
        };
        response.tiers.retain(|t| t.dashboard_id != page.id);
        let status = effective_status(page.enabled, None, page.error.as_deref());
        response.tiers.push(PulseLabTierView {
            id: spec.id.into(),
            dashboard_id: page.id,
            title: spec.title.into(),
            icon: spec.icon.into(),
            description: spec.description.into(),
            how_it_works: spec.how_it_works.into(),
            usage_tier: spec.usage_tier.into(),
            enabled: page.enabled,
            interval_mins: u32::try_from(page.interval.div_ceil(60)).unwrap_or(u32::MAX),
            backend: page.backend,
            model: page.model,
            last_run_at_ms: page.last,
            last_duration_ms: None,
            last_input_tokens: None,
            last_output_tokens: None,
            last_thinking_tokens: None,
            tokens_24h: 0,
            status,
            last_error: page.error,
        });
    }
    response
        .tiers
        .sort_by_key(|t| TIER_SPECS.iter().position(|s| s.id == t.id));
    Ok(())
}

pub(super) async fn patch(
    app: &App,
    req: &mut PatchPulseLabRequest,
    owner: bool,
) -> Result<(), ApiError> {
    let pages = dashboard::managed(app).await?;
    if pages.is_empty() {
        return Ok(());
    }
    if let Some(tier) = req.tier.take() {
        req.tiers.insert(
            tier,
            PatchTierRequest {
                enabled: req.enabled,
                backend: req.backend.take(),
                model: req.model.take(),
                interval_mins: req.interval_mins,
            },
        );
    }
    for (tier, patch) in req.tiers.clone() {
        if let Some(spec) = find_tier_spec(&tier)
            && pages.iter().any(|p| p.id == spec.dashboard_id)
        {
            if !owner {
                return Err(ApiError::new(StatusCode::FORBIDDEN, "owner_required"));
            }
            dashboard::configure(app, spec.dashboard_id, Some(patch)).await?;
            req.tiers.remove(&tier);
        }
    }
    Ok(())
}

/// Preserve an explicit Pulse choice when staging the replacement.
pub(crate) fn preference(data: &std::path::Path, id: &str) -> Option<TierOverride> {
    let tier = find_tier_spec(id)?;
    load_store(data).tiers.remove(tier.id)
}
