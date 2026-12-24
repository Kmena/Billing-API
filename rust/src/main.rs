mod auth;

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use chrono::{SecondsFormat, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};
use std::{env, time::Duration};
use uuid::Uuid;

const CORRELATION: &str = "x-correlation-id";

fn correlation(headers: &HeaderMap) -> HeaderValue {
    headers
        .get(CORRELATION)
        .cloned()
        .unwrap_or_else(|| HeaderValue::from_str(&Uuid::new_v4().to_string()).expect("ASCII UUID"))
}

fn error(status: StatusCode, code: &str, message: &str, id: Option<&HeaderValue>) -> Response {
    let mut body = json!({"code":code, "message":message,
        "timestamp":Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)});
    if let Some(id) = id {
        body["correlationId"] = json!(id.to_str().unwrap_or_default());
    }
    (status, Json(json!({"error":body}))).into_response()
}

fn unavailable(id: &HeaderValue) -> Response {
    error(
        StatusCode::SERVICE_UNAVAILABLE,
        "SERVICE_UNAVAILABLE",
        "Service Unavailable Exception",
        Some(id),
    )
}

async fn ready(State(pool): State<PgPool>, headers: HeaderMap) -> Response {
    let id = correlation(&headers);
    // The v1 indicator returns its state instead of throwing. Terminus
    // therefore encodes loss of DB connectivity in details, even on HTTP 200.
    let status = if sqlx::query("SELECT 1").execute(&pool).await.is_ok() {
        "up"
    } else {
        "down"
    };
    let database = json!({"database":{"status":status}});
    let mut response =
        Json(json!({"status":"ok", "info":database, "error":{}, "details":database}))
            .into_response();
    response.headers_mut().insert(CORRELATION, id);
    response
}

async fn document(
    State(pool): State<PgPool>,
    Path(raw_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    // v1 auth errors precede the correlation interceptor.
    let key = match auth::authenticate(&headers, &pool).await {
        Ok(key) => key,
        Err(mut response) => {
            if response.status() == StatusCode::SERVICE_UNAVAILABLE {
                response
                    .headers_mut()
                    .insert(CORRELATION, correlation(&headers));
            }
            return response;
        }
    };
    let id = correlation(&headers);
    let result = match Uuid::parse_str(&raw_id) {
        Ok(document_id) => {
            sqlx::query_as::<_, (String, Option<Value>)>(include_str!("document.sql"))
                .bind(document_id)
                .bind(key.id)
                .bind(key.hash)
                .fetch_optional(&pool)
                .await
        }
        Err(_) => {
            // v1 accepts a string, then fails when Prisma tries to read a UUID.
            // Preserve its public error without disclosing parser diagnostics.
            let mut response = error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_SERVER_ERROR",
                "An unexpected error occurred.",
                Some(&id),
            );
            response.headers_mut().insert(CORRELATION, id);
            return response;
        }
    };
    let forbidden = |code| {
        error(
            StatusCode::FORBIDDEN,
            code,
            "Forbidden Exception",
            Some(&id),
        )
    };
    let mut response = match result {
        Ok(Some((decision, body))) => match decision.as_str() {
            "allowed" => match body {
                Some(document) => Json(document).into_response(),
                None => unavailable(&id),
            },
            "missing" => error(
                StatusCode::NOT_FOUND,
                "FISCAL_DOCUMENT_NOT_FOUND",
                "Not Found Exception",
                Some(&id),
            ),
            "blocked" => forbidden("FISCAL_ISSUANCE_BLOCKED"),
            "scope" => forbidden("INSUFFICIENT_SCOPE"),
            "unassigned" => forbidden("API_KEY_COMPANY_NOT_AUTHORIZED"),
            "environment" => error(
                StatusCode::FORBIDDEN,
                "API_KEY_ENVIRONMENT_NOT_AUTHORIZED",
                "API key is not authorized for the requested fiscal environment.",
                Some(&id),
            ),
            _ => return auth::invalid(),
        },
        Ok(None) => return auth::invalid(),
        Err(_) => unavailable(&id),
    };
    response.headers_mut().insert(CORRELATION, id);
    response
}

#[tokio::main]
async fn main() -> Result<(), &'static str> {
    let url = env::var("DATABASE_URL").map_err(|_| "Missing DATABASE_URL")?;
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .acquire_timeout(Duration::from_secs(2))
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET default_transaction_read_only = on")
                    .execute(&mut *conn)
                    .await?;
                sqlx::query("SET statement_timeout = '2s'")
                    .execute(conn)
                    .await?;
                Ok(())
            })
        })
        .connect_lazy(&url)
        .map_err(|_| "Invalid DATABASE_URL")?;
    let app = Router::new()
        .route("/health/ready", get(ready))
        .route("/api/v1/fiscal-documents/{id}", get(document))
        .with_state(pool);
    let listener = tokio::net::TcpListener::bind("0.0.0.0:3000")
        .await
        .map_err(|_| "Cannot bind")?;
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            if let Ok(mut signal) =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            {
                signal.recv().await;
            }
        })
        .await
        .map_err(|_| "Server failed")
}
