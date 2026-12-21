//! Provider-local control plane, credit journal and metered gateway.
mod api;
pub mod billing;
pub mod config;
pub mod docker;
pub mod gateway;
pub mod ledger;
mod token;
pub mod vault;
pub use api::*;

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
pub type Result<T> = std::result::Result<T, Error>;
#[derive(Debug)]
pub enum Error {
    Invalid,
    Unauthorized,
    Denied,
    Payment,
    Conflict,
    Missing,
    Storage,
    Upstream,
}
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        use StatusCode as S;
        match self {
            Error::Invalid => S::BAD_REQUEST,
            Error::Unauthorized => S::UNAUTHORIZED,
            Error::Denied => S::FORBIDDEN,
            Error::Payment => S::PAYMENT_REQUIRED,
            Error::Conflict => S::CONFLICT,
            Error::Missing => S::NOT_FOUND,
            Error::Storage => S::SERVICE_UNAVAILABLE,
            Error::Upstream => S::BAD_GATEWAY,
        }
        .into_response()
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

fn https(s: &str) -> bool {
    !s.chars().any(|c| c.is_whitespace() || c.is_control())
        && url::Url::parse(s).is_ok_and(|u| {
            u.scheme() == "https"
                && u.has_host()
                && u.username().is_empty()
                && u.password().is_none()
                && u.fragment().is_none()
        })
}
pub fn secret(name: &str) -> Result<String> {
    std::env::var(name)
        .ok()
        .filter(|v| !v.is_empty())
        .ok_or(Error::Invalid)
}
