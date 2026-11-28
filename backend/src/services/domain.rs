use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{Datelike, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::appstate::Appstate;
use crate::config::{KASUBID_POSITIONS, STATUSES};
use crate::db::query;
use crate::error::ApiError;
use crate::models::AuthUser;

pub fn today_iso() -> String {
    Utc::now().date_naive().format("%Y-%m-%d").to_string()
}

pub fn now_iso() -> String {
    Utc::now().to_rfc3339()
}

pub fn is_valid_month(s: &str) -> bool {
    if s.len() != 7 {
        return false;
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-' {
        return false;
    }
    let Ok(y) = s[..4].parse::<i32>() else {
        return false;
    };
    let Ok(m) = s[5..7].parse::<u32>() else {
        return false;
    };
    y >= 1900 && (1..=12).contains(&m)
}

pub fn last_day_of_month(year: i32, month: u32) -> u32 {
    let next_month = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)
    };
    next_month
        .and_then(|d| d.pred_opt())
        .map(|d| d.day())
        .unwrap_or(30)
}

pub fn month_range(start: &str, end: &str) -> Vec<String> {
    let mut y = start[..4].parse::<i32>().unwrap_or(2026);
    let mut m = start[5..7].parse::<u32>().unwrap_or(1);
    let ey = end[..4].parse::<i32>().unwrap_or(y);
    let em = end[5..7].parse::<u32>().unwrap_or(m);
    let mut out = Vec::new();
    while (y, m) <= (ey, em) {
        out.push(format!("{y:04}-{m:02}"));
        m += 1;
        if m > 12 {
            m = 1;
            y += 1;
        }
    }
    out
}

pub fn month_label(m: &str) -> String {
    const NAMES: [&str; 12] = [
        "Januari", "Februari", "Maret", "April", "Mei", "Juni", "Juli", "Agustus",
        "September", "Oktober", "November", "Desember",
    ];
    let idx = m[5..7].parse::<usize>().unwrap_or(1).saturating_sub(1);
    let name = NAMES.get(idx).copied().unwrap_or("-");
    format!("{name} {}", &m[..4])
}

pub fn period_label(start: &str, end: &str) -> String {
    if start == end {
        month_label(start)
    } else {
        format!("{} \u{2013} {}", month_label(start), month_label(end))
    }
}

pub fn attendance_percentage(hdr: i64, days: i64) -> f64 {
    if days <= 0 {
        0.0
    } else {
        ((hdr as f64 / days as f64) * 10000.0).round() / 100.0
    }
}

pub fn prev_day(date_str: &str) -> Result<String, ApiError> {
    let d = NaiveDate::parse_from_str(date_str, "%Y-%m-%d")
        .map_err(|_| ApiError::BadRequest(format!("Format tanggal tidak valid: {date_str}")))?;
    Ok(d.pred_opt()
        .ok_or_else(|| ApiError::BadRequest("Tanggal di luar batas".to_string()))?
        .format("%Y-%m-%d")
        .to_string())
}

pub fn next_day(date_str: &str) -> Result<String, ApiError> {
    let d = NaiveDate::parse_from_str(date_str, "%Y-%m-%d")
        .map_err(|_| ApiError::BadRequest(format!("Format tanggal tidak valid: {date_str}")))?;
    Ok(d.succ_opt()
        .ok_or_else(|| ApiError::BadRequest("Tanggal di luar batas".to_string()))?
        .format("%Y-%m-%d")
        .to_string())
}

pub async fn write_audit(
    pool: &PgPool,
    user: &AuthUser,
    action: &str,
    employee_name: Option<&str>,
    detail: Option<&str>,
    date: Option<&str>,
    old_status: Option<&str>,
    new_status: Option<&str>,
) {
    let id = Uuid::new_v4().to_string();
    let res = query(
        "INSERT INTO public.audit_logs
         (id, timestamp, user_email, user_name, action, employee_name, detail, date, old_status, new_status)
         VALUES ($1, NOW(), $2, $3, $4, $5, $6, $7, $8, $9);",
    )
    .bind(id)
    .bind(&user.email)
    .bind(&user.name)
    .bind(action)
    .bind(employee_name)
    .bind(detail)
    .bind(date)
    .bind(old_status)
    .bind(new_status)
    .execute(pool)
    .await;

    if let Err(err) = res {
        tracing::warn!("Failed to write audit log: {err}");
    }
}

