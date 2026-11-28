use std::collections::{HashMap, HashSet};

use axum::extract::{Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

use crate::appstate::Appstate;
use crate::config::STATUSES;
use crate::db::query;
use crate::error::ApiError;
use crate::models::{AuthUser, BatchAttendanceIn};
use crate::services::domain::{
    get_active_kasubid_ids, resolve_commander_for_date, resolve_teams_for_date, write_audit,
};

#[derive(Deserialize)]
struct RosterQuery {
    date: String,
    team_id: String,
    #[serde(default)]
    fresh: bool,
}

#[derive(Deserialize)]
struct DayQuery {
    date: String,
    team_id: Option<String>,
}

async fn attendance_roster(
    State(state): State<Appstate>,
    Query(q): Query<RosterQuery>,
    _user: AuthUser,
) -> Result<Json<Vec<Value>>, ApiError> {
    let cache_key = format!("org:roster:{}:{}", q.date, q.team_id);
    if !q.fresh {
        if let Some(ref redis) = state.redis {
            if let Ok(Some(cached)) = redis.get_json::<Vec<Value>>(&cache_key).await {
                return Ok(Json(cached));
            }
        }
    }

    let pool = &state.pool;
    let team_map = resolve_teams_for_date(pool, &q.date).await?;
    let kasubids = get_active_kasubid_ids(pool, &q.date).await?;

    let att_rows = query("SELECT employee_id, status, team_id FROM public.attendance WHERE date = $1;")
        .bind(&q.date)
        .fetch_all(pool)
        .await?;

    let mut status_map: HashMap<String, String> = HashMap::new();
    let mut att_team_eids: HashSet<String> = HashSet::new();
    for r in att_rows {
        let eid: String = r.get(0);
        let st: String = r.get(1);
        let tid: Option<String> = r.get(2);
        status_map.insert(eid.clone(), st);
        if tid.as_deref() == Some(q.team_id.as_str()) && !kasubids.contains(&eid) {
            att_team_eids.insert(eid);
        }
    }

    let assigned_eids: HashSet<String> = team_map
        .into_iter()
        .filter(|(_, tid)| tid == &q.team_id)
        .map(|(eid, _)| eid)
        .collect();

    let raw_ids = if !assigned_eids.is_empty() {
        assigned_eids
    } else if !att_team_eids.is_empty() {
        att_team_eids
    } else {
        HashSet::new()
    };

    let target_ids: HashSet<String> = raw_ids
        .into_iter()
        .filter(|eid| !kasubids.contains(eid))
        .collect();

    if target_ids.is_empty() {
        if let Some(ref redis) = state.redis {
            let _ = redis
                .set_json_ex(&cache_key, &Vec::<Value>::new(), state.config.cache_ttl_roster)
                .await;
        }
        return Ok(Json(Vec::new()));
    }

    let ids_vec: Vec<String> = target_ids.iter().cloned().collect();
    let emp_rows = query(
        "SELECT id, no, nama, nip, pangkat, jabatan, status, created_at
         FROM public.employees
         WHERE id = ANY($1) AND status = 'ACTIVE'
         ORDER BY no ASC;",
    )
    .bind(&ids_vec)
    .fetch_all(pool)
    .await?;

    let mut cid = resolve_commander_for_date(pool, &q.team_id, &q.date).await?;
    if let Some(ref c) = cid {
        if !target_ids.contains(c) {
            cid = None;
        }
    }

    let out: Vec<Value> = emp_rows
        .into_iter()
        .map(|r| {
            let eid: String = r.get(0);
            let ca: Option<DateTime<Utc>> = r.get(7);
            let st = status_map.get(&eid).cloned();
            let is_cmd = cid.as_deref() == Some(eid.as_str());
            json!({
                "id": eid,
                "no": r.get::<i32, _>(1),
                "nama": r.get::<String, _>(2),
                "nip": r.get::<Option<String>, _>(3),
                "pangkat": r.get::<Option<String>, _>(4),
                "jabatan": r.get::<Option<String>, _>(5),
                "status": st,
                "employee_status": r.get::<String, _>(6),
                "created_at": ca.map(|d| d.to_rfc3339()),
                "is_commander": is_cmd,
            })
        })
        .collect();

    if let Some(ref redis) = state.redis {
        let _ = redis
            .set_json_ex(&cache_key, &out, state.config.cache_ttl_roster)
            .await;
    }

    Ok(Json(out))
}

async fn batch_attendance(
    State(state): State<Appstate>,
    user: AuthUser,
    Json(body): Json<BatchAttendanceIn>,
) -> Result<Json<Value>, ApiError> {
    user.require_roles(&["admin", "operator"])?;

    if !STATUSES.contains(&body.status.as_str()) {
        return Err(ApiError::BadRequest("Status tidak valid".to_string()));
    }

    let team_map = resolve_teams_for_date(&state.pool, &body.date).await?;
    let mut count = 0usize;

    for eid in &body.employee_ids {
        let existing = query(
            "SELECT status, team_id FROM public.attendance WHERE employee_id = $1 AND date = $2 LIMIT 1;",
        )
        .bind(eid)
        .bind(&body.date)
        .fetch_optional(&state.pool)
        .await?;

        let old: Option<String> = existing.as_ref().map(|r| r.get(0));
        if old.as_deref() == Some(body.status.as_str()) {
            continue;
        }
        let existing_tid: Option<String> = existing.as_ref().and_then(|r| r.get(1));
        let effective_team_id = team_map.get(eid).cloned().or(existing_tid);

        if existing.is_some() {
            query(
                "UPDATE public.attendance
                 SET status = $1, team_id = $2, updated_at = NOW(), updated_by = $3
                 WHERE employee_id = $4 AND date = $5;",
            )
            .bind(&body.status)
            .bind(&effective_team_id)
            .bind(&user.email)
            .bind(eid)
            .bind(&body.date)
            .execute(&state.pool)
            .await?;
        } else {
            query(
                "INSERT INTO public.attendance (id, employee_id, date, status, team_id, created_at, updated_at, updated_by)
                 VALUES ($1, $2, $3, $4, $5, NOW(), NOW(), $6);",
            )
            .bind(Uuid::new_v4().to_string())
            .bind(eid)
            .bind(&body.date)
            .bind(&body.status)
            .bind(&effective_team_id)
            .bind(&user.email)
            .execute(&state.pool)
            .await?;
        }

        let emp_name: String = query("SELECT nama FROM public.employees WHERE id = $1 LIMIT 1;")
            .bind(eid)
            .fetch_optional(&state.pool)
            .await?
            .map(|r| r.get(0))
            .unwrap_or_else(|| eid.clone());

        write_audit(
            &state.pool,
            &user,
            "Mengubah absensi",
            Some(&emp_name),
            None,
            Some(&body.date),
            old.as_deref(),
            Some(&body.status),
        )
        .await;
        count += 1;
    }

    if count > 0 {
        state
            .invalidate_cache(&["dashboard", "recap", "calendar", "org"])
            .await;
    }

    Ok(Json(json!({ "updated": count })))
}

async fn attendance_day(
    State(state): State<Appstate>,
    Query(q): Query<DayQuery>,
    _user: AuthUser,
) -> Result<Json<Vec<Value>>, ApiError> {
    let rows = if let Some(ref tid) = q.team_id.filter(|s| !s.is_empty()) {
        query(
            "SELECT e.nama, e.nip, e.jabatan, t.name, a.status
             FROM public.attendance a
             LEFT JOIN public.employees e ON e.id = a.employee_id
             LEFT JOIN public.teams t ON t.id = a.team_id
             WHERE a.date = $1 AND a.team_id = $2;",
        )
        .bind(&q.date)
        .bind(tid)
        .fetch_all(&state.pool)
        .await?
    } else {
        query(
            "SELECT e.nama, e.nip, e.jabatan, t.name, a.status
             FROM public.attendance a
             LEFT JOIN public.employees e ON e.id = a.employee_id
             LEFT JOIN public.teams t ON t.id = a.team_id
             WHERE a.date = $1;",
        )
        .bind(&q.date)
        .fetch_all(&state.pool)
        .await?
    };

    let mut out: Vec<(String, String, Value)> = rows
        .into_iter()
        .map(|r| {
            let nama: Option<String> = r.get(0);
            let nip: Option<String> = r.get(1);
            let jabatan: Option<String> = r.get(2);
            let regu: Option<String> = r.get(3);
            let status: String = r.get(4);
            (
                regu.clone().unwrap_or_default(),
                nama.clone().unwrap_or_default(),
                json!({
                    "nama": nama,
                    "nip": nip,
                    "jabatan": jabatan,
                    "regu": regu,
                    "status": status,
                }),
            )
        })
        .collect();

    out.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    Ok(Json(out.into_iter().map(|(_, _, v)| v).collect()))
}

pub fn router() -> Router<Appstate> {
    Router::new()
        .route("/attendance/roster", get(attendance_roster))
        .route("/attendance/batch", post(batch_attendance))
        .route("/attendance/day", get(attendance_day))
}
