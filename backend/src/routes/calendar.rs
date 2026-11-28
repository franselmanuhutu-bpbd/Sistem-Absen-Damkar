use std::collections::{BTreeMap, HashMap};

use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;

use crate::appstate::Appstate;
use crate::config::STATUSES;
use crate::db::query;
use crate::error::ApiError;
use crate::models::AuthUser;
use crate::services::domain::{is_valid_month, last_day_of_month};

#[derive(Deserialize)]
struct CalendarQuery {
    month: String,
    team_id: Option<String>,
}

async fn calendar_view(
    State(state): State<Appstate>,
    Query(q): Query<CalendarQuery>,
    _user: AuthUser,
) -> Result<Json<Value>, ApiError> {
    if !is_valid_month(&q.month) {
        return Err(ApiError::BadRequest(
            "Format bulan tidak valid. Gunakan format YYYY-MM.".to_string(),
        ));
    }

    let tid = q.team_id.as_deref().filter(|s| !s.is_empty());
    let cache_key = format!("calendar:month:{}:{}", q.month, tid.unwrap_or("all"));
    if let Some(ref redis) = state.redis {
        if let Ok(Some(cached)) = redis.get_json::<Value>(&cache_key).await {
            return Ok(Json(cached));
        }
    }

    let y = q.month[..4].parse::<i32>().unwrap_or(2026);
    let m = q.month[5..7].parse::<u32>().unwrap_or(1);
    let ld = last_day_of_month(y, m);
    let start_date = format!("{}-01", q.month);
    let end_date = format!("{}-{ld:02}", q.month);

    let rows = if let Some(t) = tid {
        query(
            "SELECT date, status FROM public.attendance
             WHERE date >= $1 AND date <= $2 AND team_id = $3;",
        )
        .bind(&start_date)
        .bind(&end_date)
        .bind(t)
        .fetch_all(&state.pool)
        .await?
    } else {
        query(
            "SELECT date, status FROM public.attendance
             WHERE date >= $1 AND date <= $2;",
        )
        .bind(&start_date)
        .bind(&end_date)
        .fetch_all(&state.pool)
        .await?
    };

    let mut days: BTreeMap<String, HashMap<String, i64>> = BTreeMap::new();
    for d in 1..=ld {
        let key = format!("{}-{d:02}", q.month);
        let st_map: HashMap<String, i64> = STATUSES.iter().map(|&s| (s.to_string(), 0)).collect();
        days.insert(key, st_map);
    }

    for r in rows {
        let d: String = r.get(0);
        let st: String = r.get(1);
        if let Some(day_map) = days.get_mut(&d) {
            if let Some(cnt) = day_map.get_mut(&st) {
                *cnt += 1;
            }
        }
    }

    let payload = json!({
        "month": q.month,
        "days": days,
    });

    if let Some(ref redis) = state.redis {
        let _ = redis
            .set_json_ex(&cache_key, &payload, state.config.cache_ttl_calendar)
            .await;
    }

    Ok(Json(payload))
}

pub fn router() -> Router<Appstate> {
    Router::new().route("/calendar", get(calendar_view))
}
