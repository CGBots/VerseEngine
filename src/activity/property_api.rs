//! Propriétés privées depuis l'activité (`docs/activity/PROPERTY_SPEC.md`). Mêmes règles que
//! `/property` et `/adminproperty` : tout passe par `crate::property::service`.
//!
//! Joueur (toujours celui de la session) :
//! - `GET /api/property` → `PropertyState` ; `GET /api/property/place/{place_id}` (fiche d'un lieu) ;
//!   `GET /api/property/players` (recherche d'un joueur à autoriser)
//! - `POST /api/property/{id}/buy` `{ expected_price? }`, `PUT /api/property/{id}/authorized`
//!   `{ user_ids }`, `POST /api/property/{id}/enter` → `{ result: 'entered' | 'trespass', state }`,
//!   `POST /api/property/{id}/intrude`, `POST /api/property/leave`,
//!   `POST /api/property/{id}/expel` `{ user_id }`
//! - `POST /api/property/intrusion/{id}/stop` → `{ result, intruder_name }` (seul endroit où le nom
//!   de l'intrus sort, pour qui l'arrête), `POST /api/property/intrusion/{id}/ignore`,
//!   `POST /api/property/intrusion/abort`
//! - `PUT /api/trade/{id}/properties` `{ property_ids, version }` → `TradeState`
//!
//! Administrateur (revérifié à chaque requête) : `GET|POST /api/admin/properties`,
//! `GET /api/admin/properties/channels/{place_id}`, `PUT|DELETE /api/admin/properties/{id}`,
//! `POST /api/admin/properties/{id}/reclaim` `{ price? }`.

use std::collections::HashMap;

use axum::extract::{Path, State};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use mongodb::bson::oid::ObjectId;
use serde::{Deserialize, Serialize};

use crate::activity::admin_panel::{require, Need};
use crate::activity::error::{ApiError, ApiResult};
use crate::activity::http::{bot_http, json_body, now_secs, parse_object_id, parse_snowflake, service_error, ActionGuard, AppState, Authed};
use crate::activity::session::Session;
use crate::database::properties::{self, PresenceMode, Property};
use crate::property::logic::{self, Entry};
use crate::property::service;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/property", get(get_state))
        .route("/property/place/{place_id}", get(get_place))
        .route("/property/players", get(get_players))
        .route("/property/leave", post(leave))
        .route("/property/intrusion/abort", post(abort))
        .route("/property/intrusion/{id}/stop", post(stop))
        .route("/property/intrusion/{id}/ignore", post(ignore))
        .route("/property/{id}/buy", post(buy))
        .route("/property/{id}/authorized", put(set_authorized))
        .route("/property/{id}/enter", post(enter))
        .route("/property/{id}/intrude", post(intrude))
        .route("/property/{id}/expel", post(expel))
        .route("/trade/{id}/properties", put(trade_properties))
        .route("/admin/properties", get(admin_view).post(admin_create))
        .route("/admin/properties/channels/{place_id}", get(admin_channels))
        .route("/admin/properties/{id}", put(admin_update).delete(admin_remove))
        .route("/admin/properties/{id}/reclaim", post(admin_reclaim))
}

fn err(e: crate::discord::poise_structs::Error) -> ApiError {
    service_error(&e)
}

// ---------------------------------------------------------------------------
// DTO
// ---------------------------------------------------------------------------

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct PlayerDto {
    pub user_id: String,
    pub name: String,
}

#[derive(Serialize, Debug)]
pub struct CurrencyDto {
    pub id: String,
    pub name: String,
}

#[derive(Serialize, Debug)]
pub struct PropertyDto {
    pub id: String,
    pub name: String,
    pub place_id: String,
    pub place_name: String,
    pub owner: Option<PlayerDto>,
    /// Prix de vente par l'univers (`for_sale` seulement s'il n'y a pas de propriétaire).
    pub price: Option<u64>,
    pub for_sale: bool,
    pub mine: bool,
    /// Le joueur a la clé (propriétaire ou autorisé).
    pub has_key: bool,
    pub entry_secs: u64,
    /// Joueurs autorisés : seulement pour le propriétaire.
    pub authorized: Vec<PlayerDto>,
}

