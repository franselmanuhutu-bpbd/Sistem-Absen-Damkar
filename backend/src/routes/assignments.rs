use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::appstate::Appstate;
use crate::db::query;
use crate::error::ApiError;
use crate::models::{AssignmentIn, AuthUser, BatchAssignmentIn, ResetAssignmentsIn};
use crate::services::domain::{
    get_kasubid_ids_for_period, next_day, prev_day, today_iso, write_audit,
};

#[derive(Deserialize)]
struct ResetQuery {
    team_id: Option<String>,
}

async fn remove_kasubid_overlap(
    pool: &PgPool,
    employee_id: &str,
    start_date: &str,
    end_date: Option<&str>,
) -> Result<(), ApiError> {
    let period_end = end_date.unwrap_or("9999-12-31");
    let rows = query(
        "SELECT id, position_id, start_date, end_date
         FROM public.sub_unit_assignments
         WHERE employee_id = $1 AND start_date <= $2;",
    )
    .bind(employee_id)
    .bind(period_end)
    .fetch_all(pool)
    .await?;

    for r in rows {
        let aid: String = r.get(0);
        let pos_id: String = r.get(1);
        let a_start: String = r.get(2);
        let a_end_opt: Option<String> = r.get(3);
        let a_end = a_end_opt.as_deref().unwrap_or("9999-12-31");
        if a_end < start_date {
            continue;
        }

        if start_date <= a_start.as_str() && period_end >= a_end {
            query("DELETE FROM public.sub_unit_assignments WHERE id = $1;")
                .bind(&aid)
                .execute(pool)
                .await?;
        } else if a_start.as_str() < start_date && a_end > period_end {
            let p_day = prev_day(start_date)?;
            let n_day = next_day(period_end)?;
            query("UPDATE public.sub_unit_assignments SET end_date = $1, updated_at = NOW() WHERE id = $2;")
                .bind(&p_day)
                .bind(&aid)
                .execute(pool)
                .await?;
            query(
                "INSERT INTO public.sub_unit_assignments (id, position_id, employee_id, start_date, end_date, created_at, updated_at)
                 VALUES ($1, $2, $3, $4, $5, NOW(), NOW());",
            )
            .bind(Uuid::new_v4().to_string())
            .bind(&pos_id)
            .bind(employee_id)
            .bind(&n_day)
            .bind(&a_end_opt)
            .execute(pool)
            .await?;
        } else if a_start.as_str() < start_date {
            let p_day = prev_day(start_date)?;
            query("UPDATE public.sub_unit_assignments SET end_date = $1, updated_at = NOW() WHERE id = $2;")
                .bind(&p_day)
                .bind(&aid)
                .execute(pool)
                .await?;
        } else {
            let n_day = next_day(period_end)?;
            query("UPDATE public.sub_unit_assignments SET start_date = $1, updated_at = NOW() WHERE id = $2;")
                .bind(&n_day)
                .bind(&aid)
                .execute(pool)
                .await?;
        }
    }

    Ok(())
}

