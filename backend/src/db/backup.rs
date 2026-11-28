use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use uuid::Uuid;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use crate::db::{PORTABLE_SCHEMA_SQL, query};

pub const DEFAULT_INTERVAL_DAYS: u32 = 7;
pub const DEFAULT_RETENTION_COUNT: u32 = 10;
const CONFIG_FILENAME: &str = "backup_config.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UserRow {
    pub id: String,
    pub name: String,
    pub email: String,
    pub password_hash: String,
    pub role: String,
    pub status: String,
    pub employee_id: Option<String>,
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TeamRow {
    pub id: String,
    pub name: String,
    pub code: String,
    #[serde(rename = "order")]
    pub order: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EmployeeRow {
    pub id: String,
    pub no: i32,
    pub nama: String,
    pub nip: Option<String>,
    pub pangkat: Option<String>,
    pub jabatan: Option<String>,
    pub status: String,
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TeamAssignmentRow {
    pub id: String,
    pub employee_id: String,
    pub team_id: String,
    pub start_date: String,
    pub end_date: Option<String>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TeamCommanderRow {
    pub id: String,
    pub team_id: String,
    pub employee_id: String,
    pub start_date: String,
    pub end_date: Option<String>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SubUnitAssignmentRow {
    pub id: String,
    pub position_id: String,
    pub employee_id: String,
    pub start_date: String,
    pub end_date: Option<String>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AttendanceRow {
    pub id: String,
    pub employee_id: String,
    pub date: String,
    pub status: String,
    pub team_id: Option<String>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub updated_by: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditLogRow {
    pub id: String,
    pub timestamp: Option<String>,
    pub user_email: Option<String>,
    pub user_name: Option<String>,
    pub action: String,
    pub employee_name: Option<String>,
    pub detail: Option<String>,
    pub date: Option<String>,
    pub old_status: Option<String>,
    pub new_status: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PushSubscriptionRow {
    pub id: String,
    pub user_id: Option<String>,
    pub endpoint: String,
    pub p256dh: String,
    pub auth: String,
    pub user_agent: Option<String>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DatabaseSnapshot {
    pub source: String,
    pub generated_at: DateTime<Utc>,
    pub users: Vec<UserRow>,
    pub teams: Vec<TeamRow>,
    pub employees: Vec<EmployeeRow>,
    pub team_assignments: Vec<TeamAssignmentRow>,
    pub team_commanders: Vec<TeamCommanderRow>,
    pub sub_unit_assignments: Vec<SubUnitAssignmentRow>,
    pub attendance: Vec<AttendanceRow>,
    pub audit_logs: Vec<AuditLogRow>,
    pub push_subscriptions: Vec<PushSubscriptionRow>,
}

impl DatabaseSnapshot {
    pub fn table_counts(&self) -> Vec<(&'static str, usize)> {
        vec![
            ("users", self.users.len()),
            ("teams", self.teams.len()),
            ("employees", self.employees.len()),
            ("team_assignments", self.team_assignments.len()),
            ("team_commanders", self.team_commanders.len()),
            ("sub_unit_assignments", self.sub_unit_assignments.len()),
            ("attendance", self.attendance.len()),
            ("audit_logs", self.audit_logs.len()),
            ("push_subscriptions", self.push_subscriptions.len()),
        ]
    }

    pub fn total_rows(&self) -> usize {
        self.table_counts().iter().map(|(_, count)| *count).sum()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupSummary {
    pub bundle_dir: PathBuf,
    pub sql_path: PathBuf,
    pub zip_path: Option<PathBuf>,
    pub sql_size_bytes: u64,
    pub sql_size_display: String,
    pub sql_sha256: String,
    pub total_rows: usize,
    pub table_counts: Vec<(String, usize)>,
    pub created_at: String,
    pub trigger_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupConfigState {
    pub interval_days: u32,
    pub auto_enabled: bool,
    pub retention_count: u32,
    pub last_run: Option<String>,
    pub last_status: Option<String>,
    pub next_run: Option<String>,
}

impl Default for BackupConfigState {
    fn default() -> Self {
        Self {
            interval_days: DEFAULT_INTERVAL_DAYS,
            auto_enabled: true,
            retention_count: DEFAULT_RETENTION_COUNT,
            last_run: None,
            last_status: None,
            next_run: Some(Utc::now().to_rfc3339()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateBackupConfigRequest {
    pub interval_days: Option<u32>,
    pub auto_enabled: Option<bool>,
    pub retention_count: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupFileItem {
    pub filename: String,
    pub size_bytes: u64,
    pub size_display: String,
    pub created_at: String,
    pub trigger_type: String,
    pub checksum_sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_rows: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupStatusResponse {
    pub config: BackupConfigState,
    pub files: Vec<BackupFileItem>,
    pub total_backups: usize,
    pub total_backup_bytes: u64,
    pub total_backup_size_display: String,
    pub backup_dir: String,
}

/// Resolve the local backup directory, creating it if it doesn't exist.
pub fn get_backup_dir() -> PathBuf {
    let dir_str = std::env::var("BACKUP_DIR").unwrap_or_else(|_| "./backups".to_string());
    let path = PathBuf::from(dir_str);
    if !path.exists() {
        let _ = fs::create_dir_all(&path);
    }
    path
}

/// Sanitize filename to prevent directory traversal and ensure .zip or .sql extension.
pub fn sanitize_backup_filename(raw_name: &str) -> Result<String, &'static str> {
    let trimmed = raw_name.trim();
    if trimmed.is_empty() {
        return Err("Filename cannot be empty");
    }
    if trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
    {
        return Err("Filename contains forbidden path characters");
    }
    if !(trimmed.ends_with(".zip") || trimmed.ends_with(".sql")) {
        return Err("Backup file must have .zip or .sql extension");
    }
    if !trimmed
        .chars()
        .all(|c| c.is_alphanumeric() || c == '_' || c == '-' || c == '.')
    {
        return Err("Filename contains invalid characters");
    }
    Ok(trimmed.to_string())
}

/// Format bytes into human readable format (B, KB, MB, GB).
pub fn format_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * KB;
    const GB: u64 = 1024 * MB;

    if bytes >= GB {
        format!("{:.2} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.2} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.2} KB", bytes as f64 / KB as f64)
    } else {
        format!("{bytes} B")
    }
}

/// Calculate SHA-256 checksum of a file.
pub fn calculate_file_sha256(path: &Path) -> Result<String, std::io::Error> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 8192];

    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }

    Ok(hex::encode(hasher.finalize()))
}

/// Prune old backup files (.zip or .sql) exceeding retention limit.
pub fn prune_old_backups(backup_dir: &Path, max_retention: usize) -> anyhow::Result<usize> {
    if max_retention == 0 {
        return Ok(0);
    }

    let mut files = Vec::new();
    if let Ok(entries) = fs::read_dir(backup_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                if let Some(fname) = path.file_name().and_then(|n| n.to_str()) {
                    if fname.ends_with(".zip") || fname.ends_with(".sql") {
                        files.push(path);
                    }
                }
            }
        }
    }

    files.sort_by(|a, b| b.file_name().cmp(&a.file_name()));

    let mut deleted_count = 0;
    if files.len() > max_retention {
        for old_file in &files[max_retention..] {
            if fs::remove_file(old_file).is_ok() {
                tracing::info!("Pruned old backup file: {:?}", old_file.file_name());
                deleted_count += 1;
            }
        }
    }

    Ok(deleted_count)
}

fn compute_next_run(auto_enabled: bool, interval_days: u32, last_run: &Option<String>) -> Option<String> {
    if !auto_enabled {
        return None;
    }
    if let Some(lr) = last_run {
        if let Ok(parsed) = DateTime::parse_from_rfc3339(lr) {
            let next = parsed.with_timezone(&Utc) + chrono::Duration::days(interval_days as i64);
            return Some(next.to_rfc3339());
        }
    }
    Some(Utc::now().to_rfc3339())
}

pub fn load_backup_config(backup_dir: &Path) -> BackupConfigState {
    let path = backup_dir.join(CONFIG_FILENAME);
    let mut cfg = if let Ok(raw) = fs::read_to_string(&path) {
        serde_json::from_str::<BackupConfigState>(&raw).unwrap_or_default()
    } else {
        BackupConfigState::default()
    };

    cfg.interval_days = cfg.interval_days.clamp(1, 365);
    cfg.retention_count = cfg.retention_count.clamp(1, 100);
    cfg.next_run = compute_next_run(cfg.auto_enabled, cfg.interval_days, &cfg.last_run);
    cfg
}

pub fn save_backup_config(backup_dir: &Path, cfg: &BackupConfigState) -> anyhow::Result<()> {
    fs::create_dir_all(backup_dir)?;
    let path = backup_dir.join(CONFIG_FILENAME);
    let serialized = serde_json::to_string_pretty(cfg)?;
    fs::write(path, serialized)?;
    Ok(())
}

pub fn update_backup_config(
    backup_dir: &Path,
    req: &UpdateBackupConfigRequest,
) -> anyhow::Result<BackupConfigState> {
    let mut cfg = load_backup_config(backup_dir);
    if let Some(interval) = req.interval_days {
        cfg.interval_days = interval.clamp(1, 365);
    }
    if let Some(auto) = req.auto_enabled {
        cfg.auto_enabled = auto;
    }
    if let Some(ret) = req.retention_count {
        cfg.retention_count = ret.clamp(1, 100);
    }
    cfg.next_run = compute_next_run(cfg.auto_enabled, cfg.interval_days, &cfg.last_run);
    save_backup_config(backup_dir, &cfg)?;
    Ok(cfg)
}

pub fn is_auto_backup_due(config: &BackupConfigState, now: DateTime<Utc>) -> bool {
    if !config.auto_enabled {
        return false;
    }
    match &config.last_run {
        Some(lr) => match DateTime::parse_from_rfc3339(lr) {
            Ok(last_dt) => {
                let diff = now.signed_duration_since(last_dt.with_timezone(&Utc));
                diff >= chrono::Duration::days(config.interval_days as i64)
            }
            Err(_) => true,
        },
        None => true,
    }
}

/// List all backup `.sql` and `.zip` files in `backup_dir` (newest first).
pub fn list_backup_files(backup_dir: &Path) -> Vec<BackupFileItem> {
    let mut items = Vec::new();
    if let Ok(entries) = fs::read_dir(backup_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                if let Some(fname) = path.file_name().and_then(|n| n.to_str()) {
                    if fname.ends_with(".sql") || fname.ends_with(".zip") {
                        let metadata = entry.metadata().ok();
                        let size_bytes = metadata.as_ref().map(|m| m.len()).unwrap_or(0);
                        let created_at = metadata
                            .and_then(|m| m.modified().or_else(|_| m.created()).ok())
                            .map(|st| DateTime::<Utc>::from(st).to_rfc3339())
                            .unwrap_or_else(|| Utc::now().to_rfc3339());
                        let trigger_type = if fname.to_lowercase().contains("auto") {
                            "AUTO".to_string()
                        } else {
                            "MANUAL".to_string()
                        };
                        let checksum =
                            calculate_file_sha256(&path).unwrap_or_else(|_| "-".to_string());

                        items.push(BackupFileItem {
                            filename: fname.to_string(),
                            size_bytes,
                            size_display: format_bytes(size_bytes),
                            created_at,
                            trigger_type,
                            checksum_sha256: checksum,
                            total_rows: None,
                        });
                    }
                }
            }
        }
    }
    items.sort_by(|a, b| b.filename.cmp(&a.filename));
    items
}

pub fn get_backup_status(backup_dir: &Path) -> BackupStatusResponse {
    let config = load_backup_config(backup_dir);
    let files = list_backup_files(backup_dir);
    let total_backups = files.len();
    let total_backup_bytes: u64 = files.iter().map(|f| f.size_bytes).sum();

    BackupStatusResponse {
        config,
        files,
        total_backups,
        total_backup_bytes,
        total_backup_size_display: format_bytes(total_backup_bytes),
        backup_dir: backup_dir.to_string_lossy().to_string(),
    }
}

/// Create a full portable `.sql` backup from DewaCloud PostgreSQL into `backup_dir`.
pub async fn create_sql_backup(
    pool: &PgPool,
    backup_dir: &Path,
    trigger_type: &str,
) -> anyhow::Result<BackupFileItem> {
    fs::create_dir_all(backup_dir)?;

    let snapshot = fetch_snapshot_from_postgres(pool).await?;
    let now = snapshot.generated_at;
    let timestamp = now.format("%Y%m%d_%H%M%S");
    let filename = format!(
        "damkar_backup_{}_{}.sql",
        timestamp,
        trigger_type.to_lowercase()
    );
    let out_path = backup_dir.join(&filename);

    let sql_content = render_portable_sql(&snapshot, trigger_type);
    fs::write(&out_path, sql_content.as_bytes())?;

    let size_bytes = fs::metadata(&out_path)?.len();
    let checksum = calculate_file_sha256(&out_path)?;

    let mut cfg = load_backup_config(backup_dir);
    cfg.last_run = Some(now.to_rfc3339());
    cfg.last_status = Some("SUCCESS".to_string());
    cfg.next_run = compute_next_run(cfg.auto_enabled, cfg.interval_days, &cfg.last_run);
    let _ = save_backup_config(backup_dir, &cfg);

    let _ = prune_old_backups(backup_dir, cfg.retention_count as usize);

    tracing::info!(
        "SQL backup created: {} ({}, {} rows, SHA256: {})",
        filename,
        format_bytes(size_bytes),
        snapshot.total_rows(),
        &checksum[..8.min(checksum.len())]
    );

    Ok(BackupFileItem {
        filename,
        size_bytes,
        size_display: format_bytes(size_bytes),
        created_at: now.to_rfc3339(),
        trigger_type: trigger_type.to_uppercase(),
        checksum_sha256: checksum,
        total_rows: Some(snapshot.total_rows()),
    })
}

/// Periodic background task checking every 30 minutes if a 7-day auto SQL backup is due.
pub async fn start_backup_scheduler(pool: PgPool, backup_dir: PathBuf) {
    tracing::info!(
        "Automated SQL backup scheduler initialized (dir: {}, checking every 30 minutes).",
        backup_dir.display()
    );

    loop {
        let now = Utc::now();
        let mut cfg = load_backup_config(&backup_dir);

        if is_auto_backup_due(&cfg, now) {
            tracing::info!(
                "Auto SQL backup is due (interval: {} days). Creating backup...",
                cfg.interval_days
            );
            match create_sql_backup(&pool, &backup_dir, "AUTO").await {
                Ok(file) => {
                    tracing::info!("Scheduled auto SQL backup completed: {}", file.filename);
                    let detail = format!(
                        "Backup otomatis SQL ({}) berhasil dibuat ({})",
                        file.filename, file.size_display
                    );
                    let _ = query(
                        "INSERT INTO public.audit_logs (id, timestamp, user_email, user_name, action, detail)
                         VALUES ($1, NOW(), 'system@damkar.local', 'SYSTEM_SCHEDULER', 'Backup database', $2);",
                    )
                    .bind(Uuid::new_v4().to_string())
                    .bind(&detail)
                    .execute(&pool)
                    .await;
                }
                Err(e) => {
                    tracing::error!("Scheduled auto SQL backup failed: {e}");
                    cfg.last_status = Some(format!("FAILED: {e}"));
                    let _ = save_backup_config(&backup_dir, &cfg);
                }
            }
        }

        tokio::time::sleep(Duration::from_secs(1800)).await;
    }
}

fn format_opt_ts(ts: Option<DateTime<Utc>>) -> Option<String> {
    ts.map(|dt| dt.to_rfc3339())
}

/// Strictly read-only retrieval of all 9 DAMKAR tables from a PostgreSQL pool.
pub async fn fetch_snapshot_from_postgres(pool: &PgPool) -> anyhow::Result<DatabaseSnapshot> {
    let user_rows = query(
        "SELECT id, name, email, password_hash, role, status, employee_id, created_at FROM public.users ORDER BY id ASC;",
    )
    .fetch_all(pool)
    .await?;
    let users = user_rows
        .into_iter()
        .map(|r| UserRow {
            id: r.get(0),
            name: r.get(1),
            email: r.get(2),
            password_hash: r.get(3),
            role: r.get(4),
            status: r.get(5),
            employee_id: r.get(6),
            created_at: format_opt_ts(r.get(7)),
        })
        .collect();

    let team_rows =
        query("SELECT id, name, code, \"order\" FROM public.teams ORDER BY id ASC;")
            .fetch_all(pool)
            .await?;
    let teams = team_rows
        .into_iter()
        .map(|r| TeamRow {
            id: r.get(0),
            name: r.get(1),
            code: r.get(2),
            order: r.get(3),
        })
        .collect();

    let emp_rows = query(
        "SELECT id, no, nama, nip, pangkat, jabatan, status, created_at FROM public.employees ORDER BY id ASC;",
    )
    .fetch_all(pool)
    .await?;
    let employees = emp_rows
        .into_iter()
        .map(|r| EmployeeRow {
            id: r.get(0),
            no: r.get(1),
            nama: r.get(2),
            nip: r.get(3),
            pangkat: r.get(4),
            jabatan: r.get(5),
            status: r.get(6),
            created_at: format_opt_ts(r.get(7)),
        })
        .collect();

    let ta_rows = query(
        "SELECT id, employee_id, team_id, start_date, end_date, created_at, updated_at FROM public.team_assignments ORDER BY id ASC;",
    )
    .fetch_all(pool)
    .await?;
    let team_assignments = ta_rows
        .into_iter()
        .map(|r| TeamAssignmentRow {
            id: r.get(0),
            employee_id: r.get(1),
            team_id: r.get(2),
            start_date: r.get(3),
            end_date: r.get(4),
            created_at: format_opt_ts(r.get(5)),
            updated_at: format_opt_ts(r.get(6)),
        })
        .collect();

    let tc_rows = query(
        "SELECT id, team_id, employee_id, start_date, end_date, created_at, updated_at FROM public.team_commanders ORDER BY id ASC;",
    )
    .fetch_all(pool)
    .await?;
    let team_commanders = tc_rows
        .into_iter()
        .map(|r| TeamCommanderRow {
            id: r.get(0),
            team_id: r.get(1),
            employee_id: r.get(2),
            start_date: r.get(3),
            end_date: r.get(4),
            created_at: format_opt_ts(r.get(5)),
            updated_at: format_opt_ts(r.get(6)),
        })
        .collect();

    let sua_rows = query(
        "SELECT id, position_id, employee_id, start_date, end_date, created_at, updated_at FROM public.sub_unit_assignments ORDER BY id ASC;",
    )
    .fetch_all(pool)
    .await?;
    let sub_unit_assignments = sua_rows
        .into_iter()
        .map(|r| SubUnitAssignmentRow {
            id: r.get(0),
            position_id: r.get(1),
            employee_id: r.get(2),
            start_date: r.get(3),
            end_date: r.get(4),
            created_at: format_opt_ts(r.get(5)),
            updated_at: format_opt_ts(r.get(6)),
        })
        .collect();

    let att_rows = query(
        "SELECT id, employee_id, date, status, team_id, created_at, updated_at, updated_by FROM public.attendance ORDER BY id ASC;",
    )
    .fetch_all(pool)
    .await?;
    let attendance = att_rows
        .into_iter()
        .map(|r| AttendanceRow {
            id: r.get(0),
            employee_id: r.get(1),
            date: r.get(2),
            status: r.get(3),
            team_id: r.get(4),
            created_at: format_opt_ts(r.get(5)),
            updated_at: format_opt_ts(r.get(6)),
            updated_by: r.get(7),
        })
        .collect();

    let audit_rows = query(
        "SELECT id, timestamp, user_email, user_name, action, employee_name, detail, date, old_status, new_status FROM public.audit_logs ORDER BY id ASC;",
    )
    .fetch_all(pool)
    .await?;
    let audit_logs = audit_rows
        .into_iter()
        .map(|r| AuditLogRow {
            id: r.get(0),
            timestamp: format_opt_ts(r.get(1)),
            user_email: r.get(2),
            user_name: r.get(3),
            action: r.get(4),
            employee_name: r.get(5),
            detail: r.get(6),
            date: r.get(7),
            old_status: r.get(8),
            new_status: r.get(9),
        })
        .collect();

    let push_rows = query(
        "SELECT id, user_id, endpoint, p256dh, auth, user_agent, created_at, updated_at FROM public.push_subscriptions ORDER BY id ASC;",
    )
    .fetch_all(pool)
    .await?;
    let push_subscriptions = push_rows
        .into_iter()
        .map(|r| PushSubscriptionRow {
            id: r.get(0),
            user_id: r.get(1),
            endpoint: r.get(2),
            p256dh: r.get(3),
            auth: r.get(4),
            user_agent: r.get(5),
            created_at: format_opt_ts(r.get(6)),
            updated_at: format_opt_ts(r.get(7)),
        })
        .collect();

    Ok(DatabaseSnapshot {
        source: "DewaCloud PostgreSQL".to_string(),
        generated_at: Utc::now(),
        users,
        teams,
        employees,
        team_assignments,
        team_commanders,
        sub_unit_assignments,
        attendance,
        audit_logs,
        push_subscriptions,
    })
}

/// Escape single quotes and strip NUL bytes for portable PostgreSQL string literals.
pub fn escape_sql_string(val: &str) -> String {
    val.replace('\0', "").replace('\'', "''")
}

pub fn sql_text(val: &str) -> String {
    format!("'{}'", escape_sql_string(val))
}

pub fn sql_opt_text(val: &Option<String>) -> String {
    match val {
        Some(v) => sql_text(v),
        None => "NULL".to_string(),
    }
}

/// Render a complete, self-contained, DewaCloud-portable PostgreSQL SQL script (DDL + indexes + data).
pub fn render_portable_sql(snapshot: &DatabaseSnapshot, trigger_type: &str) -> String {
    let mut sql = String::with_capacity(256 * 1024);

    sql.push_str("-- ========================================================\n");
    sql.push_str("-- BPBD DAMKAR MIMIKA - SISTEM ABSENSI PERSONEL\n");
    sql.push_str("-- Universal Portable PostgreSQL Backup (DewaCloud Ready)\n");
    sql.push_str(&format!("-- Generated At   : {}\n", snapshot.generated_at.to_rfc3339()));
    sql.push_str(&format!("-- Trigger Type   : {}\n", trigger_type.to_uppercase()));
    sql.push_str(&format!("-- Source         : {}\n", snapshot.source));
    sql.push_str(&format!("-- Total Rows     : {}\n", snapshot.total_rows()));
    sql.push_str("-- Target Schema  : public\n");
    sql.push_str("-- Portability    : No hardcoded user roles, clean transactional\n");
    sql.push_str("-- ========================================================\n\n");

    sql.push_str("SET client_encoding = 'UTF8';\n");
    sql.push_str("SET standard_conforming_strings = on;\n");
    sql.push_str("SET check_function_bodies = false;\n");
    sql.push_str("SET client_min_messages = warning;\n\n");

    sql.push_str("BEGIN;\n\n");
    sql.push_str("SET search_path = public;\n\n");

    sql.push_str("-- --------------------------------------------------------\n");
    sql.push_str("-- Schema DDL (Tables & Indexes)\n");
    sql.push_str("-- --------------------------------------------------------\n");
    sql.push_str(PORTABLE_SCHEMA_SQL.trim());
    sql.push_str("\n\n");

    sql.push_str(&format!("-- Data dump for: public.users ({} rows)\n", snapshot.users.len()));
    for u in &snapshot.users {
        sql.push_str(&format!(
            "INSERT INTO public.users (id, name, email, password_hash, role, status, employee_id, created_at) VALUES ({}, {}, {}, {}, {}, {}, {}, {}) ON CONFLICT (id) DO NOTHING;\n",
            sql_text(&u.id),
            sql_text(&u.name),
            sql_text(&u.email),
            sql_text(&u.password_hash),
            sql_text(&u.role),
            sql_text(&u.status),
            sql_opt_text(&u.employee_id),
            sql_opt_text(&u.created_at),
        ));
    }
    sql.push('\n');

    sql.push_str(&format!("-- Data dump for: public.teams ({} rows)\n", snapshot.teams.len()));
    for t in &snapshot.teams {
        sql.push_str(&format!(
            "INSERT INTO public.teams (id, name, code, \"order\") VALUES ({}, {}, {}, {}) ON CONFLICT (id) DO NOTHING;\n",
            sql_text(&t.id),
            sql_text(&t.name),
            sql_text(&t.code),
            t.order,
        ));
    }
    sql.push('\n');

    sql.push_str(&format!("-- Data dump for: public.employees ({} rows)\n", snapshot.employees.len()));
    for e in &snapshot.employees {
        sql.push_str(&format!(
            "INSERT INTO public.employees (id, no, nama, nip, pangkat, jabatan, status, created_at) VALUES ({}, {}, {}, {}, {}, {}, {}, {}) ON CONFLICT (id) DO NOTHING;\n",
            sql_text(&e.id),
            e.no,
            sql_text(&e.nama),
            sql_opt_text(&e.nip),
            sql_opt_text(&e.pangkat),
            sql_opt_text(&e.jabatan),
            sql_text(&e.status),
            sql_opt_text(&e.created_at),
        ));
    }
    sql.push('\n');

    sql.push_str(&format!(
        "-- Data dump for: public.team_assignments ({} rows)\n",
        snapshot.team_assignments.len()
    ));
    for ta in &snapshot.team_assignments {
        sql.push_str(&format!(
            "INSERT INTO public.team_assignments (id, employee_id, team_id, start_date, end_date, created_at, updated_at) VALUES ({}, {}, {}, {}, {}, {}, {}) ON CONFLICT (id) DO NOTHING;\n",
            sql_text(&ta.id),
            sql_text(&ta.employee_id),
            sql_text(&ta.team_id),
            sql_text(&ta.start_date),
            sql_opt_text(&ta.end_date),
            sql_opt_text(&ta.created_at),
            sql_opt_text(&ta.updated_at),
        ));
    }
    sql.push('\n');

    sql.push_str(&format!(
        "-- Data dump for: public.team_commanders ({} rows)\n",
        snapshot.team_commanders.len()
    ));
    for tc in &snapshot.team_commanders {
        sql.push_str(&format!(
            "INSERT INTO public.team_commanders (id, team_id, employee_id, start_date, end_date, created_at, updated_at) VALUES ({}, {}, {}, {}, {}, {}, {}) ON CONFLICT (id) DO NOTHING;\n",
            sql_text(&tc.id),
            sql_text(&tc.team_id),
            sql_text(&tc.employee_id),
            sql_text(&tc.start_date),
            sql_opt_text(&tc.end_date),
            sql_opt_text(&tc.created_at),
            sql_opt_text(&tc.updated_at),
        ));
    }
    sql.push('\n');

    sql.push_str(&format!(
        "-- Data dump for: public.sub_unit_assignments ({} rows)\n",
        snapshot.sub_unit_assignments.len()
    ));
    for sua in &snapshot.sub_unit_assignments {
        sql.push_str(&format!(
            "INSERT INTO public.sub_unit_assignments (id, position_id, employee_id, start_date, end_date, created_at, updated_at) VALUES ({}, {}, {}, {}, {}, {}, {}) ON CONFLICT (id) DO NOTHING;\n",
            sql_text(&sua.id),
            sql_text(&sua.position_id),
            sql_text(&sua.employee_id),
            sql_text(&sua.start_date),
            sql_opt_text(&sua.end_date),
            sql_opt_text(&sua.created_at),
            sql_opt_text(&sua.updated_at),
        ));
    }
    sql.push('\n');

    sql.push_str(&format!(
        "-- Data dump for: public.attendance ({} rows)\n",
        snapshot.attendance.len()
    ));
    for att in &snapshot.attendance {
        sql.push_str(&format!(
            "INSERT INTO public.attendance (id, employee_id, date, status, team_id, created_at, updated_at, updated_by) VALUES ({}, {}, {}, {}, {}, {}, {}, {}) ON CONFLICT (id) DO NOTHING;\n",
            sql_text(&att.id),
            sql_text(&att.employee_id),
            sql_text(&att.date),
            sql_text(&att.status),
            sql_opt_text(&att.team_id),
            sql_opt_text(&att.created_at),
            sql_opt_text(&att.updated_at),
            sql_opt_text(&att.updated_by),
        ));
    }
    sql.push('\n');

    sql.push_str(&format!(
        "-- Data dump for: public.audit_logs ({} rows)\n",
        snapshot.audit_logs.len()
    ));
    for log in &snapshot.audit_logs {
        sql.push_str(&format!(
            "INSERT INTO public.audit_logs (id, timestamp, user_email, user_name, action, employee_name, detail, date, old_status, new_status) VALUES ({}, {}, {}, {}, {}, {}, {}, {}, {}, {}) ON CONFLICT (id) DO NOTHING;\n",
            sql_text(&log.id),
            sql_opt_text(&log.timestamp),
            sql_opt_text(&log.user_email),
            sql_opt_text(&log.user_name),
            sql_text(&log.action),
            sql_opt_text(&log.employee_name),
            sql_opt_text(&log.detail),
            sql_opt_text(&log.date),
            sql_opt_text(&log.old_status),
            sql_opt_text(&log.new_status),
        ));
    }
    sql.push('\n');

    sql.push_str(&format!(
        "-- Data dump for: public.push_subscriptions ({} rows)\n",
        snapshot.push_subscriptions.len()
    ));
    for ps in &snapshot.push_subscriptions {
        sql.push_str(&format!(
            "INSERT INTO public.push_subscriptions (id, user_id, endpoint, p256dh, auth, user_agent, created_at, updated_at) VALUES ({}, {}, {}, {}, {}, {}, {}, {}) ON CONFLICT (id) DO NOTHING;\n",
            sql_text(&ps.id),
            sql_opt_text(&ps.user_id),
            sql_text(&ps.endpoint),
            sql_text(&ps.p256dh),
            sql_text(&ps.auth),
            sql_opt_text(&ps.user_agent),
            sql_opt_text(&ps.created_at),
            sql_opt_text(&ps.updated_at),
        ));
    }
    sql.push('\n');

    sql.push_str("COMMIT;\n");
    sql.push_str("-- ========================================================\n");
    sql.push_str("-- BACKUP FINISHED SUCCESSFULLY\n");
    sql.push_str("-- ========================================================\n");

    sql
}

fn build_manifest_json(
    snapshot: &DatabaseSnapshot,
    trigger_type: &str,
    db_checksum: &str,
) -> serde_json::Value {
    let counts_map: serde_json::Map<String, serde_json::Value> = snapshot
        .table_counts()
        .into_iter()
        .map(|(k, v)| (k.to_string(), serde_json::json!(v)))
        .collect();

    serde_json::json!({
        "system": "BPBD DAMKAR MIMIKA - SISTEM ABSENSI",
        "description": "Arsip Cadangan Basis Data PostgreSQL (Portabel untuk DewaCloud)",
        "version": "1.0",
        "createdAt": snapshot.generated_at.to_rfc3339(),
        "triggerType": trigger_type.to_uppercase(),
        "source": snapshot.source,
        "databaseFile": "database.sql",
        "databaseSha256": db_checksum,
        "totalRows": snapshot.total_rows(),
        "tableCounts": counts_map,
    })
}

fn build_migration_guide(
    snapshot: &DatabaseSnapshot,
    trigger_type: &str,
    db_checksum: &str,
) -> String {
    let counts_summary: Vec<String> = snapshot
        .table_counts()
        .into_iter()
        .map(|(name, count)| format!("  - {name}: {count} baris"))
        .collect();

    format!(
        r#"================================================================================
BPBD DAMKAR MIMIKA - PANDUAN RESTORASI & MIGRASI KE DEWACLOUD POSTGRESQL
================================================================================
Arsip cadangan ini memuat snapshot lengkap (skema + seluruh data) dari sistem
Absensi DAMKAR Mimika.

INFORMASI ARSIP:
- Tanggal Dibuat     : {}
- Tipe Pemicu        : {}
- Sumber Data        : {}
- SHA-256 database.sql: {}
- Total Baris        : {}
{}

STRUKTUR BERKAS:
├── database.sql         (Dump SQL portabel skema public + seluruh data)
├── manifest.json        (Metadata verifikasi checksum dan jumlah baris)
└── MIGRATION_GUIDE.txt  (Petunjuk migrasi ini)

--------------------------------------------------------------------------------
LANGKAH IMPOR KE DEWACLOUD POSTGRESQL:
--------------------------------------------------------------------------------
1. Pastikan database target di DewaCloud sudah tersedia (contoh: `postgres`).
2. Impor file `database.sql` menggunakan psql:
   psql -h <DEWACLOUD_HOST> -p <DEWACLOUD_PORT> -U <DEWACLOUD_USER> -d <DEWACLOUD_DB> -f database.sql

   Atau buka `database.sql` melalui pgAdmin / DBeaver Query Tool lalu jalankan.

3. Catatan Keamanan:
   - File `database.sql` bersifat transaksional (`BEGIN; ... COMMIT;`) dan
     menggunakan `ON CONFLICT (id) DO NOTHING`.
   - Tidak ada statement `OWNER TO` ataupun kebijakan RLS spesifik Supabase.
   - Setelah data terimpor, jalankan server Rust Axum TANPA `--init-db`
     (gunakan `--init-db` hanya jika perlu membuat ulang tabel dari nol pada DB kosong).
================================================================================
"#,
        snapshot.generated_at.to_rfc3339(),
        trigger_type.to_uppercase(),
        snapshot.source,
        db_checksum,
        snapshot.total_rows(),
        counts_summary.join("\n"),
    )
}

/// Write a backup directory bundle (`database.sql`, `manifest.json`, `MIGRATION_GUIDE.txt`).
pub fn write_backup_bundle(
    snapshot: &DatabaseSnapshot,
    base_dir: &Path,
    trigger_type: &str,
) -> anyhow::Result<BackupSummary> {
    fs::create_dir_all(base_dir)?;

    let timestamp = snapshot.generated_at.format("%Y%m%d_%H%M%S");
    let bundle_name = format!("damkar_backup_{}_{}", timestamp, trigger_type.to_lowercase());
    let bundle_dir = base_dir.join(bundle_name);
    fs::create_dir_all(&bundle_dir)?;

    let sql_path = bundle_dir.join("database.sql");
    let sql_content = render_portable_sql(snapshot, trigger_type);
    fs::write(&sql_path, sql_content.as_bytes())?;

    let sql_size_bytes = fs::metadata(&sql_path)?.len();
    let sql_sha256 = calculate_file_sha256(&sql_path)?;

    let manifest = build_manifest_json(snapshot, trigger_type, &sql_sha256);
    fs::write(
        bundle_dir.join("manifest.json"),
        serde_json::to_string_pretty(&manifest)?.as_bytes(),
    )?;

    let guide = build_migration_guide(snapshot, trigger_type, &sql_sha256);
    fs::write(bundle_dir.join("MIGRATION_GUIDE.txt"), guide.as_bytes())?;

    let table_counts = snapshot
        .table_counts()
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();

    Ok(BackupSummary {
        bundle_dir,
        sql_path,
        zip_path: None,
        sql_size_bytes,
        sql_size_display: format_bytes(sql_size_bytes),
        sql_sha256,
        total_rows: snapshot.total_rows(),
        table_counts,
        created_at: snapshot.generated_at.to_rfc3339(),
        trigger_type: trigger_type.to_uppercase(),
    })
}

/// Package `database.sql`, `manifest.json`, and `MIGRATION_GUIDE.txt` into a single `.zip` archive.
pub fn package_backup_zip(
    sql_path: &Path,
    zip_path: &Path,
    snapshot: &DatabaseSnapshot,
    trigger_type: &str,
    db_checksum: &str,
) -> anyhow::Result<(u64, String)> {
    let zip_file = File::create(zip_path)?;
    let mut zip = ZipWriter::new(zip_file);
    let file_options =
        SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    zip.start_file("database.sql", file_options)?;
    let mut sql_file = File::open(sql_path)?;
    std::io::copy(&mut sql_file, &mut zip)?;

    let manifest = build_manifest_json(snapshot, trigger_type, db_checksum);
    zip.start_file("manifest.json", file_options)?;
    zip.write_all(serde_json::to_string_pretty(&manifest)?.as_bytes())?;

    let guide = build_migration_guide(snapshot, trigger_type, db_checksum);
    zip.start_file("MIGRATION_GUIDE.txt", file_options)?;
    zip.write_all(guide.as_bytes())?;

    zip.finish()?;

    let zip_size = fs::metadata(zip_path)?.len();
    let zip_checksum = calculate_file_sha256(zip_path)?;
    Ok((zip_size, zip_checksum))
}
