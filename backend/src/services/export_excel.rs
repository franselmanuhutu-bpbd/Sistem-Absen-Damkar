use chrono::Local;
use rust_xlsxwriter::{Color, Format, FormatAlign, FormatBorder, Workbook, Worksheet};

use crate::config::{STATUSES, status_hex, status_label};
use crate::services::domain::{KasubidRecapResult, RecapResult};

pub const KOP_L1: &str = "BADAN PENANGGULANGAN BENCANA DAERAH";
pub const KOP_L2: &str = "KABUPATEN MIMIKA";
pub const KOP_L3: &str = "BIDANG PEMADAM KEBAKARAN";
pub const KOP_ADDR: &str = "Jl. Cenderawasih Km. 2, Timika, Papua Tengah";

#[derive(Debug, Clone)]
pub struct ExcelDetailRow {
    pub date: String,
    pub nip: String,
    pub nama: String,
    pub regu: String,
    pub status: String,
    pub keterangan: String,
}

/// Prevent CSV / Formula Injection (CWE-1236) in generated spreadsheets.
pub fn sanitize_excel_cell(v: &str) -> String {
    if v.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{v}")
    } else {
        v.to_string()
    }
}

pub fn percentage_label(hdr: i64, days: i64) -> String {
    if days > 0 {
        format!("{:.2}%", (hdr as f64 / days as f64) * 100.0)
    } else {
        "0.00%".to_string()
    }
}

fn parse_hex_color(hex: &str) -> Color {
    let clean = hex.trim_start_matches('#');
    u32::from_str_radix(clean, 16)
        .map(Color::RGB)
        .unwrap_or(Color::White)
}

fn make_border_format(align: FormatAlign, bold: bool) -> Format {
    let mut fmt = Format::new()
        .set_border(FormatBorder::Thin)
        .set_border_color(parse_hex_color("94A3B8"))
        .set_font_size(10)
        .set_align(align)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap();
    if bold {
        fmt = fmt.set_bold();
    }
    fmt
}

fn make_header_format() -> Format {
    Format::new()
        .set_bold()
        .set_font_size(10)
        .set_font_color(Color::White)
        .set_background_color(parse_hex_color("0F172A"))
        .set_border(FormatBorder::Thin)
        .set_border_color(parse_hex_color("94A3B8"))
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap()
}

fn make_status_format(code: &str) -> Format {
    Format::new()
        .set_bold()
        .set_font_size(10)
        .set_font_color(Color::White)
        .set_background_color(parse_hex_color(status_hex(code)))
        .set_border(FormatBorder::Thin)
        .set_border_color(parse_hex_color("94A3B8"))
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap()
}

fn update_col_widths(widths: &mut [usize], row_vals: &[String]) {
    for (idx, val) in row_vals.iter().enumerate() {
        if let Some(w) = widths.get_mut(idx) {
            let len = val.chars().count() + 2;
            if len > *w {
                *w = len.min(45);
            }
        }
    }
}

fn apply_col_widths(ws: &mut Worksheet, widths: &[usize]) -> anyhow::Result<()> {
    for (idx, &w) in widths.iter().enumerate() {
        ws.set_column_width(idx as u16, w as f64)?;
    }
    Ok(())
}