async fn name_of(universe_id: ObjectId, user: u64, cache: &mut HashMap<u64, String>) -> String {
    if let Some(n) = cache.get(&user) {
        return n.clone();
    }
    let n = service::player_name(universe_id, user).await.unwrap_or_else(|_| user.to_string());
    cache.insert(user, n.clone());
    n
}

async fn property_dto(p: &Property, viewer: u64, place_names: &HashMap<u64, String>, cache: &mut HashMap<u64, String>) -> PropertyDto {
    let owner = match p.owner_id {
        Some(o) => Some(PlayerDto { user_id: o.to_string(), name: name_of(p.universe_id, o, cache).await }),
        None => None,
    };
    let mine = p.owner_id == Some(viewer);
    let mut authorized = Vec::new();
    if mine {
        for u in &p.authorized {
            authorized.push(PlayerDto { user_id: u.to_string(), name: name_of(p.universe_id, *u, cache).await });
        }
    }
    PropertyDto {
        id: p._id.to_hex(),
        name: p.name.clone(),
        place_id: p.place_id.to_string(),
        place_name: place_names.get(&p.place_id).cloned().unwrap_or_default(),
        owner,
        price: p.price,
        for_sale: logic::is_for_sale(p),
        mine,
        has_key: logic::has_access(p, viewer),
        entry_secs: p.entry_secs,
        authorized,
    }
}

async fn place_names(universe_id: ObjectId) -> ApiResult<HashMap<u64, String>> {
    Ok(crate::teleport::service::all_places(universe_id).await?.into_iter().map(|p| (p.category_id, p.name)).collect())
}

#[derive(Serialize, Debug)]
pub struct InsideDto {
    pub property_id: String,
    pub name: String,
    /// `resident` ou `intruder`.
    pub mode: &'static str,
}

#[derive(Serialize, Debug)]
pub struct OccupantDto {
    pub user_id: String,
    pub name: String,
    pub intruder: bool,
}

#[derive(Serialize, Debug)]
pub struct IntrusionDto {
    pub id: String,
    pub property_id: String,
    pub property_name: String,
    pub ends_at: u64,
}

#[derive(Serialize, Debug)]
pub struct AlertDto {
    pub id: String,
    pub property_id: String,
    pub property_name: String,
    pub ends_at: u64,
    /// La propriété visée est l'une de celles dont j'ai la clé.
    pub my_property: bool,
}

#[derive(Serialize, Debug)]
pub struct PropertyStateDto {
    pub place_id: Option<String>,
    pub currency: Option<CurrencyDto>,
    pub balance: u64,
    pub here: Vec<PropertyDto>,
    pub mine: Vec<PropertyDto>,
    pub inside: Option<InsideDto>,
    pub occupants: Vec<OccupantDto>,
    pub intrusion: Option<IntrusionDto>,
    pub alerts: Vec<AlertDto>,
    pub server_time: u64,
}

async fn state_dto(s: &Session) -> ApiResult<PropertyStateDto> {
    let universe_id = s.universe()?;
    let st = service::state(universe_id, s.user_id).await.map_err(err)?;
    let names = place_names(universe_id).await?;
    let mut cache = HashMap::new();
    let mut here = Vec::with_capacity(st.here.len());
    for p in &st.here {
        here.push(property_dto(p, s.user_id, &names, &mut cache).await);
    }
    let mut mine = Vec::with_capacity(st.mine.len());
    for p in &st.mine {
        mine.push(property_dto(p, s.user_id, &names, &mut cache).await);
    }
    let currency = crate::shop::service::currency_of(universe_id).await.map_err(err)?;
    let balance = match (&currency, crate::database::characters::get_character_by_user_id(universe_id, s.user_id).await?) {
        (Some(c), Some(ch)) => crate::shop::service::held(universe_id, ch._id, c._id).await.map_err(err)?,
        _ => 0,
    };
    let mut property_name = HashMap::new();
    let all = properties::of_universe(universe_id).await?;
    for p in &all {
        property_name.insert(p._id, p.name.clone());
    }
    let pname = |id: ObjectId| property_name.get(&id).cloned().unwrap_or_default();
    let inside = st.presence.as_ref().map(|pr| InsideDto { property_id: pr.property_id.to_hex(), name: pname(pr.property_id), mode: pr.mode.as_str() });
    let mut occupants = Vec::new();
    for pr in &st.occupants {
        occupants.push(OccupantDto { user_id: pr.user_id.to_string(), name: name_of(universe_id, pr.user_id, &mut cache).await, intruder: pr.mode == PresenceMode::Intruder });
    }
    let intrusion = st.intrusion.as_ref().map(|i| IntrusionDto { id: i._id.to_hex(), property_id: i.property_id.to_hex(), property_name: pname(i.property_id), ends_at: i.ends_at });
    let keyed: Vec<ObjectId> = all.iter().filter(|p| logic::has_access(p, s.user_id)).map(|p| p._id).collect();
    let alerts = st
        .alerts
        .iter()
        .map(|i| AlertDto { id: i._id.to_hex(), property_id: i.property_id.to_hex(), property_name: pname(i.property_id), ends_at: i.ends_at, my_property: keyed.contains(&i.property_id) })
        .collect();
    Ok(PropertyStateDto {
        place_id: st.place.map(|p| p.to_string()),
        currency: currency.map(|c| CurrencyDto { id: c._id.to_hex(), name: c.item_name }),
        balance,
        here,
        mine,
        inside,
        occupants,
        intrusion,
        alerts,
        server_time: now_secs(),
    })
}

