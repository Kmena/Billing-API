// All probes compile away outside the synthetic multi-issuer build.
macro_rules! lab_span {
    ($name:literal) => {
        #[cfg(feature="lab-multi")]
        let _lab_span = crate::activation::enter($name);
    };
}
macro_rules! lab_probe {
    ($name:literal,$kind:ident,$body:expr) => {{
        #[cfg(feature="lab-multi")]
        let measure = crate::activation::enter($name);
        let value = $body;
        #[cfg(feature="lab-multi")]
        measure.finish(lab_probe!(@rows $kind value),value.is_ok());
        value
    }};
    (@rows execute $v:ident) => {$v.as_ref().ok().map(|r|r.rows_affected())};
    (@rows fetch_optional $v:ident) => {$v.as_ref().ok().map(|r|u64::from(r.is_some()))};
    (@rows fetch_all $v:ident) => {$v.as_ref().ok().map(|r|r.len() as u64)};
    (@rows fetch_one $v:ident) => {$v.as_ref().ok().map(|_|1)};
    (@rows op $v:ident) => {None};
}
#[cfg(feature="lab-multi")]
mod activation;
#[cfg(feature="lab-multi")]
pub mod admission;

pub mod access;
pub mod auth;
pub mod emission;
pub mod runtime;
use axum::{
    Json,
    http::{HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use chrono::{SecondsFormat, Utc};
use serde_json::json;

pub fn error(status: StatusCode, code: &str, message: &str, id: Option<&HeaderValue>) -> Response {
    let mut body = json!({"code":code, "message":message,
        "timestamp":Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)});
    if let Some(id) = id {
        body["correlationId"] = json!(id.to_str().unwrap_or_default());
    }
    (status, Json(json!({"error":body}))).into_response()
}
