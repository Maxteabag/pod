//! The relay that carries pushes to phones.
//!
//! A Host does not speak to Apple. It hands a push to the relay (Clarp Audio Central), which
//! holds the key to the push service. There are two ways to be allowed to:
//!
//! - **A grant.** The phone itself gave this Host leave to push to it: the grant names the
//!   phone, so no token is sent, and the Host needs no account of its own.
//! - **A credential.** The Host has an account at the relay. It binds a phone's token to
//!   that account once, and then sends to the token.
//!
//! A phone that gave a grant is reached by it; when the phone took the grant back, or gave
//! none, the credential is used when there is one. This is the Python Host's protocol
//! (`server/lib/apns.py`: `_GrantTransport`, `_RelayTransport`, `_Router`), request for
//! request.
//!
//! What is said here of a failure never holds a grant, a credential or what the push says.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

pub use clarp_kernel::alert_routes::Outcome;
use clarp_kernel::push::collapse_id_on_the_wire;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

/// What the push service calls a token that is gone for good.
const DEAD: [&str; 3] = ["BadDeviceToken", "Unregistered", "DeviceTokenNotForTopic"];

/// A push as it is handed to the relay.
#[derive(Debug, Clone, Copy)]
pub struct Push<'a> {
    pub payload: &'a Value,
    pub collapse_id: &'a str,
    /// `alert` for what a person is shown.
    pub push_type: &'a str,
    /// `10`: at once.
    pub priority: &'a str,
}

/// The relay said that this Host asks too much, and when to come back.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limited {
    /// Seconds to wait, as the relay said in its answer; 0 when it said none.
    pub retry_after: f64,
    /// It is the day's window that is spent, not the minute's.
    pub whole_day: bool,
}

/// Both delta seconds and a provider's HTTP date are valid waits.
pub(crate) fn header_delay(value: &str, now: std::time::SystemTime) -> Duration {
    let value = value.trim();
    if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
        return Duration::from_secs(value.parse().unwrap_or(u64::MAX));
    }
    httpdate::parse_http_date(value)
        .ok()
        .and_then(|at| at.duration_since(now).ok())
        .unwrap_or_default()
}

/// The longer of the outer quota wait and any wait the relay specified.
fn limited(header: &str, answer: &Value) -> Limited {
    let header = header_delay(header, std::time::SystemTime::now()).as_secs_f64();
    let said = answer["retryAfter"].as_f64();
    let said = said.filter(|wait| wait.is_finite() && *wait > 0.0);
    Limited {
        retry_after: header.max(said.unwrap_or(0.0)),
        whole_day: header > 3600.0,
    }
}

/// The way to the relay.
pub struct Relay {
    base: String,
    credential: String,
    agent: ureq::Agent,
    /// Who is told when the relay says that this Host asks too much: what paces the pushes
    /// that can wait.
    limited: Option<UnboundedSender<Limited>>,
    /// The tokens this Host has bound to its credential since it started, with the side of
    /// the push service each belongs to. Binding again is harmless.
    bound: Mutex<HashMap<String, String>>,
}

/// What the relay says went wrong, by its code.
fn error_code(answer: &Value) -> String {
    answer["error"]["code"]
        .as_str()
        .unwrap_or("")
        .chars()
        .take(64)
        .collect()
}

/// What the push service did with the one push of a request the relay took.
fn delivered(answer: &Value) -> Outcome {
    let Some(results) = answer.get("results") else {
        return Outcome::Refused {
            status: 502,
            reason: "RelayBadResponse".to_string(),
        };
    };
    let result = &results[0];
    let status = result["status"]
        .as_u64()
        .and_then(|status| u16::try_from(status).ok())
        .unwrap_or(0);
    let reason = result["reason"]
        .as_str()
        .unwrap_or("")
        .chars()
        .take(64)
        .collect::<String>();
    if reason == "RelayDeliveryFailed" {
        // The relay is there and could not reach the push service: nothing about the token.
        return Outcome::Down("the relay could not reach the push service".to_string());
    }
    if status == 200 {
        Outcome::Sent
    } else if status == 410 || (status == 400 && DEAD.contains(&reason.as_str())) {
        Outcome::Dead(if reason.is_empty() {
            status.to_string()
        } else {
            reason
        })
    } else {
        Outcome::Refused { status, reason }
    }
}