pub fn generate_recap_excel(
    data: &RecapResult,
    detail_rows: Option<&[ExcelDetailRow]>,
    include_breakdown: bool,
    include_detail: bool,
) -> anyhow::Result<Vec<u8>> {
    let mut wb = Workbook::new();
    let header_fmt = make_header_format();
    let title_fmt = Format::new()
        .set_bold()
        .set_font_size(13)
        .set_font_color(parse_hex_color("0F172A"))
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    let subtitle_fmt = Format::new()
        .set_bold()
        .set_font_size(11)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    let period_fmt = Format::new()
        .set_font_size(10)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);

    let center_fmt = make_border_format(FormatAlign::Center, false);
    let center_bold_fmt = make_border_format(FormatAlign::Center, true);
    let left_fmt = make_border_format(FormatAlign::Left, false);
    let status_fmts: Vec<Format> = STATUSES.iter().map(|s| make_status_format(s)).collect();

    let gen_time = Local::now().format("%d-%m-%Y %H:%M").to_string();

    // Sheet 1: Ringkasan
    {
        let ws = wb.add_worksheet();
        ws.set_name("Ringkasan")?;

        let cols = [
            "No",
            "NIP",
            "Nama",
            "Regu",
            "Kategori",
            "Jabatan",
            "HDR",
            "OFF",
            "SKT",
            "TK",
            "IZN",
            "DL",
            "Jumlah Hari Kerja",
            "Persentase Kehadiran",
        ];
        let ncols = cols.len() as u16;
        let mut widths = vec![10usize; cols.len()];
        let header_strs: Vec<String> = cols.iter().map(|s| s.to_string()).collect();
        update_col_widths(&mut widths, &header_strs);

        ws.merge_range(
            0,
            0,
            0,
            ncols - 1,
            &format!("{KOP_L1} {KOP_L2} \u{2014} {KOP_L3}"),
            &title_fmt,
        )?;
        ws.merge_range(0 + 1, 0, 1, ncols - 1, "REKAPITULASI ABSENSI PEGAWAI", &subtitle_fmt)?;
        ws.merge_range(
            2,
            0,
            2,
            ncols - 1,
            &format!("Periode: {}   |   Dicetak: {gen_time}", data.period_label),
            &period_fmt,
        )?;

        let hr: u32 = 4; // 0-indexed row 4 == 1-indexed row 5
        for (i, &c) in cols.iter().enumerate() {
            ws.write_string_with_format(hr, i as u16, c, &header_fmt)?;
        }

        let mut r = hr + 1;
        for row in &data.rows {
            let pct = percentage_label(row.hdr, row.jumlah_hari_kerja);
            let nip_clean = sanitize_excel_cell(&row.nip);
            let nama_clean = sanitize_excel_cell(&row.nama);
            let regu_clean = sanitize_excel_cell(&row.regu);
            let cat_clean = sanitize_excel_cell(&row.category);
            let jab_clean = sanitize_excel_cell(&row.jabatan);

            ws.write_number_with_format(r, 0, row.no as f64, &center_fmt)?;
            ws.write_string_with_format(r, 1, &nip_clean, &center_fmt)?;
            ws.write_string_with_format(r, 2, &nama_clean, &left_fmt)?;
            ws.write_string_with_format(r, 3, &regu_clean, &center_fmt)?;
            ws.write_string_with_format(r, 4, &cat_clean, &center_fmt)?;
            ws.write_string_with_format(r, 5, &jab_clean, &center_fmt)?;

            let svals = [row.hdr, row.off, row.skt, row.tk, row.izn, row.dl];
            for (idx, &sv) in svals.iter().enumerate() {
                ws.write_number_with_format(r, (6 + idx) as u16, sv as f64, &status_fmts[idx])?;
            }
            ws.write_number_with_format(r, 12, row.jumlah_hari_kerja as f64, &center_bold_fmt)?;
            ws.write_string_with_format(r, 13, &pct, &center_bold_fmt)?;

            let row_strs = vec![
                row.no.to_string(),
                nip_clean,
                nama_clean,
                regu_clean,
                cat_clean,
                jab_clean,
                row.hdr.to_string(),
                row.off.to_string(),
                row.skt.to_string(),
                row.tk.to_string(),
                row.izn.to_string(),
                row.dl.to_string(),
                row.jumlah_hari_kerja.to_string(),
                pct,
            ];
            update_col_widths(&mut widths, &row_strs);
            r += 1;
        }

        // TOTAL row
        ws.merge_range(r, 0, r, 5, "TOTAL", &center_bold_fmt)?;
        for (i, &s) in STATUSES.iter().enumerate() {
            ws.write_number_with_format(
                r,
                (6 + i) as u16,
                data.grand_total.get(s) as f64,
                &center_bold_fmt,
            )?;
        }
        let total_days: i64 = data.rows.iter().map(|row| row.jumlah_hari_kerja).sum();
        let total_pct = percentage_label(data.grand_total.hdr, total_days);
        ws.write_number_with_format(r, 12, total_days as f64, &center_bold_fmt)?;
        ws.write_string_with_format(r, 13, &total_pct, &center_bold_fmt)?;

        apply_col_widths(ws, &widths)?;
        ws.set_freeze_panes(hr + 1, 0)?;
        ws.autofilter(hr, 0, hr, ncols - 1)?;
    }

    // Sheet 2: Breakdown Bulanan
    if include_breakdown && !data.breakdown.is_empty() {
        let ws2 = wb.add_worksheet();
        ws2.set_name("Breakdown Bulanan")?;
        let bcols = [
            "No",
            "Nama",
            "Regu",
            "Bulan",
            "HDR",
            "OFF",
            "SKT",
            "TK",
            "IZN",
            "DL",
            "Jumlah Hari Kerja",
            "Persentase Kehadiran",
        ];
        let mut widths = vec![10usize; bcols.len()];
        let header_strs: Vec<String> = bcols.iter().map(|s| s.to_string()).collect();
        update_col_widths(&mut widths, &header_strs);

        for (i, &c) in bcols.iter().enumerate() {
            ws2.write_string_with_format(0, i as u16, c, &header_fmt)?;
        }

        let mut rr: u32 = 1;
        for b in &data.breakdown {
            let pct = percentage_label(b.hdr, b.jumlah_hari_kerja);
            let nama_clean = sanitize_excel_cell(&b.nama);
            let regu_clean = sanitize_excel_cell(&b.regu);
            let month_clean = sanitize_excel_cell(&b.month_label);

            ws2.write_number_with_format(rr, 0, b.no as f64, &center_fmt)?;
            ws2.write_string_with_format(rr, 1, &nama_clean, &left_fmt)?;
            ws2.write_string_with_format(rr, 2, &regu_clean, &center_fmt)?;
            ws2.write_string_with_format(rr, 3, &month_clean, &center_fmt)?;

            let svals = [b.hdr, b.off, b.skt, b.tk, b.izn, b.dl];
            for (idx, &sv) in svals.iter().enumerate() {
                ws2.write_number_with_format(rr, (4 + idx) as u16, sv as f64, &status_fmts[idx])?;
            }
            ws2.write_number_with_format(rr, 10, b.jumlah_hari_kerja as f64, &center_bold_fmt)?;
            ws2.write_string_with_format(rr, 11, &pct, &center_bold_fmt)?;

            let row_strs = vec![
                b.no.to_string(),
                nama_clean,
                regu_clean,
                month_clean,
                b.hdr.to_string(),
                b.off.to_string(),
                b.skt.to_string(),
                b.tk.to_string(),
                b.izn.to_string(),
                b.dl.to_string(),
                b.jumlah_hari_kerja.to_string(),
                pct,
            ];
            update_col_widths(&mut widths, &row_strs);
            rr += 1;
        }
        apply_col_widths(ws2, &widths)?;
        ws2.set_freeze_panes(1, 4)?;
    }

    // Sheet 3: Detail Absensi
    if include_detail {
        let ws3 = wb.add_worksheet();
        ws3.set_name("Detail Absensi")?;
        let dcols = ["Tanggal", "NIP", "Nama", "Regu", "Status", "Keterangan"];
        let mut widths = vec![10usize; dcols.len()];
        let header_strs: Vec<String> = dcols.iter().map(|s| s.to_string()).collect();
        update_col_widths(&mut widths, &header_strs);

        for (i, &c) in dcols.iter().enumerate() {
            ws3.write_string_with_format(0, i as u16, c, &header_fmt)?;
        }

        if let Some(rows) = detail_rows {
            for (idx_row, rec) in rows.iter().enumerate() {
                let rr = (idx_row + 1) as u32;
                let date_clean = sanitize_excel_cell(&rec.date);
                let nip_clean = sanitize_excel_cell(&rec.nip);
                let nama_clean = sanitize_excel_cell(&rec.nama);
                let regu_clean = sanitize_excel_cell(&rec.regu);
                let status_clean = sanitize_excel_cell(&rec.status);
                let ket_clean = sanitize_excel_cell(&rec.keterangan);

                ws3.write_string_with_format(rr, 0, &date_clean, &center_fmt)?;
                ws3.write_string_with_format(rr, 1, &nip_clean, &center_fmt)?;
                ws3.write_string_with_format(rr, 2, &nama_clean, &left_fmt)?;
                ws3.write_string_with_format(rr, 3, &regu_clean, &center_fmt)?;
                let st_fmt = STATUSES
                    .iter()
                    .position(|&s| s == rec.status)
                    .map(|p| &status_fmts[p])
                    .unwrap_or(&center_fmt);
                ws3.write_string_with_format(rr, 4, &status_clean, st_fmt)?;
                ws3.write_string_with_format(rr, 5, &ket_clean, &center_fmt)?;

                update_col_widths(
                    &mut widths,
                    &[
                        date_clean,
                        nip_clean,
                        nama_clean,
                        regu_clean,
                        status_clean,
                        ket_clean,
                    ],
                );
            }
        }
        apply_col_widths(ws3, &widths)?;
        ws3.set_freeze_panes(1, 0)?;
    }

    Ok(wb.save_to_buffer()?)
}

