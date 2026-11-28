use std::collections::HashMap;

use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;

use crate::appstate::Appstate;
use crate::config::{KASUBID_POSITIONS, STATUSES};
use crate::db::query;
use crate::error::ApiError;
use crate::models::AuthUser;
use crate::services::domain::{
    build_intervals, is_valid_month, last_day_of_month, period_label, resolve_commander_for_date,
    resolve_kasubid_for_date, resolve_team_at, resolve_teams_for_date, today_iso,
};

#[derive(Deserialize)]
struct PeriodQuery {
    start: String,
    end: String,
}

#[derive(Deserialize)]
struct MonthQuery {
    month: String,
}

async fn my_profile(
    State(state): State<Appstate>,
    user: AuthUser,
) -> Result<Json<Value>, ApiError> {
    let eid = user.require_employee_id()?;
    let emp_row = query(
        "SELECT id, no, nama, nip, pangkat, jabatan, status, created_at
         FROM public.employees WHERE id = $1 LIMIT 1;",
    )
    .bind(eid)
    .fetch_optional(&state.pool)
    .await?;
    let Some(er) = emp_row else {
        return Err(ApiError::NotFound(
            "Data pegawai tidak ditemukan".to_string(),
        ));
    };
    let ca: Option<DateTime<Utc>> = er.get(7);
    let emp_json = json!({
        "id": er.get::<String, _>(0),
        "no": er.get::<i32, _>(1),
        "nama": er.get::<String, _>(2),
        "nip": er.get::<Option<String>, _>(3),
        "pangkat": er.get::<Option<String>, _>(4),
        "jabatan": er.get::<Option<String>, _>(5),
        "status": er.get::<String, _>(6),
        "created_at": ca.map(|d| d.to_rfc3339()),
    });

    let today = today_iso();
    let team_map = resolve_teams_for_date(&state.pool, &today).await?;
    let tid = team_map.get(eid).cloned();

    let team_json = if let Some(ref t) = tid {
        query("SELECT id, name, code, \"order\" FROM public.teams WHERE id = $1 LIMIT 1;")
            .bind(t)
            .fetch_optional(&state.pool)
            .await?
            .map(|r| {
                json!({
                    "id": r.get::<String, _>(0),
                    "name": r.get::<String, _>(1),
                    "code": r.get::<String, _>(2),
                    "order": r.get::<i32, _>(3),
                })
            })
    } else {
        None
    };

    let cid = if let Some(ref t) = tid {
        resolve_commander_for_date(&state.pool, t, &today).await?
    } else {
        None
    };
    let cname: Option<String> = if let Some(ref c) = cid {
        query("SELECT nama FROM public.employees WHERE id = $1 LIMIT 1;")
            .bind(c)
            .fetch_optional(&state.pool)
            .await?
            .map(|r| r.get(0))
    } else {
        None
    };

    let mut kasubid_pos: Option<&str> = None;
    for (pid, label) in KASUBID_POSITIONS {
        if resolve_kasubid_for_date(&state.pool, pid, &today)
            .await?
            .as_deref()
            == Some(eid)
        {
            kasubid_pos = Some(label);
        }
    }

    Ok(Json(json!({
        "employee": emp_json,
        "team": team_json,
        "commander": cname,
        "is_commander": cid.as_deref() == Some(eid),
        "kasubid_position": kasubid_pos,
    })))
}

