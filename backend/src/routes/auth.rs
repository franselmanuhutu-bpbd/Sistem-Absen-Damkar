use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::Row;

use crate::appstate::Appstate;
use crate::db::query;
use crate::error::ApiError;
use crate::models::{AuthUser, ChangePasswordIn, LoginIn};
use crate::services::auth::{
    create_token, hash_password, invalidate_user_cache, verify_password,
};
use crate::services::domain::write_audit;

const MAX_LOGIN_ATTEMPTS: usize = 5;
const WINDOW_SECONDS: f64 = 60.0;

fn extract_client_ip(headers: &HeaderMap) -> String {
    if let Some(fwd) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
        if let Some(first) = fwd.split(',').next().map(|s| s.trim()).filter(|s| !s.is_empty()) {
            return first.to_string();
        }
    }
    if let Some(real_ip) = headers.get("x-real-ip").and_then(|v| v.to_str().ok()) {
        let trimmed = real_ip.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    "unknown".to_string()
}

async fn check_rate_limit(state: &Appstate, client_ip: &str) -> Result<(), ApiError> {
    let now = Utc::now().timestamp() as f64;
    let mut map = state.login_attempts.lock().await;
    let attempts = map.entry(client_ip.to_string()).or_default();
    attempts.retain(|&t| now - t < WINDOW_SECONDS);
    if attempts.len() >= MAX_LOGIN_ATTEMPTS {
        return Err(ApiError::TooManyRequests(
            "Terlalu banyak percobaan login gagal. Mohon tunggu 1 menit sebelum mencoba lagi."
                .to_string(),
        ));
    }
    Ok(())
}

async fn record_failed_attempt(state: &Appstate, client_ip: &str) {
    let now = Utc::now().timestamp() as f64;
    let mut map = state.login_attempts.lock().await;
    map.entry(client_ip.to_string()).or_default().push(now);
}

async fn reset_attempts(state: &Appstate, client_ip: &str) {
    let mut map = state.login_attempts.lock().await;
    map.remove(client_ip);
}

async fn login(
    State(state): State<Appstate>,
    headers: HeaderMap,
    Json(body): Json<LoginIn>,
) -> Result<Json<Value>, ApiError> {
    let client_ip = extract_client_ip(&headers);
    check_rate_limit(&state, &client_ip).await?;

    let email = body.email.trim().to_lowercase();
    let row = query(
        "SELECT id, name, email, password_hash, role, status, employee_id, created_at
         FROM public.users
         WHERE LOWER(email) = $1
         LIMIT 1;",
    )
    .bind(&email)
    .fetch_optional(&state.pool)
    .await?;

    let Some(r) = row else {
        record_failed_attempt(&state, &client_ip).await;
        return Err(ApiError::Unauthorized(
            "Email atau password salah".to_string(),
        ));
    };

    let pwd_hash: String = r.get(3);
    if !verify_password(&body.password, &pwd_hash) {
        record_failed_attempt(&state, &client_ip).await;
        return Err(ApiError::Unauthorized(
            "Email atau password salah".to_string(),
        ));
    }

    let status: String = r.get(5);
    if status == "INACTIVE" {
        return Err(ApiError::Forbidden("Akun dinonaktifkan".to_string()));
    }

    reset_attempts(&state, &client_ip).await;

    let created_at: Option<DateTime<Utc>> = r.get(7);
    let user = AuthUser {
        id: r.get(0),
        name: r.get(1),
        email: r.get(2),
        role: r.get(4),
        status,
        employee_id: r.get(6),
        created_at: created_at.map(|dt| dt.to_rfc3339()),
    };

    let token = create_token(&user, &state.config.jwt_secret)?;
    Ok(Json(json!({
        "access_token": token,
        "user": user,
    })))
}

async fn me(user: AuthUser) -> Json<AuthUser> {
    Json(user)
}

async fn logout(_user: AuthUser) -> Json<Value> {
    Json(json!({ "ok": true }))
}

async fn change_password(
    State(state): State<Appstate>,
    user: AuthUser,
    Json(body): Json<ChangePasswordIn>,
) -> Result<Json<Value>, ApiError> {
    let row = query("SELECT password_hash FROM public.users WHERE id = $1 LIMIT 1;")
        .bind(&user.id)
        .fetch_optional(&state.pool)
        .await?;

    let Some(r) = row else {
        return Err(ApiError::NotFound("User tidak ditemukan".to_string()));
    };
    let current_hash: String = r.get(0);

    if !verify_password(&body.current_password, &current_hash) {
        return Err(ApiError::BadRequest(
            "Password lama tidak sesuai".to_string(),
        ));
    }
    if body.new_password.chars().count() < 6 {
        return Err(ApiError::BadRequest(
            "Password baru minimal 6 karakter".to_string(),
        ));
    }
    if body.current_password == body.new_password {
        return Err(ApiError::BadRequest(
            "Password baru tidak boleh sama dengan password lama".to_string(),
        ));
    }

    let new_hash = hash_password(&body.new_password)?;
    query("UPDATE public.users SET password_hash = $1 WHERE id = $2;")
        .bind(&new_hash)
        .bind(&user.id)
        .execute(&state.pool)
        .await?;

    invalidate_user_cache(&state, &user.id).await;
    let detail = format!("Email: {}", user.email);
    write_audit(
        &state.pool,
        &user,
        "Ubah password mandiri",
        None,
        Some(&detail),
        None,
        None,
        None,
    )
    .await;

    Ok(Json(json!({
        "ok": true,
        "message": "Password berhasil diperbarui",
    })))
}

pub fn router() -> Router<Appstate> {
    Router::new()
        .route("/auth/login", post(login))
        .route("/auth/me", get(me))
        .route("/auth/logout", post(logout))
        .route("/auth/change-password", put(change_password))
}
