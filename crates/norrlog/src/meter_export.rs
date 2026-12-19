//! A fight's damage meter as something to hand around: a text table to
//! paste, or a picture of it. Both show your side only, ranked, with pets
//! and mercenaries folded into their owners exactly as the meter shows them.
//!
//! The picture is drawn as SVG and rasterised with resvg, which GPUI already
//! builds with its system-font text support, so no second font stack comes
//! along.

use crate::fight::{pet_tag, ranked};
use crate::format::{dur, grouped, num};
use crate::theme::{BG, BORDER, MUTED, PANEL, PET, TEXT, YOU};
use norrlog_api::MeterRow;
use std::fmt::Write as _;
use std::sync::{Arc, OnceLock};

/// One ranked row, as both exports print it.
#[derive(Debug, Clone, PartialEq)]
struct Line {
    rank: usize,
    name: String,
    /// "+1 pet", "merc", "pet Tharn".
    tag: Option<String>,
    damage: u64,
    dps: f64,
    /// Of your side's damage, so the column adds up to 100%.
    share: f64,
    crit: f64,
    you: bool,
    pet: bool,
}

fn lines(meter: &[MeterRow]) -> Vec<Line> {
    let rows: Vec<_> = ranked(meter)
        .into_iter()
        .filter_map(|(r, folded, rank)| Some((r, folded, rank?)))
        .collect();
    let total: u64 = rows.iter().map(|(r, ..)| r.damage).sum();
    rows.into_iter()
        .map(|(r, folded, rank)| Line {
            rank,
            // "ROG", "+1 pet", or both.
            tag: {
                let parts: Vec<String> = r
                    .class
                    .as_deref()
                    .and_then(norrlog_api::class_abbrev)
                    .map(str::to_string)
                    .into_iter()
                    .chain(pet_tag(&r, folded).map(|(t, _)| t))
                    .collect();
                (!parts.is_empty()).then(|| parts.join(" "))
            },
            share: if total == 0 {
                0.
            } else {
                r.damage as f64 / total as f64
            },
            name: r.name,
            damage: r.damage,
            dps: r.dps,
            crit: r.crit_rate,
            you: r.is_you,
            pet: r.is_pet,
        })
        .collect()
}

/// The heading both exports open with: "Lord Bob · Zone · 2:31".
pub(crate) fn heading(title: &str, zone: Option<&str>, duration: i64) -> String {
    let mut h = title.to_string();
    if let Some(z) = zone.filter(|z| !z.is_empty()) {
        h.push_str(" · ");
        h.push_str(z);
    }
    h.push_str(" · ");
    h.push_str(&dur(duration as f64));
    h
}

fn totals(lines: &[Line], duration: i64) -> String {
    let total: u64 = lines.iter().map(|l| l.damage).sum();
    format!(
        "{} damage @ {} dps",
        grouped(total as i64),
        grouped((total / duration.max(1) as u64) as i64)
    )
}

/// A fixed-width table, for a code block in Discord or a text file.
pub(crate) fn text(heading: &str, duration: i64, meter: &[MeterRow]) -> String {
    let lines = lines(meter);
    let mut out = format!("{heading}\n{}\n\n", totals(&lines, duration));
    let label = |l: &Line| match &l.tag {
        Some(t) => format!("{} ({t})", l.name),
        None => l.name.clone(),
    };
    let width = lines
        .iter()
        .map(|l| label(l).chars().count())
        .max()
        .unwrap_or(4)
        .clamp(4, 32);
    let _ = writeln!(
        out,
        "{:>3}  {:<width$}  {:>13}  {:>9}  {:>6}  {:>5}",
        "#", "Name", "Damage", "DPS", "Share", "Crit"
    );
    for l in &lines {
        let mut name = label(l);
        if name.chars().count() > width {
            name = name.chars().take(width - 1).collect::<String>() + "…";
        }
        let _ = writeln!(
            out,
            "{:>3}  {:<width$}  {:>13}  {:>9}  {:>5.1}%  {:>4.0}%",
            format!("{}.", l.rank),
            name,
            grouped(l.damage as i64),
            grouped(l.dps.round() as i64),
            l.share * 100.,
            l.crit * 100.,
        );
    }
    out
}

