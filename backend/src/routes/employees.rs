use std::collections::HashMap;
use std::io::Cursor;

use axum::extract::{Multipart, Path, Query, State};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use calamine::{Data, Reader, open_workbook_auto_from_rs};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

use crate::appstate::Appstate;
use crate::db::query;
use crate::error::ApiError;
use crate::models::{AuthUser, EmployeeIn};
use crate::services::domain::{
    get_active_kasubid_ids, resolve_teams_for_date, today_iso, write_audit,
};

#[derive(Deserialize)]
struct ListEmployeesQuery {
    #[serde(default)]
    search: String,
    #[serde(default)]
    status: String,
    date: Option<String>,
    #[serde(default)]
    exclude_kasubid: bool,
}

async fn list_employees(
    State(state): State<Appstate>,
    Query(q): Query<ListEmployeesQuery>,
    _user: AuthUser,
) -> Result<Json<Vec<Value>>, ApiError> {
    let status_filter = matches!(q.status.as_str(), "ACTIVE" | "INACTIVE")
        .then_some(q.status.as_str());
    let clean_search: String = q
        .search
        .trim()
        .chars()
        .filter(|c| !matches!(c, ',' | '.' | '(' | ')' | '%' | '"' | '\'' | ':' | '\\'))
        .collect();
    let search_pattern = (!clean_search.is_empty()).then(|| format!("%{clean_search}%"));

    let rows = match (status_filter, search_pattern) {
        (Some(st), Some(pat)) => query(
            "SELECT id, no, nama, nip, pangkat, jabatan, status, created_at
             FROM public.employees
             WHERE status = $1 AND (nama ILIKE $2 OR nip ILIKE $2)
             ORDER BY no ASC
             LIMIT 5000;",
        )
        .bind(st)
        .bind(pat)
        .fetch_all(&state.pool)
        .await?,
        (Some(st), None) => query(
            "SELECT id, no, nama, nip, pangkat, jabatan, status, created_at
             FROM public.employees
             WHERE status = $1
             ORDER BY no ASC
             LIMIT 5000;",
        )
        .bind(st)
        .fetch_all(&state.pool)
        .await?,
        (None, Some(pat)) => query(
            "SELECT id, no, nama, nip, pangkat, jabatan, status, created_at
             FROM public.employees
             WHERE nama ILIKE $1 OR nip ILIKE $1
             ORDER BY no ASC
             LIMIT 5000;",
        )
        .bind(pat)
        .fetch_all(&state.pool)
        .await?,
        (None, None) => query(
            "SELECT id, no, nama, nip, pangkat, jabatan, status, created_at
             FROM public.employees
             ORDER BY no ASC
             LIMIT 5000;",
        )
        .fetch_all(&state.pool)
        .await?,
    };

    let ref_date = q.date.filter(|d| !d.is_empty()).unwrap_or_else(today_iso);
    let team_map = resolve_teams_for_date(&state.pool, &ref_date).await?;
    let kasubids = get_active_kasubid_ids(&state.pool, &ref_date).await?;
    let teams: HashMap<String, String> = query("SELECT id, name FROM public.teams;")
        .fetch_all(&state.pool)
        .await?
        .into_iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();

    let mut out = Vec::new();
    for r in rows {
        let id: String = r.get(0);
        let is_kas = kasubids.contains(&id);
        if q.exclude_kasubid && is_kas {
            continue;
        }
        let (cur_tid, cur_tname) = if is_kas {
            (None, None)
        } else {
            let tid = team_map.get(&id).cloned();
            let tname = tid.as_ref().and_then(|t| teams.get(t)).cloned();
            (tid, tname)
        };
        let ca: Option<DateTime<Utc>> = r.get(7);

        out.push(json!({
            "id": id,
            "no": r.get::<i32, _>(1),
            "nama": r.get::<String, _>(2),
            "nip": r.get::<Option<String>, _>(3),
            "pangkat": r.get::<Option<String>, _>(4),
            "jabatan": r.get::<Option<String>, _>(5),
            "status": r.get::<String, _>(6),
            "created_at": ca.map(|d| d.to_rfc3339()),
            "is_kasubid": is_kas,
            "current_team_id": cur_tid,
            "current_team_name": cur_tname,
        }));
    }

    Ok(Json(out))
}

