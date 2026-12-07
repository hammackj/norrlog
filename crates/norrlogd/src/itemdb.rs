//! Item lookups against the eqdb companion site.
//!
//! # Why through the daemon
//!
//! eqdb serves `/api/item?name=<slug>` with everything a tooltip wants —
//! stats, icon, where it drops, who sells it, what it is used in. The renderer
//! could fetch that directly, but going through here buys three things: the
//! window's content-security policy stays closed to remote origins, the
//! overlay gets the same data without a second implementation, and one cache
//! serves both rather than each panel re-asking for the same item.
//!
//! # What happens when it is not there
//!
//! The site is a separate program that may not be running, and until it is
//! published it will not be reachable from anywhere but this machine. So a
//! lookup that fails is not an error: it falls back to the item data shipped
//! inside this binary, which is smaller but always present. A tooltip that
//! cannot be drawn is simply not drawn.
//!
//! Failures are cached too, briefly. Without that, a page listing forty items
//! the site has never heard of asks forty times, every time it is drawn.

use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long a successful lookup is reused.
///
/// Long, because item data changes when the site is rebuilt, not while you are
/// playing. The cost of being stale is a tooltip an hour out of date; the cost
/// of being eager is a request per hover.
const HIT_TTL: Duration = Duration::from_secs(3600);

/// How long a miss is remembered. Short enough that publishing the site, or
/// filling in a gap, shows up without a restart.
const MISS_TTL: Duration = Duration::from_secs(60);

/// Give up quickly. This sits in front of a hover; a tooltip that takes three
/// seconds has already failed at its job.
const TIMEOUT: Duration = Duration::from_secs(2);

/// How long a whole-payload fetch is reused.
///
/// Shorter than an item lookup because these are working data, not reference
/// data: the wanted list shrinks as screenshots are uploaded, and the zone
/// record grows as quests are written up. A stale copy asks for pictures
/// already taken, or reports a quest as missing that has just been added. Ten
/// minutes is short enough that a session spent filling gaps stays roughly
/// honest without re-fetching a quarter of a megabyte on every redraw.
const PAYLOAD_TTL: Duration = Duration::from_secs(600);

/// These payloads are far larger than a single item and are never fetched in
/// front of a hover, so they get their own budget rather than [`TIMEOUT`].
const PAYLOAD_TIMEOUT: Duration = Duration::from_secs(15);

/// The site's own slug form: lowercase, and every run of anything that is not
/// alphanumeric becomes a single underscore.
///
/// Derived here rather than asked for, because the parser knows items by the
/// name the client writes — "Djarn's Amethyst Ring" — and the site knows them
/// by `djarn_s_amethyst_ring`. Both ends must agree without a lookup table.
pub fn slug(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut pending = false;
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            if pending && !out.is_empty() {
                out.push('_');
            }
            pending = false;
            out.extend(c.to_lowercase());
        } else {
            pending = true;
        }
    }
    out
}

/// The slug the live EverQuest site (eqdb) files a page under, by its own
/// rule (`eqdb-core`'s `slug.rs`), which differs from [`slug`] in two ways:
///
/// * `*` is a word, `star`: `Spell: Inner Fire*` and `Spell: Inner Fire` are
///   two items (9983 and 15267), and dropping it put both on one page.
/// * An apostrophe, backtick or curly apostrophe is removed, not a break:
///   `Djarn's` is `djarns`, not `djarn_s`.
///
/// eqdb's `/api/item/<slug>` takes this exact form, so a name slugged the
/// other way asks for the wrong page or none. Everything else is as
/// [`slug`]: lowercase ASCII alphanumerics, any other run one underscore.
pub fn live_slug(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut pending = false;
    for c in name.trim().to_lowercase().chars() {
        match c {
            '*' => {
                if !out.is_empty() {
                    out.push('_');
                }
                out.push_str("star");
                pending = true;
            }
            '\'' | '`' | '\u{2019}' => {}
            c if c.is_ascii_alphanumeric() => {
                if pending && !out.is_empty() {
                    out.push('_');
                }
                pending = false;
                out.push(c);
            }
            _ => pending = true,
        }
    }
    out
}

