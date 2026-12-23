//! Droits d'administration vérifiés **avant** le corps de la requête (audit n°10, H1).
//!
//! Chaque gestionnaire vérifie toujours ses droits lui-même, d'après Discord et la base. Cette garde
//! commune refuse avant lui, pour que quelqu'un sans droit reçoive un refus franc et non le détail
//! des erreurs de son corps. Une route d'écriture inconnue d'ici demande le niveau administrateur.

use axum::extract::{FromRequestParts, Request, State};
use axum::http::Method;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use super::admin_panel::Need;
use crate::activity::error::{ApiError, ApiResult};
use super::http::{AppState, Authed};
use super::permissions::AccessLevel;
use super::session::Session;

/// Qui peut écrire sur une route.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Who {
    /// Modérateurs et administrateurs.
    Moderators,
    /// Administrateurs.
    Admins,
    /// Administrateurs : fiches de lieux et de routes, contenants.
    Sheets,
    /// Administrateurs : musique.
    Music,
    /// Administrateurs du serveur et créateur de l'univers.
    Importers,
    /// Créateur de l'univers seulement (clé du refus).
    Creator(&'static str),
}

/// Droit demandé par `path` (sans `/api`) ; `None` : pas une route d'administration.
fn who(path: &str) -> Option<Who> {
    let mut parts = path.strip_prefix("/admin/")?.split('/');
    Some(match (parts.next().unwrap_or_default(), parts.next().unwrap_or_default()) {
        ("players" | "character_requests", _) => Who::Moderators,
        ("places" | "roads" | "containers", _) => Who::Sheets,
        ("music", _) => Who::Music,
        ("universe", "fog") => Who::Creator("activity__fog_creator_only"),
        ("universe", "delete" | "remove_server") => Who::Creator("remove_server__not_creator"),
        ("import" | "universe", _) => Who::Importers,
        _ => Who::Admins,
    })
}

/// La session suffit : pas de lecture de plus, le gestionnaire revérifie auprès de Discord. Des rôles
/// changés depuis (`recheck`) se relisent d'abord.
fn session_is_enough(who: Who, s: &Session) -> bool {
    s.recheck.is_none()
        && match who {
            Who::Moderators => s.access.can_use_admin_mode(),
            Who::Admins | Who::Sheets | Who::Music | Who::Importers => s.access == AccessLevel::Admin,
            Who::Creator(_) => false,
        }
}

async fn check(state: &AppState, s: &Session, who: Who) -> ApiResult<()> {
    match who {
        Who::Moderators => super::admin_panel::require(state, s, Need::View).await.map(|_| ()),
        Who::Admins => super::admin_panel::require(state, s, Need::Edit).await.map(|_| ()),
        Who::Sheets => super::place_admin::require(state, s, true).await.map(|_| ()),
        Who::Music => super::music_api::require_music_admin(state, s).await.map(|_| ()),
        Who::Importers => super::admin_import::require_importer(state, s).await.map(|_| ()),
        Who::Creator(refusal) => {
            let universe = crate::database::universe::get_universe_by_id(s.universe()?).await?.ok_or_else(|| ApiError::not_found("activity__universe_not_found"))?;
            if universe.creator_id == s.user_id { Ok(()) } else { Err(ApiError::forbidden(refusal)) }
        }
    }
}

pub async fn gate(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    let who = if matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS) { None } else { who(path.strip_prefix("/api").unwrap_or(path)) };
    let Some(who) = who else {
        return next.run(req).await;
    };
    let (mut parts, body) = req.into_parts();
    let known = super::http::bearer(&parts).and_then(|token| state.sessions.get(token));
    if !known.is_some_and(|s| session_is_enough(who, &s)) {
        let checked = async {
            let Authed(s) = Authed::from_request_parts(&mut parts, &state).await?;
            check(&state, &s, who).await
        };
        if let Err(e) = checked.await {
            return e.into_response();
        }
    }
    next.run(Request::from_parts(parts, body)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::activity::session::test_session;

    #[test]
    fn each_admin_route_has_its_rights() {
        assert_eq!(who("/admin/players/1/ban"), Some(Who::Moderators));
        assert_eq!(who("/admin/character_requests/x/accept"), Some(Who::Moderators));
        assert_eq!(who("/admin/places/1/loot"), Some(Who::Sheets));
        assert_eq!(who("/admin/music/x"), Some(Who::Music));
        assert_eq!(who("/admin/import/execute"), Some(Who::Importers));
        assert_eq!(who("/admin/universe/settings"), Some(Who::Importers));
        assert_eq!(who("/admin/universe/fog"), Some(Who::Creator("activity__fog_creator_only")));
        for path in ["/admin/items", "/admin/teleport", "/admin/stats/x/values/1", "/admin/a_new_route"] {
            assert_eq!(who(path), Some(Who::Admins), "{path}");
        }
        for path in ["/me/travel/start", "/trade/propose", "/administrator"] {
            assert_eq!(who(path), None, "{path}");
        }
    }

    #[test]
    fn a_session_is_read_again_when_it_is_too_low_or_out_of_date() {
        let s = |access| Session { access, ..test_session(42) };
        assert!(!session_is_enough(Who::Moderators, &s(AccessLevel::Player)));
        assert!(session_is_enough(Who::Moderators, &s(AccessLevel::Moderator)));
        for who in [Who::Admins, Who::Sheets, Who::Music, Who::Importers] {
            assert!(!session_is_enough(who, &s(AccessLevel::Moderator)), "{who:?}");
            assert!(session_is_enough(who, &s(AccessLevel::Admin)), "{who:?}");
        }
        assert!(!session_is_enough(Who::Creator("x"), &s(AccessLevel::Admin)));
        assert!(!session_is_enough(Who::Admins, &Session { recheck: Some(std::time::Instant::now()), ..s(AccessLevel::Admin) }));
    }
}
