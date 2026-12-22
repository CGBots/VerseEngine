//! Erreurs du navigateur (plantage d'une fenêtre ou de toute l'activité) écrites dans le journal
//! du bot, pour diagnostiquer ce que l'utilisateur ne voit que comme un écran vide.
//!
//! `POST /api/client-error` `{ message, stack?, component_stack? }` : session obligatoire, limiteur
//! d'écriture, textes tronqués. Rien n'est stocké en base ; aucune donnée renvoyée.

use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;

use crate::activity::error::{ApiError, ApiResult};
use crate::activity::http::{json_body, AppState, Authed};

/// Longueur gardée de chaque texte.
const MAX_TEXT: usize = 4000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientError {
    message: String,
    #[serde(default)]
    stack: Option<String>,
    #[serde(default)]
    component_stack: Option<String>,
}

/// Texte tronqué, sur une seule ligne : les retours à la ligne deviennent `\n` (une pile reste
/// lisible, et le client ne peut pas fabriquer de fausses lignes dans le journal), les autres
/// caractères de contrôle sont retirés.
pub fn clean(s: &str) -> String {
    s.chars().filter(|c| *c == '\n' || !c.is_control()).take(MAX_TEXT).collect::<String>().replace('\n', "\\n")
}

async fn report(State(state): State<AppState>, Authed(s): Authed, body: Result<Json<ClientError>, axum::extract::rejection::JsonRejection>) -> ApiResult<Json<serde_json::Value>> {
    state.write_limiter.check(&format!("client-error:{}", s.user_id)).map_err(ApiError::too_many)?;
    let e = json_body(body)?;
    tracing::warn!(
        user = s.user_id,
        message = %clean(&e.message),
        stack = %clean(e.stack.as_deref().unwrap_or("")),
        component_stack = %clean(e.component_stack.as_deref().unwrap_or("")),
        "activity: erreur du navigateur"
    );
    Ok(Json(serde_json::json!({})))
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/client-error", post(report))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_are_bounded_and_printable() {
        assert_eq!(clean("a\u{7}b\nc"), "ab\\nc", "one line in the log");
        assert_eq!(clean("x\r\nINFO faux"), "x\\nINFO faux", "no forged log line");
        assert_eq!(clean(&"x".repeat(MAX_TEXT + 10)).len(), MAX_TEXT);
    }
}
