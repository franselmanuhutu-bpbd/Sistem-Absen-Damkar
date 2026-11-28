use std::fs::{self, File};
use std::io::{Read, Write};

use chrono::{Duration, Utc};
use sha2::{Digest, Sha256};

use bpbd_api::config::Config;
use bpbd_api::db;
use bpbd_api::db::backup::{
    AttendanceRow, AuditLogRow, BackupConfigState, DatabaseSnapshot, EmployeeRow,
    PushSubscriptionRow, SubUnitAssignmentRow, TeamAssignmentRow, TeamCommanderRow, TeamRow,
    UpdateBackupConfigRequest, UserRow, calculate_file_sha256, create_sql_backup, format_bytes,
    get_backup_status, is_auto_backup_due, load_backup_config, package_backup_zip,
    prune_old_backups, render_portable_sql, sanitize_backup_filename, update_backup_config,
    write_backup_bundle,
};
use bpbd_api::db::should_init_db;

fn build_sample_snapshot() -> DatabaseSnapshot {
    DatabaseSnapshot {
        source: "Unit Test Fixture".to_string(),
        generated_at: Utc::now(),
        users: vec![UserRow {
            id: "u-1".to_string(),
            name: "O'Brien Admin".to_string(),
            email: "admin@damkar.local".to_string(),
            password_hash: "hash$123".to_string(),
            role: "admin".to_string(),
            status: "ACTIVE".to_string(),
            employee_id: Some("e-1".to_string()),
            created_at: Some("2026-01-01T00:00:00Z".to_string()),
        }],
        teams: vec![TeamRow {
            id: "t-1".to_string(),
            name: "Regu A".to_string(),
            code: "REGU_A".to_string(),
            order: 1,
        }],
        employees: vec![EmployeeRow {
            id: "e-1".to_string(),
            no: 1,
            nama: "Budi 'Api' Santoso".to_string(),
            nip: Some("19900101".to_string()),
            pangkat: Some("Penata Muda".to_string()),
            jabatan: Some("Danru".to_string()),
            status: "ACTIVE".to_string(),
            created_at: Some("2026-01-01T00:00:00Z".to_string()),
        }],
        team_assignments: vec![TeamAssignmentRow {
            id: "ta-1".to_string(),
            employee_id: "e-1".to_string(),
            team_id: "t-1".to_string(),
            start_date: "2026-01-01".to_string(),
            end_date: None,
            created_at: Some("2026-01-01T00:00:00Z".to_string()),
            updated_at: None,
        }],
        team_commanders: vec![TeamCommanderRow {
            id: "tc-1".to_string(),
            team_id: "t-1".to_string(),
            employee_id: "e-1".to_string(),
            start_date: "2026-01-01".to_string(),
            end_date: None,
            created_at: Some("2026-01-01T00:00:00Z".to_string()),
            updated_at: None,
        }],
        sub_unit_assignments: vec![SubUnitAssignmentRow {
            id: "sua-1".to_string(),
            position_id: "KASUBID1".to_string(),
            employee_id: "e-1".to_string(),
            start_date: "2026-01-01".to_string(),
            end_date: None,
            created_at: Some("2026-01-01T00:00:00Z".to_string()),
            updated_at: None,
        }],
        attendance: vec![AttendanceRow {
            id: "att-1".to_string(),
            employee_id: "e-1".to_string(),
            date: "2026-11-28".to_string(),
            status: "HDR".to_string(),
            team_id: Some("t-1".to_string()),
            created_at: Some("2026-11-28T01:00:00Z".to_string()),
            updated_at: None,
            updated_by: Some("admin@damkar.local".to_string()),
        }],
        audit_logs: vec![AuditLogRow {
            id: "log-1".to_string(),
            timestamp: Some("2026-11-28T01:00:00Z".to_string()),
            user_email: Some("admin@damkar.local".to_string()),
            user_name: Some("O'Brien Admin".to_string()),
            action: "UPDATE".to_string(),
            employee_name: Some("Budi 'Api' Santoso".to_string()),
            detail: Some("Line 1\nLine 2 with 'quotes'".to_string()),
            date: Some("2026-11-28".to_string()),
            old_status: None,
            new_status: Some("HDR".to_string()),
        }],
        push_subscriptions: vec![PushSubscriptionRow {
            id: "ps-1".to_string(),
            user_id: Some("u-1".to_string()),
            endpoint: "https://push.example/sub/1".to_string(),
            p256dh: "key123".to_string(),
            auth: "auth123".to_string(),
            user_agent: Some("Mozilla/5.0".to_string()),
            created_at: Some("2026-11-28T01:00:00Z".to_string()),
            updated_at: Some("2026-11-28T01:00:00Z".to_string()),
        }],
    }
}

