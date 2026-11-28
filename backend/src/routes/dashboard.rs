use std::collections::{HashMap, HashSet};

use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Json, Router};
use chrono::NaiveDate;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;

use crate::appstate::Appstate;
use crate::config::{KASUBID_POSITIONS, STATUSES};
use crate::db::query;
use crate::error::ApiError;
use crate::models::AuthUser;
use crate::services::domain::{
    resolve_commander_for_date, resolve_kasubid_for_date, resolve_teams_for_date, today_iso,
};

#[derive(Deserialize)]
struct DateQuery {
    date: Option<String>,
}

async fn resolve_emp_name(
    pool: &sqlx::PgPool,
    emp_names: &HashMap<String, String>,
    id_opt: Option<&str>,
) -> Result<Option<String>, sqlx::Error> {
    if let Some(id) = id_opt {
        if let Some(n) = emp_names.get(id) {
            return Ok(Some(n.clone()));
        }
        let r = query("SELECT nama FROM public.employees WHERE id = $1 LIMIT 1;")
            .bind(id)
            .fetch_optional(pool)
            .await?;
        Ok(r.map(|row| row.get(0)))
    } else {
        Ok(None)
    }
}

fn empty_status_map() -> HashMap<String, i64> {
    STATUSES.iter().map(|&s| (s.to_string(), 0)).collect()
}