async fn create_employee(
    State(state): State<Appstate>,
    user: AuthUser,
    Json(body): Json<EmployeeIn>,
) -> Result<Json<Value>, ApiError> {
    user.require_roles(&["admin", "operator"])?;

    let last_no: Option<i32> =
        query("SELECT no FROM public.employees ORDER BY no DESC LIMIT 1;")
            .fetch_optional(&state.pool)
            .await?
            .map(|r| r.get(0));
    let no = last_no.map(|n| n + 1).unwrap_or(1);

    let id = Uuid::new_v4().to_string();
    let now = Utc::now();
    query(
        "INSERT INTO public.employees (id, no, nama, nip, pangkat, jabatan, status, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, 'ACTIVE', $7);",
    )
    .bind(&id)
    .bind(no)
    .bind(&body.nama)
    .bind(&body.nip)
    .bind(&body.pangkat)
    .bind(&body.jabatan)
    .bind(now)
    .execute(&state.pool)
    .await?;

    write_audit(
        &state.pool,
        &user,
        "Menambah pegawai",
        Some(&body.nama),
        Some(&body.nip),
        None,
        None,
        None,
    )
    .await;
    state.invalidate_cache(&["dashboard", "recap", "org"]).await;

    Ok(Json(json!({
        "id": id,
        "no": no,
        "nama": body.nama,
        "nip": body.nip,
        "pangkat": body.pangkat,
        "jabatan": body.jabatan,
        "status": "ACTIVE",
        "created_at": now.to_rfc3339(),
    })))
}

async fn update_employee(
    State(state): State<Appstate>,
    Path(eid): Path<String>,
    user: AuthUser,
    Json(body): Json<EmployeeIn>,
) -> Result<Json<Value>, ApiError> {
    user.require_roles(&["admin", "operator"])?;

    let existing = query("SELECT id FROM public.employees WHERE id = $1 LIMIT 1;")
        .bind(&eid)
        .fetch_optional(&state.pool)
        .await?;
    if existing.is_none() {
        return Err(ApiError::NotFound("Pegawai tidak ditemukan".to_string()));
    }

    query(
        "UPDATE public.employees SET nama = $1, nip = $2, pangkat = $3, jabatan = $4 WHERE id = $5;",
    )
    .bind(&body.nama)
    .bind(&body.nip)
    .bind(&body.pangkat)
    .bind(&body.jabatan)
    .bind(&eid)
    .execute(&state.pool)
    .await?;

    write_audit(
        &state.pool,
        &user,
        "Mengubah data pegawai",
        Some(&body.nama),
        None,
        None,
        None,
        None,
    )
    .await;
    state.invalidate_cache(&["dashboard", "recap", "org"]).await;

    Ok(Json(json!({ "ok": true })))
}

async fn toggle_employee_status(
    State(state): State<Appstate>,
    Path(eid): Path<String>,
    user: AuthUser,
) -> Result<Json<Value>, ApiError> {
    user.require_roles(&["admin", "operator"])?;

    let row = query("SELECT nama, status FROM public.employees WHERE id = $1 LIMIT 1;")
        .bind(&eid)
        .fetch_optional(&state.pool)
        .await?;
    let Some(r) = row else {
        return Err(ApiError::NotFound("Pegawai tidak ditemukan".to_string()));
    };
    let nama: String = r.get(0);
    let cur_status: String = r.get(1);
    let new_status = if cur_status == "ACTIVE" {
        "INACTIVE"
    } else {
        "ACTIVE"
    };

    query("UPDATE public.employees SET status = $1 WHERE id = $2;")
        .bind(new_status)
        .bind(&eid)
        .execute(&state.pool)
        .await?;

    let action = format!("Mengubah status pegawai menjadi {new_status}");
    write_audit(
        &state.pool,
        &user,
        &action,
        Some(&nama),
        None,
        None,
        None,
        None,
    )
    .await;
    state.invalidate_cache(&["dashboard", "recap", "org"]).await;

    Ok(Json(json!({ "ok": true, "status": new_status })))
}