/// The relay status and the provider result have different meanings. In
/// particular, losing a reply after /send cannot authorize a second route.
pub(crate) struct Attempt {
    pub(crate) outcome: Outcome,
    retry_after: Option<Duration>,
    uncertain: bool,
    /// A known retired address leaves a route through the signed grant
    /// only. The caller persists whether that route has a binding now.
    pub(crate) grant_binding: Option<bool>,
}

impl Attempt {
    fn final_result(outcome: Outcome) -> Self {
        Self {
            outcome,
            retry_after: None,
            uncertain: false,
            grant_binding: None,
        }
    }

    fn unknown() -> Self {
        Self {
            outcome: Outcome::Down("the relay could not confirm delivery".to_owned()),
            retry_after: None,
            uncertain: true,
            grant_binding: None,
        }
    }

    fn retry(outcome: Outcome, after: Duration) -> Self {
        Self {
            outcome,
            retry_after: Some(after),
            uncertain: false,
            grant_binding: None,
        }
    }

    pub(crate) fn alert(self, wait: &mut Option<Duration>) -> Outcome {
        *wait = self.retry_after;
        if self.uncertain {
            // Routes::send falls back to a direct push on Down.
            Outcome::Refused {
                status: 0,
                reason: "RelayOutcomeUnknown".to_owned(),
            }
        } else {
            self.outcome
        }
    }
}

struct Response {
    status: u16,
    answer: Value,
    wait: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GrantBinding {
    Active,
    Empty,
    Revoked,
    Unavailable(Duration),
}

impl GrantBinding {
    fn from_reply(result: Result<Response, Attempt>) -> Self {
        match result {
            Ok(reply) if reply.status == 401 => Self::Revoked,
            Ok(reply) if reply.status == 200 && reply.answer["bound"] == true => Self::Active,
            Ok(reply) if reply.status == 200 && reply.answer["bound"] == false => Self::Empty,
            Ok(reply) => Self::Unavailable(reply.wait),
            Err(failure) => Self::Unavailable(failure.retry_after.unwrap_or_default()),
        }
    }
}

impl Response {
    /// A second pairing may restore this installation while the response
    /// is in transit. Check only a confirmed rejection that the relay says
    /// removed the binding. The check cannot deliver a notification.
    fn grant_result(self, check: impl FnOnce() -> Result<Self, Attempt>) -> Attempt {
        if self.status == 401 {
            return Attempt::final_result(Outcome::GrantRevoked);
        }
        // The relay can lose a race to another pairing during its last
        // ownership check. Falling back to the local token would bypass it.
        if self.status == 503 && error_code(&self.answer) == "push_authorization_unavailable" {
            return Attempt::retry(
                Outcome::Refused {
                    status: 503,
                    reason: "push_authorization_unavailable".into(),
                },
                self.wait,
            );
        }
        let cleared = self.answer["results"][0]["grantBindingCleared"] == true;
        let changed = self.answer["results"][0]["grantBindingChanged"] == true;
        let original_wait = self.wait;
        let mut result = self.sent(None);
        if (changed || cleared)
            && matches!(&result.outcome, Outcome::Refused { status: 503, reason } if reason == "RelayNotSent")
        {
            result.grant_binding = Some(changed && !cleared);
        }
        if !cleared || !matches!(result.outcome, Outcome::Dead(_)) {
            return result;
        }
        let (bound, wait) = match GrantBinding::from_reply(check()) {
            GrantBinding::Revoked => return result,
            GrantBinding::Empty => {
                // This sample can be stale by the time it arrives. Retire
                // the address now and let the ordinary timer check the
                // grant once more before giving up this refused delivery.
                result.grant_binding = Some(false);
                result.retry_after = Some(original_wait);
                return result;
            }
            GrantBinding::Active => (true, Duration::ZERO),
            GrantBinding::Unavailable(wait) => (false, wait),
        };
        // Re-enter normal retry admission, including reads and withdrawals.
        let mut retry = Attempt::retry(
            Outcome::Refused {
                status: 503,
                reason: "RelayNotSent".into(),
            },
            original_wait.max(wait),
        );
        retry.grant_binding = Some(bound);
        retry
    }