#[derive(Debug, Clone)]
pub struct TeamAssignmentInterval {
    pub id: String,
    pub employee_id: String,
    pub team_id: String,
    pub start_date: String,
    pub end_date: Option<String>,
}

pub async fn resolve_kasubid_for_date(
    pool: &PgPool,
    position_id: &str,
    date: &str,
) -> Result<Option<String>, sqlx::Error> {
    let rows = query(
        "SELECT employee_id, start_date, end_date
         FROM public.sub_unit_assignments
         WHERE position_id = $1 AND start_date <= $2;",
    )
    .bind(position_id)
    .bind(date)
    .fetch_all(pool)
    .await?;

    let mut best: Option<(String, String)> = None;
    for r in rows {
        let eid: String = r.get(0);
        let start_date: String = r.get(1);
        let end_date: Option<String> = r.get(2);
        if let Some(ref end) = end_date {
            if end.as_str() < date {
                continue;
            }
        }
        if best.as_ref().is_none_or(|(_, bs)| start_date > *bs) {
            best = Some((eid, start_date));
        }
    }
    Ok(best.map(|(eid, _)| eid))
}

pub async fn get_active_kasubid_ids(
    pool: &PgPool,
    date: &str,
) -> Result<HashSet<String>, sqlx::Error> {
    let mut ids = HashSet::new();
    for (pid, _) in KASUBID_POSITIONS {
        if let Some(eid) = resolve_kasubid_for_date(pool, pid, date).await? {
            ids.insert(eid);
        }
    }
    Ok(ids)
}

pub async fn get_kasubid_ids_for_period(
    pool: &PgPool,
    start_date: &str,
    end_date: Option<&str>,
) -> Result<HashSet<String>, sqlx::Error> {
    let period_end = end_date.unwrap_or("9999-12-31");
    let rows = query(
        "SELECT employee_id, end_date
         FROM public.sub_unit_assignments
         WHERE start_date <= $1;",
    )
    .bind(period_end)
    .fetch_all(pool)
    .await?;

    let mut ids = HashSet::new();
    for r in rows {
        let eid: String = r.get(0);
        let end_d: Option<String> = r.get(1);
        let effective_end = end_d.as_deref().unwrap_or("9999-12-31");
        if effective_end >= start_date {
            ids.insert(eid);
        }
    }
    Ok(ids)
}

pub async fn resolve_teams_for_date(
    pool: &PgPool,
    date_str: &str,
) -> Result<HashMap<String, String>, sqlx::Error> {
    let kasubids = get_active_kasubid_ids(pool, date_str).await?;
    let rows = query(
        "SELECT employee_id, team_id, start_date, end_date
         FROM public.team_assignments
         WHERE start_date <= $1;",
    )
    .bind(date_str)
    .fetch_all(pool)
    .await?;

    let mut best: HashMap<String, (String, String)> = HashMap::new();
    for r in rows {
        let eid: String = r.get(0);
        if kasubids.contains(&eid) {
            continue;
        }
        let tid: String = r.get(1);
        let start_date: String = r.get(2);
        let end_date: Option<String> = r.get(3);
        if let Some(ref end) = end_date {
            if end.as_str() < date_str {
                continue;
            }
        }
        match best.get(&eid) {
            Some((_, prev_start)) if start_date <= *prev_start => {}
            _ => {
                best.insert(eid, (tid, start_date));
            }
        }
    }

    Ok(best.into_iter().map(|(k, (tid, _))| (k, tid)).collect())
}

