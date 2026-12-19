//! The dungeon crawl table as a picture to share: the rows the Motes
//! subtab shows, filtered and sorted as they are there, drawn as SVG and
//! rasterised like the fight meter's (see `meter_export`).

use crate::meter_export::{css, esc, fonts, svg_png};
use crate::theme::{ACCENT, BG, BORDER, MUTED, PANEL, TEXT};
use std::fmt::Write as _;

/// One table row, already worded as the app shows it.
#[derive(Debug, Clone)]
pub(crate) struct Row {
    pub zone: String,
    pub tier: String,
    pub runs: String,
    pub motes: String,
    pub best: String,
    pub time: String,
    pub per_hour: String,
    pub tiers: String,
}

/// The narrowest the picture is; it widens for a long tier line.
const MIN_W: f32 = 940.;
const ROW: f32 = 26.;
const GAP: f32 = 4.;
const PAD: f32 = 16.;
const TOP: f32 = 82.;

/// Where each column's text sits, and whether it is right-aligned.
const COLS: &[(&str, f32, bool)] = &[
    ("dungeon", PAD + 8., false),
    ("tier", 270., false),
    ("runs", 340., true),
    ("motes/run", 420., true),
    ("best–low", 500., true),
    ("avg time", 580., true),
    ("motes/hr", 655., true),
    ("per run, by tier", 680., false),
];

fn svg(heading: &str, sub: &str, rows: &[Row], font: &str) -> String {
    let h = TOP + rows.len().max(1) as f32 * (ROW + GAP) + 28.;
    // About 6.6 px a character at 13 px: no text measuring before resvg.
    let longest = rows
        .iter()
        .map(|r| r.tiers.chars().count())
        .max()
        .unwrap_or(0);
    let w = MIN_W.max(COLS[7].1 + longest as f32 * 6.6 + 2. * PAD);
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
    for (label, x, right) in COLS {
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
        let cells = [
            (&r.zone, "500", text.as_str()),
            (&r.tier, "400", text.as_str()),
            (&r.runs, "400", text.as_str()),
            (&r.motes, "700", text.as_str()),
            (&r.best, "400", text.as_str()),
            (&r.time, "400", text.as_str()),
            (&r.per_hour, "600", text.as_str()),
            (&r.tiers, "400", muted.as_str()),
        ];
        for ((value, weight, color), (_, x, right)) in cells.iter().zip(COLS) {
            let anchor = if *right { "end" } else { "start" };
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
pub(crate) fn png(heading: &str, sub: &str, rows: &[Row]) -> Result<Vec<u8>, String> {
    svg_png(&svg(heading, sub, rows, &fonts().1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_draws_with_a_row_per_group() {
        let row = Row {
            zone: "Befallen <D4>".into(),
            tier: "D4".into(),
            runs: "12".into(),
            motes: "12.2".into(),
            best: "20–5".into(),
            time: "26m".into(),
            per_hour: "28".into(),
            tiers: "Major 10 · Major frag. 2".into(),
        };
        let s = svg("Dungeon crawls", "12 runs", &[row.clone(), row], "Sans");
        assert!(s.contains("Befallen &lt;D4&gt;"));
        assert_eq!(s.matches(">12.2<").count(), 2);
        let png = png("Dungeon crawls", "12 runs", &[]).unwrap();
        assert_eq!(&png[1..4], b"PNG");
    }
}
