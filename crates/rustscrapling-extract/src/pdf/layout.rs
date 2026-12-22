//! Placing text on a page, and the tables it forms.

use super::*;

pub(super) const IDENTITY_MATRIX: [f64; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

pub(super) fn mul_matrix(m1: [f64; 6], m2: [f64; 6]) -> [f64; 6] {
    [
        m1[0] * m2[0] + m1[1] * m2[2],
        m1[0] * m2[1] + m1[1] * m2[3],
        m1[2] * m2[0] + m1[3] * m2[2],
        m1[2] * m2[1] + m1[3] * m2[3],
        m1[4] * m2[0] + m1[5] * m2[2] + m2[4],
        m1[4] * m2[1] + m1[5] * m2[3] + m2[5],
    ]
}

pub(super) fn effective_font_size(font_size: f64, tm: [f64; 6], ctm: [f64; 6]) -> f64 {
    let combined = mul_matrix(tm, ctm);
    let scale = (combined[0].hypot(combined[1]) + combined[2].hypot(combined[3])) * 0.5;
    let sz = font_size * if scale > 0.01 { scale } else { 1.0 };
    sz.clamp(4.0, 72.0)
}

pub(super) fn approx_text_width(text: &str, font_size: f64) -> f64 {
    text.chars()
        .map(|ch| {
            if ch.is_ascii() {
                font_size * 0.52
            } else {
                font_size * 0.95
            }
        })
        .sum()
}

#[derive(Clone, Debug)]
pub(super) struct PdfTextSpan {
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) end_x: f64,
    pub(super) font_size: f64,
    pub(super) text: String,
}

#[derive(Clone, Debug)]
struct PdfVisualRow {
    y: f64,
    cells: Vec<(f64, String)>,
}

#[derive(Clone, Debug)]
pub(super) struct RawPdfTable {
    pub(super) page_start: usize,
    pub(super) page_end: usize,
    pub(super) heading: Option<String>,
    col_xs: Vec<f64>,
    pub(super) rows: Vec<Vec<String>>,
}

pub(super) fn detect_page_tables(spans: &[PdfTextSpan], page_num: usize) -> Vec<RawPdfTable> {
    if spans.is_empty() {
        return Vec::new();
    }
    let avg_font = spans.iter().map(|s| s.font_size).sum::<f64>() / spans.len() as f64;
    let row_tol = (avg_font * 0.45).clamp(2.5, 8.0);
    let cell_gap = (avg_font * 1.1).clamp(6.0, 20.0);

    // 1. Sort top-to-bottom (descending y), then left-to-right (ascending x).
    let mut sorted: Vec<&PdfTextSpan> = spans.iter().collect();
    sorted.sort_by(|a, b| {
        b.y.partial_cmp(&a.y)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal))
    });

    // 2. Group spans into visual rows by y proximity.
    let mut row_groups: Vec<(f64, Vec<&PdfTextSpan>)> = Vec::new();
    for span in sorted {
        if let Some((row_y, group)) = row_groups.last_mut() {
            if (*row_y - span.y).abs() <= row_tol {
                group.push(span);
                continue;
            }
        }
        row_groups.push((span.y, vec![span]));
    }

    // 3. Within each visual row, merge horizontally adjacent spans into cells.
    let mut visual_rows: Vec<PdfVisualRow> = Vec::with_capacity(row_groups.len());
    for (row_y, mut group) in row_groups {
        group.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal));
        let mut cells: Vec<(f64, f64, String)> = Vec::new();
        for span in group {
            if let Some((_, prev_end_x, prev_text)) = cells.last_mut() {
                if span.x - *prev_end_x <= cell_gap {
                    if !prev_text.is_empty() && !span.text.is_empty() {
                        prev_text.push(' ');
                    }
                    prev_text.push_str(&span.text);
                    *prev_end_x = prev_end_x.max(span.end_x);
                    continue;
                }
            }
            cells.push((span.x, span.end_x, span.text.clone()));
        }
        visual_rows.push(PdfVisualRow {
            y: row_y,
            cells: cells.into_iter().map(|(x, _, t)| (x, t)).collect(),
        });
    }

    // 4. Segment contiguous runs of multi-column rows (>= 2 cells) into table blocks.
    let mut tables = Vec::new();
    let mut idx = 0usize;
    let mut last_heading: Option<String> = None;

    while idx < visual_rows.len() {
        if visual_rows[idx].cells.len() < 2 {
            if visual_rows[idx].cells.len() == 1 {
                let candidate = visual_rows[idx].cells[0].1.trim();
                if !candidate.is_empty() && candidate.chars().count() <= 80 {
                    last_heading = Some(candidate.to_owned());
                }
            }
            idx += 1;
            continue;
        }
        let start = idx;
        while idx < visual_rows.len() && visual_rows[idx].cells.len() >= 2 {
            // Break if vertical spacing jumps dramatically (> 4x typical line height).
            if idx > start {
                let dy = (visual_rows[idx - 1].y - visual_rows[idx].y).abs();
                if dy > (avg_font * 4.5).max(48.0) {
                    break;
                }
            }
            idx += 1;
        }
        let block = &visual_rows[start..idx];
        if block.len() >= 2 {
            if let Some(raw_table) = align_pdf_block(block, page_num, avg_font, last_heading.take())
            {
                tables.push(raw_table);
            }
        }
    }

    tables
}

