//! A fight as one line for chat, and its file name.

use super::*;

/// The longest line the client accepts in chat, with room left for the
/// `/gsay ` in front of it.
pub(super) const CHAT_MAX: usize = 500;

/// The fight as one line to paste into EverQuest chat: the title, how long
/// it took and the side's total, then everyone who did damage on your side,
/// most first, with their DPS and share of the side's damage.
///
/// Your side only, since nobody pastes the creature's numbers into /gsay, and
/// the shares are of that side's damage, not of both sides'. Pets are folded
/// into their owners, yours included. Rates are per second of
/// the fight. Entries that would carry the line past what chat accepts are
/// dropped whole, from the bottom, and the line says how many.
pub(crate) fn parse_line(title: &str, duration: i64, meter: &[MeterRow]) -> String {
    let ours: Vec<MeterRow> = meter
        .iter()
        // Mercenaries are not players, and their damage is not their owner's.
        .filter(|r| r.damage > 0 && (!r.is_enemy || r.is_pet) && !is_merc(r))
        .cloned()
        .collect();
    let mut rows: Vec<MeterRow> = fold_pets(ours).into_iter().map(|(r, _)| r).collect();
    // Your own pets too, which the meter keeps apart so you can see what they
    // did. In chat the custom is one line per player, marked `+Pet`.
    let mut i = 0;
    while i < rows.len() {
        let owner = rows[i]
            .pet_owner
            .clone()
            .filter(|_| rows[i].is_pet)
            .and_then(|o| rows.iter().position(|x| x.name == o && !x.is_pet));
        match owner {
            Some(o) => {
                let pet = rows.remove(i);
                let o = if o > i { o - 1 } else { o };
                rows[o].damage += pet.damage;
                if !rows[o].name.ends_with(" +Pet") {
                    rows[o].name.push_str(" +Pet");
                }
            }
            None => i += 1,
        }
    }
    rows.sort_by_key(|r| std::cmp::Reverse(r.damage));
    let total: u64 = rows.iter().map(|r| r.damage).sum();
    let secs = duration.max(1);
    let mut line = format!(
        "{title} in {secs}s, {} damage @{} dps",
        compact(total),
        compact(total / secs as u64)
    );
    if rows.is_empty() {
        return line;
    }
    line.push_str(" ---");
    for (i, r) in rows.iter().enumerate() {
        let share = if total == 0 {
            0.
        } else {
            r.damage as f64 * 100. / total as f64
        };
        let entry = format!(
            "{} {}. {} {}@{} [{:.0}%]",
            if i == 0 { "" } else { " |" },
            i + 1,
            r.name,
            compact(r.damage),
            compact(r.damage / secs as u64),
            share
        );
        let rest = rows.len() - i;
        let more = format!(" | +{rest} more");
        if line.len() + entry.len() + if rest > 1 { more.len() } else { 0 } > CHAT_MAX {
            line.push_str(&more);
            break;
        }
        line.push_str(&entry);
    }
    line
}

/// A number short enough for chat: 9999 as written, then K and M.
/// A fight's title as a file name: "Lord Bob" to "lord-bob".
pub(super) fn file_stem(title: &str) -> String {
    let mut out = String::new();
    for c in title.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-');
    if out.is_empty() {
        "meter".into()
    } else {
        format!("{out}-meter")
    }
}

pub(super) fn compact(n: u64) -> String {
    if n < 10_000 {
        n.to_string()
    } else if n < 1_000_000 {
        format!("{:.1}K", n as f64 / 1e3)
    } else {
        format!("{:.2}M", n as f64 / 1e6)
    }
}