async fn dashboard(
    State(state): State<Appstate>,
    Query(q): Query<DateQuery>,
    _user: AuthUser,
) -> Result<Json<Value>, ApiError> {
    let today_iso_str = today_iso();
    let cleaned_date = q.date.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let cache_key = format!(
        "dashboard:view:{}:{today_iso_str}",
        cleaned_date.unwrap_or("auto")
    );

    if let Some(ref redis) = state.redis {
        if let Ok(Some(cached)) = redis.get_json::<Value>(&cache_key).await {
            return Ok(Json(cached));
        }
    }

    let pool = &state.pool;

    let latest_date: Option<String> = query(
        "SELECT date FROM public.attendance WHERE date <= $1 ORDER BY date DESC LIMIT 1;",
    )
    .bind(&today_iso_str)
    .fetch_optional(pool)
    .await?
    .map(|r| r.get(0));

    let has_attendance_today = query(
        "SELECT id FROM public.attendance WHERE date = $1 LIMIT 1;",
    )
    .bind(&today_iso_str)
    .fetch_optional(pool)
    .await?
    .is_some();

    let (ref_date, is_fallback) = if let Some(cd) = cleaned_date {
        (cd.to_string(), false)
    } else if has_attendance_today || latest_date.is_none() {
        (today_iso_str.clone(), false)
    } else {
        (latest_date.clone().unwrap(), true)
    };

    let team_rows = query(
        "SELECT id, name, code, \"order\" FROM public.teams ORDER BY \"order\" ASC LIMIT 100;",
    )
    .fetch_all(pool)
    .await?;

    struct TeamMeta {
        id: String,
        name: String,
        code: String,
        order: i32,
    }
    let teams: Vec<TeamMeta> = team_rows
        .into_iter()
        .map(|r| TeamMeta {
            id: r.get(0),
            name: r.get(1),
            code: r.get(2),
            order: r.get(3),
        })
        .collect();

    let team_map = resolve_teams_for_date(pool, &ref_date).await?;

    let emp_rows = query("SELECT id, nama FROM public.employees WHERE status = 'ACTIVE' LIMIT 5000;")
        .fetch_all(pool)
        .await?;
    let mut active_ids = HashSet::new();
    let mut emp_names = HashMap::new();
    for r in emp_rows {
        let id: String = r.get(0);
        let nama: String = r.get(1);
        active_ids.insert(id.clone());
        emp_names.insert(id, nama);
    }
    let total_employees = active_ids.len();

    let records = query(
        "SELECT employee_id, team_id, status FROM public.attendance WHERE date = $1 LIMIT 10000;",
    )
    .bind(&ref_date)
    .fetch_all(pool)
    .await?;

    let ref_month = ref_date.get(..7).unwrap_or("2026-01").to_string();
    let month_start = NaiveDate::parse_from_str(&format!("{ref_month}-01"), "%Y-%m-%d")
        .map_err(|_| ApiError::BadRequest("Format tanggal tidak valid".to_string()))?;
    let next_month = if month_start.month() == 12 {
        NaiveDate::from_ymd_opt(month_start.year() + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(month_start.year(), month_start.month() + 1, 1)
    }
    .unwrap();

    use chrono::Datelike;
    let month_records = query(
        "SELECT employee_id, team_id, status, date
         FROM public.attendance
         WHERE date >= $1 AND date < $2
         LIMIT 10000;",
    )
    .bind(month_start.format("%Y-%m-%d").to_string())
    .bind(next_month.format("%Y-%m-%d").to_string())
    .fetch_all(pool)
    .await?;

    let mut rec_team_map: HashMap<String, String> = HashMap::new();
    for r in &records {
        let eid: String = r.get(0);
        let tid: Option<String> = r.get(1);
        if active_ids.contains(&eid) {
            if let Some(t) = tid {
                rec_team_map.insert(eid, t);
            }
        }
    }
    let has_att = !rec_team_map.is_empty();

    let mut totals = empty_status_map();
    let mut per_team_counts: HashMap<String, (usize, HashMap<String, i64>)> = teams
        .iter()
        .map(|t| (t.id.clone(), (0, empty_status_map())))
        .collect();

    for eid in &active_ids {
        let tid_opt = team_map
            .get(eid)
            .cloned()
            .or_else(|| if has_att { rec_team_map.get(eid).cloned() } else { None });
        if let Some(tid) = tid_opt {
            if let Some(entry) = per_team_counts.get_mut(&tid) {
                entry.0 += 1;
            }
        }
    }

    for r in &records {
        let eid: String = r.get(0);
        if !active_ids.contains(&eid) {
            continue;
        }
        let rec_tid: Option<String> = r.get(1);
        let raw_st: String = r.get(2);
        let st = raw_st.trim().to_uppercase();
        if !STATUSES.contains(&st.as_str()) {
            continue;
        }
        let eff_tid = team_map.get(&eid).cloned().or(rec_tid);
        *totals.entry(st.clone()).or_insert(0) += 1;
        if let Some(tid) = eff_tid {
            if let Some((_, st_map)) = per_team_counts.get_mut(&tid) {
                *st_map.entry(st).or_insert(0) += 1;
            }
        }
    }

    let mut monthly_hadir: HashMap<String, usize> = teams.iter().map(|t| (t.id.clone(), 0)).collect();
    let mut monthly_hadir_seen: HashSet<(String, String, String)> = HashSet::new();
    let mut monthly_team_days: HashMap<String, HashSet<String>> =
        teams.iter().map(|t| (t.id.clone(), HashSet::new())).collect();
    let mut monthly_member_ids: HashMap<String, HashSet<String>> =
        teams.iter().map(|t| (t.id.clone(), HashSet::new())).collect();

    for r in month_records {
        let eid: String = r.get(0);
        let tid_opt: Option<String> = r.get(1);
        let st: String = r.get(2);
        let d: String = r.get(3);
        if let Some(ref tid) = tid_opt {
            if let Some(days_set) = monthly_team_days.get_mut(tid) {
                days_set.insert(d.clone());
            }
            if active_ids.contains(&eid) {
                if let Some(mems) = monthly_member_ids.get_mut(tid) {
                    mems.insert(eid.clone());
                }
                if st.trim().eq_ignore_ascii_case("HDR") && monthly_hadir.contains_key(tid) {
                    let key = (eid, d, tid.clone());
                    if monthly_hadir_seen.insert(key) {
                        *monthly_hadir.get_mut(tid).unwrap() += 1;
                    }
                }
            }
        }
    }

    let mut monthly_leaderboard: Vec<(f64, i32, Value)> = teams
        .iter()
        .map(|t| {
            let hadir = monthly_hadir[&t.id];
            let members = per_team_counts[&t.id].0;
            let max_members = members.max(monthly_member_ids[&t.id].len());
            let days = monthly_team_days[&t.id].len().max(1);
            let score = if max_members > 0 {
                hadir as f64 / (max_members * days) as f64
            } else {
                0.0
            };
            (
                score,
                t.order,
                json!({
                    "team": { "id": t.id, "name": t.name, "code": t.code, "order": t.order },
                    "hadir": hadir,
                    "members": members,
                    "score": score,
                }),
            )
        })
        .collect();
    monthly_leaderboard.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.cmp(&b.1))
    });

    let mut kasubid_out = Vec::new();
    for (pid, label) in KASUBID_POSITIONS {
        let eid = resolve_kasubid_for_date(pool, pid, &ref_date).await?;
        let nama = if let Some(ref id) = eid {
            if let Some(n) = emp_names.get(id) {
                Some(n.clone())
            } else {
                query("SELECT nama FROM public.employees WHERE id = $1 LIMIT 1;")
                    .bind(id)
                    .fetch_optional(pool)
                    .await?
                    .map(|r| r.get(0))
            }
        } else {
            None
        };
        let status_label = if eid.is_some() && nama.is_some() {
            "Aktif"
        } else {
            "Kosong"
        };
        kasubid_out.push(json!({
            "position_id": pid,
            "label": label,
            "employee_id": eid,
            "nama": nama,
            "status": status_label,
        }));
    }

    let mut team_list = Vec::new();
    for t in &teams {
        let mut cid = resolve_commander_for_date(pool, &t.id, &ref_date).await?;
        let assigned_in_team: HashSet<String> = team_map
            .iter()
            .filter(|(_, tid)| *tid == &t.id)
            .map(|(eid, _)| eid.clone())
            .collect();
        if let Some(ref c) = cid {
            if !assigned_in_team.contains(c) && !rec_team_map.contains_key(c) {
                cid = None;
            }
        }
        let today_cid = if ref_date != today_iso_str {
            resolve_commander_for_date(pool, &t.id, &today_iso_str).await?
        } else {
            cid.clone()
        };

        let cname = resolve_emp_name(pool, &emp_names, cid.as_deref()).await?;
        let today_cname = resolve_emp_name(pool, &emp_names, today_cid.as_deref()).await?;

        let (members_cnt, st_map) = &per_team_counts[&t.id];
        let mut obj = serde_json::Map::new();
        obj.insert(
            "team".to_string(),
            json!({ "id": t.id, "name": t.name, "code": t.code, "order": t.order }),
        );
        obj.insert("members".to_string(), json!(members_cnt));
        for &s in &STATUSES {
            obj.insert(s.to_string(), json!(st_map.get(s).copied().unwrap_or(0)));
        }
        obj.insert("commander_id".to_string(), json!(cid));
        obj.insert("commander_name".to_string(), json!(cname));
        obj.insert("current_commander_id".to_string(), json!(today_cid));
        obj.insert("current_commander_name".to_string(), json!(today_cname));
        team_list.push(Value::Object(obj));
    }

    let payload = json!({
        "date": ref_date,
        "today": today_iso_str,
        "latest_date": latest_date,
        "has_attendance_today": has_attendance_today,
        "is_fallback_to_latest": is_fallback,
        "total_employees": total_employees,
        "totals": totals,
        "per_team": team_list,
        "monthly_period": ref_month,
        "monthly_leaderboard": monthly_leaderboard.into_iter().map(|(_, _, v)| v).collect::<Vec<_>>(),
        "kasubid": kasubid_out,
    });

    if let Some(ref redis) = state.redis {
        let _ = redis
            .set_json_ex(&cache_key, &payload, state.config.cache_ttl_dashboard)
            .await;
    }

    Ok(Json(payload))
}