#[test]
fn test_backup_filename_sanitization_and_path_traversal() {
    assert!(sanitize_backup_filename("damkar_backup_20261128_120000_manual.zip").is_ok());
    assert!(sanitize_backup_filename("damkar_backup_20261128_120000_auto.sql").is_ok());
    assert!(sanitize_backup_filename("my-backup_test.123.zip").is_ok());

    assert!(sanitize_backup_filename("../Cargo.toml").is_err());
    assert!(sanitize_backup_filename("../../etc/passwd").is_err());
    assert!(sanitize_backup_filename("..\\windows\\system32\\cmd.exe").is_err());
    assert!(sanitize_backup_filename("folder/backup.zip").is_err());
    assert!(sanitize_backup_filename("C:\\backup.zip").is_err());

    assert!(sanitize_backup_filename("backup.txt").is_err());
    assert!(sanitize_backup_filename("backup.sh").is_err());
    assert!(sanitize_backup_filename("backup;rm -rf.zip").is_err());
    assert!(sanitize_backup_filename("").is_err());
    assert!(sanitize_backup_filename("   ").is_err());
}

#[test]
fn test_backup_size_formatting() {
    assert_eq!(format_bytes(0), "0 B");
    assert_eq!(format_bytes(512), "512 B");
    assert_eq!(format_bytes(1024), "1.00 KB");
    assert_eq!(format_bytes(1536), "1.50 KB");
    assert_eq!(format_bytes(1024 * 1024), "1.00 MB");
    assert_eq!(format_bytes(5 * 1024 * 1024 + 512 * 1024), "5.50 MB");
    assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.00 GB");
}

