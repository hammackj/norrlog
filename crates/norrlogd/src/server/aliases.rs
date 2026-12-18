//! `GET/POST /api/aliases`: the followed character's other names, for
//! Settings. A change applies from the daemon's next start.

use super::*;

/// The followed log's name and server, the character it is filed under, and
/// that character's aliases.
#[derive(Debug, Serialize, Deserialize, Default)]
pub(super) struct AliasesReply {
    player: String,
    server: String,
    character: String,
    aliases: Vec<String>,
    /// What the daemon is filing under now, if it differs from `character`
    /// (the file was changed since it started).
    #[serde(default)]
    restart_needed: bool,
}

fn followed(s: &AppState) -> Option<(String, String)> {
    s.log_path
        .to_str()
        .and_then(norrlog_core::Parser::identity_from_filename)
}

pub(super) async fn get_aliases(State(s): State<AppState>) -> Response {
    let Some((player, server)) = followed(&s) else {
        return api_error(StatusCode::NOT_FOUND, "the followed log names no character");
    };
    let list = crate::aliases::load();
    let mut names = crate::aliases::names_of(&list, &player, &server);
    let character = names.remove(0);
    let filing = s
        .store
        .as_ref()
        .map(|st| st.locked("history").identity().0.to_string());
    Json(AliasesReply {
        restart_needed: filing.is_some_and(|f| !f.eq_ignore_ascii_case(&character)),
        player,
        server,
        character,
        aliases: names,
    })
    .into_response()
}

#[derive(Debug, Deserialize)]
pub(super) struct SetAliases {
    character: String,
    #[serde(default)]
    aliases: Vec<String>,
}

/// Set the character the followed log's server knows by `character`, and
/// its aliases, replacing any group that held either.
pub(super) async fn set_aliases(State(s): State<AppState>, Json(b): Json<SetAliases>) -> Response {
    let Some((_, server)) = followed(&s) else {
        return api_error(StatusCode::NOT_FOUND, "the followed log names no character");
    };
    let character = b.character.trim().to_string();
    if character.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "name the character");
    }
    let names: Vec<String> = std::iter::once(character.clone())
        .chain(b.aliases.iter().map(|n| n.trim().to_string()))
        .filter(|n| !n.is_empty())
        .collect();
    let mut list = crate::aliases::load();
    let here = |a: &crate::aliases::Alias| a.server.eq_ignore_ascii_case(&server);
    let named = |n: &str| names.iter().any(|m| m.eq_ignore_ascii_case(n));
    // A name belongs to one character: a group led by any of these names
    // gives way to this one, and the rest lose them.
    list.retain(|a| !(here(a) && named(&a.name)));
    for a in list.iter_mut().filter(|a| here(a)) {
        a.aliases.retain(|n| !named(n));
    }
    list.push(crate::aliases::Alias {
        server,
        name: character,
        aliases: names[1..].to_vec(),
    });
    match crate::aliases::save(&list) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => api_error(StatusCode::SERVICE_UNAVAILABLE, e.to_string()),
    }
}
