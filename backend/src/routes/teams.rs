use std::collections::{HashMap, HashSet};

use axum::extract::{Path, Query, State};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

use crate::appstate::Appstate;
use crate::db::query;
use crate::error::ApiError;
use crate::models::{AuthUser, CommanderInRaw, TeamRenameIn};
use crate::services::domain::{
    get_active_kasubid_ids, next_day, prev_day, resolve_commander_for_date,
    resolve_teams_for_date, today_iso, write_audit,
};

#[derive(Deserialize)]
struct DateQuery {
    date: Option<String>,
}

async fn list_teams(
    State(state): State<Appstate>,
    _user: AuthUser,
) -> Result<Json<Vec<Value>>, ApiError> {
    let rows = query("SELECT id, name, code, \"order\" FROM public.teams ORDER BY \"order\" ASC LIMIT 100;")
        .fetch_all(&state.pool)
        .await?;

    let out = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get::<String, _>(0),
                "name": r.get::<String, _>(1),
                "code": r.get::<String, _>(2),
                "order": r.get::<i32, _>(3),
            })
        })
        .collect();

    Ok(Json(out))
}

async fn rename_team(
    State(state): State<Appstate>,
    Path(team_id): Path<String>,
    user: AuthUser,
    Json(body): Json<TeamRenameIn>,
) -> Result<Json<Value>, ApiError> {
    user.require_roles(&["admin"])?;

    let row = query("SELECT name FROM public.teams WHERE id = $1 LIMIT 1;")
        .bind(&team_id)
        .fetch_optional(&state.pool)
        .await?;
    let Some(r) = row else {
        return Err(ApiError::NotFound("Regu tidak ditemukan".to_string()));
    };
    let old: String = r.get(0);

    query("UPDATE public.teams SET name = $1 WHERE id = $2;")
        .bind(&body.name)
        .bind(&team_id)
        .execute(&state.pool)
        .await?;

    let detail = format!("{old} \u{2192} {}", body.name);
    write_audit(
        &state.pool,
        &user,
        "Rename regu",
        None,
        Some(&detail),
        None,
        None,
        None,
    )
    .await;
    state.invalidate_cache(&["dashboard", "recap", "org"]).await;

    Ok(Json(json!({ "ok": true })))
}

async fn team_members(
    State(state): State<Appstate>,
    Path(team_id): Path<String>,
    Query(q): Query<DateQuery>,
    _user: AuthUser,
) -> Result<Json<Vec<Value>>, ApiError> {
    let ref_date = q.date.filter(|d| !d.is_empty()).unwrap_or_else(today_iso);
    let team_map = resolve_teams_for_date(&state.pool, &ref_date).await?;
    let ids: Vec<String> = team_map
        .into_iter()
        .filter(|(_, tid)| tid == &team_id)
        .map(|(eid, _)| eid)
        .collect();

    if ids.is_empty() {
        return Ok(Json(Vec::new()));
    }

    let rows = query(
        "SELECT id, no, nama, nip, pangkat, jabatan, status, created_at
         FROM public.employees
         WHERE id = ANY($1) AND status = 'ACTIVE'
         ORDER BY no ASC;",
    )
    .bind(&ids)
    .fetch_all(&state.pool)
    .await?;

    let out = rows
        .into_iter()
        .map(|r| {
            let ca: Option<DateTime<Utc>> = r.get(7);
            json!({
                "id": r.get::<String, _>(0),
                "no": r.get::<i32, _>(1),
                "nama": r.get::<String, _>(2),
                "nip": r.get::<Option<String>, _>(3),
                "pangkat": r.get::<Option<String>, _>(4),
                "jabatan": r.get::<Option<String>, _>(5),
                "status": r.get::<String, _>(6),
                "created_at": ca.map(|d| d.to_rfc3339()),
            })
        })
        .collect();

    Ok(Json(out))
}

