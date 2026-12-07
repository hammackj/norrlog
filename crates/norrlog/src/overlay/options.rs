//! The overlay's options, read from the settings string the app keeps.

/// The page's `opt`.
#[derive(Debug, Clone, PartialEq)]
pub struct Options {
    pub panels: Vec<String>,
    pub rows: usize,
    pub buffs: usize,
    pub scale: f32,
    pub self_only: bool,
    pub show_enemies: bool,
    pub show_crit: bool,
    pub scope: Option<String>,
    pub keep_idle: bool,
    /// `alerts=0`: no banners or countdowns, for a capture that should not
    /// show them.
    pub alerts: bool,
}

impl Options {
    /// `panels=meter,buffs&rows=6`, read with the page's defaults. An empty
    /// `panels=` is no panels, not the default (`??` in the page).
    pub fn parse(query: &str) -> Self {
        let mut get = std::collections::HashMap::new();
        for pair in query
            .trim_start_matches('?')
            .split('&')
            .filter(|p| !p.is_empty())
        {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            // The first of a repeated key, as `URLSearchParams.get` has it.
            get.entry(decode(k)).or_insert_with(|| decode(v));
        }
        let int = |k: &str, d: usize| {
            get.get(k)
                .and_then(|v| int_prefix(v))
                .and_then(|n| usize::try_from(n).ok())
                .unwrap_or(d)
        };
        let panels = get
            .get("panels")
            .map(String::as_str)
            .unwrap_or("meter,buffs")
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            // `wanted` is the old name for `apps`.
            .map(|s| {
                if s == "wanted" {
                    "apps".to_string()
                } else {
                    s.to_string()
                }
            })
            .collect();
        Options {
            panels,
            rows: int("rows", 6),
            buffs: int("buffs", 8),
            // Finite and above zero, or the default: an infinite scale went
            // straight into the window's layout.
            scale: get
                .get("scale")
                .and_then(|v| float_prefix(v))
                .map(|s| s as f32)
                .filter(|s| s.is_finite() && *s > 0.)
                .unwrap_or(1.),
            self_only: get.get("self").is_some_and(|v| v == "1"),
            show_enemies: get.get("enemies").is_none_or(|v| v != "0"),
            show_crit: get.get("crit").is_none_or(|v| v != "0"),
            scope: get
                .get("scope")
                .filter(|v| *v == "session" || *v == "zone")
                .cloned(),
            keep_idle: get.get("idle").is_some_and(|v| v == "1"),
            alerts: get.get("alerts").is_none_or(|v| v != "0"),
        }
    }

    pub(super) fn has(&self, panel: &str) -> bool {
        self.panels.iter().any(|p| p == panel)
    }
}

/// The number a value starts with, as the page's `parseInt(v, 10)` reads
/// it: `2.5` is 2 and `7px` is 7. `None` where it finds no digits.
pub(super) fn int_prefix(v: &str) -> Option<i64> {
    let v = v.trim_start();
    let (neg, rest) = match v.as_bytes().first() {
        Some(b'-') => (true, &v[1..]),
        Some(b'+') => (false, &v[1..]),
        _ => (false, v),
    };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    // Too long to hold is "all of them", as the page's huge number is.
    let n: i64 = rest[..digits].parse().unwrap_or(i64::MAX);
    Some(if neg { -n } else { n })
}

/// The number a value starts with, as the page's `parseFloat` reads it.
/// "Infinity" reads as infinite there too, and both sides then refuse it.
pub(super) fn float_prefix(v: &str) -> Option<f64> {
    let v = v.trim_start();
    let b = v.as_bytes();
    let mut i = 0;
    if matches!(b.first(), Some(b'+' | b'-')) {
        i = 1;
    }
    if v[i..].starts_with("Infinity") {
        return Some(f64::INFINITY);
    }
    let int = b[i..].iter().take_while(|c| c.is_ascii_digit()).count();
    i += int;
    let mut frac = 0;
    if b.get(i) == Some(&b'.') {
        frac = b[i + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
        if int + frac > 0 {
            i += 1 + frac;
        }
    }
    if int + frac == 0 {
        return None;
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        let mut j = i + 1;
        if matches!(b.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        let exp = b[j..].iter().take_while(|c| c.is_ascii_digit()).count();
        if exp > 0 {
            i = j + exp;
        }
    }
    v[..i].parse().ok()
}

/// `%2C` and `+` as a browser would read them; nothing else in these
/// options needs more.
pub(super) fn decode(v: &str) -> String {
    let v = v.replace('+', " ");
    let mut out = Vec::with_capacity(v.len());
    let b = v.as_bytes();
    let mut i = 0;
    while i < b.len() {
        // Bytes, not a `&str` slice, which would panic on a character
        // that is not ASCII straight after a `%`.
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Some(n) = std::str::from_utf8(&b[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(n);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---- colours, from overlay.css ---------------------------------------------
