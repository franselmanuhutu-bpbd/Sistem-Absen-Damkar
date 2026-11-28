use axum::Router;
use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::get;
use serde::Deserialize;
use sqlx::Row;

use crate::appstate::Appstate;
use crate::config::status_label;
use crate::db::query;
use crate::error::ApiError;
use crate::models::AuthUser;
use crate::services::domain::{
    compute_kasubid_recap, compute_recap, is_valid_month, last_day_of_month,
};
use crate::services::export_excel::{
    ExcelDetailRow, generate_kasubid_excel, generate_recap_excel,
};
use crate::services::export_pdf::{PdfDetailRow, generate_kasubid_pdf, generate_recap_pdf};

#[derive(Deserialize)]
struct ExcelExportQuery {
    start: String,
    end: String,
    team_id: Option<String>,
    category: Option<String>,
    #[serde(default = "default_true")]
    include_breakdown: bool,
    #[serde(default)]
    include_detail: bool,
}

#[derive(Deserialize)]
struct PdfExportQuery {
    start: String,
    end: String,
    team_id: Option<String>,
    category: Option<String>,
    #[serde(default = "default_true")]
    include_summary: bool,
    #[serde(default)]
    include_breakdown: bool,
    #[serde(default)]
    include_detail: bool,
}

#[derive(Deserialize)]
struct KasubidExportQuery {
    start: String,
    end: String,
}

fn default_true() -> bool {
    true
}

fn validate_period(start: &str, end: &str) -> Result<(), ApiError> {
    if !is_valid_month(start) || !is_valid_month(end) {
        return Err(ApiError::BadRequest(
            "Format bulan mulai dan selesai harus YYYY-MM.".to_string(),
        ));
    }
    if start > end {
        return Err(ApiError::BadRequest(
            "Bulan mulai tidak boleh setelah bulan selesai".to_string(),
        ));
    }
    Ok(())
}

fn file_response(bytes: Vec<u8>, content_type: &'static str, filename: &str) -> Response {
    let mut resp = Response::new(Body::from(bytes));
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    if let Ok(cd) = HeaderValue::from_str(&format!("attachment; filename={filename}")) {
        resp.headers_mut().insert(header::CONTENT_DISPOSITION, cd);
    }
    resp
}

async fn fetch_detail_rows(
    state: &Appstate,
    start: &str,
    end: &str,
    team_id: Option<&str>,
) -> Result<Vec<(String, String, String, String, String)>, ApiError> {
    let ey = end[..4].parse::<i32>().unwrap_or(2026);
    let em = end[5..7].parse::<u32>().unwrap_or(1);
    let sd = format!("{start}-01");
    let ed = format!("{end}-{:02}", last_day_of_month(ey, em));

    let rows = if let Some(tid) = team_id {
        query(
            "SELECT a.date, COALESCE(e.nip, '-'), COALESCE(e.nama, '-'), COALESCE(t.name, '-'), a.status
             FROM public.attendance a
             LEFT JOIN public.employees e ON e.id = a.employee_id
             LEFT JOIN public.teams t ON t.id = a.team_id
             WHERE a.date >= $1 AND a.date <= $2 AND a.team_id = $3
             ORDER BY a.date ASC;",
        )
        .bind(&sd)
        .bind(&ed)
        .bind(tid)
        .fetch_all(&state.pool)
        .await?
    } else {
        query(
            "SELECT a.date, COALESCE(e.nip, '-'), COALESCE(e.nama, '-'), COALESCE(t.name, '-'), a.status
             FROM public.attendance a
             LEFT JOIN public.employees e ON e.id = a.employee_id
             LEFT JOIN public.teams t ON t.id = a.team_id
             WHERE a.date >= $1 AND a.date <= $2
             ORDER BY a.date ASC;",
        )
        .bind(&sd)
        .bind(&ed)
        .fetch_all(&state.pool)
        .await?
    };

    Ok(rows
        .into_iter()
        .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4)))
        .collect())
}