/// The form two spellings of the same item are compared in. Lives in core
/// now, because the collector needs it as much as the daemon does.
pub use norrlog_core::drops::match_key;

/// Percent-encode a query value. Small by hand rather than pulling a crate in
/// for one call: spell names carry spaces, apostrophes and backticks.
/// eqdb's item record, in the shape eqldb answers with: `count`, and the
/// record as the one match.
///
/// The lists (sources, vendors, used in) are named alike on both sites.
/// `stats` is not: eqdb sends the client's tooltip as labelled lines plus
/// level, weight and flags, where eqldb sends a map of stat to value. eqdb
/// sends no icon.
pub fn from_eqdb(mut v: Value) -> Value {
    let name = v.get("name").cloned().unwrap_or(Value::Null);
    if let Some(st) = v.get("stats").cloned() {
        let mut map = serde_json::Map::new();
        let flags: Vec<String> = st
            .get("flags")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_uppercase)
            .collect();
        if !flags.is_empty() {
            map.insert("Flags".into(), Value::String(flags.join(" ")));
        }
        for line in st
            .get("stats")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let (Some(label), Some(value)) =
                (line.get("label").and_then(Value::as_str), line.get("value"))
            else {
                continue;
            };
            let shown = match line.get("heroic").and_then(Value::as_i64) {
                Some(h) if h != 0 => Value::String(format!("{value}+{h}")),
                _ => value.clone(),
            };
            map.insert(label.to_string(), shown);
        }
        for (key, label) in [
            ("req_level", "Required level"),
            ("rec_level", "Recommended level"),
        ] {
            if let Some(n) = st.get(key).and_then(Value::as_i64).filter(|n| *n > 0) {
                map.insert(label.into(), n.into());
            }
        }
        if let Some(w) = st.get("weight").and_then(Value::as_i64) {
            map.insert(
                "Weight".into(),
                Value::String(format!("{:.1}", w as f64 / 10.0)),
            );
        }
        v["stats"] = serde_json::json!({ "stats": map });
    }
    serde_json::json!({ "name": name, "count": 1, "matches": [v] })
}

fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

enum Cached {
    Hit(Value),
    Miss,
}

/// An icon's media type and bytes.
type Icon = (String, Vec<u8>);

/// Looks items up on the site, remembering what it finds.
pub struct ItemDb {
    /// Origins to try, in order. See [`ItemDb::new`].
    bases: Vec<String>,
    /// Whichever origin last answered, so the caller can say where a card's
    /// facts came from and so icons are fetched from the same place.
    live: Mutex<Option<String>>,
    client: reqwest::Client,
    cache: Mutex<HashMap<String, (Instant, Cached)>>,
    icons: Mutex<HashMap<String, (Instant, Option<Icon>)>>,
    /// Whole payloads fetched by path — the wanted list, a zone record — with
    /// the time each arrived.
    ///
    /// Kept out of `cache` because these are not item lookups and because they
    /// are deliberately allowed to go stale: see [`ItemDb::payload`].
    payloads: Mutex<HashMap<String, (Instant, Value)>>,
    /// eqdb (live EverQuest) files an item at `/api/item/<slug>` and answers
    /// with the one record; eqldb (Legends) answers `/api/item?name=` with
    /// `matches`. See [`from_eqdb`].
    by_path: bool,
}

/// Each AA's recast from eqdb's `/api/aa` answer: the recast of the
/// highest rank seen, which is the one an active character most likely
/// has. An AA with no recast (a passive one) is left out.
pub fn aa_recasts_from(v: &Value) -> HashMap<String, i64> {
    let mut out = HashMap::new();
    for aa in v.get("aas").and_then(Value::as_array).into_iter().flatten() {
        let Some(name) = aa.get("name").and_then(Value::as_str) else {
            continue;
        };
        let top = aa
            .get("ranks")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|r| Some((r.get("rank")?.as_i64()?, r.get("recast")?.as_i64()?)))
            .max_by_key(|(rank, _)| *rank);
        if let Some((_, recast)) = top.filter(|(_, recast)| *recast > 0) {
            out.insert(name.to_string(), recast);
        }
    }
    out
}