pub(crate) fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub(crate) fn css(c: u32) -> String {
    format!("#{c:06x}")
}

const W: f32 = 600.;
const ROW: f32 = 26.;
const GAP: f32 = 4.;
const PAD: f32 = 16.;
const TOP: f32 = 64.;

/// The meter as SVG, laid out like the app's: a bar per row sized by its
/// share, rank and name on the left, numbers on the right.
pub(crate) fn svg(heading: &str, duration: i64, meter: &[MeterRow], font: &str) -> String {
    let lines = lines(meter);
    let h = TOP + lines.len().max(1) as f32 * (ROW + GAP) + 28.;
    let font = esc(font);
    let mut s = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{W}" height="{h}" viewBox="0 0 {W} {h}" font-family="{font}" font-size="13">"#
    );
    let _ = write!(
        s,
        r#"<rect width="{W}" height="{h}" rx="8" fill="{bg}" stroke="{border}"/>"#,
        bg = css(BG),
        border = css(BORDER),
    );
    let _ = write!(
        s,
        r#"<text x="{PAD}" y="28" font-size="16" font-weight="700" fill="{text}">{}</text>"#,
        esc(heading),
        text = css(TEXT),
    );
    let _ = write!(
        s,
        r#"<text x="{PAD}" y="48" fill="{muted}">{}</text>"#,
        esc(&totals(&lines, duration)),
        muted = css(MUTED),
    );
    let _ = write!(
        s,
        r#"<g fill="{muted}" font-size="11" text-anchor="end"><text x="{}" y="{}">crit</text><text x="{}" y="{}">damage</text><text x="{}" y="{}">dps</text></g>"#,
        W - 196.,
        TOP - 4.,
        W - 96.,
        TOP - 4.,
        W - PAD - 6.,
        TOP - 4.,
        muted = css(MUTED),
    );
    let inner = W - 2. * PAD;
    let top = lines.first().map_or(1., |l| l.share.max(f64::EPSILON));
    for (i, l) in lines.iter().enumerate() {
        let y = TOP + i as f32 * (ROW + GAP);
        let (color, alpha) = if l.you {
            (YOU, 0.30)
        } else if l.pet {
            (PET, 0.28)
        } else {
            (TEXT, 0.12)
        };
        // Against the leader, so the top row fills the width and the rest
        // read as a fraction of it.
        let bar = (inner as f64 * (l.share / top)).clamp(0., inner as f64);
        let mid = y + ROW / 2. + 4.5;
        let name_color = if l.you {
            YOU
        } else if l.pet {
            PET
        } else {
            TEXT
        };
        let _ = write!(
            s,
            r#"<rect x="{PAD}" y="{y}" width="{inner}" height="{ROW}" rx="3" fill="{panel}"/><rect x="{PAD}" y="{y}" width="{bar:.1}" height="{ROW}" rx="3" fill="{c}" fill-opacity="{alpha}"/>"#,
            panel = css(PANEL),
            c = css(color),
        );
        let _ = write!(
            s,
            r#"<text x="{}" y="{mid}" text-anchor="end" fill="{muted}">{}.</text>"#,
            PAD + 26.,
            l.rank,
            muted = css(MUTED),
        );
        let tag = l
            .tag
            .as_deref()
            .map(|t| {
                format!(
                    r#"<tspan dx="8" fill="{}" font-size="11" font-weight="400">{}</tspan>"#,
                    css(MUTED),
                    esc(t)
                )
            })
            .unwrap_or_default();
        let _ = write!(
            s,
            r#"<text x="{}" y="{mid}" font-weight="600" fill="{}">{}{tag}</text>"#,
            PAD + 34.,
            css(name_color),
            esc(&l.name),
        );
        let _ = write!(
            s,
            r#"<g text-anchor="end"><text x="{}" y="{mid}" fill="{muted}">{:.0}%</text><text x="{}" y="{mid}" fill="{muted}">{}</text><text x="{}" y="{mid}" font-weight="700" fill="{text}">{}</text></g>"#,
            W - 196.,
            l.crit * 100.,
            W - 96.,
            grouped(l.damage as i64),
            W - PAD - 6.,
            num(Some(l.dps)),
            muted = css(MUTED),
            text = css(TEXT),
        );
    }
    if lines.is_empty() {
        let _ = write!(
            s,
            r#"<text x="{PAD}" y="{}" fill="{}">No damage recorded</text>"#,
            TOP + 18.,
            css(MUTED)
        );
    }
    let _ = write!(
        s,
        r#"<text x="{}" y="{}" font-size="10" text-anchor="end" fill="{}">Norrlog</text></svg>"#,
        W - PAD,
        h - 10.,
        css(MUTED)
    );
    s
}

