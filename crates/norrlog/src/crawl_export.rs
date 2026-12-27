//! The dungeon crawl tables as a picture to share: the rows the Motes
//! subtab shows, filtered and sorted as they are there, drawn as SVG and
//! rasterised like the fight meter's (see `meter_export`). Two layouts:
//! by dungeon and tier, and every run; and the By level grid.

use crate::meter_export::{css, esc, fonts, svg_png};
use crate::theme::{ACCENT, BG, BORDER, MUTED, PANEL, PANEL_2, RAISED, TEXT, YOU};
use std::fmt::Write as _;

/// One column: its heading, where its text sits, whether it is
/// right-aligned, and its font weight. The last column is drawn muted and
/// may run long; the picture widens for it.
pub(crate) type Col = (&'static str, f32, bool, u16);

/// One table row, already worded as the app shows it, a cell per column.
pub(crate) type Row = Vec<String>;

const MIN_W: f32 = 940.;
const ROW: f32 = 26.;
const GAP: f32 = 4.;
const PAD: f32 = 16.;
const TOP: f32 = 82.;

/// By dungeon and tier.
pub(crate) const GROUPS: &[Col] = &[
    ("dungeon", PAD + 8., false, 500),
    ("tier", 270., false, 400),
    ("runs", 340., true, 400),
    ("motes/run", 420., true, 700),
    ("best–low", 500., true, 400),
    ("avg time", 580., true, 400),
    ("motes/hr", 655., true, 600),
    ("per run, by tier", 680., false, 400),
];

/// Every run.
pub(crate) const RUNS: &[Col] = &[
    ("dungeon", PAD + 8., false, 500),
    ("tier", 270., false, 400),
    ("finished", 305., false, 400),
    ("level", 440., true, 400),
    ("motes", 500., true, 700),
    ("time", 580., true, 400),
    ("motes/hr", 655., true, 600),
    ("by tier", 680., false, 400),
];

fn svg(heading: &str, sub: &str, cols: &[Col], rows: &[Row], font: &str) -> String {
    let h = TOP + rows.len().max(1) as f32 * (ROW + GAP) + 28.;
    let last = cols.len() - 1;
    // About 6.6 px a character at 13 px: no text measuring before resvg.
    let longest = rows
        .iter()
        .filter_map(|r| r.get(last))
        .map(|c| c.chars().count())
        .max()
        .unwrap_or(0);
    let w = MIN_W.max(cols[last].1 + longest as f32 * 6.6 + 2. * PAD);
    let font = esc(font);
    let (text, muted) = (css(TEXT), css(MUTED));
    let mut s = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" font-family="{font}" font-size="13">"#
    );
    let _ = write!(
        s,
        r#"<rect width="{w}" height="{h}" rx="8" fill="{}" stroke="{}"/>"#,
        css(BG),
        css(BORDER)
    );
    let _ = write!(
        s,
        r#"<text x="{PAD}" y="28" font-size="16" font-weight="700" fill="{text}">{}</text><text x="{PAD}" y="48" fill="{muted}">{}</text>"#,
        esc(heading),
        esc(sub)
    );
    let _ = write!(s, r#"<g fill="{muted}" font-size="11">"#);
    for (label, x, right, _) in cols {
        let anchor = if *right { "end" } else { "start" };
        let _ = write!(
            s,
            r#"<text x="{x}" y="{}" text-anchor="{anchor}">{label}</text>"#,
            TOP - 6.
        );
    }
    s.push_str("</g>");
    for (i, r) in rows.iter().enumerate() {
        let y = TOP + i as f32 * (ROW + GAP);
        let mid = y + ROW / 2. + 4.5;
        let _ = write!(
            s,
            r#"<rect x="{PAD}" y="{y}" width="{}" height="{ROW}" rx="3" fill="{}"/>"#,
            w - 2. * PAD,
            css(PANEL)
        );
        for (n, (value, (_, x, right, weight))) in r.iter().zip(cols).enumerate() {
            let anchor = if *right { "end" } else { "start" };
            let color = if n == last { &muted } else { &text };
            let _ = write!(
                s,
                r#"<text x="{x}" y="{mid}" text-anchor="{anchor}" font-weight="{weight}" fill="{color}">{}</text>"#,
                esc(value)
            );
        }
    }
    if rows.is_empty() {
        let _ = write!(
            s,
            r#"<text x="{PAD}" y="{}" fill="{muted}">No crawl matches these filters</text>"#,
            TOP + 18.
        );
    }
    let _ = write!(
        s,
        r#"<text x="{}" y="{}" font-size="10" text-anchor="end" fill="{}">Norrlog</text></svg>"#,
        w - PAD,
        h - 10.,
        css(ACCENT)
    );
    s
}

/// The table as a PNG at twice its size.
pub(crate) fn png(heading: &str, sub: &str, cols: &[Col], rows: &[Row]) -> Result<Vec<u8>, String> {
    svg_png(&svg(heading, sub, cols, rows, &fonts().1))
}

/// One cell of the By level grid.
#[derive(Clone, Debug)]
pub(crate) struct GridCell {
    pub text: String,
    /// Its value over its column's best, 0 to 1.
    pub ratio: f32,
    /// The best of its column.
    pub best: bool,
    /// The average run time, under the figure: "26m".
    pub time: String,
    pub tip: String,
}

/// One row of the By level grid: the dungeon as the client names it, its
/// tier, and a cell per level range.
#[derive(Clone, Debug)]
pub(crate) struct GridRow {
    pub name: String,
    pub tier: String,
    pub cells: Vec<Option<GridCell>>,
}

const NAME_W: f32 = 300.;
const CELL_W: f32 = 64.;
const CELL_GAP: f32 = 3.;
/// A grid row: the figure with the average run time under it.
const GRID_ROW: f32 = 36.;

fn grid_svg(heading: &str, sub: &str, bands: &[&str], rows: &[GridRow], font: &str) -> String {
    let w = 2. * PAD + NAME_W + bands.len() as f32 * (CELL_W + CELL_GAP);
    let h = TOP + rows.len().max(1) as f32 * (GRID_ROW + GAP) + 28.;
    let font = esc(font);
    let (text, muted, cyan) = (css(TEXT), css(MUTED), css(YOU));
    let accent = css(ACCENT);
    let mut s = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" font-family="{font}" font-size="13">"#
    );
    let _ = write!(
        s,
        r#"<rect width="{w}" height="{h}" rx="8" fill="{}" stroke="{}"/>"#,
        css(BG),
        css(BORDER)
    );
    let _ = write!(
        s,
        r#"<text x="{PAD}" y="28" font-size="16" font-weight="700" fill="{text}">{}</text><text x="{PAD}" y="48" fill="{muted}">{}</text>"#,
        esc(heading),
        esc(sub)
    );
    let cell_x = |b: usize| PAD + NAME_W + b as f32 * (CELL_W + CELL_GAP);
    let _ = write!(
        s,
        r#"<g fill="{muted}" font-size="11"><text x="{}" y="{}">dungeon · level</text>"#,
        PAD + 4.,
        TOP - 6.
    );
    for (b, label) in bands.iter().enumerate() {
        let _ = write!(
            s,
            r#"<text x="{}" y="{}" text-anchor="middle">{}</text>"#,
            cell_x(b) + CELL_W / 2.,
            TOP - 6.,
            esc(label)
        );
    }
    s.push_str("</g>");
    for (i, r) in rows.iter().enumerate() {
        let y = TOP + i as f32 * (GRID_ROW + GAP);
        let mid = y + GRID_ROW / 2. + 4.5;
        let starred = r.cells.iter().flatten().any(|c| c.best);
        let _ = write!(
            s,
            r#"<rect x="{}" y="{}" width="26" height="16" rx="3" fill="{}"/><text x="{}" y="{}" font-size="10" text-anchor="middle" fill="{muted}">{}</text>"#,
            PAD + 4.,
            y + 5.,
            css(RAISED),
            PAD + 17.,
            mid - 1.,
            esc(&r.tier)
        );
        let _ = write!(
            s,
            r#"<text x="{}" y="{mid}" font-weight="500" fill="{}">{}</text>"#,
            PAD + 38.,
            if starred { &accent } else { &text },
            esc(&r.name)
        );
        for (b, c) in r.cells.iter().enumerate() {
            let x = cell_x(b);
            match c {
                None => {
                    let _ = write!(
                        s,
                        r#"<rect x="{x}" y="{y}" width="{CELL_W}" height="{GRID_ROW}" rx="4" fill="{}"/>"#,
                        css(PANEL_2)
                    );
                }
                Some(c) => {
                    let (fill, opacity, color, weight, label) = if c.best {
                        (cyan.clone(), 1.0, css(BG), 700, format!("★ {}", c.text))
                    } else {
                        (
                            cyan.clone(),
                            0.10 + 0.45 * c.ratio,
                            text.clone(),
                            400,
                            c.text.clone(),
                        )
                    };
                    let _ = write!(
                        s,
                        r#"<rect x="{x}" y="{y}" width="{CELL_W}" height="{GRID_ROW}" rx="4" fill="{}"/><rect x="{x}" y="{y}" width="{CELL_W}" height="{GRID_ROW}" rx="4" fill="{fill}" fill-opacity="{opacity}"/><text x="{}" y="{}" text-anchor="middle" font-weight="{weight}" fill="{color}">{}</text><text x="{}" y="{}" font-size="10" text-anchor="middle" fill="{color}" fill-opacity="0.75">{}</text>"#,
                        css(PANEL),
                        x + CELL_W / 2.,
                        y + 16.5,
                        esc(&label),
                        x + CELL_W / 2.,
                        y + 28.5,
                        esc(&c.time)
                    );
                }
            }
        }
    }
    if rows.is_empty() {
        let _ = write!(
            s,
            r#"<text x="{PAD}" y="{}" fill="{muted}">No crawl matches these filters</text>"#,
            TOP + 18.
        );
    }
    let _ = write!(
        s,
        r#"<text x="{}" y="{}" font-size="10" text-anchor="end" fill="{}">Norrlog</text></svg>"#,
        w - PAD,
        h - 10.,
        css(ACCENT)
    );
    s
}

