use std::io::Cursor;

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use calamine::{Data, Reader, Xlsx, open_workbook_from_rs};
use sqlx::Row;
use tower::ServiceExt;

use bpbd_api::appstate::Appstate;
use bpbd_api::config::Config;
use bpbd_api::db;
use bpbd_api::models::AuthUser;
use bpbd_api::routes;
use bpbd_api::services::MiniRedisService;
use bpbd_api::services::auth::{create_token, decode_token, hash_password, verify_password};
use bpbd_api::services::domain::{
    KasubidDetailRow, KasubidMonthlyRow, KasubidPositionRecap, KasubidRecapResult,
    RecapBreakdownRow, RecapResult, RecapRow, StatusTotals,
};
use bpbd_api::services::export_excel::{
    ExcelDetailRow, generate_kasubid_excel, generate_recap_excel, sanitize_excel_cell,
};
use bpbd_api::services::export_pdf::{PdfDetailRow, generate_kasubid_pdf, generate_recap_pdf};

fn sample_recap_data(row_count: usize) -> RecapResult {
    let mut rows = Vec::with_capacity(row_count);
    let mut breakdown = Vec::with_capacity(row_count);

    for i in 1..=row_count {
        let nama = if i == 1 {
            "=SUM(A1) Budi Santoso".to_string()
        } else {
            format!("Personel Damkar #{i}")
        };
        rows.push(RecapRow {
            employee_id: format!("emp-{i}"),
            no: i as i32,
            nip: format!("199001012025061{:03}", i),
            nama: nama.clone(),
            jabatan: "Petugas Pemadam".to_string(),
            pangkat: "Pengatur".to_string(),
            category: "Staff".to_string(),
            team_ids: vec!["t-1".to_string()],
            regu: if i % 2 == 0 {
                "Regu A \u{2192} Regu B".to_string()
            } else {
                "Regu A - Shift 1".to_string()
            },
            hdr: 20,
            off: 8,
            skt: 1,
            tk: 0,
            izn: 1,
            dl: 0,
            total: 30,
            jumlah_hari_kerja: 22,
            total_kehadiran: 20,
            persentase_kehadiran: 90.91,
        });

        breakdown.push(RecapBreakdownRow {
            employee_id: format!("emp-{i}"),
            no: i as i32,
            nip: format!("199001012025061{:03}", i),
            nama,
            team_id: Some("t-1".to_string()),
            regu: "Regu A".to_string(),
            category: "Staff".to_string(),
            month: "2026-11".to_string(),
            month_label: "November 2026".to_string(),
            hdr: 20,
            off: 8,
            skt: 1,
            tk: 0,
            izn: 1,
            dl: 0,
            total: 30,
            jumlah_hari_kerja: 22,
            total_kehadiran: 20,
            persentase_kehadiran: 90.91,
        });
    }

    RecapResult {
        months: vec!["2026-11".to_string()],
        rows,
        breakdown,
        grand_total: StatusTotals {
            hdr: 20 * row_count as i64,
            off: 8 * row_count as i64,
            skt: row_count as i64,
            tk: 0,
            izn: row_count as i64,
            dl: 0,
        },
        total_pegawai: row_count,
        period_label: "November 2026".to_string(),
        jumlah_hari_kerja: 30,
    }
}