pub async fn build_intervals(
    pool: &PgPool,
) -> Result<HashMap<String, Vec<TeamAssignmentInterval>>, sqlx::Error> {
    let rows = query(
        "SELECT id, employee_id, team_id, start_date, end_date
         FROM public.team_assignments;",
    )
    .fetch_all(pool)
    .await?;

    let mut by_emp: HashMap<String, Vec<TeamAssignmentInterval>> = HashMap::new();
    for r in rows {
        let item = TeamAssignmentInterval {
            id: r.get(0),
            employee_id: r.get(1),
            team_id: r.get(2),
            start_date: r.get(3),
            end_date: r.get(4),
        };
        by_emp
            .entry(item.employee_id.clone())
            .or_default()
            .push(item);
    }
    Ok(by_emp)
}

pub fn resolve_team_at<'a>(
    by_emp: &'a HashMap<String, Vec<TeamAssignmentInterval>>,
    eid: &str,
    date: &str,
) -> Option<&'a str> {
    let mut best: Option<&TeamAssignmentInterval> = None;
    if let Some(list) = by_emp.get(eid) {
        for a in list {
            let end_ok = a.end_date.as_deref().is_none_or(|end| end >= date);
            if a.start_date.as_str() <= date && end_ok {
                if best.is_none_or(|b| a.start_date > b.start_date) {
                    best = Some(a);
                }
            }
        }
    }
    best.map(|b| b.team_id.as_str())
}