// ---------------------------------------------------------------------------
// Joueur
// ---------------------------------------------------------------------------

async fn get_state(Authed(s): Authed) -> ApiResult<Json<PropertyStateDto>> {
    Ok(Json(state_dto(&s).await?))
}

#[derive(Serialize, Debug)]
pub struct PlaceListDto {
    pub currency: Option<CurrencyDto>,
    pub properties: Vec<PropertyDto>,
}

/// Propriétés d'un lieu (fiche du lieu, en lecture) : nom, propriétaire, prix.
/// Seulement pour un lieu de la carte du joueur (découvert sous brouillard), comme sa fiche
/// (`get_lore`) : sinon la même réponse qu'un lieu inexistant (audit n°3, A8).
async fn get_place(Authed(s): Authed, Path(place_id): Path<String>) -> ApiResult<Json<PlaceListDto>> {
    let place_id = parse_snowflake(&place_id)?;
    let universe_id = s.universe()?;
    let map = crate::activity::http::player_map(&s).await?;
    if !crate::activity::place_admin::lore_visible(&map, &place_id.to_string()) {
        return Err(ApiError::not_found("activity__place_not_found"));
    }
    let names = place_names(universe_id).await?;
    let mut cache = HashMap::new();
    let mut list = Vec::new();
    for p in properties::at_place(universe_id, place_id).await? {
        list.push(property_dto(&p, s.user_id, &names, &mut cache).await);
    }
    let currency = crate::shop::service::currency_of(universe_id).await.map_err(err)?;
    Ok(Json(PlaceListDto { currency: currency.map(|c| CurrencyDto { id: c._id.to_hex(), name: c.item_name }), properties: list }))
}

#[derive(Serialize, Debug)]
pub struct PlayersDto {
    pub players: Vec<PlayerDto>,
}