    fn rejected(self, binding: bool) -> Attempt {
        let status = self.status;
        let code = error_code(&self.answer);
        let down = || Outcome::Down(format!("the relay answered {status}"));
        // Only known pre-delivery failures can switch transports. A gateway
        // error with an unknown commit point is not a provider refusal.
        if (500..600).contains(&status) {
            return if binding
                || matches!(
                    code.as_str(),
                    "push_unconfigured" | "push_key_invalid" | "push_authorization_unavailable"
                ) {
                Attempt::retry(down(), self.wait)
            } else {
                Attempt::unknown()
            };
        }
        if status == 404 || status == 405 {
            return Attempt::final_result(down());
        }
        let reason = if code.is_empty() {
            format!("Relay{status}")
        } else {
            code
        };
        let outcome = Outcome::Refused { status, reason };
        if status == 429 {
            Attempt::retry(outcome, self.wait)
        } else {
            Attempt::final_result(outcome)
        }
    }

    fn sent(self, token: Option<&str>) -> Attempt {
        if self.status != 200 {
            return self.rejected(false);
        }
        let Some([item]) = self.answer["results"].as_array().map(Vec::as_slice) else {
            return Attempt::unknown();
        };
        if let Some(echo) = item.get("deviceToken")
            && echo.as_str().is_none_or(|echo| Some(echo) != token)
        {
            return Attempt::unknown();
        }
        let outcome = delivered(&self.answer);
        // Computer credentials name a token in every result. A missing
        // echo cannot authorize retiring a local registration. A grant
        // intentionally never echoes the current phone token.
        if token.is_some()
            && item.get("deviceToken").is_none()
            && (matches!(outcome, Outcome::Dead(_))
                || matches!(&outcome, Outcome::Refused { status: 403, reason } if reason == "DeviceNotRegistered"))
        {
            return Attempt::unknown();
        }
        // One batch may include independently throttled tokens. The wait
        // belongs to this provider result, separate from the relay's quota.
        let wait = item["retryAfter"]
            .as_u64()
            .map(Duration::from_secs)
            .unwrap_or_default()
            .max(self.wait);
        match &outcome {
            Outcome::Down(_) | Outcome::Refused { status: 0, .. } => Attempt::unknown(),
            Outcome::Refused {
                status: 503,
                reason,
            } if reason == "RelayNotSent" => Attempt::retry(outcome, wait),
            Outcome::Refused { status, reason } => match provider_retry(*status, reason) {
                Some(delay) => Attempt::retry(outcome, wait.max(delay)),
                None => Attempt::final_result(outcome),
            },
            _ => Attempt::final_result(outcome),
        }
    }
}

/// A confirmed 5xx from APNs has a fifteen-minute minimum wait. A
/// relay-local rejection never impersonates a provider response.
pub(crate) fn provider_retry(status: u16, reason: &str) -> Option<Duration> {
    if matches!(
        reason,
        "BadDeviceToken"
            | "DeviceTokenNotForTopic"
            | "Forbidden"
            | "ExpiredToken"
            | "Unregistered"
            | "PayloadTooLarge"
            | "RelayDeliveryFailed"
    ) {
        return None;
    }
    match status {
        429 if reason == "TooManyRequests" || reason.is_empty() => Some(Duration::ZERO),
        500..=599 => Some(Duration::from_secs(15 * 60)),
        _ => None,
    }
}

impl Relay {
    /// The relay at `base`, with this Host's credential there when it has one.
    pub fn new(base: &str, credential: &str, limited: Option<UnboundedSender<Limited>>) -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(20)))
            .http_status_as_error(false)
            .max_redirects(0)
            .build();
        Self {
            base: base.trim_end_matches('/').to_string(),
            credential: credential.to_string(),
            agent: config.into(),
            limited,
            bound: Mutex::new(HashMap::new()),
        }
    }

    pub fn has_credential(&self) -> bool {
        !self.credential.is_empty()
    }

    fn post(&self, path: &str, bearer: &str, body: &Value) -> Result<Response, Attempt> {
        let mut response = self
            .agent
            .post(format!("{}{path}", self.base))
            .header("Authorization", format!("Bearer {bearer}"))
            .send_json(body)
            .map_err(|error| {
                // Registration is idempotent and cannot have sent a push.
                // A refused connection never got as far as the request.
                if path == "/v1/push/devices"
                    || matches!(&error,
                        ureq::Error::Io(e) if e.kind() == std::io::ErrorKind::ConnectionRefused
                    )
                {
                    Attempt::retry(
                        Outcome::Down("relay unavailable".to_owned()),
                        Duration::ZERO,
                    )
                } else {
                    Attempt::unknown()
                }
            })?;
        let status = response.status().as_u16();
        let wait = response
            .headers()
            .get("retry-after")
            .and_then(|wait| wait.to_str().ok())
            .unwrap_or("")
            .to_string();
        let answer = response
            .body_mut()
            .read_json::<Value>()
            .unwrap_or(Value::Null);
        let limit = limited(&wait, &answer);
        if let (429, Some(told)) = (status, &self.limited) {
            let _ = told.send(limit);
        }
        Ok(Response {
            status,
            answer,
            wait: Duration::try_from_secs_f64(limit.retry_after).unwrap_or(Duration::MAX),
        })
    }

    fn forget(&self, token: &str) {
        if let Ok(mut bound) = self.bound.lock() {
            bound.remove(token);
        }
    }

    fn bind(&self, token: &str, environment: &str) -> Result<(), Attempt> {
        if self
            .bound
            .lock()
            .is_ok_and(|bound| bound.get(token).is_some_and(|e| e == environment))
        {
            return Ok(());
        }
        let body = json!({ "devices": [{ "deviceToken": token, "environment": environment }] });
        let response = self.post("/v1/push/devices", &self.credential, &body)?;
        if response.status != 200 {
            return Err(response.rejected(true));
        }
        if let Ok(mut bound) = self.bound.lock() {
            // Only the latest environment is bound. A -> B -> A needs three binds.
            bound.insert(token.to_owned(), environment.to_owned());
        }
        Ok(())
    }

    pub(crate) fn to_token(
        &self,
        token: &str,
        environment: &str,
        push: &Push<'_>,
        mut current: impl FnMut() -> bool,
    ) -> Attempt {
        if self.credential.is_empty() {
            return Attempt::final_result(Outcome::NoPath);
        }
        let environment = if environment.eq_ignore_ascii_case("sandbox") {
            "sandbox"
        } else {
            "production"
        };
        let mut addressed = notification(push);
        addressed["deviceToken"] = json!(token);
        let body = json!({ "notifications": [addressed] });
        for attempt in 0..2 {
            if let Err(failure) = self.bind(token, environment) {
                return failure;
            }
            // The registration call can block. No notification was
            // submitted, including after a DeviceNotRegistered reply.
            if !current() {
                return Attempt::final_result(Outcome::NoPath);
            }
            let response = match self.post("/v1/push/send", &self.credential, &body) {
                Ok(response) => response,
                Err(failure) => return failure,
            };
            if response.status == 401 {
                self.forget(token);
            }
            let result = response.sent(Some(token));
            let dropped = matches!(&result.outcome, Outcome::Refused { status: 403, reason } if reason == "DeviceNotRegistered");
            if dropped || matches!(result.outcome, Outcome::Dead(_)) {
                self.forget(token);
            }
            if !dropped || attempt == 1 {
                return result;
            }
        }
        Attempt::final_result(Outcome::NoPath)
    }

    pub fn to_activity(&self, token: &str, environment: &str, push: &Push<'_>) -> (Outcome, bool) {
        let result = self.to_token(token, environment, push, || true);
        (result.outcome, result.uncertain)
    }

    pub(crate) fn check_grant(&self, grant: &str) -> GrantBinding {
        GrantBinding::from_reply(self.post("/v1/push/grants/check", grant, &json!({})))
    }

    pub(crate) fn to_grant(&self, grant: &str, push: &Push<'_>) -> Attempt {
        let body = json!({ "notifications": [notification(push)] });
        match self.post("/v1/push/send", grant, &body) {
            Err(failure) => failure,
            Ok(reply) => {
                reply.grant_result(|| self.post("/v1/push/grants/check", grant, &json!({})))
            }
        }
    }
}