async fn apply_interval_assignment(
    pool: &PgPool,
    employee_id: &str,
    team_id: &str,
    start_date: &str,
    end_date: Option<&str>,
) -> Result<Value, ApiError> {
    let new_start = start_date;
    let new_end_cap = end_date.unwrap_or("9999-12-31");

    let existing = query(
        "SELECT id, team_id, start_date, end_date
         FROM public.team_assignments
         WHERE employee_id = $1;",
    )
    .bind(employee_id)
    .fetch_all(pool)
    .await?;

    for r in existing {
        let aid: String = r.get(0);
        let old_tid: String = r.get(1);
        let a_start: String = r.get(2);
        let a_end_opt: Option<String> = r.get(3);
        let a_end = a_end_opt.as_deref().unwrap_or("9999-12-31");

        if !(a_start.as_str() <= new_end_cap && a_end >= new_start) {
            continue;
        }

        if new_start <= a_start.as_str() && new_end_cap >= a_end {
            query("DELETE FROM public.team_assignments WHERE id = $1;")
                .bind(&aid)
                .execute(pool)
                .await?;
        } else if a_start.as_str() < new_start && a_end > new_end_cap {
            let p_day = prev_day(new_start)?;
            let n_day = next_day(new_end_cap)?;
            query("UPDATE public.team_assignments SET end_date = $1, updated_at = NOW() WHERE id = $2;")
                .bind(&p_day)
                .bind(&aid)
                .execute(pool)
                .await?;
            query(
                "INSERT INTO public.team_assignments (id, employee_id, team_id, start_date, end_date, created_at, updated_at)
                 VALUES ($1, $2, $3, $4, $5, NOW(), NOW());",
            )
            .bind(Uuid::new_v4().to_string())
            .bind(employee_id)
            .bind(&old_tid)
            .bind(&n_day)
            .bind(&a_end_opt)
            .execute(pool)
            .await?;
        } else if a_start.as_str() < new_start && new_start <= a_end && a_end <= new_end_cap {
            let p_day = prev_day(new_start)?;
            query("UPDATE public.team_assignments SET end_date = $1, updated_at = NOW() WHERE id = $2;")
                .bind(&p_day)
                .bind(&aid)
                .execute(pool)
                .await?;
        } else if new_start <= a_start.as_str() && a_start.as_str() <= new_end_cap && new_end_cap < a_end {
            let n_day = next_day(new_end_cap)?;
            query("UPDATE public.team_assignments SET start_date = $1, updated_at = NOW() WHERE id = $2;")
                .bind(&n_day)
                .bind(&aid)
                .execute(pool)
                .await?;
        }
    }

    let id = Uuid::new_v4().to_string();
    let now = Utc::now();
    query(
        "INSERT INTO public.team_assignments (id, employee_id, team_id, start_date, end_date, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $6);",
    )
    .bind(&id)
    .bind(employee_id)
    .bind(team_id)
    .bind(start_date)
    .bind(end_date)
    .bind(now)
    .execute(pool)
    .await?;

    let _ = if let Some(ed) = end_date {
        query(
            "UPDATE public.attendance SET team_id = $1, updated_at = NOW()
             WHERE employee_id = $2 AND date >= $3 AND date <= $4;",
        )
        .bind(team_id)
        .bind(employee_id)
        .bind(new_start)
        .bind(ed)
        .execute(pool)
        .await
    } else {
        query(
            "UPDATE public.attendance SET team_id = $1, updated_at = NOW()
             WHERE employee_id = $2 AND date >= $3;",
        )
        .bind(team_id)
        .bind(employee_id)
        .bind(new_start)
        .execute(pool)
        .await
    };

    Ok(json!({
        "id": id,
        "employee_id": employee_id,
        "team_id": team_id,
        "start_date": start_date,
        "end_date": end_date,
        "created_at": now.to_rfc3339(),
        "updated_at": now.to_rfc3339(),
    }))
}

