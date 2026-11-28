use std::fs;
use std::path::Path;

use axum::body::Body;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use chrono::{DateTime, Local, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;

use crate::appstate::Appstate;
use crate::db::backup::{
    UpdateBackupConfigRequest, create_sql_backup, fetch_snapshot_from_postgres, get_backup_status,
    list_backup_files, render_portable_sql, sanitize_backup_filename, update_backup_config,
};
use crate::db::query;
use crate::error::ApiError;
use crate::models::AuthUser;
use crate::services::domain::write_audit;

const BACKUP_TABLES: [(&str, &str); 9] = [
    ("users", "Pengguna Sistem"),
    ("employees", "Data Pegawai"),
    ("teams", "Data Regu"),
    ("team_assignments", "Penugasan Regu"),
    ("team_commanders", "Komandan Regu"),
    ("sub_unit_assignments", "Penugasan Kasubid"),
    ("attendance", "Data Absensi Harian"),
    ("audit_logs", "Log Audit Sistem"),
    ("push_subscriptions", "Langganan Web Push"),
];

#[derive(Deserialize)]
struct AuditQuery {
    #[serde(default = "default_audit_limit")]
    limit: i64,
}

fn default_audit_limit() -> i64 {
    200
}

async fn audit_log(
    State(state): State<Appstate>,
    Query(q): Query<AuditQuery>,
    user: AuthUser,
) -> Result<Json<Vec<Value>>, ApiError> {
    user.require_roles(&["admin"])?;
    let capped_limit = q.limit.clamp(1, 500);

    let rows = query(
        "SELECT id, timestamp, user_email, user_name, action, employee_name, detail, date, old_status, new_status
         FROM public.audit_logs
         ORDER BY timestamp DESC
         LIMIT $1;",
    )
    .bind(capped_limit)
    .fetch_all(&state.pool)
    .await?;

    let out = rows
        .into_iter()
        .map(|r| {
            let ts: Option<DateTime<Utc>> = r.get(1);
            json!({
                "id": r.get::<String, _>(0),
                "timestamp": ts.map(|d| d.to_rfc3339()),
                "user_email": r.get::<Option<String>, _>(2),
                "user_name": r.get::<Option<String>, _>(3),
                "action": r.get::<String, _>(4),
                "employee_name": r.get::<Option<String>, _>(5),
                "detail": r.get::<Option<String>, _>(6),
                "date": r.get::<Option<String>, _>(7),
                "old_status": r.get::<Option<String>, _>(8),
                "new_status": r.get::<Option<String>, _>(9),
            })
        })
        .collect();

    Ok(Json(out))
}

async fn get_backup_tables(user: AuthUser) -> Result<Json<Value>, ApiError> {
    user.require_roles(&["admin"])?;
    let tables: Vec<Value> = BACKUP_TABLES
        .iter()
        .map(|(name, label)| json!({ "name": name, "label": label }))
        .collect();
    Ok(Json(json!({ "tables": tables })))
}

async fn get_backup_table_data(
    State(state): State<Appstate>,
    AxumPath(table_name): AxumPath<String>,
    user: AuthUser,
) -> Result<Json<Value>, ApiError> {
    user.require_roles(&["admin"])?;

    if !BACKUP_TABLES.iter().any(|(n, _)| *n == table_name) {
        return Err(ApiError::BadRequest(format!(
            "Tabel '{table_name}' tidak diizinkan untuk backup"
        )));
    }

    let snapshot = fetch_snapshot_from_postgres(&state.pool).await?;
    let mut data: Vec<Value> = match table_name.as_str() {
        "users" => snapshot
            .users
            .into_iter()
            .map(|u| {
                let mut v = serde_json::to_value(u).unwrap_or(Value::Null);
                if let Some(obj) = v.as_object_mut() {
                    obj.remove("password_hash");
                }
                v
            })
            .collect(),
        "employees" => snapshot
            .employees
            .into_iter()
            .filter_map(|r| serde_json::to_value(r).ok())
            .collect(),
        "teams" => snapshot
            .teams
            .into_iter()
            .filter_map(|r| serde_json::to_value(r).ok())
            .collect(),
        "team_assignments" => snapshot
            .team_assignments
            .into_iter()
            .filter_map(|r| serde_json::to_value(r).ok())
            .collect(),
        "team_commanders" => snapshot
            .team_commanders
            .into_iter()
            .filter_map(|r| serde_json::to_value(r).ok())
            .collect(),
        "sub_unit_assignments" => snapshot
            .sub_unit_assignments
            .into_iter()
            .filter_map(|r| serde_json::to_value(r).ok())
            .collect(),
        "attendance" => snapshot
            .attendance
            .into_iter()
            .filter_map(|r| serde_json::to_value(r).ok())
            .collect(),
        "audit_logs" => snapshot
            .audit_logs
            .into_iter()
            .filter_map(|r| serde_json::to_value(r).ok())
            .collect(),
        "push_subscriptions" => snapshot
            .push_subscriptions
            .into_iter()
            .filter_map(|r| serde_json::to_value(r).ok())
            .collect(),
        _ => Vec::new(),
    };

    let count = data.len();
    Ok(Json(json!({
        "table": table_name,
        "count": count,
        "data": std::mem::take(&mut data),
    })))
}

async fn backup_status_handler(
    State(state): State<Appstate>,
    user: AuthUser,
) -> Result<Json<Value>, ApiError> {
    user.require_roles(&["admin"])?;
    let status = get_backup_status(Path::new(&state.config.backup_dir));
    Ok(Json(json!(status)))
}

async fn list_backups_handler(
    State(state): State<Appstate>,
    user: AuthUser,
) -> Result<Json<Value>, ApiError> {
    user.require_roles(&["admin"])?;
    let files = list_backup_files(Path::new(&state.config.backup_dir));
    Ok(Json(json!(files)))
}

async fn create_manual_backup_handler(
    State(state): State<Appstate>,
    user: AuthUser,
) -> Result<Json<Value>, ApiError> {
    user.require_roles(&["admin"])?;
    let dir = Path::new(&state.config.backup_dir);
    let file = create_sql_backup(&state.pool, dir, "MANUAL").await?;

    let detail = format!(
        "Backup manual SQL ({}, {} baris, SHA-256: {})",
        file.filename,
        file.total_rows.unwrap_or(0),
        &file.checksum_sha256[..8.min(file.checksum_sha256.len())]
    );
    write_audit(
        &state.pool,
        &user,
        "Backup database",
        None,
        Some(&detail),
        None,
        None,
        None,
    )
    .await;

    Ok(Json(json!({
        "message": "Backup SQL berhasil dibuat",
        "file": file,
    })))
}

async fn update_backup_config_handler(
    State(state): State<Appstate>,
    user: AuthUser,
    Json(payload): Json<UpdateBackupConfigRequest>,
) -> Result<Json<Value>, ApiError> {
    user.require_roles(&["admin"])?;
    let dir = Path::new(&state.config.backup_dir);
    let new_cfg = update_backup_config(dir, &payload)?;

    let detail = format!(
        "Jadwal auto backup: aktif={}, interval={} hari, retensi={}",
        new_cfg.auto_enabled, new_cfg.interval_days, new_cfg.retention_count
    );
    write_audit(
        &state.pool,
        &user,
        "Mengubah konfigurasi backup",
        None,
        Some(&detail),
        None,
        None,
        None,
    )
    .await;

    Ok(Json(json!({
        "message": "Konfigurasi jadwal backup berhasil disimpan",
        "config": new_cfg,
    })))
}

async fn download_backup_file_handler(
    State(state): State<Appstate>,
    AxumPath(filename): AxumPath<String>,
    user: AuthUser,
) -> Result<Response, ApiError> {
    user.require_roles(&["admin"])?;
    let safe_name = sanitize_backup_filename(&filename)
        .map_err(|msg| ApiError::BadRequest(msg.to_string()))?;

    let file_path = Path::new(&state.config.backup_dir).join(&safe_name);
    if !file_path.exists() || !file_path.is_file() {
        return Err(ApiError::NotFound("Berkas backup tidak ditemukan".to_string()));
    }

    let bytes = tokio::fs::read(&file_path)
        .await
        .map_err(|e| ApiError::Internal(format!("Gagal membaca berkas backup: {e}")))?;

    let content_type = if safe_name.ends_with(".zip") {
        "application/zip"
    } else {
        "application/sql; charset=utf-8"
    };

    let mut resp = Response::new(Body::from(bytes));
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(content_type),
    );
    if let Ok(cd) = HeaderValue::from_str(&format!("attachment; filename=\"{safe_name}\"")) {
        resp.headers_mut().insert(header::CONTENT_DISPOSITION, cd);
    }
    Ok(resp)
}