impl ItemDb {
    /// `bases` are origins to try in order, e.g. the local instance followed
    /// by the published site.
    ///
    /// A list rather than one origin so that a local instance can be put in
    /// front of the published site without a rebuild. The default is the
    /// published site alone: an origin that answers differently depending on
    /// what happens to be listening on the developer's machine is not a data
    /// source, it is a coin toss.
    ///
    /// The cost of an origin that cannot be reached is a refused connection,
    /// measured in microseconds, and the next one in the list is tried.
    pub fn new(bases: Vec<String>) -> Self {
        ItemDb {
            bases: bases
                .into_iter()
                .map(|b| b.trim_end_matches('/').to_string())
                .filter(|b| !b.is_empty())
                .collect(),
            live: Mutex::new(None),
            client: reqwest::Client::builder()
                .timeout(TIMEOUT)
                .build()
                .unwrap_or_default(),
            cache: Mutex::new(HashMap::new()),
            icons: Mutex::new(HashMap::new()),
            payloads: Mutex::new(HashMap::new()),
            by_path: false,
        }
    }

    /// The same, asking the way the site for `game` answers.
    pub fn for_game(bases: Vec<String>, game: norrlog_core::game::Game) -> Self {
        ItemDb {
            by_path: game == norrlog_core::game::Game::EverQuest,
            ..ItemDb::new(bases)
        }
    }

    /// No site to ask: `--eqdb off`. Every lookup goes unanswered; the
    /// bundled data behind it is empty.
    pub fn off(&self) -> bool {
        self.bases.is_empty()
    }

    /// The origin that last answered, or the first configured one before
    /// anything has.
    pub fn base(&self) -> String {
        self.live
            .lock()
            .ok()
            .and_then(|l| l.clone())
            .or_else(|| self.bases.first().cloned())
            .unwrap_or_default()
    }

    /// Fetch an icon sheet through us rather than letting the window fetch it.
    ///
    /// The window's content-security policy would otherwise have to name every
    /// origin the site might ever be served from, and it is about to move from
    /// localhost to a public domain. Proxying means the policy names only this
    /// daemon and never changes again.
    ///
    /// `path` is the site-relative path eqdb gave us. Only its own static
    /// assets are fetched: this must not become a way to ask the daemon to
    /// retrieve arbitrary URLs on the caller's behalf.
    pub async fn icon(&self, path: &str) -> Option<(String, Vec<u8>)> {
        if !path.starts_with("/static/") || path.contains("..") {
            return None;
        }
        if let Some(hit) = self.cached_icon(path) {
            return hit;
        }
        let mut found = None;
        for base in self.origins() {
            let url = format!("{base}{path}");
            if let Ok(r) = self.client.get(&url).send().await {
                if r.status().is_success() {
                    let ct = r
                        .headers()
                        .get(reqwest::header::CONTENT_TYPE)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("image/png")
                        .to_string();
                    if let Ok(bytes) = r.bytes().await {
                        found = Some((ct, bytes.to_vec()));
                        break;
                    }
                }
            }
        }
        if let Ok(mut c) = self.icons.lock() {
            c.insert(path.to_string(), (Instant::now(), found.clone()));
        }
        found
    }

    fn cached_icon(&self, path: &str) -> Option<Option<(String, Vec<u8>)>> {
        let c = self.icons.lock().ok()?;
        let (at, entry) = c.get(path)?;
        let ttl = if entry.is_some() { HIT_TTL } else { MISS_TTL };
        if at.elapsed() > ttl {
            return None;
        }
        Some(entry.clone())
    }

    /// The origins to try, most-recently-successful first — so once one has
    /// answered, the others are not dialled again on every lookup.
    fn origins(&self) -> Vec<String> {
        let live = self.live.lock().ok().and_then(|l| l.clone());
        let mut out: Vec<String> = Vec::with_capacity(self.bases.len());
        if let Some(l) = live {
            out.push(l);
        }
        for b in &self.bases {
            if !out.contains(b) {
                out.push(b.clone());
            }
        }
        out
    }