async fn my_recap(
    State(state): State<Appstate>,
    Query(q): Query<PeriodQuery>,
    user: AuthUser,
) -> Result<Json<Value>, ApiError> {
    if !is_valid_month(&q.start) || !is_valid_month(&q.end) {
        return Err(ApiError::BadRequest(
            "Format bulan mulai dan selesai harus YYYY-MM.".to_string(),
        ));
    }
    let eid = user.require_employee_id()?;
    let ey = q.end[..4].parse::<i32>().unwrap_or(2026);
    let em = q.end[5..7].parse::<u32>().unwrap_or(1);
    let sd = format!("{}-01", q.start);
    let ed = format!("{}-{:02}", q.end, last_day_of_month(ey, em));

    let records = query(
        "SELECT date, status FROM public.attendance
         WHERE employee_id = $1 AND date >= $2 AND date <= $3
         ORDER BY date ASC
         LIMIT 5000;",
    )
    .bind(eid)
    .bind(&sd)
    .bind(&ed)
    .fetch_all(&state.pool)
    .await?;

    let teams: HashMap<String, String> = query("SELECT id, name FROM public.teams;")
        .fetch_all(&state.pool)
        .await?
        .into_iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
    let by_emp = build_intervals(&state.pool).await?;

    let mut counts: HashMap<String, i64> = STATUSES.iter().map(|&s| (s.to_string(), 0)).collect();
    let mut dates: HashMap<String, Vec<Value>> =
        STATUSES.iter().map(|&s| (s.to_string(), Vec::new())).collect();

    for r in records {
        let d: String = r.get(0);
        let st: String = r.get(1);
        if let Some(cnt) = counts.get_mut(&st) {
            *cnt += 1;
            let tid = resolve_team_at(&by_emp, eid, &d);
            let regu = tid
                .and_then(|t| teams.get(t))
                .cloned()
                .unwrap_or_else(|| "-".to_string());
            if let Some(arr) = dates.get_mut(&st) {
                arr.push(json!({ "date": d, "regu": regu }));
            }
        }
    }

    let total: i64 = counts.values().sum();
    Ok(Json(json!({
        "counts": counts,
        "dates": dates,
        "total": total,
        "period_label": period_label(&q.start, &q.end),
    })))
}

async fn my_calendar(
    State(state): State<Appstate>,
    Query(q): Query<MonthQuery>,
    user: AuthUser,
) -> Result<Json<Value>, ApiError> {
    if !is_valid_month(&q.month) {
        return Err(ApiError::BadRequest(
            "Format bulan tidak valid. Gunakan format YYYY-MM.".to_string(),
        ));
    }
    let eid = user.require_employee_id()?;
    let y = q.month[..4].parse::<i32>().unwrap_or(2026);
    let m = q.month[5..7].parse::<u32>().unwrap_or(1);
    let ld = last_day_of_month(y, m);
    let sd = format!("{}-01", q.month);
    let ed = format!("{}-{ld:02}", q.month);

    let records = query(
        "SELECT date, status FROM public.attendance
         WHERE employee_id = $1 AND date >= $2 AND date <= $3
         LIMIT 100;",
    )
    .bind(eid)
    .bind(&sd)
    .bind(&ed)
    .fetch_all(&state.pool)
    .await?;

    let teams: HashMap<String, String> = query("SELECT id, name FROM public.teams;")
        .fetch_all(&state.pool)
        .await?
        .into_iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
    let by_emp = build_intervals(&state.pool).await?;

    let mut days = serde_json::Map::new();
    for r in records {
        let d: String = r.get(0);
        let st: String = r.get(1);
        let tid = resolve_team_at(&by_emp, eid, &d);
        let regu = tid
            .and_then(|t| teams.get(t))
            .cloned()
            .unwrap_or_else(|| "-".to_string());
        days.insert(d, json!({ "status": st, "regu": regu }));
    }

    Ok(Json(json!({
        "month": q.month,
        "days": days,
    })))
}

async fn my_assignments(
    State(state): State<Appstate>,
    user: AuthUser,
) -> Result<Json<Vec<Value>>, ApiError> {
    let eid = user.require_employee_id()?;
    let rows = query(
        "SELECT ta.id, ta.employee_id, ta.team_id, ta.start_date, ta.end_date, ta.created_at, ta.updated_at, t.name
         FROM public.team_assignments ta
         LEFT JOIN public.teams t ON t.id = ta.team_id
         WHERE ta.employee_id = $1
         ORDER BY ta.start_date DESC
         LIMIT 500;",
    )
    .bind(eid)
    .fetch_all(&state.pool)
    .await?;

    let out = rows
        .into_iter()
        .map(|r| {
            let ca: Option<DateTime<Utc>> = r.get(5);
            let ua: Option<DateTime<Utc>> = r.get(6);
            json!({
                "id": r.get::<String, _>(0),
                "employee_id": r.get::<String, _>(1),
                "team_id": r.get::<String, _>(2),
                "start_date": r.get::<String, _>(3),
                "end_date": r.get::<Option<String>, _>(4),
                "created_at": ca.map(|d| d.to_rfc3339()),
                "updated_at": ua.map(|d| d.to_rfc3339()),
                "team_name": r.get::<Option<String>, _>(7),
            })
        })
        .collect();

    Ok(Json(out))
}

pub fn router() -> Router<Appstate> {
    Router::new()
        .route("/me/profile", get(my_profile))
        .route("/me/recap", get(my_recap))
        .route("/me/calendar", get(my_calendar))
        .route("/me/assignments", get(my_assignments))
}