fn sample_kasubid_data() -> KasubidRecapResult {
    KasubidRecapResult {
        months: vec!["2026-10".to_string(), "2026-11".to_string()],
        positions: vec![
            KasubidPositionRecap {
                position_id: "KASUBID1".to_string(),
                label: "Kasubid 1".to_string(),
                holders: vec!["Pejabat Satu".to_string()],
                nama: "Pejabat Satu".to_string(),
                hdr: 42,
                off: 16,
                skt: 1,
                tk: 0,
                izn: 1,
                dl: 1,
                jumlah_hari_kerja: 45,
                total_kehadiran: 42,
                persentase_kehadiran: 93.33,
                total: 61,
                monthly: vec![
                    KasubidMonthlyRow {
                        month: "2026-10".to_string(),
                        month_label: "Oktober 2026".to_string(),
                        hdr: 22,
                        off: 8,
                        skt: 0,
                        tk: 0,
                        izn: 1,
                        dl: 0,
                        jumlah_hari_kerja: 23,
                        total_kehadiran: 22,
                        persentase_kehadiran: 95.65,
                        total: 31,
                    },
                    KasubidMonthlyRow {
                        month: "2026-11".to_string(),
                        month_label: "November 2026".to_string(),
                        hdr: 20,
                        off: 8,
                        skt: 1,
                        tk: 0,
                        izn: 0,
                        dl: 1,
                        jumlah_hari_kerja: 22,
                        total_kehadiran: 20,
                        persentase_kehadiran: 90.91,
                        total: 30,
                    },
                ],
            },
            KasubidPositionRecap {
                position_id: "KASUBID2".to_string(),
                label: "Kasubid 2".to_string(),
                holders: vec!["Pejabat Dua".to_string()],
                nama: "Pejabat Dua".to_string(),
                hdr: 40,
                off: 16,
                skt: 2,
                tk: 1,
                izn: 1,
                dl: 1,
                jumlah_hari_kerja: 45,
                total_kehadiran: 40,
                persentase_kehadiran: 88.89,
                total: 61,
                monthly: vec![],
            },
        ],
        detail: vec![KasubidDetailRow {
            date: "2026-11-28".to_string(),
            position_id: "KASUBID1".to_string(),
            label: "Kasubid 1".to_string(),
            nama: Some("Pejabat Satu".to_string()),
            status: "HDR".to_string(),
        }],
        period_label: "Oktober 2026 \u{2013} November 2026".to_string(),
        jumlah_hari_kerja: 61,
    }
}

fn cell_str(cell: Option<&Data>) -> String {
    match cell {
        Some(Data::String(s)) => s.clone(),
        Some(Data::Int(i)) => i.to_string(),
        Some(Data::Float(f)) => f.to_string(),
        _ => String::new(),
    }
}

#[test]
fn test_excel_recap_export_layout_and_sanitization() {
    assert_eq!(sanitize_excel_cell("=SUM(A1)"), "'=SUM(A1)");
    assert_eq!(sanitize_excel_cell("+1+1"), "'+1+1");
    assert_eq!(sanitize_excel_cell("-cmd"), "'-cmd");
    assert_eq!(sanitize_excel_cell("@cmd"), "'@cmd");
    assert_eq!(sanitize_excel_cell("Budi"), "Budi");

    let data = sample_recap_data(3);
    let details = vec![ExcelDetailRow {
        date: "2026-11-28".to_string(),
        nip: "19900101".to_string(),
        nama: "Budi Santoso".to_string(),
        regu: "Regu A".to_string(),
        status: "HDR".to_string(),
        keterangan: "Hadir".to_string(),
    }];

    let bytes = generate_recap_excel(&data, Some(&details), true, true)
        .expect("generate recap excel");
    assert!(!bytes.is_empty());

    let mut wb: Xlsx<_> = open_workbook_from_rs(Cursor::new(bytes)).expect("parse xlsx");
    assert_eq!(
        wb.sheet_names(),
        vec!["Ringkasan", "Breakdown Bulanan", "Detail Absensi"]
    );

    let ws = wb.worksheet_range("Ringkasan").expect("Ringkasan sheet");
    let rows: Vec<_> = ws.rows().collect();
    assert!(cell_str(rows[0].first()).contains("BADAN PENANGGULANGAN BENCANA DAERAH"));
    assert_eq!(cell_str(rows[1].first()), "REKAPITULASI ABSENSI PEGAWAI");
    assert!(cell_str(rows[2].first()).contains("Periode: November 2026"));

    // Row 5 (index 4) is header
    assert_eq!(cell_str(rows[4].get(0)), "No");
    assert_eq!(cell_str(rows[4].get(2)), "Nama");
    assert_eq!(cell_str(rows[4].get(6)), "HDR");
    assert_eq!(cell_str(rows[4].get(12)), "Jumlah Hari Kerja");
    assert_eq!(cell_str(rows[4].get(13)), "Persentase Kehadiran");

    // First data row (index 5) must sanitize formula injection
    assert_eq!(cell_str(rows[5].get(2)), "'=SUM(A1) Budi Santoso");

    // Last row (index 8) is TOTAL
    assert_eq!(cell_str(rows[8].get(0)), "TOTAL");
    assert_eq!(cell_str(rows[8].get(6)), "60");
}

