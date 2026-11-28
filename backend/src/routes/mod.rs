pub mod assignments;
pub mod attendance;
pub mod audit;
pub mod auth;
pub mod calendar;
pub mod dashboard;
pub mod employees;
pub mod exports;
pub mod kasubid;
pub mod me;
pub mod notifications;
pub mod recap;
pub mod teams;
pub mod users;

use std::time::Instant;

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::appstate::Appstate;
use crate::db::query;

async fn root() -> Json<Value> {
    Json(json!({ "message": "DAMKAR Absensi API (DewaCloud PostgreSQL / Rust Axum)" }))
}

async fn health_check(State(state): State<Appstate>) -> Json<Value> {
    let t0 = Instant::now();
    let db_ok = query("SELECT id FROM public.teams LIMIT 1;")
        .fetch_optional(&state.pool)
        .await
        .is_ok();
    let latency_ms = ((t0.elapsed().as_secs_f64() * 1000.0) * 10.0).round() / 10.0;

    let cache_stats = if let Some(ref redis) = state.redis {
        redis.stats().await
    } else {
        json!({ "enabled": false })
    };

    Json(json!({
        "status": if db_ok { "ok" } else { "degraded" },
        "database": if db_ok { "connected" } else { "error" },
        "latency_ms": latency_ms,
        "cache": cache_stats,
    }))
}

pub fn build_router(state: Appstate) -> Router {
    let api = Router::new()
        .route("/", get(root))
        .route("/health", get(health_check))
        .merge(auth::router())
        .merge(users::router())
        .merge(teams::router())
        .merge(employees::router())
        .merge(assignments::router())
        .merge(attendance::router())
        .merge(dashboard::router())
        .merge(recap::router())
        .merge(calendar::router())
        .merge(kasubid::router())
        .merge(me::router())
        .merge(audit::router())
        .merge(exports::router())
        .merge(notifications::router());

    Router::new()
        .route("/", get(root))
        .route("/health", get(health_check))
        .nest("/api", api)
        .with_state(state)
}
