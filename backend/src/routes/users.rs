use axum::extract::{Path, State};
use axum::routing::{get, put};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

use crate::appstate::Appstate;
use crate::config::ALLOWED_ROLES;
use crate::db::query;
use crate::error::ApiError;
use crate::models::{AuthUser, UserIn};
use crate::services::auth::{hash_password, invalidate_user_cache};
use crate::services::domain::write_audit;

async fn list_users(
    State(state): State<Appstate>,
    user: AuthUser,
) -> Result<Json<Vec<AuthUser>>, ApiError> {
    user.require_roles(&["admin"])?;
    let rows = query(
        "SELECT id, name, email, role, status, employee_id, created_at
         FROM public.users
         LIMIT 1000;",
    )
    .fetch_all(&state.pool)
    .await?;

    let users = rows
        .into_iter()
        .map(|r| {
            let created_at: Option<DateTime<Utc>> = r.get(6);
            AuthUser {
                id: r.get(0),
                name: r.get(1),
                email: r.get(2),
                role: r.get(3),
                status: r.get(4),
                employee_id: r.get(5),
                created_at: created_at.map(|dt| dt.to_rfc3339()),
            }
        })
        .collect();

    Ok(Json(users))
}

async fn create_user(
    State(state): State<Appstate>,
    user: AuthUser,
    Json(body): Json<UserIn>,
) -> Result<Json<AuthUser>, ApiError> {
    user.require_roles(&["admin"])?;
    let email = body.email.trim().to_lowercase();

    let existing = query("SELECT id FROM public.users WHERE LOWER(email) = $1 LIMIT 1;")
        .bind(&email)
        .fetch_optional(&state.pool)
        .await?;
    if existing.is_some() {
        return Err(ApiError::BadRequest("Email sudah terdaftar".to_string()));
    }

    let password = body
        .password
        .as_deref()
        .filter(|p| !p.is_empty())
        .ok_or_else(|| ApiError::BadRequest("Password wajib diisi".to_string()))?;

    if !ALLOWED_ROLES.contains(&body.role.as_str()) {
        return Err(ApiError::BadRequest("Role tidak valid".to_string()));
    }

    let pwd_hash = hash_password(password)?;
    let id = Uuid::new_v4().to_string();
    let now = Utc::now();
    let emp_id = body.employee_id.filter(|s| !s.is_empty());

    query(
        "INSERT INTO public.users (id, name, email, password_hash, role, status, employee_id, created_at)
         VALUES ($1, $2, $3, $4, $5, 'ACTIVE', $6, $7);",
    )
    .bind(&id)
    .bind(&body.name)
    .bind(&email)
    .bind(&pwd_hash)
    .bind(&body.role)
    .bind(&emp_id)
    .bind(now)
    .execute(&state.pool)
    .await?;

    let detail = format!("{} ({})", body.name, body.role);
    write_audit(
        &state.pool,
        &user,
        "Membuat user baru",
        None,
        Some(&detail),
        None,
        None,
        None,
    )
    .await;

    Ok(Json(AuthUser {
        id,
        name: body.name,
        email,
        role: body.role,
        status: "ACTIVE".to_string(),
        employee_id: emp_id,
        created_at: Some(now.to_rfc3339()),
    }))
}

async fn update_user(
    State(state): State<Appstate>,
    Path(uid): Path<String>,
    user: AuthUser,
    Json(body): Json<UserIn>,
) -> Result<Json<Value>, ApiError> {
    user.require_roles(&["admin"])?;
    if !ALLOWED_ROLES.contains(&body.role.as_str()) {
        return Err(ApiError::BadRequest("Role tidak valid".to_string()));
    }
    if uid == user.id && (body.status == "INACTIVE" || body.role != "admin") {
        return Err(ApiError::BadRequest(
            "Tidak dapat menonaktifkan atau mengubah role akun Anda sendiri".to_string(),
        ));
    }

    let existing = query("SELECT id FROM public.users WHERE id = $1 LIMIT 1;")
        .bind(&uid)
        .fetch_optional(&state.pool)
        .await?;
    if existing.is_none() {
        return Err(ApiError::NotFound("User tidak ditemukan".to_string()));
    }

    let email_clean = body.email.trim().to_lowercase();
    let dup = query("SELECT id FROM public.users WHERE LOWER(email) = $1 AND id <> $2 LIMIT 1;")
        .bind(&email_clean)
        .bind(&uid)
        .fetch_optional(&state.pool)
        .await?;
    if dup.is_some() {
        return Err(ApiError::BadRequest(
            "Email sudah terdaftar oleh pengguna lain".to_string(),
        ));
    }

    let emp_id = body.employee_id.filter(|s| !s.is_empty());
    if let Some(pwd) = body.password.as_deref().filter(|p| !p.is_empty()) {
        let pwd_hash = hash_password(pwd)?;
        query(
            "UPDATE public.users
             SET name = $1, role = $2, status = $3, email = $4, employee_id = $5, password_hash = $6
             WHERE id = $7;",
        )
        .bind(&body.name)
        .bind(&body.role)
        .bind(&body.status)
        .bind(&email_clean)
        .bind(&emp_id)
        .bind(&pwd_hash)
        .bind(&uid)
        .execute(&state.pool)
        .await?;
    } else {
        query(
            "UPDATE public.users
             SET name = $1, role = $2, status = $3, email = $4, employee_id = $5
             WHERE id = $6;",
        )
        .bind(&body.name)
        .bind(&body.role)
        .bind(&body.status)
        .bind(&email_clean)
        .bind(&emp_id)
        .bind(&uid)
        .execute(&state.pool)
        .await?;
    }

    invalidate_user_cache(&state, &uid).await;
    write_audit(
        &state.pool,
        &user,
        "Mengubah user",
        None,
        Some(&body.name),
        None,
        None,
        None,
    )
    .await;

    Ok(Json(json!({ "ok": true })))
}

async fn deactivate_user(
    State(state): State<Appstate>,
    Path(uid): Path<String>,
    user: AuthUser,
) -> Result<Json<Value>, ApiError> {
    user.require_roles(&["admin"])?;
    if uid == user.id {
        return Err(ApiError::BadRequest(
            "Tidak dapat menonaktifkan akun sendiri".to_string(),
        ));
    }

    query("UPDATE public.users SET status = 'INACTIVE' WHERE id = $1;")
        .bind(&uid)
        .execute(&state.pool)
        .await?;

    invalidate_user_cache(&state, &uid).await;
    write_audit(
        &state.pool,
        &user,
        "Menonaktifkan user",
        None,
        None,
        None,
        None,
        None,
    )
    .await;

    Ok(Json(json!({ "ok": true })))
}

pub fn router() -> Router<Appstate> {
    Router::new()
        .route("/users", get(list_users).post(create_user))
        .route("/users/{uid}", put(update_user).delete(deactivate_user))
}