/// The system's fonts, loaded once: a few hundred files, too slow to read
/// on every click.
pub(crate) fn fonts() -> &'static (Arc<resvg::usvg::fontdb::Database>, String) {
    static FONTS: OnceLock<(Arc<resvg::usvg::fontdb::Database>, String)> = OnceLock::new();
    FONTS.get_or_init(|| {
        let mut db = resvg::usvg::fontdb::Database::new();
        db.load_system_fonts();
        // The first of these that is installed. fontdb's "sans-serif" means
        // Arial, which a Linux desktop often lacks, and then nothing draws.
        const WANT: &[&str] = &[
            "Segoe UI",
            "Inter",
            "Helvetica Neue",
            "Noto Sans",
            "DejaVu Sans",
            "Liberation Sans",
            "Cantarell",
            "Arial",
        ];
        let has = |f: &str| {
            db.faces()
                .any(|face| face.families.iter().any(|(n, _)| n.eq_ignore_ascii_case(f)))
        };
        let family = WANT
            .iter()
            .find(|f| has(f))
            .map(|f| f.to_string())
            .or_else(|| {
                db.faces()
                    .next()
                    .and_then(|f| f.families.first().map(|(n, _)| n.clone()))
            })
            .unwrap_or_else(|| "sans-serif".into());
        db.set_sans_serif_family(&family);
        (Arc::new(db), family)
    })
}

/// The meter as a PNG at twice its size, so it stays sharp when a chat
/// client scales it.
pub(crate) fn png(heading: &str, duration: i64, meter: &[MeterRow]) -> Result<Vec<u8>, String> {
    svg_png(&svg(heading, duration, meter, &fonts().1))
}

/// Any SVG drawn here as a PNG at twice its size, in the system font
/// [`fonts`] picked.
pub(crate) fn svg_png(svg: &str) -> Result<Vec<u8>, String> {
    let (db, family) = fonts();
    let opt = resvg::usvg::Options {
        fontdb: db.clone(),
        font_family: family.clone(),
        ..Default::default()
    };
    let tree = resvg::usvg::Tree::from_str(svg, &opt).map_err(|e| e.to_string())?;
    let size = tree.size().to_int_size();
    let scale = 2.;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(
        (size.width() as f32 * scale) as u32,
        (size.height() as f32 * scale) as u32,
    )
    .ok_or("the picture is too large to draw")?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    pixmap.encode_png().map_err(|e| e.to_string())
}

/// Put a PNG on the clipboard through the system's own tool where GPUI
/// cannot: its Wayland clipboard offers text only and drops a picture
/// without a word, so nothing is there to paste. `None` means GPUI's own
/// clipboard takes pictures here (X11, Windows, macOS).
pub(crate) fn copy_png_natively(png: &[u8]) -> Option<Result<(), String>> {
    #[cfg(target_os = "linux")]
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return Some(pipe_png("wl-copy", png));
    }
    let _ = png;
    None
}