/// The By level grid as a PNG at twice its size.
pub(crate) fn grid_png(
    heading: &str,
    sub: &str,
    bands: &[&str],
    rows: &[GridRow],
) -> Result<Vec<u8>, String> {
    svg_png(&grid_svg(heading, sub, bands, rows, &fonts().1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_draws_with_a_row_per_line() {
        let row: Row = [
            "Befallen <D4>",
            "D4",
            "12",
            "12.2",
            "20–5",
            "26m",
            "28",
            "Major 10 · Major frag. 2",
        ]
        .map(String::from)
        .to_vec();
        let s = svg(
            "Dungeon crawls",
            "12 runs",
            GROUPS,
            &[row.clone(), row],
            "Sans",
        );
        assert!(s.contains("Befallen &lt;D4&gt;"));
        assert_eq!(s.matches(">12.2<").count(), 2);
        assert!(!s.contains(">finished<"));
        let png = png("Dungeon crawls", "every run", RUNS, &[]).unwrap();
        assert_eq!(&png[1..4], b"PNG");
    }

    #[test]
    fn the_level_grid_draws_with_its_star() {
        let cell = |text: &str, best| {
            Some(GridCell {
                text: text.into(),
                ratio: 0.5,
                best,
                time: "26m".into(),
                tip: String::new(),
            })
        };
        let rows = vec![GridRow {
            name: "Befallen 4 (Refined)".into(),
            tier: "D4".into(),
            cells: vec![None, cell("94.5", true), cell("41.8", false)],
        }];
        let svg = grid_svg(
            "Dungeon crawls by level",
            "motes an hour",
            &["1–4", "5–9", "10–14"],
            &rows,
            "x",
        );
        assert!(svg.contains("★ 94.5"));
        assert!(svg.contains(">41.8<"));
        assert!(grid_png("h", "s", &["1–4"], &[]).is_ok());
    }
}