#[test]
fn test_excel_kasubid_export_layout() {
    let data = sample_kasubid_data();
    let bytes = generate_kasubid_excel(&data).expect("generate kasubid excel");
    let mut wb: Xlsx<_> = open_workbook_from_rs(Cursor::new(bytes)).expect("parse xlsx");
    assert_eq!(
        wb.sheet_names(),
        vec!["Ringkasan Kasubid", "Detail Bulanan", "Detail Harian"]
    );

    let ws = wb.worksheet_range("Ringkasan Kasubid").expect("Ringkasan Kasubid");
    let rows: Vec<_> = ws.rows().collect();
    assert_eq!(cell_str(rows[0].get(0)), "No");
    assert_eq!(cell_str(rows[0].get(1)), "Nama");
    assert_eq!(cell_str(rows[0].get(2)), "Posisi");
    assert_eq!(cell_str(rows[1].get(1)), "Pejabat Satu");
    assert_eq!(cell_str(rows[3].get(0)), "TOTAL");
}

#[test]
fn test_pdf_recap_export_layout_and_pagination() {
    let data = sample_recap_data(45);
    let details = vec![PdfDetailRow {
        date: "2026-11-28".to_string(),
        nip: "19900101".to_string(),
        nama: "Budi Santoso".to_string(),
        regu: "Regu A".to_string(),
        status: "HDR".to_string(),
    }];

    let bytes = generate_recap_pdf(&data, Some(&details), true, true, true)
        .expect("generate recap pdf");
    let pdf_str = String::from_utf8_lossy(&bytes);

    assert!(pdf_str.starts_with("%PDF-"));
    assert!(pdf_str.contains("%%EOF"));
    // Landscape A4 MediaBox (297mm x 210mm = ~841.89pt x ~595.28pt)
    assert!(
        pdf_str.contains("/MediaBox [0 0 841.8") && pdf_str.contains(" 595.2"),
        "Expected Landscape A4 MediaBox in PDF"
    );
    assert!(pdf_str.contains("BADAN PENANGGULANGAN BENCANA DAERAH"));
    assert!(pdf_str.contains("REKAPITULASI ABSENSI PEGAWAI"));
    assert!(pdf_str.contains("RINGKASAN PERIODE"));
    assert!(pdf_str.contains("REKAP PER PEGAWAI"));
    assert!(pdf_str.contains("BREAKDOWN BULANAN"));
    assert!(pdf_str.contains("DETAIL ABSENSI"));
    assert!(pdf_str.contains("TOTAL"));
    assert!(pdf_str.contains("Halaman 1"));
    assert!(pdf_str.contains("Halaman 2"));
}

#[test]
fn test_pdf_kasubid_export_layout() {
    let data = sample_kasubid_data();
    let bytes = generate_kasubid_pdf(&data).expect("generate kasubid pdf");
    let pdf_str = String::from_utf8_lossy(&bytes);

    assert!(pdf_str.starts_with("%PDF-"));
    assert!(pdf_str.contains("%%EOF"));
    assert!(pdf_str.contains("REKAP ABSENSI KASUBID"));
    assert!(pdf_str.contains("DETAIL BULANAN"));
    assert!(pdf_str.contains("TOTAL"));
    assert!(pdf_str.contains("Halaman 1"));
}

#[test]
fn test_bcrypt_and_jwt_roundtrip() {
    let hashed = hash_password("rahasia123").expect("hash bcrypt");
    assert!(hashed.starts_with("$2"));
    assert!(verify_password("rahasia123", &hashed));
    assert!(!verify_password("salah", &hashed));

    let user = AuthUser {
        id: "u-1".to_string(),
        name: "Admin".to_string(),
        email: "admin@damkar.go.id".to_string(),
        role: "admin".to_string(),
        status: "ACTIVE".to_string(),
        employee_id: None,
        created_at: None,
    };
    let secret = "test-secret-key";
    let token = create_token(&user, secret).expect("create jwt");
    let claims = decode_token(&token, secret).expect("decode jwt");
    assert_eq!(claims.sub, "u-1");
    assert_eq!(claims.role, "admin");
}

