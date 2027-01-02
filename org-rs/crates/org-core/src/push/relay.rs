//! The relay, which holds the key of the app. It takes a push with the leave that the phone itself
//! gave for this organization, so that neither an account nor a token of the phone is involved.
use super::{missing, APPLE_RECOVERS};
use super::{refused, wait, word, Address, Kind, Notification, Outcome, Push, Sending, Settings};
use crate::net::operator_url;
use crate::ApiError;
use reqwest::{Client, Response, Url};
use serde_json::{json, Value};
use std::time::Duration;

/// The relay itself waits ten seconds for Apple.
const PATIENCE: Duration = Duration::from_secs(20);

pub(super) struct Relay {
    url: Url,
    client: Client,
}

impl Relay {
    pub(super) fn new(settings: &Settings) -> Result<Self, ApiError> {
        let base = settings.url.as_deref().ok_or_else(|| missing("url"))?;
        let url = operator_url(base)?
            .join("v1/push/send")
            .map_err(|_| ApiError::internal("the address of the relay is not one"))?;
        let client = Client::builder()
            .timeout(PATIENCE)
            // The leave of a phone goes to the relay and to nobody else.
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .map_err(|_| ApiError::internal("cannot make a client for the relay"))?;
        Ok(Self { url, client })
    }
}

impl Push for Relay {
    fn by_token(&self) -> bool {
        false
    }

    fn send<'a>(&'a self, to: Address<'a>, push: &'a Notification) -> Sending<'a> {
        Box::pin(async move {
            let ask = self.client.post(self.url.clone()).bearer_auth(to.address);
            match ask.json(&json!({ "notifications": [push] })).send().await {
                Ok(response) => answered(response, push.push_type).await,
                Err(err) if err.is_connect() => Outcome::Later(Duration::ZERO),
                // An app that looks for itself shows nothing twice.
                Err(_) if push.push_type == Kind::Data => Outcome::Later(Duration::ZERO),
                Err(_) => Outcome::Refused("no_answer".to_string()),
            }
        })
    }
}

async fn answered(response: Response, kind: Kind) -> Outcome {
    let status = response.status().as_u16();
    let wait = wait(response.headers());
    let answer: Value = response.json().await.unwrap_or_default();
    match status {
        200 => delivered(&answer["results"][0], wait, kind),
        401 => Outcome::Gone,
        // It is a leave for something else, or the phone is not reached by it any more.
        403 | 409 if kind != Kind::Alert => Outcome::Gone,
        429 | 503 => Outcome::Later(wait),
        _ => refused(status, word(&answer["error"]["code"])),
    }
}

/// What Apple or Google said to the relay. A token that is dead ends nothing for alerts: the leave
/// is that of the phone, and holds for the token it gets next. For calls the app gives another leave
/// with it, and on Android it registers again.
fn delivered(result: &Value, wait: Duration, kind: Kind) -> Outcome {
    let status = result["status"].as_u64().unwrap_or(0);
    let status = u16::try_from(status).unwrap_or(0);
    let reason = word(&result["reason"]);
    let said = Duration::from_secs(result["retryAfter"].as_u64().unwrap_or(0));
    match (status, reason.as_str()) {
        (200, _) => Outcome::Sent,
        (410, _) | (_, "Unregistered" | "BadDeviceToken" | "DeviceTokenNotForTopic")
            if kind != Kind::Alert =>
        {
            Outcome::Gone
        }
        (429, _) | (503, "RelayNotSent") => Outcome::Later(wait.max(said)),
        // The relay did not hear what came of it.
        (_, "RelayDeliveryFailed") => refused(status, reason),
        (500..=599, _) => Outcome::Later(wait.max(said).max(APPLE_RECOVERS)),
        _ => refused(status, reason),
    }
}
