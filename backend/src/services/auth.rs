use argon2::{Argon2, PasswordHash, PasswordVerifier};
use axum::extract::FromRequestParts;
use axum::http::{HeaderMap, request::Parts};
use chrono::{DateTime, Duration, Utc};
use jsonwebtoken::{DecodingKey, EncodingKey, Header, Validation, decode, encode};
use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::appstate::Appstate;
use crate::db::query;
use crate::error::ApiError;
use crate::models::AuthUser;

const USER_CACHE_TTL: u64 = 60;

#[derive(Debug, Serialize, Deserialize)]
pub struct Claims {
    pub sub: String,
    pub email: String,
    pub role: String,
    pub exp: usize,
    #[serde(rename = "type")]
    pub token_type: String,
}

pub fn hash_password(plain: &str) -> Result<String, ApiError> {
    bcrypt::hash(plain, bcrypt::DEFAULT_COST)
        .map_err(|e| ApiError::Internal(format!("Password hashing failed: {e}")))
}

pub fn verify_password(plain: &str, hashed: &str) -> bool {
    if hashed.starts_with("$2") {
        bcrypt::verify(plain, hashed).unwrap_or(false)
    } else if hashed.starts_with("$argon2") {
        let Ok(parsed) = PasswordHash::new(hashed) else {
            return false;
        };
        Argon2::default()
            .verify_password(plain.as_bytes(), &parsed)
            .is_ok()
    } else {
        false
    }
}

pub fn create_token(user: &AuthUser, jwt_secret: &str) -> Result<String, ApiError> {
    let exp = (Utc::now() + Duration::days(7)).timestamp() as usize;
    let claims = Claims {
        sub: user.id.clone(),
        email: user.email.clone(),
        role: user.role.clone(),
        exp,
        token_type: "access".to_string(),
    };
    encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(jwt_secret.as_bytes()),
    )
    .map_err(|e| ApiError::Internal(format!("JWT encode failed: {e}")))
}

pub fn decode_token(token: &str, jwt_secret: &str) -> Result<Claims, ApiError> {
    let validation = Validation::default();
    decode::<Claims>(
        token,
        &DecodingKey::from_secret(jwt_secret.as_bytes()),
        &validation,
    )
    .map(|data| data.claims)
    .map_err(|err| {
        if matches!(
            err.kind(),
            jsonwebtoken::errors::ErrorKind::ExpiredSignature
        ) {
            ApiError::Unauthorized("Sesi berakhir, silakan login kembali".to_string())
        } else {
            ApiError::Unauthorized("Token tidak valid".to_string())
        }
    })
}

pub fn user_cache_key(user_id: &str) -> String {
    format!("user:{user_id}:profile")
}

pub async fn invalidate_user_cache(state: &Appstate, user_id: &str) {
    if let Some(ref redis) = state.redis {
        let _ = redis.del(&user_cache_key(user_id)).await;
    }
}

fn extract_token_from_headers(headers: &HeaderMap) -> Option<String> {
    if let Some(auth_val) = headers.get(axum::http::header::AUTHORIZATION) {
        if let Ok(auth_str) = auth_val.to_str() {
            if let Some(stripped) = auth_str.strip_prefix("Bearer ") {
                let tok = stripped.trim();
                if !tok.is_empty() {
                    return Some(tok.to_string());
                }
            }
        }
    }

    if let Some(cookie_val) = headers.get(axum::http::header::COOKIE) {
        if let Ok(cookie_str) = cookie_val.to_str() {
            for part in cookie_str.split(';') {
                let kv = part.trim();
                if let Some(val) = kv.strip_prefix("access_token=") {
                    let tok = val.trim();
                    if !tok.is_empty() {
                        return Some(tok.to_string());
                    }
                }
            }
        }
    }

    None
}

pub async fn extract_auth_user(
    state: &Appstate,
    headers: &HeaderMap,
) -> Result<AuthUser, ApiError> {
    let token = extract_token_from_headers(headers)
        .ok_or_else(|| ApiError::Unauthorized("Tidak terautentikasi".to_string()))?;

    let claims = decode_token(&token, &state.config.jwt_secret)?;
    let cache_key = user_cache_key(&claims.sub);

    if let Some(ref redis) = state.redis {
        if let Ok(Some(cached)) = redis.get_json::<AuthUser>(&cache_key).await {
            if cached.status == "INACTIVE" {
                return Err(ApiError::Unauthorized(
                    "User tidak ditemukan / nonaktif".to_string(),
                ));
            }
            return Ok(cached);
        }
    }

    let row = query(
        "SELECT id, name, email, role, status, employee_id, created_at
         FROM public.users
         WHERE id = $1
         LIMIT 1;",
    )
    .bind(&claims.sub)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| {
        tracing::error!("Database error authenticating user {}: {e}", claims.sub);
        ApiError::ServiceUnavailable(
            "Koneksi ke database sedang terganggu. Silakan coba beberapa saat lagi.".to_string(),
        )
    })?;

    let Some(r) = row else {
        return Err(ApiError::Unauthorized(
            "User tidak ditemukan / nonaktif".to_string(),
        ));
    };

    let created_at: Option<DateTime<Utc>> = r.get(6);
    let user = AuthUser {
        id: r.get(0),
        name: r.get(1),
        email: r.get(2),
        role: r.get(3),
        status: r.get(4),
        employee_id: r.get(5),
        created_at: created_at.map(|dt| dt.to_rfc3339()),
    };

    if user.status == "INACTIVE" {
        return Err(ApiError::Unauthorized(
            "User tidak ditemukan / nonaktif".to_string(),
        ));
    }

    if let Some(ref redis) = state.redis {
        let _ = redis.set_json_ex(&cache_key, &user, USER_CACHE_TTL).await;
    }

    Ok(user)
}

impl AuthUser {
    pub fn require_roles(&self, roles: &[&str]) -> Result<(), ApiError> {
        if !roles.iter().any(|r| *r == self.role) {
            return Err(ApiError::Forbidden(
                "Anda tidak memiliki akses untuk tindakan ini".to_string(),
            ));
        }
        Ok(())
    }

    pub fn require_employee_id(&self) -> Result<&str, ApiError> {
        self.employee_id.as_deref().filter(|s| !s.is_empty()).ok_or_else(|| {
            ApiError::BadRequest(
                "Akun Anda belum tertaut ke data pegawai. Hubungi Admin.".to_string(),
            )
        })
    }
}

impl FromRequestParts<Appstate> for AuthUser {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Appstate,
    ) -> Result<Self, Self::Rejection> {
        extract_auth_user(state, &parts.headers).await
    }
}
