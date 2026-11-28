use chrono::Local;
use pdf_writer::{Content, Name, Pdf, Rect, Ref, Str};

use crate::config::{STATUSES, status_hex, status_label};
use crate::services::domain::{KasubidRecapResult, RecapResult};
use crate::services::export_excel::{KOP_ADDR, KOP_L1, KOP_L2, KOP_L3, percentage_label};

const MM_TO_PT: f32 = 72.0 / 25.4;
const PAGE_W: f32 = 297.0 * MM_TO_PT; // 841.89 pt (Landscape A4)
const PAGE_H: f32 = 210.0 * MM_TO_PT; // 595.28 pt

const CELL_FONT_SIZE: f32 = 7.0;
const CELL_LEADING: f32 = 8.5;

#[derive(Debug, Clone)]
pub struct PdfDetailRow {
    pub date: String,
    pub nip: String,
    pub nama: String,
    pub regu: String,
    pub status: String,
}

#[derive(Clone, Copy)]
enum FontKind {
    Regular,
    Bold,
    Oblique,
}

impl FontKind {
    fn pdf_name(self) -> &'static str {
        match self {
            FontKind::Regular => "F1",
            FontKind::Bold => "F2",
            FontKind::Oblique => "F3",
        }
    }
}

#[derive(Clone, Copy)]
enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone)]
struct PdfCell {
    text: String,
    font: FontKind,
    align: Align,
    color: (f32, f32, f32),
}

impl PdfCell {
    fn new(text: impl Into<String>, font: FontKind, align: Align, color: (f32, f32, f32)) -> Self {
        Self {
            text: text.into(),
            font,
            align,
            color,
        }
    }
}

struct TableStyleCfg {
    header_bg: (f32, f32, f32),
    grid_color: (f32, f32, f32),
    grid_width: f32,
    total_row_bg: Option<(f32, f32, f32)>,
    total_span_end_col: Option<usize>, // inclusive 0-based col index for spanning TOTAL label
}

fn hex_to_rgb(hex: &str) -> (f32, f32, f32) {
    let clean = hex.trim_start_matches('#');
    let r = u8::from_str_radix(&clean[0..2], 16).unwrap_or(0) as f32 / 255.0;
    let g = u8::from_str_radix(&clean[2..4], 16).unwrap_or(0) as f32 / 255.0;
    let b = u8::from_str_radix(&clean[4..6], 16).unwrap_or(0) as f32 / 255.0;
    (r, g, b)
}

/// Convert UTF-8 string into WinAnsi bytes compatible with Standard 14 Helvetica fonts.
fn to_winansi_bytes(s: &str) -> Vec<u8> {
    let normalized = s
        .replace('\u{2192}', "->")
        .replace('\u{2014}', "\u{0097}")
        .replace('\u{2013}', "\u{0096}");
    let mut out = Vec::with_capacity(normalized.len());
    for ch in normalized.chars() {
        let b = match ch {
            '\u{0097}' => 0x97, // em-dash in WinAnsi
            '\u{0096}' => 0x96, // en-dash in WinAnsi
            c if (c as u32) <= 0xFF => c as u8,
            _ => b'?',
        };
        out.push(b);
    }
    out
}

/// Approximate width of text in points for Standard 14 Helvetica/Helvetica-Bold.
fn approx_text_width(text: &str, font: FontKind, font_size: f32) -> f32 {
    let scale = match font {
        FontKind::Bold => 1.05,
        _ => 1.0,
    };
    let mut units = 0.0f32;
    for ch in text.chars() {
        units += match ch {
            'i' | 'l' | 'I' | '.' | ',' | ':' | ';' | '\'' | '|' | '!' => 0.28,
            'f' | 'j' | 'r' | 't' | '-' | ' ' => 0.34,
            'm' | 'w' | 'M' | 'W' => 0.78,
            'A'..='Z' => 0.65,
            '0'..='9' => 0.56,
            _ => 0.52,
        };
    }
    units * font_size * scale
}

