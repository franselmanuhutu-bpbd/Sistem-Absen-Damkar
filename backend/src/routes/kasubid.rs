use axum::extract::{Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

use crate::appstate::Appstate;
use crate::config::KASUBID_POSITIONS;
use crate::db::query;
use crate::error::ApiError;
use crate::models::{AuthUser, KasubidIn};
use crate::services::domain::{prev_day, resolve_kasubid_for_date, today_iso, write_audit};

#[derive(Deserialize)]
struct DateQuery {
    date: Option<String>,
}

#[derive(Deserialize)]
struct RosterDateQuery {
    date: String,
}

async fn kasubid_info(
    State(state): State<Appstate>,
    Query(q): Query<DateQuery>,
    _user: AuthUser,
) -> Result<Json<Vec<Value>>, ApiError> {
    let ref_date = q.date.filter(|d| !d.is_empty()).unwrap_or_else(today_iso);

    let emp_rows = query("SELECT id, nama, jabatan FROM public.employees;")
        .fetch_all(&state.pool)
        .await?;
    let emps: std::collections::HashMap<String, (String, Option<String>)> = emp_rows
        .into_iter()
        .map(|r| (r.get(0), (r.get(1), r.get(2))))
        .collect();

    let mut out = Vec::new();
    for (pid, label) in KASUBID_POSITIONS {
        let eid = resolve_kasubid_for_date(&state.pool, pid, &ref_date).await?;
        let hist_rows = query(
            "SELECT id, position_id, employee_id, start_date, end_date, created_at, updated_at
             FROM public.sub_unit_assignments
             WHERE position_id = $1
             ORDER BY start_date DESC
             LIMIT 500;",
        )
        .bind(pid)
        .fetch_all(&state.pool)
        .await?;

        let history: Vec<Value> = hist_rows
            .into_iter()
            .map(|r| {
                let emp_id: String = r.get(2);
                let ca: Option<DateTime<Utc>> = r.get(5);
                let ua: Option<DateTime<Utc>> = r.get(6);
                let nama = emps.get(&emp_id).map(|(n, _)| n.clone());
                json!({
                    "id": r.get::<String, _>(0),
                    "position_id": r.get::<String, _>(1),
                    "employee_id": emp_id,
                    "start_date": r.get::<String, _>(3),
                    "end_date": r.get::<Option<String>, _>(4),
                    "created_at": ca.map(|d| d.to_rfc3339()),
                    "updated_at": ua.map(|d| d.to_rfc3339()),
                    "nama": nama,
                })
            })
            .collect();

        let emp_info = eid.as_ref().and_then(|id| emps.get(id));
        out.push(json!({
            "position_id": pid,
            "label": label,
            "employee_id": eid,
            "nama": emp_info.map(|(n, _)| n.as_str()),
            "jabatan": emp_info.and_then(|(_, j)| j.as_deref()),
            "status": if eid.is_some() { "Aktif" } else { "Kosong" },
            "history": history,
        }));
    }

    Ok(Json(out))
}

async fn set_kasubid(
    State(state): State<Appstate>,
    user: AuthUser,
    Json(body): Json<KasubidIn>,
) -> Result<Json<Value>, ApiError> {
    user.require_roles(&["admin"])?;
    if !matches!(body.position_id.as_str(), "KASUBID1" | "KASUBID2") {
        return Err(ApiError::BadRequest("Posisi tidak valid".to_string()));
    }
    let employee_id = body
        .employee_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::NotFound("Pegawai tidak ditemukan".to_string()))?;

    let emp_row = query("SELECT nama FROM public.employees WHERE id = $1 LIMIT 1;")
        .bind(employee_id)
        .fetch_optional(&state.pool)
        .await?;
    let Some(er) = emp_row else {
        return Err(ApiError::NotFound("Pegawai tidak ditemukan".to_string()));
    };
    let emp_nama: String = er.get(0);

    let other = if body.position_id == "KASUBID1" {
        "KASUBID2"
    } else {
        "KASUBID1"
    };
    let other_eid = resolve_kasubid_for_date(&state.pool, other, &body.start_date).await?;
    if other_eid.as_deref() == Some(employee_id) {
        return Err(ApiError::BadRequest(
            "Kasubid 1 dan Kasubid 2 tidak boleh orang yang sama pada periode yang sama."
                .to_string(),
        ));
    }

    let p_day = prev_day(&body.start_date)?;
    let active_subs = query(
        "SELECT id, start_date
         FROM public.sub_unit_assignments
         WHERE position_id = $1 AND end_date IS NULL;",
    )
    .bind(&body.position_id)
    .fetch_all(&state.pool)
    .await?;

    for r in active_subs {
        let aid: String = r.get(0);
        let sd: String = r.get(1);
        if sd < body.start_date {
            query("UPDATE public.sub_unit_assignments SET end_date = $1, updated_at = NOW() WHERE id = $2;")
                .bind(&p_day)
                .bind(&aid)
                .execute(&state.pool)
                .await?;
        }
    }

    let id = Uuid::new_v4().to_string();
    let now = Utc::now();
    query(
        "INSERT INTO public.sub_unit_assignments (id, position_id, employee_id, start_date, end_date, created_at, updated_at)
         VALUES ($1, $2, $3, $4, NULL, $5, $5);",
    )
    .bind(&id)
    .bind(&body.position_id)
    .bind(employee_id)
    .bind(&body.start_date)
    .bind(now)
    .execute(&state.pool)
    .await?;

    let active_team_assigns = query(
        "SELECT id, start_date, end_date FROM public.team_assignments WHERE employee_id = $1;",
    )
    .bind(employee_id)
    .fetch_all(&state.pool)
    .await?;
    for r in active_team_assigns {
        let ta_id: String = r.get(0);
        let ta_start: String = r.get(1);
        let ta_end: Option<String> = r.get(2);
        if ta_end.as_ref().is_none_or(|e| e >= &body.start_date) {
            if ta_start < body.start_date {
                query("UPDATE public.team_assignments SET end_date = $1, updated_at = NOW() WHERE id = $2;")
                    .bind(&p_day)
                    .bind(&ta_id)
                    .execute(&state.pool)
                    .await?;
            } else {
                query("DELETE FROM public.team_assignments WHERE id = $1;")
                    .bind(&ta_id)
                    .execute(&state.pool)
                    .await?;
            }
        }
    }

    let label = KASUBID_POSITIONS
        .iter()
        .find(|(k, _)| *k == body.position_id)
        .map(|(_, l)| *l)
        .unwrap_or("Kasubid");
    let prev_eid = resolve_kasubid_for_date(&state.pool, &body.position_id, &p_day).await?;
    let prev_nama = if let Some(peid) = prev_eid {
        query("SELECT nama FROM public.employees WHERE id = $1 LIMIT 1;")
            .bind(&peid)
            .fetch_optional(&state.pool)
            .await?
            .map(|r| r.get::<String, _>(0))
            .unwrap_or_else(|| "Kosong".to_string())
    } else {
        "Kosong".to_string()
    };

    let action = format!("Pergantian pejabat {label}");
    let detail = format!("{prev_nama} \u{2192} {emp_nama} (mulai {})", body.start_date);
    write_audit(
        &state.pool,
        &user,
        &action,
        Some(&emp_nama),
        Some(&detail),
        None,
        None,
        None,
    )
    .await;
    state.invalidate_cache(&["dashboard", "recap", "org"]).await;

    Ok(Json(json!({
        "id": id,
        "position_id": body.position_id,
        "employee_id": employee_id,
        "start_date": body.start_date,
        "end_date": Value::Null,
        "created_at": now.to_rfc3339(),
        "updated_at": now.to_rfc3339(),
    })))
}

