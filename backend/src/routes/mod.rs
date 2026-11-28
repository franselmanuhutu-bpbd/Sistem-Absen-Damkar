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

use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{Value, json};
use tower_http::cors::{AllowHeaders, AllowOrigin, CorsLayer};

use crate::appstate::Appstate;
use crate::db::query;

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

pub fn build_cors_layer(allowed_origins: &[String]) -> CorsLayer {
    let origins: Vec<HeaderValue> = allowed_origins
        .iter()
        .filter_map(|origin| HeaderValue::from_str(origin.trim_end_matches('/')).ok())
        .collect();

    CorsLayer::new()
        .allow_origin(AllowOrigin::list(origins))
        .allow_credentials(true)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers(AllowHeaders::mirror_request())
}

async fn enforce_origin_guard(
    State(allowed_origins): State<Vec<String>>,
    req: Request,
    next: Next,
) -> Response {
    let headers = req.headers();

    // If an Origin header is present (browser cross-origin / preflight requests),
    // strictly require it to be in the allowed origins list.
    if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        let normalized = origin.trim_end_matches('/');
        if !allowed_origins.iter().any(|allowed| allowed == normalized) {
            return StatusCode::FORBIDDEN.into_response();
        }
        return next.run(req).await;
    }

    // Block direct browser navigation (e.g. opening https://bpbdmimika.user.cloudjkt02.com/ in a browser)
    let is_browser_navigation = headers
        .get("sec-fetch-mode")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|mode| mode.eq_ignore_ascii_case("navigate"))
        || headers
            .get("sec-fetch-dest")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|dest| dest.eq_ignore_ascii_case("document"))
        || headers
            .get(header::ACCEPT)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|accept| accept.to_ascii_lowercase().contains("text/html"));

    if is_browser_navigation || req.uri().path() == "/" {
        return StatusCode::FORBIDDEN.into_response();
    }

    next.run(req).await
}

pub fn build_router(state: Appstate) -> Router {
    let allowed_origins = state.config.allowed_origins.clone();
    let cors = build_cors_layer(&allowed_origins);

    let api = Router::new()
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
        .route("/health", get(health_check))
        .nest("/api", api)
        .with_state(state)
        .layer(cors)
        .layer(middleware::from_fn_with_state(
            allowed_origins,
            enforce_origin_guard,
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use tower::ServiceExt;

    fn test_router() -> Router {
        let config = crate::config::Config::load();
        let options = crate::db::get_connect_options("postgres://user:pass@127.0.0.1:5432/db")
            .expect("valid connect options");
        let pool = crate::db::get_pool_options().connect_lazy_with(options);
        let state = Appstate::new(pool, config, None);
        build_router(state)
    }

    #[tokio::test]
    async fn allows_configured_origins_on_preflight() {
        for origin in [
            "http://localhost:3000",
            "http://bpbdmimika.id",
            "https://bpbdmimika.id",
            "https://sistem-absen-damkar.vercel.app",
            "http://tauri.localhost",
            "https://tauri.localhost",
            "tauri://localhost",
        ] {
            let app = test_router();
            let res = app
                .oneshot(
                    Request::builder()
                        .method(Method::OPTIONS)
                        .uri("/api/health")
                        .header(header::ORIGIN, origin)
                        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();

            assert_eq!(res.status(), StatusCode::OK, "origin {origin} should be allowed");
            assert_eq!(
                res.headers()
                    .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                    .and_then(|v| v.to_str().ok()),
                Some(origin)
            );
        }
    }

    #[tokio::test]
    async fn blocks_disallowed_origins_and_direct_browser_access() {
        // Disallowed Origin
        let res = test_router()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/health")
                    .header(header::ORIGIN, "https://bpbdmimika.user.cloudjkt02.com")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
        assert!(res.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());

        // Direct browser navigation to root
        let res = test_router()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/")
                    .header("sec-fetch-mode", "navigate")
                    .header(header::ACCEPT, "text/html,application/xhtml+xml")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN);

        // Direct browser navigation to /api/health
        let res = test_router()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/health")
                    .header("sec-fetch-mode", "navigate")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
    }
}