async fn commander_history(
    State(state): State<Appstate>,
    Path(team_id): Path<String>,
    _user: AuthUser,
) -> Result<Json<Vec<Value>>, ApiError> {
    let rows = query(
        "SELECT tc.id, tc.team_id, tc.employee_id, tc.start_date, tc.end_date, tc.created_at, tc.updated_at, e.nama
         FROM public.team_commanders tc
         LEFT JOIN public.employees e ON e.id = tc.employee_id
         WHERE tc.team_id = $1
         ORDER BY tc.start_date DESC
         LIMIT 500;",
    )
    .bind(&team_id)
    .fetch_all(&state.pool)
    .await?;

    let out = rows
        .into_iter()
        .map(|r| {
            let ca: Option<DateTime<Utc>> = r.get(5);
            let ua: Option<DateTime<Utc>> = r.get(6);
            json!({
                "id": r.get::<String, _>(0),
                "team_id": r.get::<String, _>(1),
                "employee_id": r.get::<String, _>(2),
                "start_date": r.get::<String, _>(3),
                "end_date": r.get::<Option<String>, _>(4),
                "created_at": ca.map(|d| d.to_rfc3339()),
                "updated_at": ua.map(|d| d.to_rfc3339()),
                "nama": r.get::<Option<String>, _>(7),
            })
        })
        .collect();

    Ok(Json(out))
}

async fn set_commander(
    State(state): State<Appstate>,
    user: AuthUser,
    Json(body): Json<CommanderInRaw>,
) -> Result<Json<Value>, ApiError> {
    user.require_roles(&["admin", "operator"])?;

    let emp_row = query("SELECT nama FROM public.employees WHERE id = $1 LIMIT 1;")
        .bind(&body.employee_id)
        .fetch_optional(&state.pool)
        .await?;
    let team_row = query("SELECT name FROM public.teams WHERE id = $1 LIMIT 1;")
        .bind(&body.team_id)
        .fetch_optional(&state.pool)
        .await?;

    let (Some(er), Some(tr)) = (emp_row, team_row) else {
        return Err(ApiError::NotFound(
            "Pegawai / Regu tidak ditemukan".to_string(),
        ));
    };
    let emp_nama: String = er.get(0);
    let team_name: String = tr.get(0);

    let prev_d = prev_day(&body.start_date)?;
    let existing = query(
        "SELECT id, employee_id, start_date, end_date
         FROM public.team_commanders
         WHERE team_id = $1;",
    )
    .bind(&body.team_id)
    .fetch_all(&state.pool)
    .await?;

    let emp_names: HashMap<String, String> = query("SELECT id, nama FROM public.employees;")
        .fetch_all(&state.pool)
        .await?
        .into_iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();

    struct ExistingCmd {
        id: String,
        employee_id: String,
        start_date: String,
        end_date: Option<String>,
    }
    let existing_items: Vec<ExistingCmd> = existing
        .into_iter()
        .map(|r| ExistingCmd {
            id: r.get(0),
            employee_id: r.get(1),
            start_date: r.get(2),
            end_date: r.get(3),
        })
        .collect();

    let mut conflicts = Vec::new();
    let mut conflict_ids = Vec::new();

    for a in &existing_items {
        let nama = emp_names
            .get(&a.employee_id)
            .cloned()
            .unwrap_or_else(|| "\u{2014}".to_string());
        if let Some(ref end) = a.end_date {
            if end < &a.start_date {
                conflict_ids.push(a.id.clone());
                conflicts.push(json!({
                    "id": a.id,
                    "employee_id": a.employee_id,
                    "nama": nama,
                    "start_date": a.start_date,
                    "end_date": a.end_date,
                    "reason": "Data periode komandan tidak valid (tanggal selesai < tanggal mulai)",
                }));
                continue;
            }
        }
        if a.start_date >= body.start_date {
            conflict_ids.push(a.id.clone());
            conflicts.push(json!({
                "id": a.id,
                "employee_id": a.employee_id,
                "nama": nama,
                "start_date": a.start_date,
                "end_date": a.end_date,
                "reason": "Komandan tercatat pada atau setelah tanggal mulai baru",
            }));
            continue;
        }
        if a.start_date < body.start_date {
            if let Some(ref end) = a.end_date {
                if end > &prev_d {
                    conflict_ids.push(a.id.clone());
                    conflicts.push(json!({
                        "id": a.id,
                        "employee_id": a.employee_id,
                        "nama": nama,
                        "start_date": a.start_date,
                        "end_date": a.end_date,
                        "reason": "Periode komandan sebelumnya melampaui tanggal mulai baru",
                    }));
                }
            }
        }
    }

    if !conflicts.is_empty() && !body.override_flag.unwrap_or(false) {
        return Err(ApiError::Conflict(json!({
            "message": "Periode komandan bertabrakan dengan data sebelumnya.",
            "conflicts": conflicts,
        })));
    }

    for cid in &conflict_ids {
        query("DELETE FROM public.team_commanders WHERE id = $1;")
            .bind(cid)
            .execute(&state.pool)
            .await?;
    }

    for a in &existing_items {
        if !conflict_ids.contains(&a.id) && a.start_date < body.start_date {
            let needs_close = a
                .end_date
                .as_ref()
                .is_none_or(|end| end > &prev_d);
            if needs_close {
                query("UPDATE public.team_commanders SET end_date = $1, updated_at = NOW() WHERE id = $2;")
                    .bind(&prev_d)
                    .bind(&a.id)
                    .execute(&state.pool)
                    .await?;
            }
        }
    }

    let id = Uuid::new_v4().to_string();
    let now = Utc::now();
    query(
        "INSERT INTO public.team_commanders (id, team_id, employee_id, start_date, end_date, created_at, updated_at)
         VALUES ($1, $2, $3, $4, NULL, $5, $5);",
    )
    .bind(&id)
    .bind(&body.team_id)
    .bind(&body.employee_id)
    .bind(&body.start_date)
    .bind(now)
    .execute(&state.pool)
    .await?;

    let mut detail = format!("{team_name} mulai {}", body.start_date);
    if !conflicts.is_empty() {
        detail.push_str(" (Timpa riwayat bertabrakan)");
    }
    write_audit(
        &state.pool,
        &user,
        "Menetapkan Komandan Regu",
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
        "team_id": body.team_id,
        "employee_id": body.employee_id,
        "start_date": body.start_date,
        "end_date": Value::Null,
        "created_at": now.to_rfc3339(),
        "updated_at": now.to_rfc3339(),
    })))
}