async fn vacate_kasubid(
    State(state): State<Appstate>,
    user: AuthUser,
    Json(body): Json<KasubidIn>,
) -> Result<Json<Value>, ApiError> {
    user.require_roles(&["admin"])?;
    if !matches!(body.position_id.as_str(), "KASUBID1" | "KASUBID2") {
        return Err(ApiError::BadRequest("Posisi tidak valid".to_string()));
    }

    let p_day = prev_day(&body.start_date)?;
    let prev_eid =
        resolve_kasubid_for_date(&state.pool, &body.position_id, &body.start_date).await?;

    let active_subs = query(
        "SELECT id, start_date
         FROM public.sub_unit_assignments
         WHERE position_id = $1 AND end_date IS NULL;",
    )
    .bind(&body.position_id)
    .fetch_all(&state.pool)
    .await?;

    let mut closed = 0usize;
    for r in active_subs {
        let aid: String = r.get(0);
        let sd: String = r.get(1);
        if sd <= body.start_date {
            query("UPDATE public.sub_unit_assignments SET end_date = $1, updated_at = NOW() WHERE id = $2;")
                .bind(&p_day)
                .bind(&aid)
                .execute(&state.pool)
                .await?;
            closed += 1;
        }
    }

    if closed == 0 {
        return Err(ApiError::BadRequest(
            "Tidak ada pejabat aktif untuk dikosongkan pada tanggal ini.".to_string(),
        ));
    }

    let label = KASUBID_POSITIONS
        .iter()
        .find(|(k, _)| *k == body.position_id)
        .map(|(_, l)| *l)
        .unwrap_or("Kasubid");
    let prev_nama = if let Some(peid) = prev_eid {
        query("SELECT nama FROM public.employees WHERE id = $1 LIMIT 1;")
            .bind(&peid)
            .fetch_optional(&state.pool)
            .await?
            .map(|r| r.get::<String, _>(0))
    } else {
        None
    };

    let action = format!("Mengosongkan posisi {label}");
    let detail = format!("Posisi dikosongkan mulai {}", body.start_date);
    write_audit(
        &state.pool,
        &user,
        &action,
        prev_nama.as_deref(),
        Some(&detail),
        None,
        None,
        None,
    )
    .await;
    state.invalidate_cache(&["dashboard", "recap", "org"]).await;

    Ok(Json(json!({ "ok": true })))
}