#[tokio::test]
async fn test_live_dewacloud_readonly_api_and_exports() {
    let config = Config::load();

    let pool = db::create_pool(&config.database_url)
        .await
        .expect("connect to DewaCloud PostgreSQL");

    // Fetch an existing active admin user read-only to sign a valid test JWT
    let admin_row = db::query(
        "SELECT id, name, email, role, status, employee_id
         FROM public.users
         WHERE role = 'admin' AND status = 'ACTIVE'
         LIMIT 1;",
    )
    .fetch_one(&pool)
    .await
    .expect("find active admin user in DewaCloud");

    let admin = AuthUser {
        id: admin_row.get(0),
        name: admin_row.get(1),
        email: admin_row.get(2),
        role: admin_row.get(3),
        status: admin_row.get(4),
        employee_id: admin_row.get(5),
        created_at: None,
    };
    let token = create_token(&admin, &config.jwt_secret).expect("sign admin jwt");
    let auth_header = format!("Bearer {token}");

    let redis = Some(std::sync::Arc::new(MiniRedisService::new()));
    let state = Appstate::new(pool, config, redis);
    let app = routes::build_router(state);

    // 1. /api/health
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let health_body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let health_json: serde_json::Value = serde_json::from_slice(&health_body).unwrap();
    assert_eq!(health_json["status"], "ok");
    assert_eq!(health_json["database"], "connected");

    // 2. /api/teams
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/teams")
                .header(header::AUTHORIZATION, &auth_header)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let teams_body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let teams_json: Vec<serde_json::Value> = serde_json::from_slice(&teams_body).unwrap();
    assert!(!teams_json.is_empty());

    // 3. /api/dashboard
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/dashboard")
                .header(header::AUTHORIZATION, &auth_header)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // 4. /api/recap/monthly
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/recap/monthly?month=2026-11")
                .header(header::AUTHORIZATION, &auth_header)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let recap_body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let recap_json: serde_json::Value = serde_json::from_slice(&recap_body).unwrap();
    assert!(recap_json["total_pegawai"].as_u64().unwrap_or(0) > 0);

    // 5. /api/export/excel
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/export/excel?start=2026-11&end=2026-11&include_breakdown=true&include_detail=true")
                .header(header::AUTHORIZATION, &auth_header)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let xlsx_bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let wb: Xlsx<_> = open_workbook_from_rs(Cursor::new(xlsx_bytes.to_vec())).unwrap();
    assert!(wb.sheet_names().contains(&"Ringkasan".to_string()));

    // 6. /api/export/pdf
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/export/pdf?start=2026-11&end=2026-11&include_summary=true&include_breakdown=true")
                .header(header::AUTHORIZATION, &auth_header)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let pdf_bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    assert!(pdf_bytes.starts_with(b"%PDF-"));
    assert!(String::from_utf8_lossy(&pdf_bytes).contains("%%EOF"));

    // 7. /api/export/kasubid/excel & /api/export/kasubid/pdf
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/export/kasubid/excel?start=2026-11&end=2026-11")
                .header(header::AUTHORIZATION, &auth_header)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/export/kasubid/pdf?start=2026-11&end=2026-11")
                .header(header::AUTHORIZATION, &auth_header)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let k_pdf_bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    assert!(k_pdf_bytes.starts_with(b"%PDF-"));

    // 8. /api/backup/status & /api/backup/list
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/backup/status")
                .header(header::AUTHORIZATION, &auth_header)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let b_status_body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let b_status_json: serde_json::Value = serde_json::from_slice(&b_status_body).unwrap();
    assert_eq!(b_status_json["config"]["intervalDays"], 7);

    let resp = app
        .oneshot(
            Request::builder()
                .uri("/api/backup/list")
                .header(header::AUTHORIZATION, &auth_header)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}