fn wrap_text(text: &str, max_width_pt: f32, font: FontKind, font_size: f32) -> Vec<String> {
    let mut lines = Vec::new();
    let usable = (max_width_pt).max(6.0);

    for raw_line in text.split('\n') {
        let words: Vec<&str> = raw_line.split_whitespace().collect();
        if words.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut current = String::new();
        for w in words {
            if current.is_empty() {
                if approx_text_width(w, font, font_size) <= usable {
                    current.push_str(w);
                } else {
                    // Hard-break long tokens (e.g. long NIP)
                    let mut chunk = String::new();
                    for ch in w.chars() {
                        chunk.push(ch);
                        if approx_text_width(&chunk, font, font_size) > usable && chunk.len() > 1 {
                            let last = chunk.pop().unwrap();
                            lines.push(chunk);
                            chunk = String::new();
                            chunk.push(last);
                        }
                    }
                    current = chunk;
                }
            } else {
                let candidate = format!("{current} {w}");
                if approx_text_width(&candidate, font, font_size) <= usable {
                    current = candidate;
                } else {
                    lines.push(current);
                    current = w.to_string();
                }
            }
        }
        if !current.is_empty() {
            lines.push(current);
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

#[derive(Clone, Copy)]
enum HeaderTemplate {
    Recap,
    Kasubid,
}

struct PdfDocBuilder {
    pages: Vec<Content>,
    cursor_y: f32,
    left_margin: f32,
    right_margin: f32,
    top_margin: f32,
    bottom_margin: f32,
    gen_time: String,
    template: HeaderTemplate,
}

impl PdfDocBuilder {
    fn new(
        left_mm: f32,
        right_mm: f32,
        top_mm: f32,
        bottom_mm: f32,
        gen_time: String,
        template: HeaderTemplate,
    ) -> Self {
        let mut builder = Self {
            pages: Vec::new(),
            cursor_y: 0.0,
            left_margin: left_mm * MM_TO_PT,
            right_margin: right_mm * MM_TO_PT,
            top_margin: top_mm * MM_TO_PT,
            bottom_margin: bottom_mm * MM_TO_PT,
            gen_time,
            template,
        };
        builder.new_page();
        builder
    }

    fn content_width(&self) -> f32 {
        PAGE_W - self.left_margin - self.right_margin
    }

    fn current(&mut self) -> &mut Content {
        self.pages.last_mut().expect("at least one page")
    }

    fn new_page(&mut self) {
        self.pages.push(Content::new());
        self.cursor_y = PAGE_H - self.top_margin;
    }

    fn draw_text_line(
        content: &mut Content,
        text: &str,
        font: FontKind,
        size: f32,
        x: f32,
        y: f32,
        align: Align,
        color: (f32, f32, f32),
    ) {
        let w = approx_text_width(text, font, size);
        let draw_x = match align {
            Align::Left => x,
            Align::Center => x - w / 2.0,
            Align::Right => x - w,
        };
        let bytes = to_winansi_bytes(text);
        content.save_state();
        content.set_fill_rgb(color.0, color.1, color.2);
        content.begin_text();
        content.set_font(Name(font.pdf_name().as_bytes()), size);
        content.next_line(draw_x, y);
        content.show(Str(&bytes));
        content.end_text();
        content.restore_state();
    }

    fn draw_page_chrome(&self, content: &mut Content, page_num: usize) {
        let w = PAGE_W;
        let h = PAGE_H;
        match self.template {
            HeaderTemplate::Recap => {
                Self::draw_text_line(
                    content,
                    KOP_L1,
                    FontKind::Bold,
                    13.0,
                    w / 2.0,
                    h - 14.0 * MM_TO_PT,
                    Align::Center,
                    (0.0, 0.0, 0.0),
                );
                Self::draw_text_line(
                    content,
                    KOP_L2,
                    FontKind::Bold,
                    11.0,
                    w / 2.0,
                    h - 19.0 * MM_TO_PT,
                    Align::Center,
                    (0.0, 0.0, 0.0),
                );
                Self::draw_text_line(
                    content,
                    &format!("{KOP_L3} \u{2014} {KOP_ADDR}"),
                    FontKind::Regular,
                    9.0,
                    w / 2.0,
                    h - 23.5 * MM_TO_PT,
                    Align::Center,
                    (0.0, 0.0, 0.0),
                );
                content.save_state();
                content.set_line_width(1.2);
                content.set_stroke_rgb(0.0, 0.0, 0.0);
                content.move_to(12.0 * MM_TO_PT, h - 26.0 * MM_TO_PT);
                content.line_to(w - 12.0 * MM_TO_PT, h - 26.0 * MM_TO_PT);
                content.stroke();
                content.restore_state();

                Self::draw_text_line(
                    content,
                    "Dicetak dari Sistem Informasi Absensi DAMKAR",
                    FontKind::Oblique,
                    7.5,
                    12.0 * MM_TO_PT,
                    10.0 * MM_TO_PT,
                    Align::Left,
                    (0.0, 0.0, 0.0),
                );
                Self::draw_text_line(
                    content,
                    &format!("Dicetak: {}", self.gen_time),
                    FontKind::Oblique,
                    7.5,
                    w / 2.0,
                    10.0 * MM_TO_PT,
                    Align::Center,
                    (0.0, 0.0, 0.0),
                );
                Self::draw_text_line(
                    content,
                    &format!("Halaman {page_num}"),
                    FontKind::Oblique,
                    7.5,
                    w - 12.0 * MM_TO_PT,
                    10.0 * MM_TO_PT,
                    Align::Right,
                    (0.0, 0.0, 0.0),
                );
            }
            HeaderTemplate::Kasubid => {
                Self::draw_text_line(
                    content,
                    KOP_L1,
                    FontKind::Bold,
                    12.0,
                    w / 2.0,
                    h - 13.0 * MM_TO_PT,
                    Align::Center,
                    (0.0, 0.0, 0.0),
                );
                Self::draw_text_line(
                    content,
                    KOP_L2,
                    FontKind::Bold,
                    10.0,
                    w / 2.0,
                    h - 18.0 * MM_TO_PT,
                    Align::Center,
                    (0.0, 0.0, 0.0),
                );
                Self::draw_text_line(
                    content,
                    KOP_L3,
                    FontKind::Regular,
                    8.5,
                    w / 2.0,
                    h - 22.0 * MM_TO_PT,
                    Align::Center,
                    (0.0, 0.0, 0.0),
                );
                content.save_state();
                content.set_line_width(1.0);
                content.set_stroke_rgb(0.0, 0.0, 0.0);
                content.move_to(14.0 * MM_TO_PT, h - 25.0 * MM_TO_PT);
                content.line_to(w - 14.0 * MM_TO_PT, h - 25.0 * MM_TO_PT);
                content.stroke();
                content.restore_state();

                Self::draw_text_line(
                    content,
                    "Dicetak dari Sistem Informasi Absensi DAMKAR",
                    FontKind::Oblique,
                    7.5,
                    14.0 * MM_TO_PT,
                    9.0 * MM_TO_PT,
                    Align::Left,
                    (0.0, 0.0, 0.0),
                );
                Self::draw_text_line(
                    content,
                    &format!("Halaman {page_num}  |  {}", self.gen_time),
                    FontKind::Oblique,
                    7.5,
                    w - 14.0 * MM_TO_PT,
                    9.0 * MM_TO_PT,
                    Align::Right,
                    (0.0, 0.0, 0.0),
                );
            }
        }
    }

    fn add_centered_heading(&mut self, text: &str, font: FontKind, size: f32, space_after: f32) {
        if self.cursor_y - size - space_after < self.bottom_margin {
            self.new_page();
        }
        let y = self.cursor_y - size;
        Self::draw_text_line(
            self.current(),
            text,
            font,
            size,
            PAGE_W / 2.0,
            y,
            Align::Center,
            (0.0, 0.0, 0.0),
        );
        self.cursor_y = y - space_after;
    }

    fn add_section_heading(&mut self, text: &str, space_before: f32, space_after: f32) {
        self.cursor_y -= space_before;
        if self.cursor_y - 12.0 - space_after < self.bottom_margin {
            self.new_page();
        }
        let y = self.cursor_y - 10.0;
        let x = self.left_margin;
        Self::draw_text_line(
            self.current(),
            text,
            FontKind::Bold,
            10.0,
            x,
            y,
            Align::Left,
            hex_to_rgb("0F172A"),
        );
        self.cursor_y = y - space_after;
    }

    fn add_spacer(&mut self, pts: f32) {
        self.cursor_y -= pts;
    }

    fn draw_row_cells(
        &mut self,
        row: &[PdfCell],
        col_widths: &[f32],
        row_height: f32,
        wrapped: &[Vec<String>],
        bg: Option<(f32, f32, f32)>,
        grid_color: (f32, f32, f32),
        grid_width: f32,
        span_end: Option<usize>,
    ) {
        let top_y = self.cursor_y;
        let bot_y = top_y - row_height;
        let mut x = self.left_margin;
        let total_w: f32 = col_widths.iter().sum();

        let content = self.current();
        if let Some((r, g, b)) = bg {
            content.save_state();
            content.set_fill_rgb(r, g, b);
            content.rect(x, bot_y, total_w, row_height);
            content.fill_nonzero();
            content.restore_state();
        }

        // Draw grid lines
        content.save_state();
        content.set_stroke_rgb(grid_color.0, grid_color.1, grid_color.2);
        content.set_line_width(grid_width);
        // Horizontal top & bottom
        content.move_to(x, top_y);
        content.line_to(x + total_w, top_y);
        content.move_to(x, bot_y);
        content.line_to(x + total_w, bot_y);

        // Vertical dividers (respecting span_end)
        let mut vx = x;
        content.move_to(vx, top_y);
        content.line_to(vx, bot_y);
        for (idx, &cw) in col_widths.iter().enumerate() {
            vx += cw;
            let skip_divider = span_end.is_some_and(|end| idx < end);
            if !skip_divider {
                content.move_to(vx, top_y);
                content.line_to(vx, bot_y);
            }
        }
        content.stroke();
        content.restore_state();

        // Draw cell text
        for (idx, cell) in row.iter().enumerate() {
            if span_end.is_some_and(|end| idx > 0 && idx <= end) {
                x += col_widths[idx];
                continue;
            }
            let effective_w = if idx == 0 {
                if let Some(end) = span_end {
                    col_widths[0..=end].iter().sum()
                } else {
                    col_widths[idx]
                }
            } else {
                col_widths[idx]
            };

            let lines = &wrapped[idx];
            let block_h = lines.len() as f32 * CELL_LEADING;
            let start_y = bot_y + (row_height + block_h) / 2.0 - CELL_FONT_SIZE;

            for (li, line) in lines.iter().enumerate() {
                if line.is_empty() {
                    continue;
                }
                let ly = start_y - (li as f32 * CELL_LEADING);
                let tx = match cell.align {
                    Align::Left => x + 2.0,
                    Align::Center => x + effective_w / 2.0,
                    Align::Right => x + effective_w - 2.0,
                };
                Self::draw_text_line(
                    self.current(),
                    line,
                    cell.font,
                    CELL_FONT_SIZE,
                    tx,
                    ly,
                    cell.align,
                    cell.color,
                );
            }
            x += col_widths[idx];
        }

        self.cursor_y = bot_y;
    }

    fn measure_row(
        row: &[PdfCell],
        col_widths: &[f32],
        span_end: Option<usize>,
    ) -> (f32, Vec<Vec<String>>) {
        let mut max_lines = 1usize;
        let mut wrapped = Vec::with_capacity(row.len());
        for (idx, cell) in row.iter().enumerate() {
            let cw = if idx == 0 {
                if let Some(end) = span_end {
                    col_widths[0..=end].iter().sum()
                } else {
                    col_widths[idx]
                }
            } else {
                col_widths[idx]
            };
            let lines = wrap_text(&cell.text, cw - 4.0, cell.font, CELL_FONT_SIZE);
            if lines.len() > max_lines {
                max_lines = lines.len();
            }
            wrapped.push(lines);
        }
        let h = (max_lines as f32 * CELL_LEADING) + 6.0; // 3pt top + 3pt bottom padding
        (h, wrapped)
    }

    fn draw_table(&mut self, rows: &[Vec<PdfCell>], col_widths: &[f32], cfg: &TableStyleCfg) {
        if rows.is_empty() {
            return;
        }
        let header = &rows[0];
        let (hdr_h, hdr_wrapped) = Self::measure_row(header, col_widths, None);

        // Draw header on first page
        if self.cursor_y - hdr_h < self.bottom_margin {
            self.new_page();
        }
        self.draw_row_cells(
            header,
            col_widths,
            hdr_h,
            &hdr_wrapped,
            Some(cfg.header_bg),
            cfg.grid_color,
            cfg.grid_width,
            None,
        );

        let last_idx = rows.len() - 1;
        for (r_idx, row) in rows.iter().enumerate().skip(1) {
            let is_total = r_idx == last_idx && cfg.total_row_bg.is_some();
            let span_end = if is_total { cfg.total_span_end_col } else { None };
            let (rh, wrapped) = Self::measure_row(row, col_widths, span_end);

            if self.cursor_y - rh < self.bottom_margin {
                self.new_page();
                self.draw_row_cells(
                    header,
                    col_widths,
                    hdr_h,
                    &hdr_wrapped,
                    Some(cfg.header_bg),
                    cfg.grid_color,
                    cfg.grid_width,
                    None,
                );
            }

            let bg = if is_total { cfg.total_row_bg } else { None };
            self.draw_row_cells(
                row,
                col_widths,
                rh,
                &wrapped,
                bg,
                cfg.grid_color,
                cfg.grid_width,
                span_end,
            );
        }
    }

    fn finish(mut self) -> Vec<u8> {
        let page_count = self.pages.len();
        let mut pdf = Pdf::new();

        let catalog_id = Ref::new(1);
        let pages_id = Ref::new(2);
        let font1_id = Ref::new(3);
        let font2_id = Ref::new(4);
        let font3_id = Ref::new(5);

        let mut next_id = 6i32;
        let mut page_ids = Vec::with_capacity(page_count);
        let mut content_ids = Vec::with_capacity(page_count);
        for _ in 0..page_count {
            page_ids.push(Ref::new(next_id));
            content_ids.push(Ref::new(next_id + 1));
            next_id += 2;
        }

        pdf.catalog(catalog_id).pages(pages_id);
        pdf.pages(pages_id)
            .kids(page_ids.iter().copied())
            .count(page_count as i32);

        pdf.type1_font(font1_id)
            .base_font(Name(b"Helvetica"))
            .encoding_predefined(Name(b"WinAnsiEncoding"));
        pdf.type1_font(font2_id)
            .base_font(Name(b"Helvetica-Bold"))
            .encoding_predefined(Name(b"WinAnsiEncoding"));
        pdf.type1_font(font3_id)
            .base_font(Name(b"Helvetica-Oblique"))
            .encoding_predefined(Name(b"WinAnsiEncoding"));

        let page_contents = std::mem::take(&mut self.pages);
        for (idx, mut content) in page_contents.into_iter().enumerate() {
            self.draw_page_chrome(&mut content, idx + 1);
            let bytes = content.finish();
            pdf.stream(content_ids[idx], &bytes);

            let mut page = pdf.page(page_ids[idx]);
            page.parent(pages_id);
            page.media_box(Rect::new(0.0, 0.0, PAGE_W, PAGE_H));
            page.contents(content_ids[idx]);
            let mut resources = page.resources();
            let mut fonts = resources.fonts();
            fonts.pair(Name(b"F1"), font1_id);
            fonts.pair(Name(b"F2"), font2_id);
            fonts.pair(Name(b"F3"), font3_id);
        }

        pdf.finish()
    }
}

fn format_regu_pdf(val: &str) -> String {
    val.replace(" - ", "\n")
}

fn header_cells(labels: &[&str]) -> Vec<PdfCell> {
    labels
        .iter()
        .map(|&l| PdfCell::new(l, FontKind::Bold, Align::Center, (1.0, 1.0, 1.0)))
        .collect()
}

pub fn generate_recap_pdf(
    data: &RecapResult,
    detail_rows: Option<&[PdfDetailRow]>,
    include_summary: bool,
    include_breakdown: bool,
    include_detail: bool,
) -> anyhow::Result<Vec<u8>> {
    let gen_time = Local::now().format("%d-%m-%Y %H:%M").to_string();
    let mut doc = PdfDocBuilder::new(12.0, 12.0, 30.0, 18.0, gen_time, HeaderTemplate::Recap);

    doc.add_centered_heading("REKAPITULASI ABSENSI PEGAWAI", FontKind::Bold, 13.0, 2.0);
    doc.add_centered_heading(
        &format!("Periode: {}", data.period_label),
        FontKind::Regular,
        9.0,
        2.0,
    );
    doc.add_spacer(6.0);

    let dark_navy = hex_to_rgb("0F172A");
    let slate_header = hex_to_rgb("1E293B");
    let grid_gray = hex_to_rgb("94A3B8");
    let total_bg = hex_to_rgb("E2E8F0");
    let black = (0.0, 0.0, 0.0);

    if include_summary {
        doc.add_section_heading("RINGKASAN PERIODE", 8.0, 4.0);
        let mut sum_headers: Vec<&str> = vec!["Total Pegawai"];
        for &s in &STATUSES {
            sum_headers.push(status_label(s));
        }
        sum_headers.push("Persentase Kehadiran");

        let total_days: i64 = data.rows.iter().map(|r| r.jumlah_hari_kerja).sum();
        let mut sum_vals: Vec<PdfCell> = vec![PdfCell::new(
            data.total_pegawai.to_string(),
            FontKind::Bold,
            Align::Center,
            black,
        )];
        for &s in &STATUSES {
            sum_vals.push(PdfCell::new(
                data.grand_total.get(s).to_string(),
                FontKind::Bold,
                Align::Center,
                black,
            ));
        }
        sum_vals.push(PdfCell::new(
            percentage_label(data.grand_total.hdr, total_days),
            FontKind::Bold,
            Align::Center,
            black,
        ));

        let sum_w = doc.content_width() / sum_headers.len() as f32;
        let sum_widths = vec![sum_w; sum_headers.len()];
        doc.draw_table(
            &[header_cells(&sum_headers), sum_vals],
            &sum_widths,
            &TableStyleCfg {
                header_bg: dark_navy,
                grid_color: grid_gray,
                grid_width: 0.5,
                total_row_bg: None,
                total_span_end_col: None,
            },
        );
        doc.add_spacer(8.0);

        doc.add_section_heading("REKAP PER PEGAWAI", 8.0, 4.0);
        let hdr_labels = [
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
        let mut table_rows = vec![header_cells(&hdr_labels)];
        for row in &data.rows {
            let mut cells = vec![
                PdfCell::new(row.no.to_string(), FontKind::Regular, Align::Center, black),
                PdfCell::new(&row.nip, FontKind::Regular, Align::Center, black),
                PdfCell::new(&row.nama, FontKind::Bold, Align::Left, black),
                PdfCell::new(
                    format_regu_pdf(&row.regu),
                    FontKind::Regular,
                    Align::Center,
                    black,
                ),
                PdfCell::new(&row.category, FontKind::Regular, Align::Center, black),
                PdfCell::new(&row.jabatan, FontKind::Regular, Align::Center, black),
            ];
            for &s in &STATUSES {
                cells.push(PdfCell::new(
                    row.status_count(s).to_string(),
                    FontKind::Bold,
                    Align::Center,
                    hex_to_rgb(status_hex(s)),
                ));
            }
            cells.push(PdfCell::new(
                row.jumlah_hari_kerja.to_string(),
                FontKind::Bold,
                Align::Center,
                black,
            ));
            cells.push(PdfCell::new(
                percentage_label(row.hdr, row.jumlah_hari_kerja),
                FontKind::Bold,
                Align::Center,
                black,
            ));
            table_rows.push(cells);
        }

        let mut total_row = vec![
            PdfCell::new("TOTAL", FontKind::Bold, Align::Center, black),
            PdfCell::new("", FontKind::Regular, Align::Center, black),
            PdfCell::new("", FontKind::Regular, Align::Center, black),
            PdfCell::new("", FontKind::Regular, Align::Center, black),
            PdfCell::new("", FontKind::Regular, Align::Center, black),
            PdfCell::new("", FontKind::Regular, Align::Center, black),
        ];
        for &s in &STATUSES {
            total_row.push(PdfCell::new(
                data.grand_total.get(s).to_string(),
                FontKind::Bold,
                Align::Center,
                black,
            ));
        }
        total_row.push(PdfCell::new(
            total_days.to_string(),
            FontKind::Bold,
            Align::Center,
            black,
        ));
        total_row.push(PdfCell::new(
            percentage_label(data.grand_total.hdr, total_days),
            FontKind::Bold,
            Align::Center,
            black,
        ));
        table_rows.push(total_row);

        let colw_mm = [
            8.0, 28.0, 42.0, 20.0, 20.0, 38.0, 11.0, 11.0, 11.0, 11.0, 11.0, 11.0, 20.0, 20.0,
        ];
        let colw: Vec<f32> = colw_mm.iter().map(|m| m * MM_TO_PT).collect();
        doc.draw_table(
            &table_rows,
            &colw,
            &TableStyleCfg {
                header_bg: dark_navy,
                grid_color: grid_gray,
                grid_width: 0.5,
                total_row_bg: Some(total_bg),
                total_span_end_col: Some(5),
            },
        );
    }

    if include_breakdown && !data.breakdown.is_empty() {
        doc.add_section_heading(
            "BREAKDOWN BULANAN (mengikuti histori regu per bulan)",
            8.0,
            4.0,
        );
        let b_hdr = [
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
        let mut bd_rows = vec![header_cells(&b_hdr)];
        for b in &data.breakdown {
            let mut cells = vec![
                PdfCell::new(b.no.to_string(), FontKind::Regular, Align::Center, black),
                PdfCell::new(&b.nama, FontKind::Bold, Align::Left, black),
                PdfCell::new(
                    format_regu_pdf(&b.regu),
                    FontKind::Regular,
                    Align::Center,
                    black,
                ),
                PdfCell::new(&b.month_label, FontKind::Regular, Align::Center, black),
            ];
            for &s in &STATUSES {
                cells.push(PdfCell::new(
                    b.status_count(s).to_string(),
                    FontKind::Bold,
                    Align::Center,
                    hex_to_rgb(status_hex(s)),
                ));
            }
            cells.push(PdfCell::new(
                b.jumlah_hari_kerja.to_string(),
                FontKind::Bold,
                Align::Center,
                black,
            ));
            cells.push(PdfCell::new(
                percentage_label(b.hdr, b.jumlah_hari_kerja),
                FontKind::Bold,
                Align::Center,
                black,
            ));
            bd_rows.push(cells);
        }
        let colw_mm = [8.0, 56.0, 26.0, 30.0, 13.0, 13.0, 13.0, 13.0, 13.0, 13.0, 20.0, 20.0];
        let colw: Vec<f32> = colw_mm.iter().map(|m| m * MM_TO_PT).collect();
        doc.draw_table(
            &bd_rows,
            &colw,
            &TableStyleCfg {
                header_bg: slate_header,
                grid_color: grid_gray,
                grid_width: 0.4,
                total_row_bg: None,
                total_span_end_col: None,
            },
        );
    }

    if include_detail {
        doc.add_section_heading("DETAIL ABSENSI", 8.0, 4.0);
        let d_hdr = ["Tanggal", "NIP", "Nama", "Regu", "Status"];
        let mut d_rows = vec![header_cells(&d_hdr)];
        if let Some(records) = detail_rows {
            for rec in records {
                let st_color = hex_to_rgb(status_hex(&rec.status));
                d_rows.push(vec![
                    PdfCell::new(&rec.date, FontKind::Regular, Align::Center, black),
                    PdfCell::new(&rec.nip, FontKind::Regular, Align::Center, black),
                    PdfCell::new(&rec.nama, FontKind::Bold, Align::Left, black),
                    PdfCell::new(&rec.regu, FontKind::Regular, Align::Center, black),
                    PdfCell::new(&rec.status, FontKind::Bold, Align::Center, st_color),
                ]);
            }
        }
        let colw_mm = [26.0, 36.0, 70.0, 30.0, 20.0];
        let colw: Vec<f32> = colw_mm.iter().map(|m| m * MM_TO_PT).collect();
        doc.draw_table(
            &d_rows,
            &colw,
            &TableStyleCfg {
                header_bg: dark_navy,
                grid_color: grid_gray,
                grid_width: 0.4,
                total_row_bg: None,
                total_span_end_col: None,
            },
        );
    }

    let _ = std::fmt::Write::write_str(&mut String::new(), "");
    Ok(doc.finish())
}

pub fn generate_kasubid_pdf(data: &KasubidRecapResult) -> anyhow::Result<Vec<u8>> {
    let gen_time = Local::now().format("%d-%m-%Y %H:%M").to_string();
    let mut doc = PdfDocBuilder::new(14.0, 14.0, 30.0, 16.0, gen_time, HeaderTemplate::Kasubid);

    doc.add_centered_heading("REKAP ABSENSI KASUBID", FontKind::Bold, 13.0, 2.0);
    doc.add_centered_heading(
        &format!("Periode: {}", data.period_label),
        FontKind::Regular,
        9.0,
        2.0,
    );
    doc.add_spacer(8.0);

    let dark_navy = hex_to_rgb("0F172A");
    let slate_header = hex_to_rgb("1E293B");
    let grid_gray = hex_to_rgb("94A3B8");
    let total_bg = hex_to_rgb("E2E8F0");
    let black = (0.0, 0.0, 0.0);

    let hdr = [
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
    let mut td = vec![header_cells(&hdr)];
    for (idx, p) in data.positions.iter().enumerate() {
        let mut cells = vec![
            PdfCell::new((idx + 1).to_string(), FontKind::Regular, Align::Center, black),
            PdfCell::new(&p.nama, FontKind::Bold, Align::Left, black),
            PdfCell::new(&p.label, FontKind::Regular, Align::Center, black),
        ];
        for &s in &STATUSES {
            cells.push(PdfCell::new(
                p.status_count(s).to_string(),
                FontKind::Bold,
                Align::Center,
                hex_to_rgb(status_hex(s)),
            ));
        }
        cells.push(PdfCell::new(
            p.jumlah_hari_kerja.to_string(),
            FontKind::Bold,
            Align::Center,
            black,
        ));
        cells.push(PdfCell::new(
            percentage_label(p.hdr, p.jumlah_hari_kerja),
            FontKind::Bold,
            Align::Center,
            black,
        ));
        td.push(cells);
    }

    let mut total_row = vec![
        PdfCell::new("TOTAL", FontKind::Bold, Align::Center, black),
        PdfCell::new("", FontKind::Regular, Align::Center, black),
        PdfCell::new("", FontKind::Regular, Align::Center, black),
    ];
    for &s in &STATUSES {
        let sum_s: i64 = data.positions.iter().map(|p| p.status_count(s)).sum();
        total_row.push(PdfCell::new(
            sum_s.to_string(),
            FontKind::Bold,
            Align::Center,
            black,
        ));
    }
    let total_days: i64 = data.positions.iter().map(|p| p.jumlah_hari_kerja).sum();
    let total_hdr: i64 = data.positions.iter().map(|p| p.hdr).sum();
    total_row.push(PdfCell::new(
        total_days.to_string(),
        FontKind::Bold,
        Align::Center,
        black,
    ));
    total_row.push(PdfCell::new(
        percentage_label(total_hdr, total_days),
        FontKind::Bold,
        Align::Center,
        black,
    ));
    td.push(total_row);

    let colw_mm = [12.0, 75.0, 32.0, 14.0, 14.0, 14.0, 14.0, 14.0, 14.0, 20.0, 20.0];
    let colw: Vec<f32> = colw_mm.iter().map(|m| m * MM_TO_PT).collect();
    doc.draw_table(
        &td,
        &colw,
        &TableStyleCfg {
            header_bg: dark_navy,
            grid_color: grid_gray,
            grid_width: 0.5,
            total_row_bg: Some(total_bg),
            total_span_end_col: Some(2),
        },
    );

    if data.months.len() > 1 {
        doc.add_spacer(10.0);
        doc.add_section_heading("DETAIL BULANAN", 10.0, 4.0);
        let b_hdr = [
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
        let mut b_td = vec![header_cells(&b_hdr)];
        for p in &data.positions {
            for mo in &p.monthly {
                let mut cells = vec![
                    PdfCell::new(&p.nama, FontKind::Bold, Align::Left, black),
                    PdfCell::new(&p.label, FontKind::Regular, Align::Center, black),
                    PdfCell::new(&mo.month_label, FontKind::Regular, Align::Center, black),
                ];
                for &s in &STATUSES {
                    cells.push(PdfCell::new(
                        mo.status_count(s).to_string(),
                        FontKind::Bold,
                        Align::Center,
                        hex_to_rgb(status_hex(s)),
                    ));
                }
                cells.push(PdfCell::new(
                    mo.jumlah_hari_kerja.to_string(),
                    FontKind::Bold,
                    Align::Center,
                    black,
                ));
                cells.push(PdfCell::new(
                    percentage_label(mo.hdr, mo.jumlah_hari_kerja),
                    FontKind::Bold,
                    Align::Center,
                    black,
                ));
                b_td.push(cells);
            }
        }
        let b_colw_mm = [70.0, 32.0, 28.0, 14.0, 14.0, 14.0, 14.0, 14.0, 14.0, 20.0, 20.0];
        let b_colw: Vec<f32> = b_colw_mm.iter().map(|m| m * MM_TO_PT).collect();
        doc.draw_table(
            &b_td,
            &b_colw,
            &TableStyleCfg {
                header_bg: slate_header,
                grid_color: grid_gray,
                grid_width: 0.4,
                total_row_bg: None,
                total_span_end_col: None,
            },
        );
    }

    Ok(doc.finish())
}