async fn kasubid_roster(
    State(state): State<Appstate>,
    Query(q): Query<RosterDateQuery>,
    _user: AuthUser,
) -> Result<Json<Vec<Value>>, ApiError> {
    let mut out = Vec::new();
    for (pid, label) in KASUBID_POSITIONS {
        let Some(eid) = resolve_kasubid_for_date(&state.pool, pid, &q.date).await? else {
            continue;
        };
        let emp_row = query(
            "SELECT id, no, nama, nip, pangkat, jabatan, status, created_at
             FROM public.employees WHERE id = $1 LIMIT 1;",
        )
        .bind(&eid)
        .fetch_optional(&state.pool)
        .await?;
        let Some(er) = emp_row else {
            continue;
        };
        let att_status: Option<String> = query(
            "SELECT status FROM public.attendance WHERE employee_id = $1 AND date = $2 LIMIT 1;",
        )
        .bind(&eid)
        .bind(&q.date)
        .fetch_optional(&state.pool)
        .await?
        .map(|r| r.get(0));
        let ca: Option<DateTime<Utc>> = er.get(7);

        out.push(json!({
            "id": er.get::<String, _>(0),
            "no": er.get::<i32, _>(1),
            "nama": er.get::<String, _>(2),
            "nip": er.get::<Option<String>, _>(3),
            "pangkat": er.get::<Option<String>, _>(4),
            "jabatan": er.get::<Option<String>, _>(5),
            "employee_status": er.get::<String, _>(6),
            "created_at": ca.map(|d| d.to_rfc3339()),
            "position_id": pid,
            "position_label": label,
            "status": att_status,
        }));
    }

    Ok(Json(out))
}

pub fn router() -> Router<Appstate> {
    Router::new()
        .route("/kasubid", get(kasubid_info).post(set_kasubid))
        .route("/kasubid/vacate", post(vacate_kasubid))
        .route("/kasubid/roster", get(kasubid_roster))
}
