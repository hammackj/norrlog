//! A creature's Bestiary card as a picture to share: its name and place, the
//! figures that describe it, what was seen on its corpse with the rates, and
//! what it was seen to cast. Drawn as SVG and rasterised like the fight
//! meter's (see `meter_export`).

use crate::meter_export::{css, esc, fonts, svg_png};
use crate::theme::{ACCENT, BG, BORDER, GOLD, MUTED, PANEL, TEXT, YOU};
use std::fmt::Write as _;

/// Everything the card shows, already worded as the app words it.
#[derive(Clone, Debug, Default)]
pub(crate) struct Card {
    pub name: String,
    /// "Nagafen's Lair · Solo, Refined".
    pub place: String,
    /// Small tags beside the name: a proved body type, "rare".
    pub tags: Vec<String>,
    /// (label, figure, the line under it).
    pub stats: Vec<(String, String, String)>,
    pub drops: Vec<CardDrop>,
    /// The drops section's heading and what it says when empty: "DROPS"
    /// and "Nothing seen on its corpse yet" when left blank.
    pub drops_title: String,
    pub drops_empty: String,
    /// (spell, how it was seen) for the spells it used most.
    pub spells: Vec<(String, String)>,
    /// "Seen 2026-12-01 to 2026-12-24 · 37 kills".
    pub footer: String,
    /// A shorter bar and a wider figure column, for figures longer than
    /// a rate ("9:24 left").
    pub wide_figures: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct CardDrop {
    pub item: String,
    /// "12 of 37" — corpses it was on over kills.
    pub seen: String,
    /// "32%", or "—" with no kills on record.
    pub rate: String,
    /// The bar's length, 0 to 1.
    pub ratio: f32,
}

const W: f32 = 620.;
const PAD: f32 = 20.;
const LINE: f32 = 24.;
/// Drop and spell rows drawn before the rest are counted in a line.
pub(crate) const MAX_DROPS: usize = 14;
pub(crate) const MAX_SPELLS: usize = 6;

fn svg(c: &Card, font: &str) -> String {
    let drops = c.drops.len().min(MAX_DROPS);
    let spells = c.spells.len().min(MAX_SPELLS);
    // Four tiles a row at most, so a long list wraps rather than squeezing.
    let per = c.stats.len().clamp(1, 4);
    let stat_rows = c.stats.len().div_ceil(per);
    let stats_h = stat_rows as f32 * 74.;
    let drops_h =
        30. + drops.max(1) as f32 * LINE + if c.drops.len() > MAX_DROPS { LINE } else { 0. };
    let spells_h = if spells == 0 {
        0.
    } else {
        30. + spells as f32 * LINE
    };
    let h = 82. + stats_h + drops_h + spells_h + 44.;
    let font = esc(font);
    let (text, muted, accent) = (css(TEXT), css(MUTED), css(ACCENT));
    let mut s = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{W}" height="{h}" viewBox="0 0 {W} {h}" font-family="{font}" font-size="13">"#
    );
    let _ = write!(
        s,
        r#"<rect width="{W}" height="{h}" rx="10" fill="{}" stroke="{}"/>"#,
        css(BG),
        css(BORDER)
    );
    // The name, its tags after it, and the place under it.
    let _ = write!(
        s,
        r#"<text x="{PAD}" y="36" font-size="20" font-weight="700" fill="{text}">{}</text>"#,
        esc(&c.name)
    );
    let mut x = PAD + c.name.chars().count() as f32 * 11. + 12.;
    for t in &c.tags {
        let w = t.chars().count() as f32 * 6.4 + 14.;
        let color = if t == "rare" {
            css(GOLD)
        } else {
            accent.clone()
        };
        let _ = write!(
            s,
            r#"<rect x="{x}" y="22" width="{w}" height="18" rx="4" fill="none" stroke="{color}"/><text x="{}" y="35" font-size="11" text-anchor="middle" fill="{color}">{}</text>"#,
            x + w / 2.,
            esc(t)
        );
        x += w + 6.;
    }
    let _ = write!(
        s,
        r#"<text x="{PAD}" y="58" fill="{muted}">{}</text>"#,
        esc(&c.place)
    );
    let mut y = 76.;

    // The figures, as tiles across the card.
    if !c.stats.is_empty() {
        let n = per as f32;
        let gap = 8.;
        let tw = (W - 2. * PAD - gap * (n - 1.)) / n;
        for (i, (label, figure, under)) in c.stats.iter().enumerate() {
            let tx = PAD + (i % per) as f32 * (tw + gap);
            let y = y + (i / per) as f32 * 74.;
            let _ = write!(
                s,
                r#"<rect x="{tx}" y="{y}" width="{tw}" height="64" rx="6" fill="{}"/><text x="{}" y="{}" font-size="10" fill="{muted}">{}</text><text x="{}" y="{}" font-size="18" font-weight="700" fill="{text}">{}</text><text x="{}" y="{}" font-size="10" fill="{muted}">{}</text>"#,
                css(PANEL),
                tx + 10.,
                y + 17.,
                esc(&label.to_uppercase()),
                tx + 10.,
                y + 39.,
                esc(figure),
                tx + 10.,
                y + 55.,
                esc(under)
            );
        }
        y += stats_h;
    }