/// Personnages de l'univers (hors soi) : la recherche des joueurs à autoriser.
async fn get_players(Authed(s): Authed) -> ApiResult<Json<PlayersDto>> {
    let universe_id = s.universe()?;
    let players = properties::characters_of(universe_id).await?.into_iter().filter(|(u, _)| *u != s.user_id).map(|(u, name)| PlayerDto { user_id: u.to_string(), name }).collect();
    Ok(Json(PlayersDto { players }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuyBody {
    #[serde(default)]
    expected_price: Option<u64>,
}

async fn buy(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>, body: Result<Json<BuyBody>, axum::extract::rejection::JsonRejection>) -> ApiResult<Json<PropertyStateDto>> {
    let body = json_body(body)?;
    let id = parse_object_id(&id)?;
    let universe_id = s.universe()?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    service::buy(universe_id, s.user_id, id, body.expected_price).await.map_err(err)?;
    Ok(Json(state_dto(&s).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizedBody {
    user_ids: Vec<String>,
}

async fn set_authorized(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>, body: Result<Json<AuthorizedBody>, axum::extract::rejection::JsonRejection>) -> ApiResult<Json<PropertyStateDto>> {
    let body = json_body(body)?;
    let id = parse_object_id(&id)?;
    if body.user_ids.len() > logic::MAX_AUTHORIZED + 1 {
        return Err(ApiError::bad_request("property__too_many_authorized"));
    }
    let users = body.user_ids.iter().map(|u| parse_snowflake(u)).collect::<ApiResult<Vec<u64>>>()?;
    let universe_id = s.universe()?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    service::set_authorized(universe_id, s.user_id, id, &users).await.map_err(err)?;
    Ok(Json(state_dto(&s).await?))
}

#[derive(Serialize, Debug)]
pub struct EnterDto {
    /// `entered` ou `trespass` (avertissement : confirmer par `/intrude`).
    pub result: &'static str,
    pub state: PropertyStateDto,
}

async fn enter(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>) -> ApiResult<Json<EnterDto>> {
    let id = parse_object_id(&id)?;
    let universe_id = s.universe()?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let result = match service::enter(universe_id, s.user_id, id).await.map_err(err)? {
        Entry::Resident => "entered",
        Entry::Trespass => "trespass",
    };
    Ok(Json(EnterDto { result, state: state_dto(&s).await? }))
}

async fn intrude(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>) -> ApiResult<Json<PropertyStateDto>> {
    let id = parse_object_id(&id)?;
    let universe_id = s.universe()?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    service::intrude(universe_id, s.user_id, id, now_secs()).await.map_err(err)?;
    Ok(Json(state_dto(&s).await?))
}

async fn leave(State(state): State<AppState>, Authed(s): Authed) -> ApiResult<Json<PropertyStateDto>> {
    let universe_id = s.universe()?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    service::leave(universe_id, s.user_id).await.map_err(err)?;
    Ok(Json(state_dto(&s).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserBody {
    user_id: String,
}

async fn expel(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>, body: Result<Json<UserBody>, axum::extract::rejection::JsonRejection>) -> ApiResult<Json<PropertyStateDto>> {
    let body = json_body(body)?;
    let id = parse_object_id(&id)?;
    let target = parse_snowflake(&body.user_id)?;
    let universe_id = s.universe()?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    service::expel(universe_id, s.user_id, id, target, false).await.map_err(err)?;
    Ok(Json(state_dto(&s).await?))
}

#[derive(Serialize, Debug)]
pub struct StopDto {
    pub result: &'static str,
    pub intruder_name: String,
}

async fn stop(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>) -> ApiResult<Json<StopDto>> {
    let id = parse_object_id(&id)?;
    let universe_id = s.universe()?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let intruder_name = service::stop(universe_id, s.user_id, id, now_secs()).await.map_err(err)?;
    Ok(Json(StopDto { result: "property__stopped", intruder_name }))
}

async fn ignore(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>) -> ApiResult<Json<PropertyStateDto>> {
    let id = parse_object_id(&id)?;
    let universe_id = s.universe()?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    service::ignore(universe_id, s.user_id, id).await.map_err(err)?;
    Ok(Json(state_dto(&s).await?))
}

async fn abort(State(state): State<AppState>, Authed(s): Authed) -> ApiResult<Json<PropertyStateDto>> {
    let universe_id = s.universe()?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    service::abort(universe_id, s.user_id).await.map_err(err)?;
    Ok(Json(state_dto(&s).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TradePropertiesBody {
    property_ids: Vec<String>,
    version: u64,
}

/// Propriétés offertes dans l'échange ouvert (annule les validations, comme une offre d'objets).
async fn trade_properties(
    State(state): State<AppState>,
    Authed(s): Authed,
    Path(id): Path<String>,
    body: Result<Json<TradePropertiesBody>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<crate::activity::trade_api::TradeStateDto>> {
    let body = json_body(body)?;
    let id = parse_object_id(&id)?;
    if body.property_ids.len() > service::MAX_TRADE_PROPERTIES {
        return Err(ApiError::bad_request("property__too_many_in_offer"));
    }
    let ids = body.property_ids.iter().map(|p| parse_object_id(p)).collect::<ApiResult<Vec<_>>>()?;
    let universe_id = s.universe()?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let trade = crate::trade::service::set_property_offer(universe_id, s.user_id, id, ids, body.version, now_secs()).await.map_err(err)?;
    crate::activity::trade_api::tell_partner(&state, &s, &trade, "trade__offer_updated");
    crate::activity::trade_api::trade_state(&s).await
}

// ---------------------------------------------------------------------------
// Administrateur
// ---------------------------------------------------------------------------

#[derive(Serialize, Debug)]
pub struct PlaceDto {
    pub id: String,
    pub name: String,
}

#[derive(Serialize, Debug)]
pub struct AdminPropertyDto {
    #[serde(flatten)]
    pub property: PropertyDto,
    pub channel_id: String,
    pub authorized_count: usize,
    pub occupants: usize,
    pub intrusion: bool,
}

#[derive(Serialize, Debug)]
pub struct AdminViewDto {
    pub currency: Option<CurrencyDto>,
    pub properties: Vec<AdminPropertyDto>,
    pub places: Vec<PlaceDto>,
    pub server_time: u64,
}

async fn admin_dto(universe_id: ObjectId) -> ApiResult<AdminViewDto> {
    let mut places = crate::teleport::service::all_places(universe_id).await?;
    places.sort_by_key(|p| p.name.to_lowercase());
    let names: HashMap<u64, String> = places.iter().map(|p| (p.category_id, p.name.clone())).collect();
    let all = properties::of_universe(universe_id).await?;
    let presence = properties::all_presence(universe_id).await?;
    let intrusions = properties::all_intrusions(universe_id).await?;
    let mut cache = HashMap::new();
    let mut out = Vec::with_capacity(all.len());
    for p in &all {
        out.push(AdminPropertyDto {
            property: property_dto(p, 0, &names, &mut cache).await,
            channel_id: p.channel_id.to_string(),
            authorized_count: p.authorized.len(),
            occupants: presence.iter().filter(|x| x.property_id == p._id).count(),
            intrusion: intrusions.iter().any(|i| i.property_id == p._id),
        });
    }
    let currency = crate::shop::service::currency_of(universe_id).await.map_err(err)?;
    Ok(AdminViewDto {
        currency: currency.map(|c| CurrencyDto { id: c._id.to_hex(), name: c.item_name }),
        properties: out,
        places: places.into_iter().map(|p| PlaceDto { id: p.category_id.to_string(), name: p.name }).collect(),
        server_time: now_secs(),
    })
}

async fn admin_view(State(state): State<AppState>, Authed(s): Authed) -> ApiResult<Json<AdminViewDto>> {
    let (universe_id, _) = require(&state, &s, Need::View).await?;
    Ok(Json(admin_dto(universe_id).await?))
}

#[derive(Serialize, Debug)]
pub struct ChannelDto {
    pub id: String,
    pub name: String,
    /// Salon central du lieu : ne peut pas devenir une propriété.
    pub central: bool,
    /// Déjà une propriété.
    pub taken: bool,
}

#[derive(Serialize, Debug)]
pub struct ChannelsDto {
    pub channels: Vec<ChannelDto>,
}

/// Salons textuels d'un lieu (lus sur Discord), pour en marquer un comme propriété.
async fn admin_channels(State(state): State<AppState>, Authed(s): Authed, Path(place_id): Path<String>) -> ApiResult<Json<ChannelsDto>> {
    let place_id = parse_snowflake(&place_id)?;
    let (universe_id, _) = require(&state, &s, Need::View).await?;
    let place = crate::database::places::get_place_by_category_id(universe_id, place_id).await?.ok_or_else(|| ApiError::not_found("property__place_not_found"))?;
    let http = bot_http(&state)?;
    let taken: Vec<u64> = properties::at_place(universe_id, place_id).await?.into_iter().map(|p| p.channel_id).collect();
    let channels = crate::property::notify::place_text_channels(&http, &place)
        .await
        .into_iter()
        .map(|(id, name)| ChannelDto { id: id.to_string(), name, central: place.central_channel_id == Some(id), taken: taken.contains(&id) })
        .collect();
    Ok(Json(ChannelsDto { channels }))
}

#[derive(Serialize, Debug)]
pub struct AdminResultDto {
    pub result: &'static str,
    pub view: AdminViewDto,
}

async fn admin_done(universe_id: ObjectId, result: &'static str) -> ApiResult<Json<AdminResultDto>> {
    Ok(Json(AdminResultDto { result, view: admin_dto(universe_id).await? }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateBody {
    place_id: String,
    /// Salon existant à marquer ; absent : un salon est créé avec `name`.
    #[serde(default)]
    channel_id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    price: Option<u64>,
    #[serde(default)]
    entry_secs: Option<u64>,
}

async fn admin_create(State(state): State<AppState>, Authed(s): Authed, body: Result<Json<CreateBody>, axum::extract::rejection::JsonRejection>) -> ApiResult<Json<AdminResultDto>> {
    let body = json_body(body)?;
    let place_id = parse_snowflake(&body.place_id)?;
    let channel_id = body.channel_id.as_deref().map(parse_snowflake).transpose()?;
    let (universe_id, _) = require(&state, &s, Need::Edit).await?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let http = bot_http(&state)?;
    let entry = body.entry_secs.unwrap_or(0);
    match channel_id {
        Some(channel) => {
            let p = service::mark_channel(&http, universe_id, s.user_id, channel, body.name.as_deref().filter(|n| !n.trim().is_empty()), body.price, entry).await.map_err(err)?;
            if p.place_id != place_id {
                return Err(ApiError::bad_request("property__not_a_place_channel"));
            }
        }
        None => {
            let name = body.name.as_deref().ok_or_else(|| ApiError::bad_request("property__bad_name"))?;
            service::create_with_channel(&http, universe_id, s.user_id, place_id, name, body.price, entry).await.map_err(err)?;
        }
    }
    admin_done(universe_id, "property__created").await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateBody {
    /// Faux : plus à vendre (le prix est effacé). Vrai : à vendre au `price` donné.
    #[serde(default)]
    for_sale: Option<bool>,
    #[serde(default)]
    price: Option<u64>,
    #[serde(default)]
    entry_secs: Option<u64>,
}

/// Changement de prix demandé : `None` rien, `Some(None)` plus à vendre, `Some(Some(p))` prix.
pub fn price_change(for_sale: Option<bool>, price: Option<u64>) -> ApiResult<Option<Option<u64>>> {
    match (for_sale, price) {
        (Some(false), _) => Ok(Some(None)),
        (_, Some(p)) => Ok(Some(Some(p))),
        (Some(true), None) => Err(ApiError::bad_request("property__price_required")),
        (None, None) => Ok(None),
    }
}

async fn admin_update(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>, body: Result<Json<UpdateBody>, axum::extract::rejection::JsonRejection>) -> ApiResult<Json<AdminResultDto>> {
    let body = json_body(body)?;
    let id = parse_object_id(&id)?;
    let price = price_change(body.for_sale, body.price)?;
    let (universe_id, _) = require(&state, &s, Need::Edit).await?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    service::update(universe_id, s.user_id, id, price, body.entry_secs).await.map_err(err)?;
    admin_done(universe_id, "property__saved").await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReclaimBody {
    #[serde(default)]
    price: Option<u64>,
}

async fn admin_reclaim(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>, body: Result<Json<ReclaimBody>, axum::extract::rejection::JsonRejection>) -> ApiResult<Json<AdminResultDto>> {
    let body = json_body(body)?;
    let id = parse_object_id(&id)?;
    let (universe_id, _) = require(&state, &s, Need::Edit).await?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    service::reclaim(universe_id, Some(s.user_id), id, body.price, "admin").await.map_err(err)?;
    admin_done(universe_id, "property__reclaimed").await
}

async fn admin_remove(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>) -> ApiResult<Json<AdminResultDto>> {
    let id = parse_object_id(&id)?;
    let (universe_id, _) = require(&state, &s, Need::Edit).await?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    service::remove(universe_id, s.user_id, id).await.map_err(err)?;
    admin_done(universe_id, "property__removed").await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_price_change_is_explicit() {
        assert_eq!(price_change(None, None).unwrap(), None);
        assert_eq!(price_change(Some(false), Some(3)).unwrap(), Some(None), "not for sale wins");
        assert_eq!(price_change(None, Some(3)).unwrap(), Some(Some(3)));
        assert_eq!(price_change(Some(true), Some(0)).unwrap(), Some(Some(0)));
        assert!(price_change(Some(true), None).is_err());
    }
}