    /// The slug this site files `name` under, which is also its cache key:
    /// eqdb's own rule for the live site, the Legends rule otherwise (eqldb
    /// normalises what it is given, and its pages are keyed that way).
    pub fn slug_for(&self, name: &str) -> String {
        if self.by_path {
            live_slug(name)
        } else {
            slug(name)
        }
    }

    /// Look one item up by the name the client writes.
    ///
    /// `None` means the site does not know it, or could not be reached — the
    /// caller cannot tell those apart and does not need to, since the answer
    /// in both cases is to fall back. Only the first is remembered: a site
    /// that could not be reached is asked again on the next lookup.
    pub async fn item(&self, name: &str) -> Option<Value> {
        let key = self.slug_for(name);
        if key.is_empty() {
            return None;
        }
        if let Some(v) = self.cached(&key) {
            return v;
        }
        let mut found = None;
        let mut answered = false;
        for base in self.origins() {
            let got = if self.by_path {
                // A miss is a 404 with a JSON body: still a live site.
                match self
                    .client
                    .get(format!("{base}/api/item/{key}"))
                    .send()
                    .await
                {
                    Ok(r) if r.status().is_success() => r.json::<Value>().await.ok().map(from_eqdb),
                    Ok(r) if r.status() == reqwest::StatusCode::NOT_FOUND => None,
                    _ => continue,
                }
            } else {
                match self
                    .client
                    .get(format!("{base}/api/item?name={key}"))
                    .send()
                    .await
                {
                    Ok(r) if r.status().is_success() => r.json::<Value>().await.ok(),
                    _ => continue,
                }
            };
            // The site answers 200 with `count: 0` for a name it does not
            // know. That is an answer from a reachable site, so the origin is
            // live even though the item is a miss — remember it either way, or
            // every unknown name re-dials the whole list.
            if let Ok(mut l) = self.live.lock() {
                *l = Some(base.clone());
            }
            found = got.filter(|v| v.get("count").and_then(Value::as_u64).unwrap_or(0) > 0);
            answered = true;
            break;
        }
        if answered {
            self.remember(key, found.clone());
        }
        found
    }

    /// Everything the site knows about one zone: its creatures, what drops
    /// there, and every quest written up in it.
    ///
    /// One request answers what would otherwise be one per quest. The Plane of
    /// Sky alone carries 84 of them, and asking for each by slug would be 84
    /// round trips to learn the same thing.
    /// The AA recasts eqdb knows for a class (1 warrior .. 16 berserker), by
    /// AA name, in seconds. None when lookups are off, the site is not live
    /// EverQuest's, or it has no AA section (yet). Only ranks someone has
    /// been seen with are known; see [`aa_recasts_from`].
    pub async fn aa_recasts(&self, class: usize) -> Option<HashMap<String, i64>> {
        if self.off() || !self.by_path || !(1..=16).contains(&class) {
            return None;
        }
        let (v, _) = self
            .payload(&format!("/api/aa?class={class}"), false, |v| {
                v.get("aas").is_some_and(Value::is_array)
            })
            .await?;
        Some(aa_recasts_from(&v))
    }

    pub async fn zone(&self, slug: &str, force: bool) -> Option<(Value, u64)> {
        if slug.is_empty() || slug.contains('/') || slug.contains("..") {
            return None;
        }
        self.payload(&format!("/api/zone/{slug}"), force, |v| {
            v.get("name").is_some()
        })
        .await
    }