async fn slice_out_interval_for_assignments(
    pool: &PgPool,
    start_date: &str,
    end_date: &str,
    team_id: Option<&str>,
) -> Result<usize, ApiError> {
    let rows = if let Some(tid) = team_id {
        query(
            "SELECT id, employee_id, team_id, start_date, end_date
             FROM public.team_assignments
             WHERE start_date <= $1 AND team_id = $2;",
        )
        .bind(end_date)
        .bind(tid)
        .fetch_all(pool)
        .await?
    } else {
        query(
            "SELECT id, employee_id, team_id, start_date, end_date
             FROM public.team_assignments
             WHERE start_date <= $1;",
        )
        .bind(end_date)
        .fetch_all(pool)
        .await?
    };

    let mut affected = 0usize;
    for r in rows {
        let aid: String = r.get(0);
        let eid: String = r.get(1);
        let tid: String = r.get(2);
        let a_start: String = r.get(3);
        let a_end_opt: Option<String> = r.get(4);
        let a_end = a_end_opt.as_deref().unwrap_or("9999-12-31");

        if !(a_start.as_str() <= end_date && a_end >= start_date) {
            continue;
        }
        affected += 1;

        if start_date <= a_start.as_str() && end_date >= a_end {
            query("DELETE FROM public.team_assignments WHERE id = $1;")
                .bind(&aid)
                .execute(pool)
                .await?;
        } else if a_start.as_str() < start_date && a_end > end_date {
            let p_day = prev_day(start_date)?;
            let n_day = next_day(end_date)?;
            query("UPDATE public.team_assignments SET end_date = $1, updated_at = NOW() WHERE id = $2;")
                .bind(&p_day)
                .bind(&aid)
                .execute(pool)
                .await?;
            query(
                "INSERT INTO public.team_assignments (id, employee_id, team_id, start_date, end_date, created_at, updated_at)
                 VALUES ($1, $2, $3, $4, $5, NOW(), NOW());",
            )
            .bind(Uuid::new_v4().to_string())
            .bind(&eid)
            .bind(&tid)
            .bind(&n_day)
            .bind(&a_end_opt)
            .execute(pool)
            .await?;
        } else if a_start.as_str() < start_date && start_date <= a_end && a_end <= end_date {
            let p_day = prev_day(start_date)?;
            query("UPDATE public.team_assignments SET end_date = $1, updated_at = NOW() WHERE id = $2;")
                .bind(&p_day)
                .bind(&aid)
                .execute(pool)
                .await?;
        } else if start_date <= a_start.as_str() && a_start.as_str() <= end_date && end_date < a_end {
            let n_day = next_day(end_date)?;
            query("UPDATE public.team_assignments SET start_date = $1, updated_at = NOW() WHERE id = $2;")
                .bind(&n_day)
                .bind(&aid)
                .execute(pool)
                .await?;
        }
    }

    Ok(affected)
}

async fn list_assignments(
    State(state): State<Appstate>,
    _user: AuthUser,
) -> Result<Json<Vec<Value>>, ApiError> {
    let rows = query(
        "SELECT id, employee_id, team_id, start_date, end_date, created_at, updated_at
         FROM public.team_assignments
         ORDER BY start_date DESC
         LIMIT 5000;",
    )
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
            })
        })
        .collect();

    Ok(Json(out))
}

async fn create_assignment(
    State(state): State<Appstate>,
    user: AuthUser,
    Json(body): Json<AssignmentIn>,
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

    let kasubids =
        get_kasubid_ids_for_period(&state.pool, &body.start_date, body.end_date.as_deref()).await?;
    if kasubids.contains(&body.employee_id) && !body.force_kasubid.unwrap_or(false) {
        return Err(ApiError::conflict_msg(format!(
            "Pegawai {emp_nama} adalah Kasubid pada periode tersebut."
        )));
    }
    if kasubids.contains(&body.employee_id) {
        remove_kasubid_overlap(
            &state.pool,
            &body.employee_id,
            &body.start_date,
            body.end_date.as_deref(),
        )
        .await?;
    }

    let doc = apply_interval_assignment(
        &state.pool,
        &body.employee_id,
        &body.team_id,
        &body.start_date,
        body.end_date.as_deref(),
    )
    .await?;

    let periode_label = match &body.end_date {
        Some(ed) => format!("mulai {} s/d {ed}", body.start_date),
        None => format!("mulai {} (seterusnya)", body.start_date),
    };
    let detail = format!("{team_name} {periode_label}");
    write_audit(
        &state.pool,
        &user,
        "Penempatan / Rolling regu",
        Some(&emp_nama),
        Some(&detail),
        None,
        None,
        None,
    )
    .await;
    state
        .invalidate_cache(&["dashboard", "recap", "calendar", "org"])
        .await;

    Ok(Json(doc))
}

