//! The load window: how far back the daemon reads the log at startup.
//!
//! One parser for both sides. The app saves a window and passes it to
//! `norrlogd --since`; a window the app took and the daemon refused would
//! stop the daemon at every start, so the app checks with the daemon's own
//! rules rather than a copy of them.

/// The longest load window taken: ten years, which is the whole log for
/// any log there is, and keeps "now minus the window" far from overflow.
pub const MAX_SECONDS: i64 = 3650 * 86_400;

/// Parse a load window: `2h`, `4h`, `8h`, `1d`, `2d`, `all`. `Some(None)`
/// is the whole log, `Some(Some(n))` the last `n` seconds, and `None` a
/// window that is not taken.
///
/// Deliberately a small vocabulary rather than a duration parser. The choice
/// is offered as a handful of buttons, and accepting `90m` here would mean a
/// setting the window picker cannot show.
pub fn parse(raw: &str) -> Option<Option<i64>> {
    let r = raw.trim().to_lowercase();
    if r == "all" || r.is_empty() {
        return Some(None);
    }
    let (num, unit) = if let Some(n) = r.strip_suffix('h') {
        (n, 3600)
    } else {
        let n = r.strip_suffix('d')?;
        (n, 86_400)
    };
    // Digits only: `parse` would take a sign, and byte slicing split "é".
    if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let seconds = num.parse::<i64>().ok()?.checked_mul(unit)?;
    (1..=MAX_SECONDS)
        .contains(&seconds)
        .then_some(Some(seconds))
}