async fn delete_backup_file_handler(
    State(state): State<Appstate>,
    AxumPath(filename): AxumPath<String>,
    user: AuthUser,
) -> Result<Json<Value>, ApiError> {
    user.require_roles(&["admin"])?;
    let safe_name = sanitize_backup_filename(&filename)
        .map_err(|msg| ApiError::BadRequest(msg.to_string()))?;

    let file_path = Path::new(&state.config.backup_dir).join(&safe_name);
    if !file_path.exists() || !file_path.is_file() {
        return Err(ApiError::NotFound("Berkas backup tidak ditemukan".to_string()));
    }

    fs::remove_file(&file_path)
        .map_err(|e| ApiError::Internal(format!("Gagal menghapus berkas backup: {e}")))?;

    let detail = format!("Menghapus berkas backup: {safe_name}");
    write_audit(
        &state.pool,
        &user,
        "Menghapus backup database",
        None,
        Some(&detail),
        None,
        None,
        None,
    )
    .await;

    Ok(Json(json!({
        "message": "Berkas backup berhasil dihapus",
        "filename": safe_name,
    })))
}

async fn record_backup_audit(
    State(state): State<Appstate>,
    user: AuthUser,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    user.require_roles(&["admin"])?;
    let tables_count = payload
        .get("total_tables")
        .and_then(|v| v.as_u64())
        .unwrap_or(BACKUP_TABLES.len() as u64);
    let records_count = payload
        .get("total_records")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let filename = payload
        .get("filename")
        .and_then(|v| v.as_str())
        .unwrap_or("backup_damkar.sql");

    let detail =
        format!("{tables_count} tabel ({records_count} baris data) diexport ke {filename}");
    write_audit(
        &state.pool,
        &user,
        "Backup database",
        None,
        Some(&detail),
        None,
        None,
        None,
    )
    .await;

    Ok(Json(json!({
        "ok": true,
        "message": "Audit log backup berhasil dicatat",
    })))
}

