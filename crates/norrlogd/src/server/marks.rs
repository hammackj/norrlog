//! Marks the user sets on fights, actors and class modules.

use super::*;

#[derive(Debug, Deserialize)]
pub(super) struct MarkRequest {
    pub(super) name: String,
    /// "aura" or "permanent"; `null` or absent clears it.
    pub(super) mark: Option<String>,
}

pub(super) async fn get_marks(State(s): State<AppState>) -> Json<serde_json::Value> {
    let engine = s.engine.locked("engine");
    let marks: Vec<_> = engine
        .buff_marks()
        .into_iter()
        .map(|(n, m)| serde_json::json!({ "name": n, "mark": m }))
        .collect();
    Json(serde_json::json!({ "marks": marks }))
}

/// Declare an effect an aura or permanent, or clear the declaration.
pub(super) async fn set_mark(State(s): State<AppState>, Json(req): Json<MarkRequest>) -> Response {
    // Only `null` clears: a misspelled mark taken as a removal once
    // erased the one already saved and still answered 200.
    let mark = match req.mark.as_deref() {
        None => None,
        Some("aura") => Some(norrlog_core::spell::BuffMark::Aura),
        Some("permanent") => Some(norrlog_core::spell::BuffMark::Permanent),
        Some(other) => {
            return api_error(
                StatusCode::BAD_REQUEST,
                format!("unknown mark {other:?}; expected \"aura\", \"permanent\" or null"),
            )
        }
    };
    let saved = s.engine.locked("engine").set_buff_mark(&req.name, mark);
    republish(&s);
    saved_or_not(saved)
}

/// Every class module: what it watches, its preset alerts, whether it is on
/// and whether it is the one in use.
pub(super) async fn get_class_modules(State(s): State<AppState>) -> Json<serde_json::Value> {
    Json(s.engine.locked("engine").class_modules())
}

#[derive(Debug, Deserialize)]
pub(super) struct ClassModuleRequest {
    pub(super) class: String,
    pub(super) enabled: bool,
}

/// Switch a class's module on or off.
pub(super) async fn set_class_module(
    State(s): State<AppState>,
    Json(req): Json<ClassModuleRequest>,
) -> Response {
    let saved = s
        .engine
        .locked("engine")
        .set_class_module(&req.class, req.enabled);
    if let Ok(false) = saved {
        return (StatusCode::NOT_FOUND, "no module for that class").into_response();
    }
    republish(&s);
    saved_or_not(saved.map(|_| ()))
}

pub(super) async fn get_actor_marks(State(s): State<AppState>) -> Json<serde_json::Value> {
    let engine = s.engine.locked("engine");
    let marks: Vec<_> = engine
        .actor_marks()
        .into_iter()
        .map(|(n, m)| {
            serde_json::json!({ "name": n, "role": m.role, "owner": m.owner, "merc_type": m.merc_type })
        })
        .collect();
    Json(serde_json::json!({ "marks": marks }))
}

#[derive(Debug, Deserialize)]
pub(super) struct ActorMarkRequest {
    pub(super) name: String,
    /// "player", "mercenary" or "pet"; `null` or absent clears it.
    pub(super) role: Option<String>,
    /// Whose mercenary or pet.
    pub(super) owner: Option<String>,
    /// A mercenary's job: "healer", "tank", "melee" or "caster".
    #[serde(default)]
    pub(super) merc_type: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct ActorClassRequest {
    pub(super) name: String,
    /// "Rogue", "Shadow Knight", "ROG"; `null` or absent clears it.
    pub(super) class: Option<String>,
}

/// Say what class a name on the meter is, or take it back.
pub(super) async fn set_actor_class(
    State(s): State<AppState>,
    Json(req): Json<ActorClassRequest>,
) -> Response {
    // Only `null` clears, as for buff marks: an unknown class is refused
    // before anything changes.
    let class = match req.class.as_deref() {
        None => None,
        Some(raw) => match norrlog_core::class::parse_class_name(raw) {
            Some(c) => Some(c),
            None => {
                return api_error(StatusCode::BAD_REQUEST, format!("unknown class {raw:?}"));
            }
        },
    };
    let saved = s.engine.locked("engine").set_actor_class(&req.name, class);
    republish(&s);
    saved_or_not(saved)
}

/// Say what a name on the meter is, and whose, or take the mark back.
pub(super) async fn set_actor_mark(
    State(s): State<AppState>,
    Json(req): Json<ActorMarkRequest>,
) -> Response {
    // Only `null` clears, as for buff marks: an unknown role or job is
    // refused before anything changes.
    let role = match req.role.as_deref() {
        None => None,
        Some(raw) => {
            match norrlog_core::roster::Role::parse(raw) {
                Some(r) => Some(r),
                None => {
                    return api_error(
                    StatusCode::BAD_REQUEST,
                    format!("unknown role {raw:?}; expected \"player\", \"mercenary\", \"pet\" or null"),
                );
                }
            }
        }
    };
    let merc_type = req.merc_type.as_deref().map(str::to_lowercase);
    if let Some(t) = &merc_type {
        if !norrlog_api::MERC_TYPES.iter().any(|(v, ..)| v == t) {
            return api_error(
                StatusCode::BAD_REQUEST,
                format!("unknown mercenary type {t:?}"),
            );
        }
    }
    let mark = role.map(|role| crate::engine::ActorMark {
        role,
        owner: match role {
            norrlog_core::roster::Role::Player => None,
            _ => req.owner.clone().filter(|o| !o.trim().is_empty()),
        },
        merc_type: match role {
            norrlog_core::roster::Role::Mercenary => merc_type.clone(),
            _ => None,
        },
    });
    let saved = s.engine.locked("engine").set_actor_mark(&req.name, mark);
    republish(&s);
    saved_or_not(saved)
}
