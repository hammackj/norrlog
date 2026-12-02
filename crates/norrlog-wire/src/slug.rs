//! eqdb's address for a name, copied from `eqdb-core/src/slug.rs` so a
//! lookup lands on the page the site would link. Keep the two the same: the
//! site's version is the definition.
//!
//! Lower-case ASCII letters, digits and `_`. `*` becomes the word `star`
//! (`Spell: Inner Fire*` and `Spell: Inner Fire` are two items), apostrophes
//! and backticks vanish inside a word, anything else separates words.

pub fn slug(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut pending_sep = false;
    for ch in name.trim().to_lowercase().chars() {
        match ch {
            '*' => {
                if !out.is_empty() {
                    out.push('_');
                }
                out.push_str("star");
                pending_sep = true;
            }
            '\'' | '`' | '\u{2019}' => {}
            c if c.is_ascii_alphanumeric() => {
                if pending_sep && !out.is_empty() {
                    out.push('_');
                }
                pending_sep = false;
                out.push(c);
            }
            _ => pending_sep = true,
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::slug;

    #[test]
    fn matches_the_sites_examples() {
        assert_eq!(slug("Al`Kabor's Cap of Binding"), "alkabors_cap_of_binding");
        assert_eq!(slug("Spell: Inner Fire*"), "spell_inner_fire_star");
        assert_eq!(slug("*Mischievous Elixir"), "star_mischievous_elixir");
        assert_eq!(
            slug("Potential of the Void - Innoruuk - Weekly"),
            "potential_of_the_void_innoruuk_weekly"
        );
    }
}