    /// Fetch a whole payload, remembering it.
    ///
    /// `force` is the refresh button, for when you have just changed something
    /// on the site and waiting out [`PAYLOAD_TTL`] would feel broken.
    ///
    /// # Why a failure keeps the old answer
    ///
    /// These are working lists, not facts about an item. A tooltip that cannot
    /// be drawn is better blank than wrong, but a to-do list that empties
    /// itself because the site was briefly unreachable throws away the only
    /// thing on screen telling you what to go and do. So a fetch that fails
    /// hands back whatever arrived last, and the age comes with it — the
    /// caller says how old it is rather than pretending it is current.
    ///
    /// `None` only when nothing has ever been fetched for this path.
    async fn payload(
        &self,
        path: &str,
        force: bool,
        valid: fn(&Value) -> bool,
    ) -> Option<(Value, u64)> {
        if !force {
            if let Some((at, v)) = self.cached_payload(path) {
                if at.elapsed() < PAYLOAD_TTL {
                    return Some((v, at.elapsed().as_secs()));
                }
            }
        }
        for base in self.origins() {
            let url = format!("{base}{path}");
            let got = match self.client.get(&url).timeout(PAYLOAD_TIMEOUT).send().await {
                Ok(r) if r.status().is_success() => r.json::<Value>().await.ok(),
                _ => continue,
            };
            let Some(v) = got.filter(&valid) else {
                continue;
            };
            if let Ok(mut l) = self.live.lock() {
                *l = Some(base.clone());
            }
            if let Ok(mut c) = self.payloads.lock() {
                c.insert(path.to_string(), (Instant::now(), v.clone()));
            }
            return Some((v, 0));
        }
        let (at, v) = self.cached_payload(path)?;
        Some((v, at.elapsed().as_secs()))
    }

    fn cached_payload(&self, path: &str) -> Option<(Instant, Value)> {
        self.payloads.lock().ok()?.get(path).cloned()
    }

    /// Look a spell up, by the site's own id when we know it.
    ///
    /// The id is the precise question — ranks share a display name and the
    /// site cannot tell "Puma Maw II" from "Puma Maw III" by text — so the
    /// caller resolves it against the local spell file first and only falls
    /// back to asking by name.
    ///
    /// Note the asymmetry with items, which are looked up by slug: spells are
    /// asked for by their display name exactly as the client writes it. That
    /// is the site's shape, not ours.
    pub async fn spell(&self, id: Option<u32>, name: &str) -> Option<Value> {
        let key = match id {
            Some(i) => format!("spell:{i}"),
            None => format!("spell:name:{}", name.to_lowercase()),
        };
        if let Some(v) = self.cached(&key) {
            return v;
        }
        let mut found = None;
        let mut answered = false;
        for base in self.origins() {
            let url = match id {
                Some(i) => format!("{base}/api/spell/{i}"),
                None => format!("{base}/api/spell?name={}", urlencode(name)),
            };
            let got = match self.client.get(&url).send().await {
                Ok(r) if r.status().is_success() => r.json::<Value>().await.ok(),
                // The site is up and does not have it.
                Ok(r) if r.status() == reqwest::StatusCode::NOT_FOUND => None,
                _ => continue,
            };
            if let Ok(mut l) = self.live.lock() {
                *l = Some(base.clone());
            }
            // By id the payload is the spell itself; by name it is a match
            // list, which is a miss when empty.
            found = got.filter(|v| {
                if id.is_some() {
                    v.get("id").is_some()
                } else {
                    v.get("count").and_then(Value::as_u64).unwrap_or(0) > 0
                }
            });
            answered = true;
            break;
        }
        // An unreachable site is not a miss: ask again next time.
        if answered {
            self.remember(key, found.clone());
        }
        found
    }

    fn cached(&self, key: &str) -> Option<Option<Value>> {
        let cache = self.cache.lock().ok()?;
        let (at, entry) = cache.get(key)?;
        let ttl = match entry {
            Cached::Hit(_) => HIT_TTL,
            Cached::Miss => MISS_TTL,
        };
        if at.elapsed() > ttl {
            return None;
        }
        Some(match entry {
            Cached::Hit(v) => Some(v.clone()),
            Cached::Miss => None,
        })
    }