    // Drops: the item, a bar for its rate, the rate and what it rests on.
    let or = |v: &str, d: &str| {
        if v.is_empty() {
            d.to_string()
        } else {
            v.to_string()
        }
    };
    let _ = write!(
        s,
        r#"<text x="{PAD}" y="{}" font-size="11" font-weight="600" fill="{muted}">{}</text>"#,
        y + 14.,
        esc(&or(&c.drops_title, "DROPS"))
    );
    y += 22.;
    if drops == 0 {
        let _ = write!(
            s,
            r#"<text x="{PAD}" y="{}" fill="{muted}">{}</text>"#,
            y + 16.,
            esc(&or(&c.drops_empty, "Nothing seen on its corpse yet"))
        );
        y += LINE;
    }
    let (bar_x, bar_w, rate_w) = if c.wide_figures {
        (300., 100., 110.)
    } else {
        (330., 150., 50.)
    };
    for d in c.drops.iter().take(MAX_DROPS) {
        let mid = y + 16.;
        let _ = write!(
            s,
            r#"<text x="{PAD}" y="{mid}" fill="{text}">{}</text><rect x="{bar_x}" y="{}" width="{bar_w}" height="8" rx="4" fill="{}"/><rect x="{bar_x}" y="{}" width="{}" height="8" rx="4" fill="{}"/><text x="{}" y="{mid}" text-anchor="end" font-weight="700" fill="{text}">{}</text><text x="{}" y="{mid}" text-anchor="end" fill="{muted}">{}</text>"#,
            esc(&clip(&d.item, 40)),
            mid - 8.,
            css(PANEL),
            mid - 8.,
            (bar_w * d.ratio.clamp(0., 1.)).max(if d.ratio > 0. { 3. } else { 0. }),
            css(YOU),
            bar_x + bar_w + rate_w,
            esc(&d.rate),
            W - PAD,
            esc(&d.seen)
        );
        y += LINE;
    }
    if c.drops.len() > MAX_DROPS {
        let _ = write!(
            s,
            r#"<text x="{PAD}" y="{}" fill="{muted}">and {} more</text>"#,
            y + 16.,
            c.drops.len() - MAX_DROPS
        );
        y += LINE;
    }

    if spells > 0 {
        y += 8.;
        let _ = write!(
            s,
            r#"<text x="{PAD}" y="{}" font-size="11" font-weight="600" fill="{muted}">SPELLS</text>"#,
            y + 14.
        );
        y += 22.;
        for (spell, seen) in c.spells.iter().take(MAX_SPELLS) {
            let mid = y + 16.;
            let _ = write!(
                s,
                r#"<text x="{PAD}" y="{mid}" fill="{text}">{}</text><text x="{}" y="{mid}" text-anchor="end" fill="{muted}">{}</text>"#,
                esc(&clip(spell, 40)),
                W - PAD,
                esc(seen)
            );
            y += LINE;
        }
    }

    let _ = write!(
        s,
        r#"<text x="{PAD}" y="{}" font-size="11" fill="{muted}">{}</text><text x="{}" y="{}" font-size="11" text-anchor="end" fill="{accent}">Norrlog</text></svg>"#,
        h - 16.,
        esc(&c.footer),
        W - PAD,
        h - 16.
    );
    s
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n - 1).collect::<String>())
    }
}

/// The card as a PNG at twice its size.
pub(crate) fn png(card: &Card) -> Result<Vec<u8>, String> {
    svg_png(&svg(card, &fonts().1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_creature_card_draws_with_its_drops() {
        let c = Card {
            name: "a hate fiend".into(),
            place: "The Plane of Hate · Solo, Adaptive".into(),
            tags: vec!["rare".into()],
            stats: vec![
                ("Kills".into(), "37".into(), "killed you 1".into()),
                ("Health".into(), "8,200".into(), "from 30 deaths".into()),
            ],
            drops: vec![CardDrop {
                item: "Hateful Ember".into(),
                seen: "12 of 37".into(),
                rate: "32%".into(),
                ratio: 0.32,
            }],
            spells: vec![("Hate's Fury".into(), "cast 14 · landed 9".into())],
            footer: "Seen 2026-12-01 to 2026-12-24".into(),
            ..Default::default()
        };
        let svg = svg(&c, "sans-serif");
        assert!(svg.contains("Hateful Ember") && svg.contains("32%"));
        assert!(svg.contains("SPELLS") && svg.contains("rare"));
        let png = png(&c).expect("it rasterises");
        assert_eq!(&png[1..4], b"PNG");
    }
}