async fn create_batch_assignment(
    State(state): State<Appstate>,
    user: AuthUser,
    Json(body): Json<BatchAssignmentIn>,
) -> Result<Json<Value>, ApiError> {
    user.require_roles(&["admin", "operator"])?;

    if body.employee_ids.is_empty() {
        return Err(ApiError::BadRequest(
            "Daftar pegawai tidak boleh kosong".to_string(),
        ));
    }

    let team_row = query("SELECT name FROM public.teams WHERE id = $1 LIMIT 1;")
        .bind(&body.team_id)
        .fetch_optional(&state.pool)
        .await?;
    let Some(tr) = team_row else {
        return Err(ApiError::NotFound("Regu tujuan tidak ditemukan".to_string()));
    };
    let team_name: String = tr.get(0);

    let emp_rows = query("SELECT id, nama FROM public.employees WHERE id = ANY($1);")
        .bind(&body.employee_ids)
        .fetch_all(&state.pool)
        .await?;
    let emps: HashMap<String, String> = emp_rows
        .into_iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();

    let kasubids =
        get_kasubid_ids_for_period(&state.pool, &body.start_date, body.end_date.as_deref()).await?;
    let kasubid_in_list: Vec<String> = body
        .employee_ids
        .iter()
        .filter(|eid| kasubids.contains(*eid))
        .cloned()
        .collect();

    if !kasubid_in_list.is_empty() && !body.force_kasubid {
        let names: Vec<String> = kasubid_in_list
            .iter()
            .map(|eid| emps.get(eid).cloned().unwrap_or_else(|| eid.clone()))
            .collect();
        return Err(ApiError::conflict_msg(format!(
            "Pegawai ({}) adalah Kasubid pada periode tersebut.",
            names.join(", ")
        )));
    }
    if body.force_kasubid {
        for eid in &kasubid_in_list {
            remove_kasubid_overlap(
                &state.pool,
                eid,
                &body.start_date,
                body.end_date.as_deref(),
            )
            .await?;
        }
    }

    let mut success_count = 0usize;
    let mut names_assigned = Vec::new();
    for eid in &body.employee_ids {
        let Some(nama) = emps.get(eid) else {
            continue;
        };
        apply_interval_assignment(
            &state.pool,
            eid,
            &body.team_id,
            &body.start_date,
            body.end_date.as_deref(),
        )
        .await?;
        success_count += 1;
        names_assigned.push(nama.clone());
    }

    let mut emp_preview = names_assigned
        .iter()
        .take(3)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if names_assigned.len() > 3 {
        emp_preview.push_str(&format!(
            " dan {} pegawai lainnya",
            names_assigned.len() - 3
        ));
    }
    let periode_label = match &body.end_date {
        Some(ed) => format!("mulai {} s/d {ed}", body.start_date),
        None => format!("mulai {} (seterusnya)", body.start_date),
    };
    let detail = format!("{success_count} pegawai ke {team_name} {periode_label}");
    write_audit(
        &state.pool,
        &user,
        "Penempatan / Rolling regu batch",
        Some(&emp_preview),
        Some(&detail),
        None,
        None,
        None,
    )
    .await;
    state
        .invalidate_cache(&["dashboard", "recap", "calendar", "org"])
        .await;

    Ok(Json(json!({
        "count": success_count,
        "team_id": body.team_id,
        "team_name": team_name,
        "start_date": body.start_date,
        "end_date": body.end_date,
    })))
}

