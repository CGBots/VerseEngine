//! Fenêtre d'une route (mode admin) : clic sur une route de la carte, ou sur une route de la
//! fiche d'un lieu.
//!
//! - `GET  /admin/roads/{id}` : informations de la route (extrémités, distance, joueurs en
//!   chemin), paramètres, texte de la fiche, posts du forum wiki ;
//! - `PUT  /admin/roads/{id}/settings` `{ secret, impassable, crossing }` : paramètres de jeu
//!   (condition de passage `travel::crossing`, `""` : aucune) ;
//! - `PUT  /admin/roads/{id}/description` : texte de la fiche (brouillon) ;
//! - `POST /admin/roads/{id}/publish` : publie la fiche dans le forum wiki de chaque serveur
//!   (étiquette `space`), comme un lieu (`place::wiki`) ;
//! - `GET|PUT /admin/roads/{id}/loot` : table de fouille du salon de la route.
//!
//! Droits : ceux de la fiche d'un lieu (`place_admin::require`), recalculés à chaque requête ;
//! la route est cherchée dans l'univers de la session.

use std::collections::HashSet;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use mongodb::bson::oid::ObjectId;
use serde::{Deserialize, Serialize};

use crate::activity::error::{ApiError, ApiResult};
use crate::activity::http::{bot_http, json_body, now_secs, parse_snowflake, ActionGuard, AppState, Authed};
use crate::activity::permissions::AccessLevel;
use crate::activity::place_admin::{clean_description, item_names, post_error_key, require, rule_key, sheet_rights, DescriptionRequest};
use crate::database::loot_tables::get_loot_table_by_channel_id;
use crate::database::places::{get_place_by_category_id, PublishedText};
use crate::database::road::{get_road_by_channel_id, Road};
use crate::loot_table::service::{self as loot, EntryInput, Invalid, TableInput};
use crate::place::wiki::{self, ServerReport, ServerTarget, MAX_DESCRIPTION_CHARS};

async fn road_of(universe_id: ObjectId, id: &str) -> ApiResult<Road> {
    let channel_id = parse_snowflake(id)?;
    get_road_by_channel_id(universe_id, channel_id).await?.ok_or_else(|| ApiError::not_found("activity__road_not_found"))
}

#[derive(Serialize)]
struct EndDto {
    id: String,
    name: Option<String>,
}

#[derive(Serialize)]
struct PostDto {
    server_id: String,
    thread_id: String,
    url: String,
}

#[derive(Serialize)]
struct PlayerDto {
    user_id: String,
    name: Option<String>,
}

#[derive(Serialize)]
pub struct RoadSheetDto {
    id: String,
    name: String,
    server_id: String,
    ends: [EndDto; 2],
    distance_km: f64,
    secret: bool,
    impassable: bool,
    crossing: Option<String>,
    description: Option<String>,
    published: Option<PublishedText>,
    posts: Vec<PostDto>,
    players: Vec<PlayerDto>,
    loot: bool,
    can_edit: bool,
    max_description: usize,
    server_time: u64,
}

async fn sheet(universe_id: ObjectId, road: Road, access: AccessLevel) -> ApiResult<RoadSheetDto> {
    let end = |id: u64| async move { ApiResult::Ok(EndDto { id: id.to_string(), name: get_place_by_category_id(universe_id, id).await?.map(|p| p.name) }) };
    let ends = [end(road.place_one_id).await?, end(road.place_two_id).await?];
    let mut members: Vec<u64> = crate::database::travel::get_groups_on_road(universe_id, road.channel_id).await?.into_iter().flat_map(|g| g.members).collect();
    members.sort_unstable();
    members.dedup();
    let mut players = Vec::new();
    for user_id in members.into_iter().take(100) {
        let name = crate::database::characters::get_character_by_user_id(universe_id, user_id).await?.map(|c| c.name);
        players.push(PlayerDto { user_id: user_id.to_string(), name });
    }
    Ok(RoadSheetDto {
        id: road.channel_id.to_string(),
        name: road.road_name.clone(),
        server_id: road.server_id.to_string(),
        ends,
        distance_km: road.distance as f64,
        secret: road.secret,
        impassable: road.impassable,
        crossing: road.crossing.clone(),
        description: road.wiki.description.clone(),
        published: road.wiki.published.clone(),
        posts: road
            .wiki
            .posts
            .iter()
            .map(|p| PostDto { server_id: p.server_id.to_string(), thread_id: p.thread_id.to_string(), url: format!("https://discord.com/channels/{}/{}", p.server_id, p.thread_id) })
            .collect(),
        players,
        loot: get_loot_table_by_channel_id(universe_id, road.channel_id).await?.is_some(),
        can_edit: sheet_rights(access).1,
        max_description: MAX_DESCRIPTION_CHARS,
        server_time: now_secs(),
    })
}

