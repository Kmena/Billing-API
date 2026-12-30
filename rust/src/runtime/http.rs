use crate::{auth, error};

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::json;
use sqlx::{PgPool, postgres::PgPoolOptions};
use std::{sync::Arc, time::Duration};
use super::supervisor::Progress;
use tokio::sync::watch;
use uuid::Uuid;

const CORRELATION: &str = "x-correlation-id";

fn correlation(headers: &HeaderMap) -> HeaderValue {
    headers
        .get(CORRELATION)
        .cloned()
        .unwrap_or_else(|| HeaderValue::from_str(&Uuid::new_v4().to_string()).expect("ASCII UUID"))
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
        Err(failure) => {
            let mut response = failure.into_response();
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
        Ok(document_id) => key.document(&pool, document_id).await,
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
            _ => return auth::invalid().into_response(),
        },
        Ok(None) => return auth::invalid().into_response(),
        Err(_) => unavailable(&id),
    };
    response.headers_mut().insert(CORRELATION, id);
    response
}

pub(super) struct Server {
    listener: tokio::net::TcpListener,
    router: Router,
    pool: PgPool,
}

#[cfg(feature="lab-multi")]
fn api_plan(flag: Option<&str>, role: Option<&str>, writable: bool, scoped: bool)
    -> Result<bool, &'static str>
{
    match flag {
        None => Ok(false),
        Some("1") if role==Some("api") && writable && scoped => Ok(true),
        _ => Err("LAB API required"),
    }
}

#[cfg(all(test,feature="lab-multi"))]
#[test]
fn api_plan_requires_explicit_scoped_api() {
    assert_eq!(api_plan(None, None, false, false), Ok(false));
    for role in [None, Some("api"), Some("worker"), Some("standalone")] {
        for writable in [false,true] {
            for scoped in [false,true] {
                assert_eq!(api_plan(Some("1"),role,writable,scoped).is_ok(),
                    role==Some("api") && writable && scoped);
                assert!(api_plan(Some("true"),role,writable,scoped).is_err());
            }
        }
    }
}

impl Server {
    pub(super) async fn bind(
        url: &str, writable: bool, progress: Arc<Progress>,
    ) -> Result<Self, &'static str> {
        let pool = PgPoolOptions::new()
            .max_connections(8)
            .acquire_timeout(Duration::from_secs(2))
            .after_connect(move |conn, _| {
                Box::pin(async move {
                    if writable {
                        return Ok(());
                    }
                    sqlx::query("SET default_transaction_read_only = on")
                        .execute(&mut *conn)
                        .await?;
                    sqlx::query("SET statement_timeout = '2s'")
                        .execute(conn)
                        .await?;
                    Ok(())
                })
            });
        #[cfg(feature="lab-multi")]
        let pool = if writable {crate::activation::observer(pool)} else {pool};
        #[cfg(feature="lab-multi")]
        let pool = if api_plan(
            super::option("BILLING_LAB_API_JOIN_ONE")?.as_deref(),
            super::option("BILLING_PROCESS")?.as_deref(),
            writable, crate::access::invoice_lab::enabled(),
        )? {
            // A fixed startup option on this API pool only, including new connections.
            let config = url.parse::<sqlx::postgres::PgConnectOptions>()
                .map_err(|_| "Invalid DATABASE_URL")?
                .options([("join_collapse_limit","1")]);
            let selected = pool.connect_lazy_with(config);
            if sqlx::query_scalar::<_,String>("SHOW join_collapse_limit").fetch_one(&selected)
                .await.ok().as_deref()!=Some("1") {
                return Err("LAB API planning option rejected");
            }
            eprintln!("BA01_PLAN api join_collapse_limit=1");
            selected
        } else {
            pool.connect_lazy(url).map_err(|_| "Invalid DATABASE_URL")?
        };
        #[cfg(not(feature="lab-multi"))]
        let pool = pool.connect_lazy(url)
            .map_err(|_| "Invalid DATABASE_URL")?;
        #[cfg(all(feature="lab",feature="lab-multi"))]
        if std::env::var_os("BILLING_LAB_SCOPE").is_some() {
            if !writable || !crate::access::invoice_lab::catalog_ready(&pool).await {
                return Err("LAB scope unavailable");
            }
        }
        let app = Router::new()
            .route("/health/ready", get(ready))
            .route("/api/v1/fiscal-documents/{id}", get(document))
            .with_state(pool.clone());
        let app = if writable {
            app.merge(crate::emission::router(pool.clone())).route(
                "/health/live",
                get(|| async { Json(json!({"status":"ok"})) }),
            )
        } else {
            app
        };
        let listener = tokio::net::TcpListener::bind("0.0.0.0:3000")
            .await
            .map_err(|_| "Cannot bind")?;
        // A failed consumer may not grow the queue indefinitely. Keep
        // lookups (including the evidence POST) and callbacks available.
        let router = app.layer(axum::middleware::from_fn(
            move |request: axum::extract::Request, next: axum::middleware::Next| {
                let open = progress.open();
                async move {
                    let path = request.uri().path();
                    if !open && request.method() == axum::http::Method::POST
                        && !path.ends_with("/identity-by-fiscal-evidence")
                        && path != "/api/v1/hacienda/callback"
                    {
                        return unavailable(&correlation(request.headers()));
                    }
                    #[cfg(feature="lab-multi")]
                    if request.method()==axum::http::Method::POST {
                        return crate::activation::root("http",next.run(request)).await;
                    }
                    next.run(request).await
                }
            },
        ));
        Ok(Self { listener, router, pool })
    }

    pub(super) async fn serve(self, mut stop: watch::Receiver<bool>) -> Result<(), &'static str> {
        let outcome = axum::serve(self.listener, self.router)
            .with_graceful_shutdown(async move {
                if !*stop.borrow() { let _ = stop.changed().await; }
            })
            .await;
        self.pool.close().await;
        outcome.map_err(|_| "Server failed")
    }
}