async fn delete_commander(
    State(state): State<Appstate>,
    Path(cmd_id): Path<String>,
    user: AuthUser,
) -> Result<Json<Value>, ApiError> {
    user.require_roles(&["admin"])?;

    let row = query("SELECT start_date FROM public.team_commanders WHERE id = $1 LIMIT 1;")
        .bind(&cmd_id)
        .fetch_optional(&state.pool)
        .await?;
    let Some(r) = row else {
        return Err(ApiError::NotFound(
            "Data komandan tidak ditemukan".to_string(),
        ));
    };
    let start_date: String = r.get(0);

    query("DELETE FROM public.team_commanders WHERE id = $1;")
        .bind(&cmd_id)
        .execute(&state.pool)
        .await?;

    let detail = format!("ID {cmd_id} (mulai {start_date})");
    write_audit(
        &state.pool,
        &user,
        "Menghapus Riwayat Komandan",
        None,
        Some(&detail),
        None,
        None,
        None,
    )
    .await;
    state.invalidate_cache(&["dashboard", "recap", "org"]).await;

    Ok(Json(json!({ "ok": true })))
}

async fn team_detail(
    State(state): State<Appstate>,
    Path(team_id): Path<String>,
    Query(q): Query<DateQuery>,
    _user: AuthUser,
) -> Result<Json<Value>, ApiError> {
    let ref_date = q.date.filter(|d| !d.is_empty()).unwrap_or_else(today_iso);

    let team_row = query("SELECT id, name, code, \"order\" FROM public.teams WHERE id = $1 LIMIT 1;")
        .bind(&team_id)
        .fetch_optional(&state.pool)
        .await?;
    let Some(tr) = team_row else {
        return Err(ApiError::NotFound("Regu tidak ditemukan".to_string()));
    };
    let team_json = json!({
        "id": tr.get::<String, _>(0),
        "name": tr.get::<String, _>(1),
        "code": tr.get::<String, _>(2),
        "order": tr.get::<i32, _>(3),
    });

    let team_map = resolve_teams_for_date(&state.pool, &ref_date).await?;
    let att_rows = query(
        "SELECT employee_id FROM public.attendance WHERE date = $1 AND team_id = $2;",
    )
    .bind(&ref_date)
    .bind(&team_id)
    .fetch_all(&state.pool)
    .await?;

    let att_eids: HashSet<String> = att_rows.into_iter().map(|r| r.get(0)).collect();
    let assigned_eids: HashSet<String> = team_map
        .into_iter()
        .filter(|(_, tid)| tid == &team_id)
        .map(|(eid, _)| eid)
        .collect();

    let raw_ids = if !assigned_eids.is_empty() {
        assigned_eids
    } else if !att_eids.is_empty() {
        att_eids
    } else {
        HashSet::new()
    };

    let kasubids = get_active_kasubid_ids(&state.pool, &ref_date).await?;
    let target_ids: HashSet<String> = raw_ids
        .into_iter()
        .filter(|eid| !kasubids.contains(eid))
        .collect();

    let mut cid = resolve_commander_for_date(&state.pool, &team_id, &ref_date).await?;
    if let Some(ref c) = cid {
        if !target_ids.contains(c) {
            cid = None;
        }
    }

    let ids_vec: Vec<String> = target_ids.iter().cloned().collect();
    let mut members = Vec::new();
    if !ids_vec.is_empty() {
        let emp_rows = query(
            "SELECT id, no, nama, nip, pangkat, jabatan, status, created_at
             FROM public.employees
             WHERE id = ANY($1) AND status = 'ACTIVE'
             ORDER BY no ASC
             LIMIT 5000;",
        )
        .bind(&ids_vec)
        .fetch_all(&state.pool)
        .await?;

        for r in emp_rows {
            let eid: String = r.get(0);
            let ca: Option<DateTime<Utc>> = r.get(7);
            let is_cmd = cid.as_deref() == Some(eid.as_str());
            members.push(json!({
                "id": eid,
                "no": r.get::<i32, _>(1),
                "nama": r.get::<String, _>(2),
                "nip": r.get::<Option<String>, _>(3),
                "pangkat": r.get::<Option<String>, _>(4),
                "jabatan": r.get::<Option<String>, _>(5),
                "status": r.get::<String, _>(6),
                "created_at": ca.map(|d| d.to_rfc3339()),
                "is_commander": is_cmd,
            }));
        }
    }

    let cname: Option<String> = if let Some(ref c) = cid {
        query("SELECT nama FROM public.employees WHERE id = $1 LIMIT 1;")
            .bind(c)
            .fetch_optional(&state.pool)
            .await?
            .map(|r| r.get(0))
    } else {
        None
    };

    Ok(Json(json!({
        "team": team_json,
        "commander": {
            "employee_id": cid,
            "nama": cname,
        },
        "members": members,
        "date": ref_date,
    })))
}