async fn check_assignment_conflicts(
    State(state): State<Appstate>,
    user: AuthUser,
    Json(body): Json<BatchAssignmentIn>,
) -> Result<Json<Value>, ApiError> {
    user.require_roles(&["admin", "operator"])?;

    if body.employee_ids.is_empty() {
        return Ok(Json(json!({ "has_conflicts": false, "conflicts": [] })));
    }

    let new_start = body.start_date.as_str();
    let new_end_cap = body.end_date.as_deref().unwrap_or("9999-12-31");

    let teams_map: HashMap<String, String> = query("SELECT id, name FROM public.teams;")
        .fetch_all(&state.pool)
        .await?
        .into_iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
    let target_team_name = teams_map
        .get(&body.team_id)
        .cloned()
        .unwrap_or_else(|| "Regu Tujuan".to_string());

    let emps_map: HashMap<String, (String, String)> = query(
        "SELECT id, nama, COALESCE(nip, '') FROM public.employees WHERE id = ANY($1);",
    )
    .bind(&body.employee_ids)
    .fetch_all(&state.pool)
    .await?
    .into_iter()
    .map(|r| (r.get(0), (r.get(1), r.get(2))))
    .collect();

    let assign_rows = query(
        "SELECT id, employee_id, team_id, start_date, end_date
         FROM public.team_assignments
         WHERE employee_id = ANY($1);",
    )
    .bind(&body.employee_ids)
    .fetch_all(&state.pool)
    .await?;

    let mut conflicts: Vec<(String, String, Value)> = Vec::new();
    for r in assign_rows {
        let aid: String = r.get(0);
        let eid: String = r.get(1);
        let tid: String = r.get(2);
        let a_start: String = r.get(3);
        let a_end_opt: Option<String> = r.get(4);
        let a_end = a_end_opt.as_deref().unwrap_or("9999-12-31");

        if a_start.as_str() <= new_end_cap && a_end >= new_start {
            let (emp_nama, emp_nip) = emps_map
                .get(&eid)
                .cloned()
                .unwrap_or_else(|| ("Pegawai".to_string(), String::new()));
            let existing_team_name = teams_map
                .get(&tid)
                .cloned()
                .unwrap_or_else(|| "Regu Lain".to_string());
            let is_different = tid != body.team_id;
            conflicts.push((
                emp_nama.clone(),
                a_start.clone(),
                json!({
                    "assignment_id": aid,
                    "employee_id": eid,
                    "employee_nama": emp_nama,
                    "employee_nip": emp_nip,
                    "existing_team_id": tid,
                    "existing_team_name": existing_team_name,
                    "existing_start_date": a_start,
                    "existing_end_date": a_end_opt,
                    "target_team_id": body.team_id,
                    "target_team_name": target_team_name,
                    "new_start_date": body.start_date,
                    "new_end_date": body.end_date,
                    "is_different_team": is_different,
                }),
            ));
        }
    }

    conflicts.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let items: Vec<Value> = conflicts.into_iter().map(|(_, _, v)| v).collect();

    Ok(Json(json!({
        "has_conflicts": !items.is_empty(),
        "conflict_count": items.len(),
        "conflicts": items,
    })))
}

async fn delete_assignment(
    State(state): State<Appstate>,
    Path(aid): Path<String>,
    user: AuthUser,
) -> Result<Json<Value>, ApiError> {
    user.require_roles(&["admin"])?;

    query("DELETE FROM public.team_assignments WHERE id = $1;")
        .bind(&aid)
        .execute(&state.pool)
        .await?;

    write_audit(
        &state.pool,
        &user,
        "Menghapus penempatan regu",
        None,
        None,
        None,
        None,
        None,
    )
    .await;
    state
        .invalidate_cache(&["dashboard", "recap", "calendar", "org"])
        .await;

    Ok(Json(json!({ "ok": true })))
}

