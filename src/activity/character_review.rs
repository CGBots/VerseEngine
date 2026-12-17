//! Fenêtre « Joueurs » du mode admin : fiches de personnage en attente (`characters::review`).
//!
//! - `GET  /api/admin/character_requests` : fiches en attente, statistiques visibles (valeurs de
//!   base, à ajuster) et lieux de départ possibles ;
//! - `POST /api/admin/character_requests/{id}/accept` `{ stats: {nom: valeur}, place_id }` ;
//! - `POST /api/admin/character_requests/{id}/refuse` `{ reason }` ;
//! - `GET  /api/admin/players/{user_id}` : fiche du personnage et bannissement en cours ;
//! - `POST /api/admin/players/{user_id}/ban` `{ duration_secs (absent : définitif), reason }` ;
//! - `POST /api/admin/players/{user_id}/unban` (`characters::ban`).
//!
//! Droits : modérateurs et administrateurs, comme les boutons Accepter et Refuser de Discord,
//! recalculés à chaque requête (`admin_panel::require`). La position des joueurs vient de
//! `GET /api/admin/players`.

use std::collections::HashMap;

use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures::TryStreamExt;
use serde::{Deserialize, Serialize};

use crate::activity::admin_panel::{require, Need};
use crate::activity::error::{ApiError, ApiResult};
use crate::activity::http::{bot_http, json_body, now_secs, parse_object_id, parse_snowflake, service_error, ActionGuard, AppState, Authed};
use crate::characters::{ban, review};

#[derive(Serialize)]
struct RequestDto {
    id: String,
    user_id: String,
    user_name: String,
    name: String,
    description: String,
    story: String,
    special_request: String,
    submitted_at: u64,
}

#[derive(Serialize)]
struct StatDto {
    name: String,
    value: String,
}

async fn list(State(state): State<AppState>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    let (universe_id, _) = require(&state, &s, Need::View).await?;
    let requests = review::pending(universe_id).await?;
    let universe = crate::database::universe::get_universe_by_id(universe_id).await?.ok_or_else(|| ApiError::not_found("activity__universe_not_found"))?;
    let stats: Vec<crate::database::stats::Stat> = universe.get_stats().await?.try_collect().await?;
    let mut places: Vec<_> = crate::teleport::service::all_places(universe_id).await?.into_iter().map(|p| serde_json::json!({"id": p.category_id.to_string(), "name": p.name})).collect();
    places.sort_by_key(|p| p["name"].as_str().unwrap_or_default().to_lowercase());
    let requests: Vec<RequestDto> = requests
        .into_iter()
        .map(|r| RequestDto { id: r.id.to_hex(), user_id: r.user_id, user_name: r.user_name, name: r.name, description: r.description, story: r.story, special_request: r.special_request, submitted_at: r.submitted_at })
        .collect();
    let stats: Vec<StatDto> = stats.iter().filter(|st| !st.hidden).map(|st| StatDto { name: st.name.clone(), value: review::stat_text(&st.base_value) }).collect();
    Ok(Json(serde_json::json!({ "requests": requests, "stats": stats, "places": places, "server_time": now_secs() })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptBody {
    #[serde(default)]
    stats: HashMap<String, String>,
    place_id: String,
}

async fn accept(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>, body: Result<Json<AcceptBody>, axum::extract::rejection::JsonRejection>) -> ApiResult<Json<serde_json::Value>> {
    let body = json_body(body)?;
    let id = parse_object_id(&id)?;
    let place = parse_snowflake(&body.place_id)?;
    let (universe_id, _) = require(&state, &s, Need::View).await?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let http = bot_http(&state)?;
    let result = review::accept(&http, universe_id, id, &body.stats, place, s.user_id, s.locale).await.map_err(|e| service_error(&e))?;
    Ok(Json(serde_json::json!({ "result": result })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RefuseBody {
    #[serde(default)]
    reason: String,
}

async fn refuse(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>, body: Result<Json<RefuseBody>, axum::extract::rejection::JsonRejection>) -> ApiResult<Json<serde_json::Value>> {
    let body = json_body(body)?;
    let id = parse_object_id(&id)?;
    let (universe_id, _) = require(&state, &s, Need::View).await?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let http = bot_http(&state)?;
    let result = review::refuse(&http, universe_id, id, &body.reason, s.user_id, s.locale).await.map_err(|e| service_error(&e))?;
    Ok(Json(serde_json::json!({ "result": result })))
}

/// Fiche d'un joueur et son bannissement en cours.
async fn player_sheet(State(state): State<AppState>, Authed(s): Authed, Path(user): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    let user_id = parse_snowflake(&user)?;
    let (universe_id, _) = require(&state, &s, Need::View).await?;
    let character = crate::activity::http::character_dto(&state, universe_id, user_id).await?;
    Ok(Json(serde_json::json!({ "character": character, "ban": ban::view(universe_id, user_id), "server_time": now_secs() })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BanBody {
    /// Absent : bannissement définitif.
    #[serde(default)]
    duration_secs: Option<i64>,
    #[serde(default)]
    reason: String,
}

async fn ban_player(State(state): State<AppState>, Authed(s): Authed, Path(user): Path<String>, body: Result<Json<BanBody>, axum::extract::rejection::JsonRejection>) -> ApiResult<Json<serde_json::Value>> {
    let body = json_body(body)?;
    let user_id = parse_snowflake(&user)?;
    let (universe_id, _) = require(&state, &s, Need::View).await?;
    // Un modérateur ou un administrateur ne se bannit pas depuis l'activité.
    let server = crate::database::server::get_server_by_id(s.guild_id).await?;
    if let Ok(Some(member)) = state.discord.member(s.guild_id, user_id).await {
        if crate::activity::admin_import::member_level(s.guild_id, user_id, &member, server.as_ref()).can_use_admin_mode() {
            return Err(ApiError::forbidden("ban__staff"));
        }
    }
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let http = bot_http(&state)?;
    let result = ban::ban(&http, s.guild_id, universe_id, user_id, s.user_id, &body.reason, body.duration_secs, s.locale).await.map_err(|e| service_error(&e))?;
    Ok(Json(serde_json::json!({ "result": result })))
}

async fn unban_player(State(state): State<AppState>, Authed(s): Authed, Path(user): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    let user_id = parse_snowflake(&user)?;
    let (universe_id, _) = require(&state, &s, Need::View).await?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let http = bot_http(&state)?;
    let result = ban::unban(&http, universe_id, user_id, Some(s.user_id), s.locale).await.map_err(|e| service_error(&e))?;
    Ok(Json(serde_json::json!({ "result": result })))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/admin/players/{user}", get(player_sheet))
        .route("/admin/players/{user}/ban", post(ban_player))
        .route("/admin/players/{user}/unban", post(unban_player))
        .route("/admin/character_requests", get(list))
        .route("/admin/character_requests/{id}/accept", post(accept))
        .route("/admin/character_requests/{id}/refuse", post(refuse))
}