async fn backup_sql_stream(
    State(state): State<Appstate>,
    user: AuthUser,
) -> Result<Response, ApiError> {
    user.require_roles(&["admin"])?;
    let snapshot = fetch_snapshot_from_postgres(&state.pool).await?;
    let sql = render_portable_sql(&snapshot, "MANUAL");
    let fname = format!(
        "damkar_backup_{}_manual.sql",
        Local::now().format("%Y%m%d_%H%M%S")
    );

    let detail = format!("Stream backup SQL langsung ({fname}, {} baris)", snapshot.total_rows());
    write_audit(
        &state.pool,
        &user,
        "Backup database",
        None,
        Some(&detail),
        None,
        None,
        None,
    )
    .await;

    let mut resp = Response::new(Body::from(sql.into_bytes()));
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/sql; charset=utf-8"),
    );
    if let Ok(cd) = HeaderValue::from_str(&format!("attachment; filename=\"{fname}\"")) {
        resp.headers_mut().insert(header::CONTENT_DISPOSITION, cd);
    }
    Ok(resp)
}

pub fn router() -> Router<Appstate> {
    Router::new()
        .route("/audit", get(audit_log))
        .route("/backup/tables", get(get_backup_tables))
        .route("/backup/table/{table_name}", get(get_backup_table_data))
        .route("/backup/status", get(backup_status_handler))
        .route("/backup/list", get(list_backups_handler))
        .route("/backup/create", post(create_manual_backup_handler))
        .route("/backup/config", put(update_backup_config_handler))
        .route("/backup/download/{filename}", get(download_backup_file_handler))
        .route("/backup/{filename}", delete(delete_backup_file_handler))
        .route("/backup/record-audit", post(record_backup_audit))
        .route("/backup", get(backup_sql_stream))
}