async fn employee_assignments(
    State(state): State<Appstate>,
    Path(eid): Path<String>,
    _user: AuthUser,
) -> Result<Json<Vec<Value>>, ApiError> {
    let rows = query(
        "SELECT ta.id, ta.employee_id, ta.team_id, ta.start_date, ta.end_date, ta.created_at, ta.updated_at, t.name
         FROM public.team_assignments ta
         LEFT JOIN public.teams t ON t.id = ta.team_id
         WHERE ta.employee_id = $1
         ORDER BY ta.start_date DESC
         LIMIT 500;",
    )
    .bind(&eid)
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

fn cell_to_string(cell: &Data) -> String {
    match cell {
        Data::Empty => String::new(),
        Data::String(s) => s.trim().to_string(),
        Data::Int(i) => i.to_string(),
        Data::Float(f) => {
            if f.fract() == 0.0 {
                format!("{}", *f as i64)
            } else {
                f.to_string()
            }
        }
        Data::Bool(b) => b.to_string(),
        Data::DateTime(dt) => dt.to_string(),
        Data::DateTimeIso(s) | Data::DurationIso(s) => s.trim().to_string(),
        Data::Error(_) => String::new(),
    }
}

async fn import_employees(
    State(state): State<Appstate>,
    user: AuthUser,
    mut multipart: Multipart,
) -> Result<Json<Value>, ApiError> {
    user.require_roles(&["admin"])?;

    const MAX_FILE_SIZE: usize = 5 * 1024 * 1024;
    let mut file_bytes: Option<Vec<u8>> = None;
    let mut file_name = String::new();

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| ApiError::BadRequest(format!("Gagal membaca upload: {e}")))?
    {
        if field.name() == Some("file") {
            file_name = field.file_name().unwrap_or("").to_lowercase();
            let data = field
                .bytes()
                .await
                .map_err(|e| ApiError::BadRequest(format!("Gagal membaca file: {e}")))?;
            if data.len() > MAX_FILE_SIZE {
                return Err(ApiError::BadRequest(
                    "Ukuran file Excel melebihi batas maksimal 5 MB".to_string(),
                ));
            }
            file_bytes = Some(data.to_vec());
            break;
        }
    }

    let bytes = file_bytes
        .ok_or_else(|| ApiError::BadRequest("File wajib diunggah".to_string()))?;
    if !(file_name.ends_with(".xlsx") || file_name.ends_with(".xls")) {
        return Err(ApiError::BadRequest(
            "Format file harus berupa Excel (.xlsx atau .xls)".to_string(),
        ));
    }

    let mut workbook = open_workbook_auto_from_rs(Cursor::new(bytes))
        .map_err(|e| ApiError::BadRequest(format!("Gagal membaca Excel: {e}")))?;
    let sheet_names = workbook.sheet_names().to_vec();
    let first_sheet = sheet_names
        .first()
        .ok_or_else(|| ApiError::BadRequest("File Excel tidak memiliki sheet".to_string()))?;
    let range = workbook
        .worksheet_range(first_sheet)
        .map_err(|e| ApiError::BadRequest(format!("Gagal membaca sheet Excel: {e}")))?;

    let mut rows_iter = range.rows();
    let Some(header_row) = rows_iter.next() else {
        return Ok(Json(json!({ "inserted": 0 })));
    };
    let headers: Vec<String> = header_row
        .iter()
        .map(|c| cell_to_string(c).to_lowercase())
        .collect();

    let pick_col = |row: &[Data], keys: &[&str]| -> String {
        for key in keys {
            for (idx, col_name) in headers.iter().enumerate() {
                if col_name.contains(key) {
                    if let Some(cell) = row.get(idx) {
                        let v = cell_to_string(cell);
                        if !v.is_empty() && v != "nan" {
                            return v;
                        }
                    }
                }
            }
        }
        String::new()
    };

    let last_no: Option<i32> =
        query("SELECT no FROM public.employees ORDER BY no DESC LIMIT 1;")
            .fetch_optional(&state.pool)
            .await?
            .map(|r| r.get(0));
    let mut no = last_no.map(|n| n + 1).unwrap_or(1);

    let mut inserted = 0usize;
    let now = Utc::now();
    for row in rows_iter {
        let nama = pick_col(row, &["nama", "name"]);
        if nama.is_empty() {
            continue;
        }
        let nip = pick_col(row, &["nip"]);
        let pangkat = pick_col(row, &["pangkat", "golongan"]);
        let jabatan = pick_col(row, &["jabatan"]);

        query(
            "INSERT INTO public.employees (id, no, nama, nip, pangkat, jabatan, status, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, 'ACTIVE', $7);",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(no)
        .bind(&nama)
        .bind(&nip)
        .bind(&pangkat)
        .bind(&jabatan)
        .bind(now)
        .execute(&state.pool)
        .await?;

        no += 1;
        inserted += 1;
    }

    if inserted > 0 {
        state.invalidate_cache(&["dashboard", "recap", "org"]).await;
    }
    let detail = format!("{inserted} pegawai");
    write_audit(
        &state.pool,
        &user,
        "Import data pegawai dari Excel",
        None,
        Some(&detail),
        None,
        None,
        None,
    )
    .await;

    Ok(Json(json!({ "inserted": inserted })))
}

pub fn router() -> Router<Appstate> {
    Router::new()
        .route("/employees", get(list_employees).post(create_employee))
        .route("/employees/import", post(import_employees))
        .route("/employees/{eid}", put(update_employee))
        .route("/employees/{eid}/status", post(toggle_employee_status))
        .route("/employees/{eid}/assignments", get(employee_assignments))
}