fn align_pdf_block(
    block: &[PdfVisualRow],
    page_num: usize,
    avg_font: f64,
    heading: Option<String>,
) -> Option<RawPdfTable> {
    let col_tol = (avg_font * 1.6).clamp(12.0, 28.0);
    let mut all_xs: Vec<f64> = block
        .iter()
        .flat_map(|row| row.cells.iter().map(|(x, _)| *x))
        .collect();
    all_xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

    // Cluster cell x-coordinates into column anchors.
    let mut clusters: Vec<(f64, usize)> = Vec::new();
    for x in all_xs {
        if let Some((mean, count)) = clusters.last_mut() {
            if (x - *mean).abs() <= col_tol {
                *mean = (*mean * *count as f64 + x) / (*count as f64 + 1.0);
                *count += 1;
                continue;
            }
        }
        clusters.push((x, 1));
    }

    let col_xs: Vec<f64> = clusters.into_iter().map(|(mean, _)| mean).collect();
    if col_xs.len() < 2 {
        return None;
    }

    let mut rows: Vec<Vec<String>> = Vec::with_capacity(block.len());
    for vrow in block {
        let mut cells = vec![String::new(); col_xs.len()];
        for (x, text) in &vrow.cells {
            let best_col = col_xs
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| {
                    (*a - *x)
                        .abs()
                        .partial_cmp(&(*b - *x).abs())
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .map(|(i, _)| i)
                .unwrap_or(0);
            if !cells[best_col].is_empty() && !text.is_empty() {
                cells[best_col].push(' ');
            }
            cells[best_col].push_str(text);
        }
        rows.push(cells);
    }

    // Drop any column that ended up empty across all rows.
    let active_cols: Vec<usize> = (0..col_xs.len())
        .filter(|&c| rows.iter().any(|r| !r[c].trim().is_empty()))
        .collect();
    if active_cols.len() < 2 {
        return None;
    }
    let filtered_xs: Vec<f64> = active_cols.iter().map(|&c| col_xs[c]).collect();
    let filtered_rows: Vec<Vec<String>> = rows
        .into_iter()
        .map(|r| active_cols.iter().map(|&c| r[c].clone()).collect())
        .collect();

    Some(RawPdfTable {
        page_start: page_num,
        page_end: page_num,
        heading,
        col_xs: filtered_xs,
        rows: filtered_rows,
    })
}

pub(super) fn merge_multipage_pdf_tables(tables: Vec<RawPdfTable>) -> Vec<RawPdfTable> {
    let mut merged: Vec<RawPdfTable> = Vec::new();
    for next in tables {
        let can_merge = merged.last().is_some_and(|prev| {
            let adjacent_page = prev.page_end + 1 == next.page_start;
            let same_cols = !prev.rows.is_empty()
                && !next.rows.is_empty()
                && prev.rows[0].len() == next.rows[0].len();
            if !adjacent_page || !same_cols {
                return false;
            }
            let same_header = prev.rows[0] == next.rows[0];
            let aligned_cols = prev.col_xs.len() == next.col_xs.len()
                && prev
                    .col_xs
                    .iter()
                    .zip(next.col_xs.iter())
                    .all(|(a, b)| (a - b).abs() <= 18.0);
            same_header || (aligned_cols && next.heading.is_none())
        });

        if can_merge {
            let prev = merged.last_mut().expect("checked non-empty");
            let skip = usize::from(prev.rows[0] == next.rows[0]);
            prev.rows.extend(next.rows.into_iter().skip(skip));
            prev.page_end = next.page_end;
        } else {
            merged.push(next);
        }
    }
    merged
}

pub(super) fn split_pdf_headers(
    mut rows: Vec<Vec<String>>,
    num_cols: usize,
) -> (Vec<String>, Vec<Vec<String>>) {
    if rows.len() >= 2 {
        let first_all_non_empty_text = rows[0].iter().all(|cell| {
            let t = cell.trim();
            !t.is_empty()
                && matches!(
                    infer_cell_type(t).map(|(ty, _)| ty),
                    Some(ColumnType::String)
                )
        });
        if first_all_non_empty_text {
            let headers = rows.remove(0);
            return (headers, rows);
        }
    }
    split_inferred_headers(rows, num_cols)
}

pub(super) fn push_newline(out: &mut String) {
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
}

pub(super) fn push_space_if_needed(out: &mut String) {
    if let Some(last) = out.chars().last() {
        if !last.is_whitespace() {
            out.push(' ');
        }
    }
}

pub(super) fn clean_page_text(raw: &str) -> String {
    let mut lines = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            lines.push(trimmed);
        }
    }
    lines.join("\n")
}