/// Hand a PNG to `program --type image/png` on its standard input.
#[cfg(target_os = "linux")]
fn pipe_png(program: &str, png: &[u8]) -> Result<(), String> {
    {
        use std::io::Write as _;
        use std::process::{Command, Stdio};
        // wl-copy forks a process that serves the clipboard until something
        // else takes it, and that one holds any pipe it was given: so no
        // output pipes, or waiting would last until the next copy.
        let child = Command::new(program)
            .args(["--type", "image/png"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let mut child = match child {
            Ok(c) => c,
            Err(_) => {
                return Err("copying a picture on Wayland needs wl-copy, from the \
                            wl-clipboard package. Save image… works without it"
                    .into());
            }
        };
        let wrote = child
            .stdin
            .take()
            .ok_or_else(|| "wl-copy took no input".to_string())
            .and_then(|mut i| i.write_all(png).map_err(|e| e.to_string()));
        let status = child.wait().map_err(|e| e.to_string());
        match (wrote, status) {
            (Err(e), _) | (_, Err(e)) => Err(format!("{program}: {e}")),
            (Ok(()), Ok(s)) if !s.success() => Err(format!("{program} failed ({s})")),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str, damage: u64, you: bool, enemy: bool) -> MeterRow {
        serde_json::from_value(serde_json::json!({
            "name": name, "key": name.to_lowercase(), "damage": damage, "dps": damage as f64 / 10.0,
            "share": 0.1, "healing": 0, "hps": 0.0, "heal_share": 0.0, "damage_taken": 0, "taken_share": 0.0,
            "healing_received": 0, "crit_rate": 0.25, "crit_by_kind": [], "crit_by_flag": [], "heals": 0,
            "heal_crits": 0, "heal_crit_rate": 0.0, "over_healing": 0, "healing_attempted": 0,
            "over_heal_measured": 0, "accuracy": 0.0, "is_you": you, "is_enemy": enemy, "is_pet": false,
            "pet_kind": null, "pet_owner": null, "pet_damage": 0
        }))
        .unwrap()
    }

    fn meter() -> Vec<MeterRow> {
        vec![
            row("Xeker", 3000, false, false),
            row("Lord Bob", 9000, false, true),
            row("Tharn", 5000, true, false),
            row("Orrin", 2000, false, false),
        ]
    }

    #[test]
    fn ranks_your_side_and_leaves_the_enemy_out() {
        let l = lines(&meter());
        let names: Vec<(usize, &str)> = l.iter().map(|l| (l.rank, l.name.as_str())).collect();
        assert_eq!(names, [(1, "Tharn"), (2, "Xeker"), (3, "Orrin")]);
        assert!((l[0].share - 0.5).abs() < 1e-9, "of your side only");
    }

    #[test]
    fn text_is_a_table() {
        let t = text("Lord Bob · 10s", 10, &meter());
        let rows: Vec<&str> = t.lines().collect();
        assert_eq!(rows[0], "Lord Bob · 10s");
        assert_eq!(rows[1], "10,000 damage @ 1,000 dps");
        assert!(rows[3].trim_start().starts_with("#  Name"));
        assert!(rows[4].contains("1.  Tharn"), "{t}");
        assert!(
            rows[4].contains("5,000") && rows[4].contains("50.0%"),
            "{t}"
        );
        assert!(!t.contains("Lord Bob  "), "no enemy row: {t}");
    }

    #[test]
    fn a_marked_class_is_shown_beside_the_name() {
        let mut m = meter();
        m[0].class = Some("Rogue".into());
        let t = text("Lord Bob", 10, &m);
        assert!(t.contains("Xeker (ROG)"), "{t}");
        assert!(svg("Lord Bob", 10, &m, "sans-serif").contains(">ROG</tspan>"));
    }

    /// The picture reaches the tool whole, as a PNG typed as one.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_picture_is_piped_to_the_clipboard_tool() {
        let dir = std::env::temp_dir().join(format!("norrlog-wlcopy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("got.png");
        let tool = dir.join("fake-wl-copy");
        std::fs::write(
            &tool,
            format!(
                "#!/bin/sh\necho \"$@\" > '{0}.args'\ncat > '{0}'\n",
                out.display()
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        let png = png("Lord Bob", 10, &meter()).unwrap();
        pipe_png(tool.to_str().unwrap(), &png).expect("piped");
        assert_eq!(std::fs::read(&out).unwrap(), png);
        let args = std::fs::read_to_string(format!("{}.args", out.display())).unwrap();
        assert_eq!(args.trim(), "--type image/png");
        let missing = pipe_png(dir.join("nope").to_str().unwrap(), &png).unwrap_err();
        assert!(missing.contains("wl-clipboard"), "{missing}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn png_draws() {
        let bytes = png("Lord <Bob> & co", 10, &meter()).expect("renders");
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        let img = image::load_from_memory(&bytes).expect("decodes");
        assert_eq!(img.width(), (W * 2.) as u32);
    }
}