async fn export_excel(
    State(state): State<Appstate>,
    Query(q): Query<ExcelExportQuery>,
    _user: AuthUser,
) -> Result<Response, ApiError> {
    validate_period(&q.start, &q.end)?;
    let tid = q.team_id.as_deref().filter(|s| !s.is_empty());
    let cat = q.category.as_deref().filter(|s| !s.is_empty());

    let data = compute_recap(&state, &q.start, &q.end, tid, cat).await?;
    let detail = if q.include_detail {
        let raw = fetch_detail_rows(&state, &q.start, &q.end, tid).await?;
        Some(
            raw.into_iter()
                .map(|(date, nip, nama, regu, status)| {
                    let ket = status_label(&status).to_string();
                    ExcelDetailRow {
                        date,
                        nip,
                        nama,
                        regu,
                        status,
                        keterangan: ket,
                    }
                })
                .collect::<Vec<_>>(),
        )
    } else {
        None
    };

    let bytes = generate_recap_excel(&data, detail.as_deref(), q.include_breakdown, q.include_detail)?;
    let fname = format!("Rekap_Absensi_DAMKAR_{}_{}.xlsx", q.start, q.end);
    Ok(file_response(
        bytes,
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        &fname,
    ))
}

async fn export_pdf(
    State(state): State<Appstate>,
    Query(q): Query<PdfExportQuery>,
    _user: AuthUser,
) -> Result<Response, ApiError> {
    validate_period(&q.start, &q.end)?;
    let tid = q.team_id.as_deref().filter(|s| !s.is_empty());
    let cat = q.category.as_deref().filter(|s| !s.is_empty());

    let data = compute_recap(&state, &q.start, &q.end, tid, cat).await?;
    let detail = if q.include_detail {
        let raw = fetch_detail_rows(&state, &q.start, &q.end, tid).await?;
        Some(
            raw.into_iter()
                .map(|(date, nip, nama, regu, status)| PdfDetailRow {
                    date,
                    nip,
                    nama,
                    regu,
                    status,
                })
                .collect::<Vec<_>>(),
        )
    } else {
        None
    };

    let bytes = generate_recap_pdf(
        &data,
        detail.as_deref(),
        q.include_summary,
        q.include_breakdown,
        q.include_detail,
    )?;
    let fname = format!("Rekap_Absensi_DAMKAR_{}_{}.pdf", q.start, q.end);
    Ok(file_response(bytes, "application/pdf", &fname))
}

async fn export_kasubid_excel(
    State(state): State<Appstate>,
    Query(q): Query<KasubidExportQuery>,
    user: AuthUser,
) -> Result<Response, ApiError> {
    user.require_roles(&["admin", "operator", "viewer", "kasubid"])?;
    validate_period(&q.start, &q.end)?;

    let data = compute_kasubid_recap(&state, &q.start, &q.end).await?;
    let bytes = generate_kasubid_excel(&data)?;
    let fname = format!("Rekap_Kasubid_{}_{}.xlsx", q.start, q.end);
    Ok(file_response(
        bytes,
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        &fname,
    ))
}

async fn export_kasubid_pdf(
    State(state): State<Appstate>,
    Query(q): Query<KasubidExportQuery>,
    user: AuthUser,
) -> Result<Response, ApiError> {
    user.require_roles(&["admin", "operator", "viewer", "kasubid"])?;
    validate_period(&q.start, &q.end)?;

    let data = compute_kasubid_recap(&state, &q.start, &q.end).await?;
    let bytes = generate_kasubid_pdf(&data)?;
    let fname = format!("Rekap_Kasubid_{}_{}.pdf", q.start, q.end);
    Ok(file_response(bytes, "application/pdf", &fname))
}

pub fn router() -> Router<Appstate> {
    Router::new()
        .route("/export/excel", get(export_excel))
        .route("/export/pdf", get(export_pdf))
        .route("/export/kasubid/excel", get(export_kasubid_excel))
        .route("/export/kasubid/pdf", get(export_kasubid_pdf))
}
