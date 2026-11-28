use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;

use crate::appstate::Appstate;
use crate::error::ApiError;
use crate::models::AuthUser;
use crate::services::domain::{
    KasubidRecapResult, RecapResult, compute_kasubid_recap, compute_recap, is_valid_month,
};

#[derive(Deserialize)]
struct MonthlyQuery {
    month: String,
    team_id: Option<String>,
    category: Option<String>,
}

#[derive(Deserialize)]
struct PeriodQuery {
    start: String,
    end: String,
    team_id: Option<String>,
    category: Option<String>,
}

#[derive(Deserialize)]
struct KasubidQuery {
    start: String,
    end: String,
}

async fn recap_monthly(
    State(state): State<Appstate>,
    Query(q): Query<MonthlyQuery>,
    _user: AuthUser,
) -> Result<Json<RecapResult>, ApiError> {
    if !is_valid_month(&q.month) {
        return Err(ApiError::BadRequest(
            "Format bulan tidak valid. Gunakan format YYYY-MM.".to_string(),
        ));
    }
    let tid = q.team_id.as_deref().filter(|s| !s.is_empty());
    let cat = q.category.as_deref().filter(|s| !s.is_empty());
    let res = compute_recap(&state, &q.month, &q.month, tid, cat).await?;
    Ok(Json(res))
}

async fn recap_period(
    State(state): State<Appstate>,
    Query(q): Query<PeriodQuery>,
    _user: AuthUser,
) -> Result<Json<RecapResult>, ApiError> {
    if !is_valid_month(&q.start) || !is_valid_month(&q.end) {
        return Err(ApiError::BadRequest(
            "Format bulan mulai dan selesai harus YYYY-MM.".to_string(),
        ));
    }
    if q.start > q.end {
        return Err(ApiError::BadRequest(
            "Bulan mulai tidak boleh setelah bulan selesai".to_string(),
        ));
    }
    let tid = q.team_id.as_deref().filter(|s| !s.is_empty());
    let cat = q.category.as_deref().filter(|s| !s.is_empty());
    let res = compute_recap(&state, &q.start, &q.end, tid, cat).await?;
    Ok(Json(res))
}

async fn recap_kasubid(
    State(state): State<Appstate>,
    Query(q): Query<KasubidQuery>,
    user: AuthUser,
) -> Result<Json<KasubidRecapResult>, ApiError> {
    user.require_roles(&["admin", "operator", "viewer", "kasubid"])?;
    if !is_valid_month(&q.start) || !is_valid_month(&q.end) {
        return Err(ApiError::BadRequest(
            "Format bulan mulai dan selesai harus YYYY-MM.".to_string(),
        ));
    }
    if q.start > q.end {
        return Err(ApiError::BadRequest("Periode tidak valid".to_string()));
    }
    let res = compute_kasubid_recap(&state, &q.start, &q.end).await?;
    Ok(Json(res))
}

pub fn router() -> Router<Appstate> {
    Router::new()
        .route("/recap/monthly", get(recap_monthly))
        .route("/recap/period", get(recap_period))
        .route("/recap/kasubid", get(recap_kasubid))
}
