//! Helpers for writing trackers into a checkpoint and reading them back.
//!
//! A few trackers hold `&'static str`s: a name out of a built-in table, a
//! mode from a fixed set. A checkpoint writes them as strings, and reading
//! one back has to produce a `'static` again: [`intern`] leaks each distinct
//! string once and reuses it after that, so restoring any number of
//! checkpoints costs only the handful of values those fields ever hold.
//!
//! And JSON keys must be strings, so a map keyed by a tuple or a struct is
//! written as a list of pairs: [`pairs`].

use serde::{Deserialize, Deserializer};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

/// The `'static` copy of `s`, made once per distinct string.
pub fn intern(s: &str) -> &'static str {
    static POOL: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let mut pool = POOL
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(&have) = pool.get(s) {
        return have;
    }
    let leaked: &'static str = Box::leak(s.to_owned().into_boxed_str());
    pool.insert(leaked);
    leaked
}

/// `#[serde(deserialize_with = "crate::statics::key_map")]`, for a
/// `HashMap<&'static str, V>`.
pub fn key_map<'de, D, V>(d: D) -> Result<HashMap<&'static str, V>, D::Error>
where
    D: Deserializer<'de>,
    V: Deserialize<'de>,
{
    Ok(HashMap::<String, V>::deserialize(d)?
        .into_iter()
        .map(|(k, v)| (intern(&k), v))
        .collect())
}

/// `#[serde(with = "crate::statics::pairs")]`, for a map whose keys are not
/// strings or numbers (a tuple, a struct): JSON keys must be strings, so the
/// map is written as a list of `[key, value]` pairs instead, in key order
/// so the same map is always written the same way.
pub mod pairs {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<'a, M, K, V, S>(map: &'a M, s: S) -> Result<S::Ok, S::Error>
    where
        &'a M: IntoIterator<Item = (&'a K, &'a V)>,
        K: Serialize + Ord + 'a,
        V: Serialize + 'a,
        S: Serializer,
    {
        let mut all: Vec<(&K, &V)> = map.into_iter().collect();
        all.sort_by(|a, b| a.0.cmp(b.0));
        s.collect_seq(all)
    }

    pub fn deserialize<'de, M, K, V, D>(d: D) -> Result<M, D::Error>
    where
        M: FromIterator<(K, V)>,
        K: Deserialize<'de>,
        V: Deserialize<'de>,
        D: Deserializer<'de>,
    {
        Ok(Vec::<(K, V)>::deserialize(d)?.into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::intern;

    #[test]
    fn a_string_is_leaked_once() {
        let a = intern("hunter");
        let b = intern(&String::from("hunter"));
        assert!(std::ptr::eq(a, b));
        assert_eq!(a, "hunter");
    }
}