async fn get_sheet(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>) -> ApiResult<Json<RoadSheetDto>> {
    parse_snowflake(&id)?;
    let (universe_id, access) = require(&state, &s, false).await?;
    let road = road_of(universe_id, &id).await?;
    Ok(Json(sheet(universe_id, road, access).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsRequest {
    pub secret: bool,
    pub impassable: bool,
    /// Condition de passage (`travel::crossing`) ; vide : aucune.
    #[serde(default)]
    pub crossing: String,
}

async fn put_settings(
    State(state): State<AppState>,
    Authed(s): Authed,
    Path(id): Path<String>,
    body: Result<Json<SettingsRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<RoadSheetDto>> {
    let req = json_body(body)?;
    parse_snowflake(&id)?;
    let (universe_id, access) = require(&state, &s, true).await?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let road = road_of(universe_id, &id).await?;
    let universe = crate::database::universe::get_universe_by_id(universe_id).await?.ok_or_else(|| ApiError::not_found("activity__server_not_linked"))?;
    let stats: Vec<crate::database::stats::Stat> = futures::TryStreamExt::try_collect(universe.get_stats().await?).await?;
    let names: Vec<String> = stats.into_iter().map(|s| s.name).collect();
    let items: Vec<String> = crate::database::items::get_items_by_universe(universe_id).await?.into_iter().map(|i| i.item_name).collect();
    let crossing = crate::travel::crossing::check(&req.crossing, &names, &items).map_err(|e| ApiError::bad_request(e.key).with_args(serde_json::json!({ "detail": e.detail })))?;
    if let Some(name) = crossing.as_deref().and_then(|c| crate::travel::crossing::ambiguous_stat(c, &names)) {
        return Err(ApiError::bad_request(crate::item::action_service::AMBIGUOUS_STAT).with_args(serde_json::json!({ "detail": name })));
    }
    crate::database::road::set_road_settings(universe_id, road.channel_id, req.secret, req.impassable, crossing.as_deref()).await?;
    crate::shuttle::runner::reload(universe_id);
    crate::audit::Audit::new(universe_id, "road.settings")
        .by(s.user_id)
        .on_road(road.channel_id)
        .change("secret", road.secret, req.secret)
        .change("impassable", road.impassable, req.impassable)
        .change("crossing", road.crossing.clone().unwrap_or_default(), crossing.clone().unwrap_or_default())
        .record();
    let fresh = road_of(universe_id, &id).await?;
    Ok(Json(sheet(universe_id, fresh, access).await?))
}

async fn put_description(
    State(state): State<AppState>,
    Authed(s): Authed,
    Path(id): Path<String>,
    body: Result<Json<DescriptionRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<RoadSheetDto>> {
    let req = json_body(body)?;
    let description = clean_description(&req.description).map_err(ApiError::bad_request)?;
    let channel_id = parse_snowflake(&id)?;
    let (universe_id, access) = require(&state, &s, true).await?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    if !crate::database::road::set_road_description(universe_id, channel_id, description.as_deref()).await? {
        return Err(ApiError::not_found("activity__road_not_found"));
    }
    let road = road_of(universe_id, &id).await?;
    Ok(Json(sheet(universe_id, road, access).await?))
}

/// Contenu du post d'une route : texte de la fiche, puis les lieux qu'elle relie et sa longueur.
pub fn build_road_post(road_name: &str, text: &str, ends: [&str; 2], distance_km: u64, label: &dyn Fn(&str) -> String) -> Result<wiki::PostContent, wiki::PostError> {
    let mut post = wiki::build_post(road_name, text, None, label)?;
    post.fields.push((label("road_wiki__between"), format!("{} ↔ {}", ends[0], ends[1])));
    post.fields.push((label("road_wiki__distance"), format!("{distance_km} km")));
    Ok(post)
}

#[derive(Serialize)]
struct PublishResponse {
    sheet: RoadSheetDto,
    report: Vec<ServerReport>,
}

async fn publish(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>) -> ApiResult<Json<PublishResponse>> {
    parse_snowflake(&id)?;
    let (universe_id, access) = require(&state, &s, true).await?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let http = bot_http(&state)?;
    let road = road_of(universe_id, &id).await?;
    let text = road.wiki.description.clone().unwrap_or_default();
    let name_of = |id: u64| async move { get_place_by_category_id(universe_id, id).await.ok().flatten().map(|p| p.name).unwrap_or_else(|| "?".into()) };
    let (one, two) = (name_of(road.place_one_id).await, name_of(road.place_two_id).await);
    let build = |locale: &str| {
        let label = |k: &str| crate::translation::get_by_locale(locale, k, None, None);
        build_road_post(&road.road_name, &text, [&one, &two], road.distance, &label)
    };
    for locale in ["fr", "en-US"] {
        build(locale).map_err(|e| ApiError::bad_request(post_error_key(e)))?;
    }
    let servers: Vec<ServerTarget> = futures::TryStreamExt::try_collect::<Vec<_>>(crate::database::universe::get_servers_from_universe(&universe_id).await?)
        .await?
        .into_iter()
        .map(|sv| ServerTarget { server_id: sv.server_id, forum_id: sv.rp_wiki_channel_id.map(|c| c.id) })
        .collect();
    let forum = wiki::LiveForum(http, crate::discord::channels::SPACE_TAG);
    let (posts, report) = wiki::publish(&forum, &servers, &road.wiki.posts, &build).await;
    let published = PublishedText { text: text.trim().to_string(), at: now_secs() };
    if !crate::database::road::set_road_publication(universe_id, road.channel_id, &published, &posts).await? {
        return Err(ApiError::not_found("activity__road_not_found"));
    }
    let fresh = road_of(universe_id, &id).await?;
    Ok(Json(PublishResponse { sheet: sheet(universe_id, fresh, access).await?, report }))
}

/// Même forme que la table d'un lieu (le front partage l'éditeur) : une seule cible.
#[derive(Serialize)]
struct LootDto {
    target: &'static str,
    central_available: bool,
    channel_id: String,
    exists: bool,
    entries: Vec<EntryInput>,
    rate_limit: Option<u64>,
    delay: Option<u64>,
    raw_text: String,
    items: Vec<String>,
    can_edit: bool,
    server_time: u64,
}

async fn loot_state(universe_id: ObjectId, road: &Road, access: AccessLevel) -> ApiResult<LootDto> {
    let table = get_loot_table_by_channel_id(universe_id, road.channel_id).await?;
    Ok(LootDto {
        target: "category",
        central_available: false,
        channel_id: road.channel_id.to_string(),
        exists: table.is_some(),
        entries: table.as_ref().map(|t| loot::to_input(&t.entries)).unwrap_or_default(),
        rate_limit: table.as_ref().and_then(|t| t.rate_limit),
        delay: table.as_ref().and_then(|t| t.delay),
        raw_text: table.map(|t| t.raw_text).unwrap_or_default(),
        items: item_names(universe_id).await?,
        can_edit: sheet_rights(access).1,
        server_time: now_secs(),
    })
}

async fn get_loot(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>) -> ApiResult<Json<LootDto>> {
    parse_snowflake(&id)?;
    let (universe_id, access) = require(&state, &s, false).await?;
    let road = road_of(universe_id, &id).await?;
    Ok(Json(loot_state(universe_id, &road, access).await?))
}

async fn put_loot(
    State(state): State<AppState>,
    Authed(s): Authed,
    Path(id): Path<String>,
    body: Result<Json<TableInput>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<LootDto>> {
    let input = json_body(body)?;
    parse_snowflake(&id)?;
    let (universe_id, access) = require(&state, &s, true).await?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let road = road_of(universe_id, &id).await?;
    let known: HashSet<String> = item_names(universe_id).await?.into_iter().collect();
    let entries = loot::validate(&input, &known).map_err(|Invalid { rule, .. }| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, rule_key(rule)))?;
    loot::replace_table(universe_id, road.channel_id, &input, entries).await?;
    Ok(Json(loot_state(universe_id, &road, access).await?))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/admin/roads/{id}", get(get_sheet))
        .route("/admin/roads/{id}/settings", put(put_settings))
        .route("/admin/roads/{id}/description", put(put_description))
        .route("/admin/roads/{id}/publish", post(publish))
        .route("/admin/roads/{id}/loot", get(get_loot).put(put_loot))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_road_post_names_both_ends_and_the_length() {
        let label = |k: &str| k.to_string();
        let p = build_road_post("Route du col", " Un col venteux. ", ["Arane", "Bree"], 42, &label).unwrap();
        assert_eq!(p.description, "Un col venteux.");
        assert_eq!(p.fields, vec![("road_wiki__between".to_string(), "Arane ↔ Bree".to_string()), ("road_wiki__distance".to_string(), "42 km".to_string())]);
        assert_eq!(build_road_post("Route", "  ", ["A", "B"], 1, &label), Err(wiki::PostError::Empty));
    }
}