async fn org_structure(
    State(state): State<Appstate>,
    Query(q): Query<DateQuery>,
    _user: AuthUser,
) -> Result<Json<Value>, ApiError> {
    let ref_date = q
        .date
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(today_iso);

    let cache_key = format!("org:structure:{ref_date}");
    if let Some(ref redis) = state.redis {
        if let Ok(Some(cached)) = redis.get_json::<Value>(&cache_key).await {
            return Ok(Json(cached));
        }
    }

    let pool = &state.pool;
    let team_rows = query(
        "SELECT id, name, code, \"order\" FROM public.teams ORDER BY \"order\" ASC LIMIT 100;",
    )
    .fetch_all(pool)
    .await?;

    let team_map = resolve_teams_for_date(pool, &ref_date).await?;
    let emp_rows = query(
        "SELECT id, nama, jabatan FROM public.employees WHERE status = 'ACTIVE' LIMIT 5000;",
    )
    .fetch_all(pool)
    .await?;
    let emps: HashMap<String, (String, Option<String>)> = emp_rows
        .into_iter()
        .map(|r| (r.get(0), (r.get(1), r.get(2))))
        .collect();

    let att_rows = query(
        "SELECT employee_id, team_id FROM public.attendance WHERE date = $1 LIMIT 10000;",
    )
    .bind(&ref_date)
    .fetch_all(pool)
    .await?;
    let rec_team_map: HashMap<String, String> = att_rows
        .into_iter()
        .filter_map(|r| {
            let eid: String = r.get(0);
            let tid: Option<String> = r.get(1);
            tid.filter(|_| emps.contains_key(&eid)).map(|t| (eid, t))
        })
        .collect();
    let has_att = !rec_team_map.is_empty();

    let mut counts: HashMap<String, usize> = HashMap::new();
    for eid in emps.keys() {
        let tid_opt = team_map
            .get(eid)
            .cloned()
            .or_else(|| if has_att { rec_team_map.get(eid).cloned() } else { None });
        if let Some(tid) = tid_opt {
            *counts.entry(tid).or_insert(0) += 1;
        }
    }

    let mut kasubid = Vec::new();
    for (pid, label) in KASUBID_POSITIONS {
        let eid = resolve_kasubid_for_date(pool, pid, &ref_date).await?;
        let emp_info = eid.as_ref().and_then(|id| emps.get(id));
        kasubid.push(json!({
            "position_id": pid,
            "label": label,
            "employee_id": eid,
            "nama": emp_info.map(|(n, _)| n.as_str()),
            "jabatan": emp_info.and_then(|(_, j)| j.as_deref()),
            "status": if eid.is_some() { "Aktif" } else { "Kosong" },
        }));
    }

    let mut teams_out = Vec::new();
    for tr in team_rows {
        let tid: String = tr.get(0);
        let tname: String = tr.get(1);
        let tcode: String = tr.get(2);
        let torder: i32 = tr.get(3);

        let mut cid = resolve_commander_for_date(pool, &tid, &ref_date).await?;
        let assigned_in_team: HashSet<String> = team_map
            .iter()
            .filter(|(_, t)| *t == &tid)
            .map(|(eid, _)| eid.clone())
            .collect();
        if let Some(ref c) = cid {
            if !assigned_in_team.contains(c) {
                cid = None;
            }
        }
        let cname = cid
            .as_ref()
            .and_then(|id| emps.get(id))
            .map(|(n, _)| n.clone());

        teams_out.push(json!({
            "id": tid,
            "name": tname,
            "code": tcode,
            "order": torder,
            "members_count": counts.get(&tid).copied().unwrap_or(0),
            "commander_id": cid,
            "commander_name": cname,
        }));
    }

    let payload = json!({
        "date": ref_date,
        "kasubid": kasubid,
        "teams": teams_out,
    });

    if let Some(ref redis) = state.redis {
        let _ = redis
            .set_json_ex(&cache_key, &payload, state.config.cache_ttl_org_structure)
            .await;
    }

    Ok(Json(payload))
}

pub fn router() -> Router<Appstate> {
    Router::new()
        .route("/dashboard", get(dashboard))
        .route("/org-structure", get(org_structure))
}