pub async fn resolve_commander_for_date(
    pool: &PgPool,
    team_id: &str,
    date: &str,
) -> Result<Option<String>, sqlx::Error> {
    let rows = query(
        "SELECT employee_id, start_date, end_date
         FROM public.team_commanders
         WHERE team_id = $1 AND start_date <= $2;",
    )
    .bind(team_id)
    .bind(date)
    .fetch_all(pool)
    .await?;

    let mut best: Option<(String, String)> = None;
    for r in rows {
        let eid: String = r.get(0);
        let start_date: String = r.get(1);
        let end_date: Option<String> = r.get(2);
        if let Some(ref end) = end_date {
            if end.as_str() < start_date.as_str() || end.as_str() < date {
                continue;
            }
        }
        if best.as_ref().is_none_or(|(_, bs)| start_date > *bs) {
            best = Some((eid, start_date));
        }
    }
    Ok(best.map(|(eid, _)| eid))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecapRow {
    pub employee_id: String,
    pub no: i32,
    pub nip: String,
    pub nama: String,
    pub jabatan: String,
    pub pangkat: String,
    pub category: String,
    pub team_ids: Vec<String>,
    pub regu: String,
    #[serde(rename = "HDR")]
    pub hdr: i64,
    #[serde(rename = "OFF")]
    pub off: i64,
    #[serde(rename = "SKT")]
    pub skt: i64,
    #[serde(rename = "TK")]
    pub tk: i64,
    #[serde(rename = "IZN")]
    pub izn: i64,
    #[serde(rename = "DL")]
    pub dl: i64,
    pub total: i64,
    pub jumlah_hari_kerja: i64,
    pub total_kehadiran: i64,
    pub persentase_kehadiran: f64,
}

impl RecapRow {
    pub fn status_count(&self, s: &str) -> i64 {
        match s {
            "HDR" => self.hdr,
            "OFF" => self.off,
            "SKT" => self.skt,
            "TK" => self.tk,
            "IZN" => self.izn,
            "DL" => self.dl,
            _ => 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecapBreakdownRow {
    pub employee_id: String,
    pub no: i32,
    pub nip: String,
    pub nama: String,
    pub team_id: Option<String>,
    pub regu: String,
    pub category: String,
    pub month: String,
    pub month_label: String,
    #[serde(rename = "HDR")]
    pub hdr: i64,
    #[serde(rename = "OFF")]
    pub off: i64,
    #[serde(rename = "SKT")]
    pub skt: i64,
    #[serde(rename = "TK")]
    pub tk: i64,
    #[serde(rename = "IZN")]
    pub izn: i64,
    #[serde(rename = "DL")]
    pub dl: i64,
    pub total: i64,
    pub jumlah_hari_kerja: i64,
    pub total_kehadiran: i64,
    pub persentase_kehadiran: f64,
}

impl RecapBreakdownRow {
    pub fn status_count(&self, s: &str) -> i64 {
        match s {
            "HDR" => self.hdr,
            "OFF" => self.off,
            "SKT" => self.skt,
            "TK" => self.tk,
            "IZN" => self.izn,
            "DL" => self.dl,
            _ => 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusTotals {
    #[serde(rename = "HDR")]
    pub hdr: i64,
    #[serde(rename = "OFF")]
    pub off: i64,
    #[serde(rename = "SKT")]
    pub skt: i64,
    #[serde(rename = "TK")]
    pub tk: i64,
    #[serde(rename = "IZN")]
    pub izn: i64,
    #[serde(rename = "DL")]
    pub dl: i64,
}

impl StatusTotals {
    pub fn get(&self, s: &str) -> i64 {
        match s {
            "HDR" => self.hdr,
            "OFF" => self.off,
            "SKT" => self.skt,
            "TK" => self.tk,
            "IZN" => self.izn,
            "DL" => self.dl,
            _ => 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecapResult {
    pub months: Vec<String>,
    pub rows: Vec<RecapRow>,
    pub breakdown: Vec<RecapBreakdownRow>,
    pub grand_total: StatusTotals,
    pub total_pegawai: usize,
    pub period_label: String,
    pub jumlah_hari_kerja: i64,
}

fn counts_to_totals(map: &[i64; 6]) -> StatusTotals {
    StatusTotals {
        hdr: map[0],
        off: map[1],
        skt: map[2],
        tk: map[3],
        izn: map[4],
        dl: map[5],
    }
}

fn status_idx(s: &str) -> Option<usize> {
    STATUSES.iter().position(|&code| code == s)
}

pub async fn compute_recap(
    state: &Appstate,
    start_month: &str,
    end_month: &str,
    team_id: Option<&str>,
    category: Option<&str>,
) -> Result<RecapResult, ApiError> {
    let today_str = today_iso();
    let cache_key = format!(
        "recap:staff:{start_month}:{end_month}:{}:{}:{today_str}",
        team_id.unwrap_or("all"),
        category.unwrap_or("all")
    );

    if let Some(ref redis) = state.redis {
        if let Ok(Some(cached)) = redis.get_json::<RecapResult>(&cache_key).await {
            return Ok(cached);
        }
    }

    let pool = &state.pool;
    let months = month_range(start_month, end_month);
    let start_date = format!("{start_month}-01");
    let ey = end_month[..4].parse::<i32>().unwrap_or(2026);
    let em = end_month[5..7].parse::<u32>().unwrap_or(1);
    let end_date = format!("{end_month}-{:02}", last_day_of_month(ey, em));

    let by_emp = build_intervals(pool).await?;

    let team_rows = query("SELECT id, name FROM public.teams;")
        .fetch_all(pool)
        .await?;
    let teams: HashMap<String, String> = team_rows
        .into_iter()
        .map(|r| (r.get::<String, _>(0), r.get::<String, _>(1)))
        .collect();

    let emp_rows = query(
        "SELECT id, no, nama, COALESCE(nip, ''), COALESCE(pangkat, ''), COALESCE(jabatan, ''), status
         FROM public.employees
         ORDER BY no ASC;",
    )
    .fetch_all(pool)
    .await?;

    let pos_rows = query("SELECT DISTINCT position_id FROM public.sub_unit_assignments;")
        .fetch_all(pool)
        .await?;
    let mut kasubid_ids = HashSet::new();
    for r in pos_rows {
        let pid: String = r.get(0);
        if let Some(eid) = resolve_kasubid_for_date(pool, &pid, &today_str).await? {
            kasubid_ids.insert(eid);
        }
    }

    struct EmpInfo {
        id: String,
        no: i32,
        nama: String,
        nip: String,
        pangkat: String,
        jabatan: String,
        status: String,
    }
    let mut employees: Vec<EmpInfo> = emp_rows
        .into_iter()
        .map(|r| EmpInfo {
            id: r.get(0),
            no: r.get(1),
            nama: r.get(2),
            nip: r.get(3),
            pangkat: r.get(4),
            jabatan: r.get(5),
            status: r.get(6),
        })
        .collect();

    employees.sort_by_key(|e| (!kasubid_ids.contains(&e.id), e.no));

    let att_rows = query(
        "SELECT employee_id, date, status
         FROM public.attendance
         WHERE date >= $1 AND date <= $2;",
    )
    .bind(&start_date)
    .bind(&end_date)
    .fetch_all(pool)
    .await?;

    let mut emp_status: HashMap<String, [i64; 6]> = HashMap::new();
    let mut emp_team_first: HashMap<(String, Option<String>), String> = HashMap::new();
    let mut mt: BTreeMap<(String, Option<String>, String), [i64; 6]> = BTreeMap::new();
    let mut present: HashSet<String> = HashSet::new();

    for r in att_rows {
        let eid: String = r.get(0);
        let d: String = r.get(1);
        let st: String = r.get(2);
        let Some(idx) = status_idx(&st) else {
            continue;
        };
        let tid = resolve_team_at(&by_emp, &eid, &d).map(|s| s.to_string());
        if let Some(filter_tid) = team_id {
            if tid.as_deref() != Some(filter_tid) {
                continue;
            }
        }
        present.insert(eid.clone());
        let entry = emp_status.entry(eid.clone()).or_insert([0; 6]);
        entry[idx] += 1;

        let k = (eid.clone(), tid.clone());
        match emp_team_first.get(&k) {
            Some(prev_d) if d >= *prev_d => {}
            _ => {
                emp_team_first.insert(k, d.clone());
            }
        }

        let mo = d.get(..7).unwrap_or("").to_string();
        let mk = (eid, tid, mo);
        let m_entry = mt.entry(mk).or_insert([0; 6]);
        m_entry[idx] += 1;
    }

    let total_days_month: i64 = months
        .iter()
        .map(|m| {
            let y = m[..4].parse::<i32>().unwrap_or(2026);
            let mo = m[5..7].parse::<u32>().unwrap_or(1);
            last_day_of_month(y, mo) as i64
        })
        .sum();

    let mut rows = Vec::new();
    let mut breakdown = Vec::new();
    let mut grand = [0i64; 6];

    for e in employees {
        let eid = &e.id;
        let cat = if kasubid_ids.contains(eid) {
            "Kasubid"
        } else {
            "Staff"
        };
        if let Some(cat_filter) = category {
            if matches!(cat_filter, "Staff" | "Kasubid") && cat != cat_filter {
                continue;
            }
        }
        if team_id.is_some() && !present.contains(eid) {
            continue;
        }
        if team_id.is_none() && e.status == "INACTIVE" && !present.contains(eid) {
            continue;
        }

        let counts = emp_status.get(eid).copied().unwrap_or([0; 6]);
        let total: i64 = counts.iter().sum();

        let mut seen: Vec<(Option<String>, String)> = emp_team_first
            .iter()
            .filter(|((k_eid, _), _)| k_eid == eid)
            .map(|((_, k_tid), first_d)| (k_tid.clone(), first_d.clone()))
            .collect();
        seen.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

        let team_ids_ordered: Vec<String> = seen
            .iter()
            .filter_map(|(t, _)| t.clone())
            .collect();

        let regu_label = if !seen.is_empty() {
            seen.iter()
                .map(|(t, _)| {
                    t.as_ref()
                        .and_then(|id| teams.get(id))
                        .map(|s| s.as_str())
                        .unwrap_or("-")
                })
                .collect::<Vec<_>>()
                .join(" \u{2192} ")
        } else if let Some(tid_now) = resolve_team_at(&by_emp, eid, &end_date) {
            teams.get(tid_now).cloned().unwrap_or_else(|| "-".to_string())
        } else {
            "-".to_string()
        };

        for i in 0..6 {
            grand[i] += counts[i];
        }
        let emp_jhk = (total_days_month - counts[1]).max(0);
        rows.push(RecapRow {
            employee_id: eid.clone(),
            no: e.no,
            nip: e.nip.clone(),
            nama: e.nama.clone(),
            jabatan: e.jabatan.clone(),
            pangkat: e.pangkat.clone(),
            category: cat.to_string(),
            team_ids: team_ids_ordered,
            regu: regu_label,
            hdr: counts[0],
            off: counts[1],
            skt: counts[2],
            tk: counts[3],
            izn: counts[4],
            dl: counts[5],
            total,
            jumlah_hari_kerja: emp_jhk,
            total_kehadiran: counts[0],
            persentase_kehadiran: attendance_percentage(counts[0], emp_jhk),
        });

        let mut emp_breaks: Vec<(&(String, Option<String>, String), &[i64; 6])> = mt
            .iter()
            .filter(|((k_eid, _, _), _)| k_eid == eid)
            .collect();
        emp_breaks.sort_by(|(a, _), (b, _)| a.2.cmp(&b.2).then_with(|| a.1.cmp(&b.1)));

        for ((_, tid, mo), cc) in emp_breaks {
            let my = mo[..4].parse::<i32>().unwrap_or(2026);
            let mm = mo[5..7].parse::<u32>().unwrap_or(1);
            let mo_days = last_day_of_month(my, mm) as i64;
            let mo_jhk = (mo_days - cc[1]).max(0);
            breakdown.push(RecapBreakdownRow {
                employee_id: eid.clone(),
                no: e.no,
                nip: e.nip.clone(),
                nama: e.nama.clone(),
                team_id: tid.clone(),
                regu: tid
                    .as_ref()
                    .and_then(|id| teams.get(id))
                    .cloned()
                    .unwrap_or_else(|| "-".to_string()),
                category: cat.to_string(),
                month: mo.clone(),
                month_label: month_label(mo),
                hdr: cc[0],
                off: cc[1],
                skt: cc[2],
                tk: cc[3],
                izn: cc[4],
                dl: cc[5],
                total: cc.iter().sum(),
                jumlah_hari_kerja: mo_jhk,
                total_kehadiran: cc[0],
                persentase_kehadiran: attendance_percentage(cc[0], mo_jhk),
            });
        }
    }

    let total_pegawai = rows.len();
    let result = RecapResult {
        months,
        rows,
        breakdown,
        grand_total: counts_to_totals(&grand),
        total_pegawai,
        period_label: period_label(start_month, end_month),
        jumlah_hari_kerja: total_days_month,
    };

    if let Some(ref redis) = state.redis {
        let _ = redis
            .set_json_ex(&cache_key, &result, state.config.cache_ttl_recap)
            .await;
    }

    Ok(result)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KasubidMonthlyRow {
    pub month: String,
    pub month_label: String,
    #[serde(rename = "HDR")]
    pub hdr: i64,
    #[serde(rename = "OFF")]
    pub off: i64,
    #[serde(rename = "SKT")]
    pub skt: i64,
    #[serde(rename = "TK")]
    pub tk: i64,
    #[serde(rename = "IZN")]
    pub izn: i64,
    #[serde(rename = "DL")]
    pub dl: i64,
    pub jumlah_hari_kerja: i64,
    pub total_kehadiran: i64,
    pub persentase_kehadiran: f64,
    pub total: i64,
}

impl KasubidMonthlyRow {
    pub fn status_count(&self, s: &str) -> i64 {
        match s {
            "HDR" => self.hdr,
            "OFF" => self.off,
            "SKT" => self.skt,
            "TK" => self.tk,
            "IZN" => self.izn,
            "DL" => self.dl,
            _ => 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KasubidPositionRecap {
    pub position_id: String,
    pub label: String,
    pub holders: Vec<String>,
    pub nama: String,
    #[serde(rename = "HDR")]
    pub hdr: i64,
    #[serde(rename = "OFF")]
    pub off: i64,
    #[serde(rename = "SKT")]
    pub skt: i64,
    #[serde(rename = "TK")]
    pub tk: i64,
    #[serde(rename = "IZN")]
    pub izn: i64,
    #[serde(rename = "DL")]
    pub dl: i64,
    pub jumlah_hari_kerja: i64,
    pub total_kehadiran: i64,
    pub persentase_kehadiran: f64,
    pub total: i64,
    pub monthly: Vec<KasubidMonthlyRow>,
}

impl KasubidPositionRecap {
    pub fn status_count(&self, s: &str) -> i64 {
        match s {
            "HDR" => self.hdr,
            "OFF" => self.off,
            "SKT" => self.skt,
            "TK" => self.tk,
            "IZN" => self.izn,
            "DL" => self.dl,
            _ => 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KasubidDetailRow {
    pub date: String,
    pub position_id: String,
    pub label: String,
    pub nama: Option<String>,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KasubidRecapResult {
    pub months: Vec<String>,
    pub positions: Vec<KasubidPositionRecap>,
    pub detail: Vec<KasubidDetailRow>,
    pub period_label: String,
    pub jumlah_hari_kerja: i64,
}

pub async fn compute_kasubid_recap(
    state: &Appstate,
    start_month: &str,
    end_month: &str,
) -> Result<KasubidRecapResult, ApiError> {
    let cache_key = format!("recap:kasubid:{start_month}:{end_month}");
    if let Some(ref redis) = state.redis {
        if let Ok(Some(cached)) = redis.get_json::<KasubidRecapResult>(&cache_key).await {
            return Ok(cached);
        }
    }

    let pool = &state.pool;
    let months = month_range(start_month, end_month);
    let total_days_month: i64 = months
        .iter()
        .map(|m| {
            let y = m[..4].parse::<i32>().unwrap_or(2026);
            let mo = m[5..7].parse::<u32>().unwrap_or(1);
            last_day_of_month(y, mo) as i64
        })
        .sum();

    let sd = format!("{start_month}-01");
    let ey = end_month[..4].parse::<i32>().unwrap_or(2026);
    let em = end_month[5..7].parse::<u32>().unwrap_or(1);
    let ed = format!("{end_month}-{:02}", last_day_of_month(ey, em));

    let subs_rows = query(
        "SELECT position_id, employee_id, start_date, end_date
         FROM public.sub_unit_assignments;",
    )
    .fetch_all(pool)
    .await?;

    struct SubRow {
        position_id: String,
        employee_id: String,
        start_date: String,
        end_date: Option<String>,
    }
    let all_subs: Vec<SubRow> = subs_rows
        .into_iter()
        .map(|r| SubRow {
            position_id: r.get(0),
            employee_id: r.get(1),
            start_date: r.get(2),
            end_date: r.get(3),
        })
        .collect();

    let kasubid_eids: Vec<String> = {
        let set: HashSet<String> = all_subs.iter().map(|s| s.employee_id.clone()).collect();
        set.into_iter().collect()
    };

    let mut att: HashMap<(String, String), String> = HashMap::new();
    if !kasubid_eids.is_empty() {
        let att_rows = query(
            "SELECT employee_id, date, status
             FROM public.attendance
             WHERE employee_id = ANY($1) AND date >= $2 AND date <= $3;",
        )
        .bind(&kasubid_eids)
        .bind(&sd)
        .bind(&ed)
        .fetch_all(pool)
        .await?;
        for r in att_rows {
            att.insert((r.get(0), r.get(1)), r.get(2));
        }
    }

    let emp_rows = query("SELECT id, nama FROM public.employees;")
        .fetch_all(pool)
        .await?;
    let emps: HashMap<String, String> = emp_rows
        .into_iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();

    let resolve_mem = |pid: &str, date_str: &str| -> Option<String> {
        let mut best: Option<&SubRow> = None;
        for a in &all_subs {
            if a.position_id == pid && a.start_date.as_str() <= date_str {
                if let Some(ref end) = a.end_date {
                    if end.as_str() < date_str {
                        continue;
                    }
                }
                if best.is_none_or(|b| a.start_date > b.start_date) {
                    best = Some(a);
                }
            }
        }
        best.map(|b| b.employee_id.clone())
    };

    let start_d = NaiveDate::parse_from_str(&sd, "%Y-%m-%d")
        .map_err(|_| ApiError::BadRequest("Tanggal mulai tidak valid".to_string()))?;
    let end_d = NaiveDate::parse_from_str(&ed, "%Y-%m-%d")
        .map_err(|_| ApiError::BadRequest("Tanggal akhir tidak valid".to_string()))?;

    let mut positions = Vec::new();
    let mut detail = Vec::new();

    for (pid, label) in KASUBID_POSITIONS {
        let mut counts = [0i64; 6];
        let mut monthly_map: HashMap<String, [i64; 6]> =
            months.iter().map(|m| (m.clone(), [0i64; 6])).collect();
        let mut holders: Vec<String> = Vec::new();

        let mut d = start_d;
        while d <= end_d {
            let ds = d.format("%Y-%m-%d").to_string();
            if let Some(eid) = resolve_mem(pid, &ds) {
                let nm = emps.get(&eid).cloned();
                if let Some(ref name) = nm {
                    if !holders.contains(name) {
                        holders.push(name.clone());
                    }
                }
                if let Some(st) = att.get(&(eid, ds.clone())) {
                    if let Some(idx) = status_idx(st) {
                        counts[idx] += 1;
                        if let Some(m_counts) = monthly_map.get_mut(&ds[..7]) {
                            m_counts[idx] += 1;
                        }
                        detail.push(KasubidDetailRow {
                            date: ds,
                            position_id: pid.to_string(),
                            label: label.to_string(),
                            nama: nm,
                            status: st.clone(),
                        });
                    }
                }
            }
            let Some(next) = d.succ_opt() else { break };
            d = next;
        }

        let pos_jhk = (total_days_month - counts[1]).max(0);
        let monthly_rows = months
            .iter()
            .map(|m| {
                let mc = monthly_map.get(m).copied().unwrap_or([0; 6]);
                let my = m[..4].parse::<i32>().unwrap_or(2026);
                let mm = m[5..7].parse::<u32>().unwrap_or(1);
                let mo_days = last_day_of_month(my, mm) as i64;
                let mo_jhk = (mo_days - mc[1]).max(0);
                KasubidMonthlyRow {
                    month: m.clone(),
                    month_label: month_label(m),
                    hdr: mc[0],
                    off: mc[1],
                    skt: mc[2],
                    tk: mc[3],
                    izn: mc[4],
                    dl: mc[5],
                    jumlah_hari_kerja: mo_jhk,
                    total_kehadiran: mc[0],
                    persentase_kehadiran: attendance_percentage(mc[0], mo_jhk),
                    total: mc.iter().sum(),
                }
            })
            .collect();

        positions.push(KasubidPositionRecap {
            position_id: pid.to_string(),
            label: label.to_string(),
            nama: if holders.is_empty() {
                "-".to_string()
            } else {
                holders.join(" / ")
            },
            holders,
            hdr: counts[0],
            off: counts[1],
            skt: counts[2],
            tk: counts[3],
            izn: counts[4],
            dl: counts[5],
            jumlah_hari_kerja: pos_jhk,
            total_kehadiran: counts[0],
            persentase_kehadiran: attendance_percentage(counts[0], pos_jhk),
            total: counts.iter().sum(),
            monthly: monthly_rows,
        });
    }

    detail.sort_by(|a, b| {
        b.position_id
            .cmp(&a.position_id)
            .then_with(|| b.date.cmp(&a.date))
    });

    let result = KasubidRecapResult {
        months,
        positions,
        detail,
        period_label: period_label(start_month, end_month),
        jumlah_hari_kerja: total_days_month,
    };

    if let Some(ref redis) = state.redis {
        let _ = redis
            .set_json_ex(&cache_key, &result, state.config.cache_ttl_recap)
            .await;
    }

    Ok(result)
}