async fn team_history(
    State(state): State<Appstate>,
    Path(team_id): Path<String>,
    _user: AuthUser,
) -> Result<Json<Vec<Value>>, ApiError> {
    let assigns = query(
        "SELECT ta.start_date, ta.end_date, COALESCE(e.nama, '-')
         FROM public.team_assignments ta
         LEFT JOIN public.employees e ON e.id = ta.employee_id
         WHERE ta.team_id = $1
         LIMIT 5000;",
    )
    .bind(&team_id)
    .fetch_all(&state.pool)
    .await?;

    let mut events: Vec<(String, Value)> = Vec::new();
    for r in assigns {
        let sd: String = r.get(0);
        let ed: Option<String> = r.get(1);
        let nm: String = r.get(2);
        events.push((
            sd.clone(),
            json!({
                "date": sd,
                "nama": nm,
                "aksi": "Masuk",
                "keterangan": "Penempatan / rolling masuk",
            }),
        ));
        if let Some(end_str) = ed {
            if let Ok(nxt) = next_day(&end_str) {
                events.push((
                    nxt.clone(),
                    json!({
                        "date": nxt,
                        "nama": nm,
                        "aksi": "Keluar",
                        "keterangan": "Rolling keluar",
                    }),
                ));
            }
        }
    }

    events.sort_by(|a, b| b.0.cmp(&a.0));
    Ok(Json(events.into_iter().map(|(_, v)| v).collect()))
}

pub fn router() -> Router<Appstate> {
    Router::new()
        .route("/teams", get(list_teams))
        .route("/teams/{team_id}/rename", put(rename_team))
        .route("/teams/{team_id}/members", get(team_members))
        .route("/teams/{team_id}/commanders", get(commander_history))
        .route("/teams/{team_id}/detail", get(team_detail))
        .route("/teams/{team_id}/history", get(team_history))
        .route("/commanders", post(set_commander))
        .route("/commanders/{cmd_id}", delete(delete_commander))
}
