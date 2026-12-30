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