/// A push as the relay takes it.
fn notification(push: &Push<'_>) -> Value {
    json!({
        "pushType": push.push_type,
        "priority": push.priority,
        "collapseId": collapse_id_on_the_wire(push.collapse_id),
        "payload": push.payload,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn what_the_push_service_did_is_read_off_the_relays_answer() {
        let answer = |status: u64, reason: &str| json!({ "results": [{ "status": status, "reason": reason, "apnsId": "x" }] });
        assert_eq!(delivered(&answer(200, "")), Outcome::Sent);
        assert_eq!(
            delivered(&answer(410, "Unregistered")),
            Outcome::Dead("Unregistered".to_string())
        );
        assert_eq!(
            delivered(&answer(400, "BadDeviceToken")),
            Outcome::Dead("BadDeviceToken".to_string())
        );
        assert_eq!(
            delivered(&answer(410, "")),
            Outcome::Dead("410".to_string())
        );
        assert_eq!(
            delivered(&answer(429, "TooManyRequests")),
            Outcome::Refused {
                status: 429,
                reason: "TooManyRequests".to_string()
            }
        );
        assert!(matches!(
            delivered(&answer(502, "RelayDeliveryFailed")),
            Outcome::Down(_)
        ));
        // The relay took the request and said nothing of the push: nothing is known.
        assert_eq!(
            delivered(&json!({ "results": [] })),
            Outcome::Refused {
                status: 0,
                reason: String::new()
            }
        );
        assert!(matches!(
            delivered(&json!("not what a relay says")),
            Outcome::Refused { status: 502, .. }
        ));
    }

    fn attempt(status: u16, answer: Value) -> Attempt {
        Response {
            status,
            answer,
            wait: Duration::from_secs(8),
        }
        .sent(Some("phone"))
    }

    #[test]
    fn only_the_registered_recipient_can_be_retired() {
        let mut dead = json!({"results":[{"status":410,"reason":"Unregistered"}]});
        assert!(attempt(200, dead.clone()).uncertain);
        let grant = Response {
            status: 200,
            answer: dead.clone(),
            wait: Duration::ZERO,
        }
        .sent(None);
        assert!(matches!(grant.outcome, Outcome::Dead(_)));
        dead["results"][0]["deviceToken"] = json!("phone");
        assert!(matches!(attempt(200, dead).outcome, Outcome::Dead(_)));
    }

    #[test]
    fn a_cleared_grant_checks_for_renewal_before_retiring_the_route() {
        let reply = |status, answer| Response {
            status,
            answer,
            wait: Duration::from_secs(7),
        };
        let dead = || {
            reply(
                200,
                json!({"results":[{
                    "status":410, "reason":"Unregistered", "grantBindingCleared":true
                }]}),
            )
        };
        for check in [reply(200, json!({"bound":false})), reply(401, Value::Null)] {
            let attempt = dead().grant_result(|| Ok(check));
            assert!(matches!(attempt.outcome, Outcome::Dead(_)));
            assert_eq!(
                attempt.retry_after,
                attempt.grant_binding.map(|_| Duration::from_secs(7))
            );
        }
        for (check, seconds) in [
            (Ok(reply(200, json!({"bound":true}))), 7),
            (Ok(reply(503, Value::Null)), 7),
            (Ok(reply(200, json!({"bound":"false"}))), 7),
            (Err(Attempt::unknown()), 7),
        ] {
            let attempt = dead().grant_result(|| check);
            assert!(matches!(attempt.outcome, Outcome::Refused { .. }));
            assert_eq!(attempt.retry_after, Some(Duration::from_secs(seconds)));
        }
        assert_eq!(
            dead()
                .grant_result(|| Ok(reply(200, json!({"bound":false}))))
                .grant_binding,
            Some(false)
        );
        assert_eq!(
            dead()
                .grant_result(|| Ok(reply(200, json!({"bound":true}))))
                .grant_binding,
            Some(true)
        );
        for answer in [
            json!({"results":[{"status":410}]}),
            json!({"results":[{"status":200,"grantBindingCleared":true}]}),
            json!({"results":[{"status":0,"reason":"Unregistered","grantBindingCleared":true}]}),
            json!({"results":[{"status":410,"grantBindingCleared":true},{"status":200}]}),
        ] {
            let result = reply(200, answer).grant_result(|| unreachable!());
            assert!(result.retry_after.is_none());
        }
    }

    #[test]
    fn an_install_change_during_grant_authorization_cannot_use_a_stale_direct_address() {
        use clarp_kernel::alert_routes::{Path, Routes};
        let mut wait = None;
        let result = Routes::new("auto", true, true, true).send(true, |route| {
            assert_eq!(route, Path::Grant);
            Response {
                status: 503,
                wait: Duration::from_secs(3),
                answer: json!({"error":{"code":"push_authorization_unavailable"}}),
            }
            .grant_result(|| unreachable!())
            .alert(&mut wait)
        });
        assert!(matches!(
            result.outcome,
            Outcome::Refused { status: 503, .. }
        ));
        assert!(!result.grant_revoked);
        assert_eq!(wait, Some(Duration::from_secs(3)));
    }

    #[test]
    fn a_claim_race_still_blocks_direct_delivery_on_a_later_connection_refusal() {
        use clarp_kernel::alert_routes::{Path, Routes};
        for (field, bound) in [
            ("grantBindingChanged", true),
            ("grantBindingCleared", false),
        ] {
            let mut answer = json!({"results":[{"status":503,"reason":"RelayNotSent"}]});
            answer["results"][0][field] = json!(true);
            let probe = Response {
                status: 200,
                wait: Duration::ZERO,
                answer,
            }
            .grant_result(|| unreachable!());
            assert_eq!(probe.grant_binding, Some(bound));
            assert_eq!(probe.retry_after, Some(Duration::ZERO));
            let mut paths = Vec::new();
            let result = Routes::new("auto", true, true, true)
                .grant_only()
                .send(true, |path| {
                    paths.push(path);
                    Outcome::Down("connection refused before send".into())
                });
            assert_eq!(paths, [Path::Grant]);
            assert!(matches!(result.outcome, Outcome::Down(_)));
        }
    }

    #[test]
    fn retry_requires_a_rejection_for_the_one_expected_device() {
        let refused = |status, reason| json!({"results":[{"status":status,"reason":reason}]});
        for result in [
            attempt(502, Value::Null),
            attempt(500, json!({"error":{"code":"internal_error"}})),
            attempt(200, refused(502, "RelayDeliveryFailed")),
            attempt(200, json!({"results":[]})),
            attempt(200, json!({"results":[{"status":200},{"status":410}]})),
            attempt(
                200,
                json!({"results":[{"status":410,"deviceToken":"other"}]}),
            ),
            attempt(200, json!({"results":[{"status":"200"}]})),
        ] {
            let mut wait = None;
            assert!(result.uncertain);
            assert!(matches!(
                result.alert(&mut wait),
                Outcome::Refused { status: 0, .. }
            ));
            assert!(wait.is_none());
        }
        for result in [
            attempt(429, json!({"error":{"code":"push_rate_limited"}})),
            attempt(503, json!({"error":{"code":"push_unconfigured"}})),
            attempt(200, refused(503, "RelayNotSent")),
            attempt(200, refused(429, "TooManyRequests")),
        ] {
            assert!(!result.uncertain);
            assert_eq!(result.retry_after, Some(Duration::from_secs(8)));
        }
        assert_eq!(
            attempt(200, refused(503, "ServiceUnavailable")).retry_after,
            Some(Duration::from_secs(900))
        );
        for reason in [
            "PayloadTooLarge",
            "Unregistered",
            "Forbidden",
            "BadDeviceToken",
        ] {
            assert!(attempt(200, refused(400, reason)).retry_after.is_none());
        }
    }

    #[test]
    fn each_push_honors_its_own_provider_wait_without_repeating_an_ambiguous_send() {
        let receipt = |status: u16, reason: &str, seconds: u64| {
            attempt(
                200,
                json!({"results":[{"status":status,"reason":reason,"retryAfter":seconds}]}),
            )
            .retry_after
        };
        assert_eq!(
            receipt(429, "TooManyRequests", 62),
            Some(Duration::from_secs(62))
        );
        assert_eq!(
            receipt(503, "ServiceUnavailable", 1000),
            Some(Duration::from_secs(1000))
        );
        assert_eq!(receipt(502, "RelayDeliveryFailed", 120), None);
        assert_eq!(receipt(200, "", 12), None);
        let now = std::time::SystemTime::UNIX_EPOCH;
        assert_eq!(
            header_delay("Thu, 01 Jan 1970 00:01:05 GMT", now),
            Duration::from_secs(65)
        );
        assert_eq!(
            header_delay(
                "Thu, 01 Jan 1970 00:00:00 GMT",
                now + Duration::from_secs(10)
            ),
            Duration::ZERO
        );
    }

    #[test]
    fn what_a_relay_says_of_waiting_is_never_made_shorter() {
        let said = |header: &str, answer: Value| limited(header, &answer);
        let wait = |retry_after: f64, whole_day: bool| Limited {
            retry_after,
            whole_day,
        };
        assert_eq!(said("", json!({})), wait(0.0, false));
        assert_eq!(said("30", json!({})), wait(30.0, false));
        assert_eq!(said(" 30 ", json!({ "retryAfter": 45 })), wait(45.0, false));
        assert_eq!(said("90", json!({ "retryAfter": 45.5 })), wait(90.0, false));
        // More than an hour in the header: the day's window is spent.
        assert_eq!(said("3600", json!({})), wait(3600.0, false));
        assert_eq!(said("3601", json!({})), wait(3601.0, true));
        assert_eq!(
            said("7", json!({ "retryAfter": 86400 })),
            wait(86400.0, false)
        );
        // What is no whole number of seconds, or no wait at all, is none.
        for header in ["soon", "1.5", "-3", "+3", "1e3"] {
            assert_eq!(
                said(header, json!({ "retryAfter": -1 })),
                wait(0.0, false),
                "{header}"
            );
        }
        assert_eq!(said("5", json!("no object")), wait(5.0, false));
    }
}