#[test]
fn test_sha256_checksum_integrity() {
    let temp_dir = std::env::temp_dir().join(format!(
        "damkar_test_sha_{}",
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    fs::create_dir_all(&temp_dir).expect("create temp test dir");

    let file_path = temp_dir.join("checksum_sample.sql");
    let sample_content = b"BEGIN;\nSET search_path = public;\nCOMMIT;\n";
    fs::write(&file_path, sample_content).expect("write sample content");

    let calculated_hash = calculate_file_sha256(&file_path).expect("calculate sha256");

    let mut hasher = Sha256::new();
    hasher.update(sample_content);
    let expected_hash = hex::encode(hasher.finalize());

    assert_eq!(calculated_hash, expected_hash);

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_backup_retention_pruning() {
    let temp_dir = std::env::temp_dir().join(format!(
        "damkar_test_prune_{}",
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    fs::create_dir_all(&temp_dir).expect("create temp test dir");

    let file_names = vec![
        "damkar_backup_20261110_010000_manual.sql",
        "damkar_backup_20261110_020000_manual.sql",
        "damkar_backup_20261110_030000_manual.sql",
        "damkar_backup_20261110_040000_manual.sql",
        "damkar_backup_20261110_050000_manual.sql",
        "damkar_backup_20261110_060000_manual.sql",
    ];

    for name in &file_names {
        let fpath = temp_dir.join(name);
        let mut f = File::create(&fpath).expect("create dummy file");
        f.write_all(b"-- dummy test sql\n").expect("write dummy");
    }

    let pruned = prune_old_backups(&temp_dir, 3).expect("pruning should succeed");
    assert_eq!(pruned, 3);

    assert!(!temp_dir.join("damkar_backup_20261110_010000_manual.sql").exists());
    assert!(!temp_dir.join("damkar_backup_20261110_020000_manual.sql").exists());
    assert!(!temp_dir.join("damkar_backup_20261110_030000_manual.sql").exists());

    assert!(temp_dir.join("damkar_backup_20261110_040000_manual.sql").exists());
    assert!(temp_dir.join("damkar_backup_20261110_050000_manual.sql").exists());
    assert!(temp_dir.join("damkar_backup_20261110_060000_manual.sql").exists());

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_init_db_cli_flag() {
    assert!(!should_init_db(&["bpbd-api".to_string()]));
    assert!(!should_init_db(&[
        "bpbd-api".to_string(),
        "--other".to_string()
    ]));
    assert!(should_init_db(&[
        "bpbd-api".to_string(),
        "--init-db".to_string()
    ]));
}

#[test]
fn test_auto_backup_due_logic() {
    let now = Utc::now();

    let disabled = BackupConfigState {
        interval_days: 7,
        auto_enabled: false,
        retention_count: 10,
        last_run: None,
        last_status: None,
        next_run: None,
    };
    assert!(!is_auto_backup_due(&disabled, now));

    let never_run = BackupConfigState {
        interval_days: 7,
        auto_enabled: true,
        retention_count: 10,
        last_run: None,
        last_status: None,
        next_run: None,
    };
    assert!(is_auto_backup_due(&never_run, now));

    let eight_days_ago = BackupConfigState {
        interval_days: 7,
        auto_enabled: true,
        retention_count: 10,
        last_run: Some((now - Duration::days(8)).to_rfc3339()),
        last_status: Some("SUCCESS".to_string()),
        next_run: None,
    };
    assert!(is_auto_backup_due(&eight_days_ago, now));

    let two_days_ago = BackupConfigState {
        interval_days: 7,
        auto_enabled: true,
        retention_count: 10,
        last_run: Some((now - Duration::days(2)).to_rfc3339()),
        last_status: Some("SUCCESS".to_string()),
        next_run: None,
    };
    assert!(!is_auto_backup_due(&two_days_ago, now));

    let one_day_interval = BackupConfigState {
        interval_days: 1,
        auto_enabled: true,
        retention_count: 10,
        last_run: Some((now - Duration::days(2)).to_rfc3339()),
        last_status: Some("SUCCESS".to_string()),
        next_run: None,
    };
    assert!(is_auto_backup_due(&one_day_interval, now));
}

#[test]
fn test_backup_config_persistence_and_clamping() {
    let temp_dir = std::env::temp_dir().join(format!(
        "damkar_test_cfg_{}",
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    fs::create_dir_all(&temp_dir).expect("create temp test dir");

    let defaults = load_backup_config(&temp_dir);
    assert_eq!(defaults.interval_days, 7);
    assert!(defaults.auto_enabled);
    assert_eq!(defaults.retention_count, 10);

    let updated = update_backup_config(
        &temp_dir,
        &UpdateBackupConfigRequest {
            interval_days: Some(999),
            auto_enabled: Some(false),
            retention_count: Some(0),
        },
    )
    .expect("update config");

    assert_eq!(updated.interval_days, 365);
    assert!(!updated.auto_enabled);
    assert_eq!(updated.retention_count, 1);
    assert!(updated.next_run.is_none());

    let reloaded = load_backup_config(&temp_dir);
    assert_eq!(reloaded.interval_days, 365);
    assert!(!reloaded.auto_enabled);

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_portable_sql_rendering_escaping_and_fk_order() {
    let snapshot = build_sample_snapshot();
    assert_eq!(snapshot.total_rows(), 9);

    let sql = render_portable_sql(&snapshot, "TEST");

    assert!(sql.contains("SET client_encoding = 'UTF8';"));
    assert!(sql.contains("BEGIN;"));
    assert!(sql.contains("SET search_path = public;"));
    assert!(sql.contains("COMMIT;"));

    let expected_tables = [
        "public.users",
        "public.teams",
        "public.employees",
        "public.team_assignments",
        "public.team_commanders",
        "public.sub_unit_assignments",
        "public.attendance",
        "public.audit_logs",
        "public.push_subscriptions",
    ];
    for tbl in &expected_tables {
        assert!(
            sql.contains(&format!("CREATE TABLE IF NOT EXISTS {tbl}")),
            "Missing DDL for {tbl}"
        );
        assert!(
            sql.contains(&format!("INSERT INTO {tbl} ")),
            "Missing INSERT for {tbl}"
        );
    }

    let index_count = sql.matches("CREATE INDEX IF NOT EXISTS ").count();
    assert_eq!(index_count, 12, "Expected 12 indexes in DDL");

    assert!(sql.contains("\"order\""));
    assert!(sql.contains("'O''Brien Admin'"));
    assert!(sql.contains("'Budi ''Api'' Santoso'"));
    assert!(sql.contains("'Line 1\nLine 2 with ''quotes'''"));

    let pos_users = sql.find("INSERT INTO public.users ").unwrap();
    let pos_teams = sql.find("INSERT INTO public.teams ").unwrap();
    let pos_employees = sql.find("INSERT INTO public.employees ").unwrap();
    let pos_ta = sql.find("INSERT INTO public.team_assignments ").unwrap();
    let pos_tc = sql.find("INSERT INTO public.team_commanders ").unwrap();
    let pos_sua = sql.find("INSERT INTO public.sub_unit_assignments ").unwrap();
    let pos_att = sql.find("INSERT INTO public.attendance ").unwrap();
    let pos_ps = sql.find("INSERT INTO public.push_subscriptions ").unwrap();

    assert!(pos_employees < pos_ta);
    assert!(pos_teams < pos_ta);
    assert!(pos_employees < pos_tc);
    assert!(pos_teams < pos_tc);
    assert!(pos_employees < pos_sua);
    assert!(pos_employees < pos_att);
    assert!(pos_users < pos_ps);

    assert!(!sql.contains("OWNER TO"));
    assert!(!sql.contains("service_role"));
    assert!(!sql.contains("anon"));
    assert!(!sql.contains("authenticated"));
    assert!(!sql.contains("ENABLE ROW LEVEL SECURITY"));
    assert!(!sql.contains("NOTIFY pgrst"));
}

#[test]
fn test_backup_bundle_and_zip_packaging() {
    let temp_dir = std::env::temp_dir().join(format!(
        "damkar_test_bundle_{}",
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    fs::create_dir_all(&temp_dir).expect("create temp dir");

    let snapshot = build_sample_snapshot();
    let summary = write_backup_bundle(&snapshot, &temp_dir, "MANUAL").expect("write bundle");

    assert!(summary.bundle_dir.exists());
    assert!(summary.sql_path.exists());
    assert!(summary.bundle_dir.join("manifest.json").exists());
    assert!(summary.bundle_dir.join("MIGRATION_GUIDE.txt").exists());
    assert_eq!(summary.total_rows, 9);

    let zip_path = temp_dir.join("damkar_test_bundle.zip");
    let (zip_size, zip_sha) = package_backup_zip(
        &summary.sql_path,
        &zip_path,
        &snapshot,
        "MANUAL",
        &summary.sql_sha256,
    )
    .expect("package zip");

    assert!(zip_size > 0);
    assert!(!zip_sha.is_empty());

    let zip_file = File::open(&zip_path).expect("open zip");
    let mut archive = zip::ZipArchive::new(zip_file).expect("read zip archive");

    {
        let mut entry = archive.by_name("database.sql").expect("database.sql in zip");
        let mut content = String::new();
        entry.read_to_string(&mut content).expect("read database.sql");
        assert!(content.contains("INSERT INTO public.employees "));
    }
    {
        let mut entry = archive.by_name("manifest.json").expect("manifest.json in zip");
        let mut content = String::new();
        entry.read_to_string(&mut content).expect("read manifest.json");
        assert!(content.contains(&summary.sql_sha256));
        assert!(content.contains("BPBD DAMKAR MIMIKA"));
    }
    {
        let mut entry = archive
            .by_name("MIGRATION_GUIDE.txt")
            .expect("MIGRATION_GUIDE.txt in zip");
        let mut content = String::new();
        entry.read_to_string(&mut content).expect("read guide");
        assert!(content.contains("DEWACLOUD POSTGRESQL"));
    }

    let _ = fs::remove_dir_all(&temp_dir);
}

#[tokio::test]
async fn test_live_dewacloud_sql_backup_create_list_and_cleanup() {
    let config = Config::load();
    let pool = db::create_pool(&config.database_url)
        .await
        .expect("connect to DewaCloud PostgreSQL");

    let temp_dir = std::env::temp_dir().join(format!(
        "damkar_test_dewacloud_sql_{}",
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    fs::create_dir_all(&temp_dir).expect("create temp dir");

    let item = create_sql_backup(&pool, &temp_dir, "MANUAL")
        .await
        .expect("create SQL backup from DewaCloud");

    assert!(item.filename.ends_with("_manual.sql"));
    assert!(item.size_bytes > 0);
    assert!(item.total_rows.unwrap_or(0) > 0);

    let sql_path = temp_dir.join(&item.filename);
    assert!(sql_path.exists());
    let sql_text = fs::read_to_string(&sql_path).expect("read generated SQL");
    assert!(sql_text.contains("BEGIN;"));
    assert!(sql_text.contains("COMMIT;"));
    assert_eq!(sql_text.matches("CREATE TABLE IF NOT EXISTS public.").count(), 9);
    assert_eq!(
        sql_text.matches("INSERT INTO public.").count(),
        item.total_rows.unwrap_or(0)
    );
    assert!(!sql_text.contains("OWNER TO"));

    let status = get_backup_status(&temp_dir);
    assert_eq!(status.total_backups, 1);
    assert_eq!(status.config.last_status.as_deref(), Some("SUCCESS"));
    assert!(status.config.next_run.is_some());

    let _ = fs::remove_dir_all(&temp_dir);
}