async fn reset_assignments(
    State(state): State<Appstate>,
    Query(q): Query<ResetQuery>,
    user: AuthUser,
    body_opt: Option<Json<ResetAssignmentsIn>>,
) -> Result<Json<Value>, ApiError> {
    user.require_roles(&["admin"])?;

    let body = body_opt.map(|Json(b)| b);
    let mode = body
        .as_ref()
        .map(|b| b.mode.clone())
        .unwrap_or_else(|| "all".to_string());
    let target_team = body
        .as_ref()
        .and_then(|b| b.team_id.clone())
        .or(q.team_id);
    let reset_att = body.as_ref().map(|b| b.reset_attendance_teams).unwrap_or(true);

    let (deleted_count, scope_desc) = if mode == "single" {
        let ref_date = body
            .as_ref()
            .and_then(|b| b.date.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(today_iso);
        let cnt = slice_out_interval_for_assignments(
            &state.pool,
            &ref_date,
            &ref_date,
            target_team.as_deref(),
        )
        .await?;

        if reset_att {
            if let Some(ref tid) = target_team {
                let _ = query(
                    "UPDATE public.attendance SET team_id = NULL, updated_at = NOW()
                     WHERE date = $1 AND team_id = $2;",
                )
                .bind(&ref_date)
                .bind(tid)
                .execute(&state.pool)
                .await;
            } else {
                let _ = query(
                    "UPDATE public.attendance SET team_id = NULL, updated_at = NOW()
                     WHERE date = $1;",
                )
                .bind(&ref_date)
                .execute(&state.pool)
                .await;
            }
        }
        (cnt, format!("tanggal {ref_date}"))
    } else if mode == "range" {
        let start_d = body
            .as_ref()
            .and_then(|b| b.start_date.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(today_iso);
        let end_d = body
            .as_ref()
            .and_then(|b| b.end_date.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| start_d.clone());
        let cnt = slice_out_interval_for_assignments(
            &state.pool,
            &start_d,
            &end_d,
            target_team.as_deref(),
        )
        .await?;

        if reset_att {
            if let Some(ref tid) = target_team {
                let _ = query(
                    "UPDATE public.attendance SET team_id = NULL, updated_at = NOW()
                     WHERE date >= $1 AND date <= $2 AND team_id = $3;",
                )
                .bind(&start_d)
                .bind(&end_d)
                .bind(tid)
                .execute(&state.pool)
                .await;
            } else {
                let _ = query(
                    "UPDATE public.attendance SET team_id = NULL, updated_at = NOW()
                     WHERE date >= $1 AND date <= $2;",
                )
                .bind(&start_d)
                .bind(&end_d)
                .execute(&state.pool)
                .await;
            }
        }
        (cnt, format!("periode {start_d} s/d {end_d}"))
    } else {
        let res = if let Some(ref tid) = target_team {
            query("DELETE FROM public.team_assignments WHERE team_id = $1;")
                .bind(tid)
                .execute(&state.pool)
                .await?
        } else {
            query("DELETE FROM public.team_assignments;")
                .execute(&state.pool)
                .await?
        };
        let cnt = res.rows_affected() as usize;

        if reset_att {
            if let Some(ref tid) = target_team {
                let _ = query(
                    "UPDATE public.attendance SET team_id = NULL, updated_at = NOW()
                     WHERE team_id = $1;",
                )
                .bind(tid)
                .execute(&state.pool)
                .await;
            } else {
                let _ = query("UPDATE public.attendance SET team_id = NULL, updated_at = NOW();")
                    .execute(&state.pool)
                    .await;
            }
        }
        (cnt, "seluruh periode (reset total)".to_string())
    };

    let team_desc = if target_team.is_some() {
        "regu terpilih"
    } else {
        "semua regu"
    };
    let detail = format!("{deleted_count} penempatan disesuaikan ({team_desc}, {scope_desc})");
    write_audit(
        &state.pool,
        &user,
        "Reset penempatan regu",
        None,
        Some(&detail),
        None,
        None,
        None,
    )
    .await;
    state
        .invalidate_cache(&["dashboard", "recap", "calendar", "org"])
        .await;

    Ok(Json(json!({
        "deleted": deleted_count,
        "mode": mode,
        "team_id": target_team,
        "scope": scope_desc,
    })))
}

pub fn router() -> Router<Appstate> {
    Router::new()
        .route("/assignments", get(list_assignments).post(create_assignment))
        .route("/assignments/batch", post(create_batch_assignment))
        .route(
            "/assignments/check-conflicts",
            post(check_assignment_conflicts),
        )
        .route("/assignments/reset", post(reset_assignments))
        .route("/assignments/{aid}", delete(delete_assignment))
}