pub fn generate_kasubid_excel(data: &KasubidRecapResult) -> anyhow::Result<Vec<u8>> {
    let mut wb = Workbook::new();
    let header_fmt = make_header_format();
    let center_fmt = make_border_format(FormatAlign::Center, false);
    let center_bold_fmt = make_border_format(FormatAlign::Center, true);
    let left_fmt = make_border_format(FormatAlign::Left, false);
    let status_fmts: Vec<Format> = STATUSES.iter().map(|s| make_status_format(s)).collect();

    // Sheet 1: Ringkasan Kasubid
    {
        let ws = wb.add_worksheet();
        ws.set_name("Ringkasan Kasubid")?;
        let cols = [
            "No",
            "Nama",
            "Posisi",
            "HDR",
            "OFF",
            "SKT",
            "TK",
            "IZN",
            "DL",
            "Jumlah Hari Kerja",
            "Persentase Kehadiran",
        ];
        for (i, &c) in cols.iter().enumerate() {
            ws.write_string_with_format(0, i as u16, c, &header_fmt)?;
        }

        let mut r: u32 = 1;
        for (idx, p) in data.positions.iter().enumerate() {
            let pct = percentage_label(p.hdr, p.jumlah_hari_kerja);
            ws.write_number_with_format(r, 0, (idx + 1) as f64, &center_fmt)?;
            ws.write_string_with_format(r, 1, &sanitize_excel_cell(&p.nama), &left_fmt)?;
            ws.write_string_with_format(r, 2, &sanitize_excel_cell(&p.label), &center_fmt)?;

            let svals = [p.hdr, p.off, p.skt, p.tk, p.izn, p.dl];
            for (si, &sv) in svals.iter().enumerate() {
                ws.write_number_with_format(r, (3 + si) as u16, sv as f64, &status_fmts[si])?;
            }
            ws.write_number_with_format(r, 9, p.jumlah_hari_kerja as f64, &center_bold_fmt)?;
            ws.write_string_with_format(r, 10, &pct, &center_bold_fmt)?;
            r += 1;
        }

        ws.merge_range(r, 0, r, 2, "TOTAL", &center_bold_fmt)?;
        for (si, &s) in STATUSES.iter().enumerate() {
            let sum_s: i64 = data.positions.iter().map(|p| p.status_count(s)).sum();
            ws.write_number_with_format(r, (3 + si) as u16, sum_s as f64, &center_bold_fmt)?;
        }
        let total_days: i64 = data.positions.iter().map(|p| p.jumlah_hari_kerja).sum();
        let total_hdr: i64 = data.positions.iter().map(|p| p.hdr).sum();
        ws.write_number_with_format(r, 9, total_days as f64, &center_bold_fmt)?;
        ws.write_string_with_format(
            r,
            10,
            &percentage_label(total_hdr, total_days),
            &center_bold_fmt,
        )?;

        ws.set_column_width(0, 8.0)?;
        ws.set_column_width(1, 30.0)?;
        ws.set_column_width(2, 20.0)?;
        for c in 3..=8 {
            ws.set_column_width(c, 12.0)?;
        }
        ws.set_column_width(9, 18.0)?;
        ws.set_column_width(10, 18.0)?;
    }

    // Sheet 2: Detail Bulanan
    {
        let ws2 = wb.add_worksheet();
        ws2.set_name("Detail Bulanan")?;
        let bcols = [
            "Nama",
            "Posisi",
            "Bulan",
            "HDR",
            "OFF",
            "SKT",
            "TK",
            "IZN",
            "DL",
            "Jumlah Hari Kerja",
            "Persentase Kehadiran",
        ];
        for (i, &c) in bcols.iter().enumerate() {
            ws2.write_string_with_format(0, i as u16, c, &header_fmt)?;
        }

        let mut r: u32 = 1;
        for p in &data.positions {
            for mo in &p.monthly {
                let pct = percentage_label(mo.hdr, mo.jumlah_hari_kerja);
                ws2.write_string_with_format(r, 0, &sanitize_excel_cell(&p.nama), &left_fmt)?;
                ws2.write_string_with_format(r, 1, &sanitize_excel_cell(&p.label), &center_fmt)?;
                ws2.write_string_with_format(
                    r,
                    2,
                    &sanitize_excel_cell(&mo.month_label),
                    &center_fmt,
                )?;
                let svals = [mo.hdr, mo.off, mo.skt, mo.tk, mo.izn, mo.dl];
                for (si, &sv) in svals.iter().enumerate() {
                    ws2.write_number_with_format(r, (3 + si) as u16, sv as f64, &status_fmts[si])?;
                }
                ws2.write_number_with_format(r, 9, mo.jumlah_hari_kerja as f64, &center_bold_fmt)?;
                ws2.write_string_with_format(r, 10, &pct, &center_bold_fmt)?;
                r += 1;
            }
        }

        ws2.set_column_width(0, 30.0)?;
        ws2.set_column_width(1, 20.0)?;
        ws2.set_column_width(2, 18.0)?;
        for c in 3..=8 {
            ws2.set_column_width(c, 12.0)?;
        }
        ws2.set_column_width(9, 18.0)?;
        ws2.set_column_width(10, 18.0)?;
    }

    // Sheet 3: Detail Harian
    {
        let ws3 = wb.add_worksheet();
        ws3.set_name("Detail Harian")?;
        let dcols = ["Tanggal", "Nama", "Posisi", "Status", "Keterangan"];
        for (i, &c) in dcols.iter().enumerate() {
            ws3.write_string_with_format(0, i as u16, c, &header_fmt)?;
        }

        for (idx, d) in data.detail.iter().enumerate() {
            let r = (idx + 1) as u32;
            let nama_str = d.nama.as_deref().unwrap_or("-");
            ws3.write_string_with_format(r, 0, &sanitize_excel_cell(&d.date), &center_fmt)?;
            ws3.write_string_with_format(r, 1, &sanitize_excel_cell(nama_str), &left_fmt)?;
            ws3.write_string_with_format(r, 2, &sanitize_excel_cell(&d.label), &center_fmt)?;
            let st_fmt = STATUSES
                .iter()
                .position(|&s| s == d.status)
                .map(|p| &status_fmts[p])
                .unwrap_or(&center_fmt);
            ws3.write_string_with_format(r, 3, &sanitize_excel_cell(&d.status), st_fmt)?;
            ws3.write_string_with_format(r, 4, status_label(&d.status), &center_fmt)?;
        }

        for c in 0..5 {
            ws3.set_column_width(c, 20.0)?;
        }
    }

    Ok(wb.save_to_buffer()?)
}