    fn remember(&self, key: String, found: Option<Value>) {
        if let Ok(mut cache) = self.cache.lock() {
            let entry = match found {
                Some(v) => Cached::Hit(v),
                None => Cached::Miss,
            };
            cache.insert(key, (Instant::now(), entry));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The client's spelling and the site's slug have to meet without a table
    /// mapping one to the other.
    #[test]
    fn an_eqdb_record_reads_as_an_eqldb_match() {
        let v = from_eqdb(serde_json::json!({
            "name": "Cloth Cap",
            "sources": [{"npc": "a gnoll"}],
            "stats": {"name": "Cloth Cap", "id": 1001,
                      "stats": [{"label": "AC", "value": 2, "heroic": null},
                                {"label": "STR", "value": 5, "heroic": 3}],
                      "flags": ["magic"], "req_level": 0, "rec_level": 65, "weight": 25}
        }));
        assert_eq!(v["count"], 1);
        let m = &v["matches"][0];
        assert_eq!(m["sources"][0]["npc"], "a gnoll");
        let st = &m["stats"]["stats"];
        assert_eq!(st["AC"], 2);
        assert_eq!(st["STR"], "5+3");
        assert_eq!(st["Flags"], "MAGIC");
        assert_eq!(st["Recommended level"], 65);
        assert_eq!(st["Weight"], "2.5");
        assert!(st.get("Required level").is_none());
    }

    /// eqdb's own cases (eqdb-core slug.rs), which `/api/item/<slug>` is
    /// keyed by.
    #[test]
    fn live_slugs_match_eqdbs_own_rule() {
        for (name, want) in [
            ("Banded Gorget", "banded_gorget"),
            ("Al`Kabor's Cap of Binding", "alkabors_cap_of_binding"),
            ("Djarn\u{2019}s Amethyst Ring", "djarns_amethyst_ring"),
            (
                "Spell: Shock Spiral of Al`Kabor",
                "spell_shock_spiral_of_alkabor",
            ),
            ("Chocolate Cookie?", "chocolate_cookie"),
            (
                "Potential of the Void - Innoruuk - Weekly",
                "potential_of_the_void_innoruuk_weekly",
            ),
            ("  Fangol  ", "fangol"),
            ("Spell: Inner Fire", "spell_inner_fire"),
            ("Spell: Inner Fire*", "spell_inner_fire_star"),
            ("*Mischievous Elixir", "star_mischievous_elixir"),
            ("a * b", "a_star_b"),
        ] {
            assert_eq!(live_slug(name), want, "live slug of {name:?}");
        }
        // A starred item and its base are two pages and two cache entries.
        assert_ne!(
            live_slug("Spell: Inner Fire*"),
            live_slug("Spell: Inner Fire")
        );
    }

    #[test]
    fn slugs_match_the_sites_own_form() {
        assert_eq!(slug("Void-Touched Potential"), "void_touched_potential");
        assert_eq!(slug("Amulet of the Void"), "amulet_of_the_void");
        // Punctuation collapses rather than doubling the separator.
        assert_eq!(slug("Djarn's Amethyst Ring"), "djarn_s_amethyst_ring");
        assert_eq!(slug("Spiritualist`s Ring"), "spiritualist_s_ring");
        assert_eq!(
            slug("Staff of Elemental Mastery: Air"),
            "staff_of_elemental_mastery_air"
        );
        // Leading and trailing punctuation leaves no stray underscore.
        assert_eq!(slug("  Fine Steel Long Sword  "), "fine_steel_long_sword");
        assert_eq!(slug("!!!"), "");
        assert_eq!(slug(""), "");
    }

    #[test]
    fn query_values_are_escaped() {
        assert_eq!(urlencode("Puma Maw"), "Puma%20Maw");
        assert_eq!(urlencode("Al`Kabor's Cap"), "Al%60Kabor%27s%20Cap");
        assert_eq!(urlencode("Selo's Chords"), "Selo%27s%20Chords");
        assert_eq!(urlencode("plain"), "plain");
    }

    /// The origin list is tried in order, and only the paths eqdb serves its
    /// own assets from are ever fetched.
    #[test]
    fn the_icon_proxy_refuses_anything_that_is_not_a_site_asset() {
        let db = ItemDb::new(vec!["http://127.0.0.1:1".into()]);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        // Not under /static/, so it is not asked for at all — this must not
        // become a way to have the daemon fetch arbitrary URLs.
        assert!(rt.block_on(db.icon("/etc/passwd")).is_none());
        assert!(rt.block_on(db.icon("/api/item?name=x")).is_none());
        assert!(rt.block_on(db.icon("/static/../secret")).is_none());
        assert!(rt.block_on(db.icon("")).is_none());
        // A legitimate path is attempted, and fails only because nothing is
        // listening.
        assert!(rt.block_on(db.icon("/static/items/042.png")).is_none());
    }

    /// A site that could not be reached is not remembered as not knowing
    /// the item or spell: the next lookup asks again.
    #[test]
    fn an_unreachable_site_is_not_cached_as_a_miss() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        for db in [
            ItemDb::new(vec!["http://127.0.0.1:1".into()]),
            ItemDb::for_game(
                vec!["http://127.0.0.1:1".into()],
                norrlog_core::game::Game::EverQuest,
            ),
        ] {
            assert!(rt.block_on(db.item("Rat Meat")).is_none());
            assert!(db.cached(&db.slug_for("Rat Meat")).is_none());
            assert!(rt.block_on(db.spell(Some(5), "Root")).is_none());
            assert!(db.cached("spell:5").is_none());
        }
    }

    /// Configuring one origin must not leave the defaults behind it: having
    /// named a site, silently falling back to another is not what was meant.
    #[test]
    fn an_aas_recast_is_its_top_seen_ranks() {
        let v = serde_json::json!({"aas": [
            {"name": "Twisted Shank", "ranks": [
                {"rank": 34, "recast": 120}, {"rank": 43, "recast": 90}, {"rank": 40, "recast": 100}
            ]},
            {"name": "Passive", "ranks": [{"rank": 1, "recast": 0}]},
            {"name": "No ranks", "ranks": []},
            {"ranks": [{"rank": 1, "recast": 5}]}
        ]});
        let r = aa_recasts_from(&v);
        assert_eq!(r.len(), 1, "{r:?}");
        assert_eq!(r["Twisted Shank"], 90);
    }

    #[tokio::test]
    async fn aa_recasts_are_asked_only_of_live_everquests_site() {
        let off = ItemDb::for_game(vec![], norrlog_core::game::Game::EverQuest);
        assert_eq!(off.aa_recasts(9).await, None);
        let legends = ItemDb::for_game(
            vec!["http://127.0.0.1:1".into()],
            norrlog_core::game::Game::EverQuestLegends,
        );
        assert_eq!(legends.aa_recasts(9).await, None);
        let eq = ItemDb::for_game(
            vec!["http://127.0.0.1:1".into()],
            norrlog_core::game::Game::EverQuest,
        );
        assert_eq!(eq.aa_recasts(0).await, None, "no class 0");
        assert_eq!(eq.aa_recasts(9).await, None, "nothing answers");
    }

    #[test]
    fn base_reports_the_first_configured_origin_before_anything_answers() {
        let db = ItemDb::new(vec![
            "http://localhost:8788/".into(),
            "https://eqldb.hammackj.com".into(),
        ]);
        assert_eq!(db.base(), "http://localhost:8788", "trailing slash trimmed");
        // The shipped default is the published site and nothing else.
        assert_eq!(
            ItemDb::new(vec!["https://eqldb.hammackj.com".into()]).base(),
            "https://eqldb.hammackj.com"
        );
        let empty = ItemDb::new(vec![]);
        assert_eq!(empty.base(), "");
    }

    /// The wanted list is matched by name, so the two spellings of an
    /// apostrophe the site and the client use have to land on one key.
    #[test]
    fn match_keys_ignore_grade_punctuation_and_spacing() {
        assert_eq!(match_key("Rusty Dagger"), "rusty dagger");
        // A grade is a roll, not an item; the site has never heard of "+1".
        assert_eq!(match_key("Woven Skull Cap +1"), "woven skull cap");
        assert_eq!(match_key("Silvery Ring +12"), "silvery ring");
        // Punctuation is kept — it is part of the name — but case and spacing
        // are not.
        assert_eq!(match_key("Legionnaire's Bracer"), "legionnaire's bracer");
        assert_eq!(
            match_key("  LEGIONNAIRE'S   BRACER "),
            "legionnaire's bracer"
        );
        assert_eq!(match_key(""), "");
    }

    /// A graded drop is the same item to the site as it is to the tracker.
    #[test]
    fn a_grade_is_not_part_of_the_slug() {
        use norrlog_core::drops::canonical_item;
        assert_eq!(
            slug(canonical_item("Woven Skull Cap +1")),
            "woven_skull_cap"
        );
        assert_eq!(slug(canonical_item("Silvery Ring +2")), "silvery_ring");
    }
}
