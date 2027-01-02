//! How the phone of the caller is reached while their app is not running. The app says so itself,
//! and takes it back.
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::put;
use axum::{Json, Router};
use org_core::auth::Session;
use org_core::push::seal;
use org_core::{now_ms, ApiError, AppState};
use rusqlite::{params, Connection};
use serde::Deserialize;
use serde_json::{json, Value};

const ADDRESS_CHARS: usize = 512;
const FEATURES: usize = 32;
const FEATURE_CHARS: usize = 64;
const ORIGIN_CHARS: usize = 255;

pub(super) fn router() -> Router<AppState> {
    Router::new().route("/v1/me/push", put(register).delete(forget))
}

#[derive(Deserialize)]
struct Registration {
    platform: String,
    environment: String,
    /// The leave of the phone to send to it by the relay.
    alert_grant: Option<String>,
    voip_grant: Option<String>,
    /// Its tokens at Apple, for an operator with a key of their own.
    alert_token: Option<String>,
    voip_token: Option<String>,
    #[serde(default)]
    features: Vec<String>,
    origin: Option<String>,
    #[serde(default)]
    previews: bool,
    /// The public half of a key of the phone. Names and words are sealed with it.
    sealing_key: Option<String>,
}

fn invalid(message: &str) -> ApiError {
    ApiError::bad_request("invalid_push", message)
}

fn is_word(text: &str, most: usize) -> bool {
    (1..=most).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_graphic())
}

/// The address at which an app knows this organization. It goes back to that app alone. The usual
/// port may be named or not.
fn is_origin(text: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(text) else {
        return false;
    };
    let plain = url.origin().ascii_serialization();
    let port = url.port_or_known_default().unwrap_or_default();
    let said = text.trim_end_matches('/').to_ascii_lowercase();
    text.len() <= ORIGIN_CHARS
        && matches!(url.scheme(), "https" | "http")
        && (said == plain || said == format!("{plain}:{port}"))
}

impl Registration {
    fn is_android(&self) -> bool {
        self.platform == "android"
    }

    fn check(&self) -> Result<(), ApiError> {
        if !matches!(self.platform.as_str(), "ios" | "android") {
            return Err(invalid("platform is 'ios' or 'android'"));
        }
        let of_an_iphone = [
            &self.voip_grant,
            &self.alert_token,
            &self.voip_token,
            &self.sealing_key,
        ];
        if self.is_android() && of_an_iphone.iter().any(|given| given.is_some()) {
            return Err(invalid(
                "an Android phone is reached by an alert_grant alone",
            ));
        }
        if !matches!(self.environment.as_str(), "production" | "sandbox") {
            return Err(invalid("environment is 'production' or 'sandbox'"));
        }
        let features = self.features.len() <= FEATURES
            && self
                .features
                .iter()
                .all(|name| is_word(name, FEATURE_CHARS));
        if !features {
            return Err(invalid("features are at most 32 names"));
        }
        if !self.origin.as_deref().is_none_or(is_origin) {
            return Err(invalid("origin is the address of this organization"));
        }
        let is_key = |key: &str| seal(key, "", &Value::Null).is_some();
        if !self.sealing_key.as_deref().is_none_or(is_key) {
            return Err(invalid("sealing_key is a public key for X25519"));
        }
        Ok(())
    }

    /// What this phone is reached by, for alerts and for calls.
    fn addresses(&self, by_token: bool) -> Result<[Option<String>; 2], ApiError> {
        let given = if by_token {
            [&self.alert_token, &self.voip_token]
        } else {
            [&self.alert_grant, &self.voip_grant]
        };
        let is_token = |text: &str| {
            text.len() >= 32
                && text.len().is_multiple_of(2)
                && text.bytes().all(|byte| byte.is_ascii_hexdigit())
        };
        let usable = |text: &str| is_word(text, ADDRESS_CHARS) && (!by_token || is_token(text));
        if !given.iter().all(|text| text.as_deref().is_none_or(usable)) {
            return Err(invalid(if by_token {
                "a token is in hexadecimal digits"
            } else {
                "a grant is what the relay gave out"
            }));
        }
        if given.iter().all(|text| text.is_none()) {
            return Err(invalid(if by_token {
                "alert_token or voip_token is needed"
            } else {
                "alert_grant or voip_grant is needed"
            }));
        }
        // A token is the same however it is written, and Apple takes it in small letters.
        let plain = |text: &String| match by_token {
            true => text.to_ascii_lowercase(),
            false => text.clone(),
        };
        Ok(given.map(|text| text.as_ref().map(plain)))
    }

    fn save(
        &self,
        conn: &Connection,
        device_id: &str,
        [alert, voip]: &[Option<String>; 2],
    ) -> Result<(), ApiError> {
        // Somebody else was signed in on this phone before, or the app was installed anew.
        conn.execute(
            "DELETE FROM push_devices WHERE device_id != ?1 AND (alert = ?2 OR voip = ?3)",
            params![device_id, alert, voip],
        )?;
        // An Android phone is sent no words and no address. Were they kept for it, a version from
        // before would send them along.
        let (origin, previews) = match self.is_android() {
            true => (None, false),
            false => (self.origin.as_deref(), self.previews),
        };
        conn.execute(
            "INSERT INTO push_devices (device_id, platform, environment, alert, voip,
                                       features_json, origin, previews, sealing_key,
                                       updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT (device_id) DO UPDATE SET
                 platform = excluded.platform, environment = excluded.environment,
                 alert = excluded.alert, voip = excluded.voip,
                 features_json = excluded.features_json, origin = excluded.origin,
                 previews = excluded.previews, sealing_key = excluded.sealing_key,
                 updated_at = excluded.updated_at",
            params![
                device_id,
                self.platform,
                self.environment,
                alert,
                voip,
                serde_json::to_string(&self.features)?,
                origin,
                previews,
                self.sealing_key,
                now_ms()
            ],
        )?;
        Ok(())
    }
}

async fn register(
    State(state): State<AppState>,
    session: Session,
    Json(given): Json<Registration>,
) -> Result<Json<Value>, ApiError> {
    state.db.write(|conn| {
        let person = session.person(conn)?;
        given.check()?;
        // The key of an operator is one of Apple's.
        let way = state.push.as_ref();
        let way = way.filter(|way| !(given.is_android() && way.by_token()));
        let way = way.ok_or_else(|| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "push_unavailable",
                "this organization has no way to such a phone",
            )
        })?;
        let addresses = given.addresses(way.by_token())?;
        given.save(
            conn,
            person.device_id.as_deref().unwrap_or_default(),
            &addresses,
        )
    })?;
    Ok(Json(json!({
        "registered": true,
        "platform": given.platform,
        "environment": given.environment,
        "previews": given.previews,
        "features": given.features,
        "sealed": given.sealing_key.is_some(),
    })))
}

async fn forget(State(state): State<AppState>, session: Session) -> Result<Json<Value>, ApiError> {
    state.db.write(|conn| {
        let person = session.person(conn)?;
        let own = "DELETE FROM push_devices WHERE device_id = ?1";
        Ok(conn.execute(own, [person.device_id])?)
    })?;
    Ok(Json(json!({"registered": false})))
}
