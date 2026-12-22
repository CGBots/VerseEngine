//! Adminshops depuis l'activité (`docs/activity/SHOP_SPEC.md`). Mêmes règles que `/shop` et
//! `/adminshop` : tout passe par `crate::shop::service`.
//!
//! Joueur (shops du lieu où il est arrêté) :
//! - `GET /api/shops`
//! - `POST /api/shops/{id}/buy`, `/sell` `{ item_id, quantity, expected_price? }`
//!
//! Administrateur (revérifié à chaque requête) :
//! - `GET /api/admin/shops` : shops de l'univers, objets, monnaie, alertes d'enrichissement ;
//! - `POST /api/admin/shops` `{ place_id, name, currency? }`, `PUT|DELETE /api/admin/shops/{id}` ;
//! - `PUT|DELETE /api/admin/shops/{id}/entries/{item_id}` `{ buy_price?, sell_price?, stock? }` ;
//! - `PUT /api/admin/currency` `{ item_id? | name? }`, `PUT /api/admin/currency/name` `{ name }`.

use std::collections::HashMap;

use axum::extract::{Path, State};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use mongodb::bson::oid::ObjectId;
use serde::{Deserialize, Serialize};

use crate::activity::admin_panel::{require, Need};
use crate::activity::craft_view::usage_name;
use crate::activity::error::{ApiError, ApiResult};
use crate::activity::events::{Event, EventKind};
use crate::activity::http::{json_body, now_secs, parse_object_id, parse_snowflake, service_error, bot_http, ActionGuard, AppState, Authed};
use crate::database::admin_shops::{self, ShopEntry};
use crate::database::items::Item;
use crate::database::stats::Stat;
use crate::shop::logic::Arbitrage;
use crate::shop::service::{self, CurrencyChoice, Side};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/shops", get(get_shops))
        .route("/shops/{id}/buy", post(buy))
        .route("/shops/{id}/sell", post(sell))
        .route("/admin/shops", get(admin_shops_view).post(create_shop))
        .route("/admin/shops/{id}", put(rename_shop).delete(delete_shop))
        .route("/admin/shops/{id}/entries/{item_id}", put(set_entry).delete(remove_entry))
        .route("/admin/currency", put(set_currency))
        .route("/admin/currency/name", put(rename_currency))
}

// ---------------------------------------------------------------------------
// DTO
// ---------------------------------------------------------------------------

#[derive(Serialize, Debug, PartialEq)]
pub struct CurrencyDto {
    pub id: String,
    pub name: String,
}

fn currency_dto(c: &Item) -> CurrencyDto {
    CurrencyDto { id: c._id.to_hex(), name: c.item_name.clone() }
}

/// Champs d'un objet utiles à la recherche (nom, usage, statistiques touchées, valeur).
#[derive(Serialize, Debug, PartialEq)]
pub struct ShopItemDto {
    pub item_id: String,
    pub name: String,
    pub usage: &'static str,
    pub description: Option<String>,
    pub image: Option<String>,
    /// Noms des statistiques sur lesquelles l'objet agit (filtre « effet »).
    pub stats: Vec<String>,
    /// Détail des effets (valeur et type), comme les cartes d'inventaire.
    pub effects: Vec<crate::activity::craft_view::EffectDto>,
    pub value: u64,
}

fn item_dto(item: &Item, stat_names: &HashMap<ObjectId, String>) -> ShopItemDto {
    let mut stats: Vec<String> = item.effects.iter().filter_map(|e| stat_names.get(&e.stat_id).cloned()).collect();
    stats.dedup();
    let names: HashMap<ObjectId, &str> = stat_names.iter().map(|(id, n)| (*id, n.as_str())).collect();
    let effects = crate::activity::craft_view::effect_dtos(item, &names);
    ShopItemDto {
        item_id: item._id.to_hex(),
        name: item.item_name.clone(),
        usage: usage_name(&item.item_usage),
        description: item.description.clone(),
        image: item.image.clone().filter(|u| crate::activity::images::is_allowed_image_url(u)),
        stats,
        effects,
        value: item.value,
    }
}

#[derive(Serialize, Debug)]
pub struct EntryDto {
    #[serde(flatten)]
    pub item: ShopItemDto,
    pub buy_price: u64,
    pub sell_price: u64,
    /// Prix réglés à la main (admin) ; sinon la valeur.
    pub buy_override: Option<u64>,
    pub sell_override: Option<u64>,
    pub stock: Option<u64>,
    /// Exemplaires détenus par le joueur (vue joueur).
    pub held: u64,
}

#[derive(Serialize, Debug)]
pub struct ShopDto {
    pub id: String,
    pub name: String,
    pub place_id: String,
    pub place_name: String,
    pub entries: Vec<EntryDto>,
}

fn shop_dto(shop: &admin_shops::AdminShop, items: &HashMap<ObjectId, Item>, stat_names: &HashMap<ObjectId, String>, held: &HashMap<ObjectId, u64>, place_name: String) -> ShopDto {
    let entries = service::entry_views(shop, items)
        .into_iter()
        .map(|v| {
            let e = shop.entry(v.item._id);
            EntryDto {
                item: item_dto(&v.item, stat_names),
                buy_price: v.buy_price,
                sell_price: v.sell_price,
                buy_override: e.and_then(|e| e.buy_price),
                sell_override: e.and_then(|e| e.sell_price),
                stock: v.stock,
                held: held.get(&v.item._id).copied().unwrap_or(0),
            }
        })
        .collect();
    ShopDto { id: shop.id.to_hex(), name: shop.name.clone(), place_id: shop.category_id.to_string(), place_name, entries }
}

/// `all` : statistiques cachées comprises (vue admin).
async fn stat_names(universe_id: ObjectId, all: bool) -> ApiResult<(Vec<Stat>, HashMap<ObjectId, String>)> {
    let stats = if all { crate::shop::all_stats_of(universe_id).await } else { crate::shop::stats_of(universe_id).await }.map_err(|e| service_error(&e))?;
    let names = stats.iter().map(|s| (s._id, s.name.clone())).collect();
    Ok((stats, names))
}

// ---------------------------------------------------------------------------
// Joueur
// ---------------------------------------------------------------------------

#[derive(Serialize, Debug)]
pub struct PlayerShopsDto {
    /// Lieu où le joueur est arrêté (`None` en voyage).
    pub place: Option<String>,
    pub currency: Option<CurrencyDto>,
    pub balance: u64,
    pub shops: Vec<ShopDto>,
    /// Statistiques de l'univers (filtre « effet »).
    pub stats: Vec<String>,
    pub server_time: u64,
}

async fn player_view(universe_id: ObjectId, user_id: u64) -> ApiResult<PlayerShopsDto> {
    let err = |e: crate::discord::poise_structs::Error| service_error(&e);
    let place = crate::trade::service::place_of(universe_id, user_id).await.map_err(err)?;
    let currency = service::currency_of(universe_id).await.map_err(err)?;
    let (stats, names) = stat_names(universe_id, false).await?;
    let mut held: HashMap<ObjectId, u64> = HashMap::new();
    if let Some(c) = crate::database::characters::get_character_by_user_id(universe_id, user_id).await? {
        for line in crate::database::inventory::Inventory::get_by_character_id(universe_id, c._id).await? {
            *held.entry(line.item_id).or_insert(0) += line.quantity;
        }
    }
    let balance = currency.as_ref().and_then(|c| held.get(&c._id).copied()).unwrap_or(0);
    let (place_name, shops) = match place {
        Some(category_id) => {
            let name = crate::database::places::get_place_by_category_id(universe_id, category_id).await?.map(|p| p.name);
            let items = service::items_by_id(universe_id).await.map_err(err)?;
            let shops = admin_shops::of_place(universe_id, category_id).await?;
            let label = name.clone().unwrap_or_default();
            (name, shops.iter().map(|s| shop_dto(s, &items, &names, &held, label.clone())).collect())
        }
        None => (None, vec![]),
    };
    Ok(PlayerShopsDto {
        place: place_name,
        currency: currency.as_ref().map(currency_dto),
        balance,
        shops,
        stats: stats.into_iter().map(|s| s.name).collect(),
        server_time: now_secs(),
    })
}

async fn get_shops(Authed(s): Authed) -> ApiResult<Json<PlayerShopsDto>> {
    Ok(Json(player_view(s.universe()?, s.user_id).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DealRequest {
    item_id: String,
    quantity: u64,
    /// Prix unitaire affiché au joueur : refus s'il a changé entre-temps.
    #[serde(default)]
    expected_price: Option<u64>,
}

#[derive(Serialize, Debug)]
pub struct DealDto {
    pub item: String,
    pub quantity: u64,
    pub total: u64,
    pub balance: u64,
    pub shops: PlayerShopsDto,
}

async fn deal(state: AppState, s: crate::activity::session::Session, id: String, body: Result<Json<DealRequest>, axum::extract::rejection::JsonRejection>, side: Side) -> ApiResult<Json<DealDto>> {
    let req = json_body(body)?;
    let shop_id = parse_object_id(&id)?;
    let item_id = parse_object_id(&req.item_id)?;
    let universe_id = s.universe()?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let done = service::deal(universe_id, s.user_id, shop_id, item_id, req.quantity, req.expected_price, side).await.map_err(|e| service_error(&e))?;
    state.hub.publish(Event { kind: EventKind::InventoryUpdated, universe_id: Some(universe_id), users: vec![s.user_id] });
    if admin_shops::get(universe_id, shop_id).await?.and_then(|sh| sh.entry(item_id).map(|e| e.stock.is_some())).unwrap_or(false) {
        // Stock limité : les autres joueurs du lieu voient le nouveau stock.
        state.hub.publish(Event { kind: EventKind::ShopUpdated, universe_id: Some(universe_id), users: vec![] });
    }
    Ok(Json(DealDto { item: done.item.item_name, quantity: done.quantity, total: done.total, balance: done.balance, shops: player_view(universe_id, s.user_id).await? }))
}

async fn buy(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>, body: Result<Json<DealRequest>, axum::extract::rejection::JsonRejection>) -> ApiResult<Json<DealDto>> {
    deal(state, s, id, body, Side::Buy).await
}

async fn sell(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>, body: Result<Json<DealRequest>, axum::extract::rejection::JsonRejection>) -> ApiResult<Json<DealDto>> {
    deal(state, s, id, body, Side::Sell).await
}

// ---------------------------------------------------------------------------
// Administrateur
// ---------------------------------------------------------------------------

#[derive(Serialize, Debug, PartialEq)]
pub struct AlertDto {
    pub item_id: String,
    pub item: String,
    pub buy_shop_id: String,
    pub buy_shop: String,
    pub buy_price: u64,
    /// `None` : la valeur de l'objet.
    pub sell_shop_id: Option<String>,
    pub sell_shop: Option<String>,
    pub sell_price: u64,
}

pub fn alert_dtos(alerts: &[Arbitrage], items: &HashMap<ObjectId, Item>, shop_names: &HashMap<ObjectId, String>) -> Vec<AlertDto> {
    alerts
        .iter()
        .map(|a| AlertDto {
            item_id: a.item_id.to_hex(),
            item: items.get(&a.item_id).map(|i| i.item_name.clone()).unwrap_or_default(),
            buy_shop_id: a.buy_shop.to_hex(),
            buy_shop: shop_names.get(&a.buy_shop).cloned().unwrap_or_default(),
            buy_price: a.buy_price,
            sell_shop_id: a.sell_shop.map(|s| s.to_hex()),
            sell_shop: a.sell_shop.and_then(|s| shop_names.get(&s).cloned()),
            sell_price: a.sell_price,
        })
        .collect()
}

#[derive(Serialize, Debug)]
pub struct PlaceDto {
    pub id: String,
    pub name: String,
}

#[derive(Serialize, Debug)]
pub struct AdminShopsDto {
    pub currency: Option<CurrencyDto>,
    pub shops: Vec<ShopDto>,
    pub alerts: Vec<AlertDto>,
    /// Tous les objets de l'univers (recherche pour la mise en rayon), sans la monnaie.
    pub items: Vec<ShopItemDto>,
    pub stats: Vec<String>,
    pub places: Vec<PlaceDto>,
    pub server_time: u64,
}

async fn admin_view(universe_id: ObjectId) -> ApiResult<AdminShopsDto> {
    let err = |e: crate::discord::poise_structs::Error| service_error(&e);
    let currency = service::currency_of(universe_id).await.map_err(err)?;
    let (stats, names) = stat_names(universe_id, true).await?;
    let items = service::items_by_id(universe_id).await.map_err(err)?;
    let shops = admin_shops::of_universe(universe_id).await?;
    let mut places = crate::teleport::service::all_places(universe_id).await?;
    places.sort_by_key(|p| p.name.to_lowercase());
    let place_names: HashMap<u64, String> = places.iter().map(|p| (p.category_id, p.name.clone())).collect();
    let values = items.iter().map(|(id, i)| (*id, i.value)).collect();
    let alerts = crate::shop::logic::arbitrage(&shops, &values);
    let shop_names: HashMap<ObjectId, String> = shops.iter().map(|s| (s.id, s.name.clone())).collect();
    let mut item_list: Vec<&Item> = items.values().filter(|i| currency.as_ref().is_none_or(|c| c._id != i._id)).collect();
    item_list.sort_by_key(|i| i.item_name.to_lowercase());
    Ok(AdminShopsDto {
        currency: currency.as_ref().map(currency_dto),
        shops: shops.iter().map(|s| shop_dto(s, &items, &names, &HashMap::new(), place_names.get(&s.category_id).cloned().unwrap_or_default())).collect(),
        alerts: alert_dtos(&alerts, &items, &shop_names),
        items: item_list.into_iter().map(|i| item_dto(i, &names)).collect(),
        stats: stats.into_iter().map(|s| s.name).collect(),
        places: places.into_iter().map(|p| PlaceDto { id: p.category_id.to_string(), name: p.name }).collect(),
        server_time: now_secs(),
    })
}

async fn admin_shops_view(State(state): State<AppState>, Authed(s): Authed) -> ApiResult<Json<AdminShopsDto>> {
    let (universe_id, _) = require(&state, &s, Need::View).await?;
    Ok(Json(admin_view(universe_id).await?))
}

/// Vue admin relue après une modification, avec les alertes qui la concernent.
#[derive(Serialize, Debug)]
pub struct AdminResultDto {
    pub result: &'static str,
    pub view: AdminShopsDto,
}

fn shops_changed(state: &AppState, universe_id: ObjectId) {
    state.hub.publish(Event { kind: EventKind::ShopUpdated, universe_id: Some(universe_id), users: vec![] });
}

async fn done(state: &AppState, universe_id: ObjectId, result: &'static str) -> ApiResult<Json<AdminResultDto>> {
    shops_changed(state, universe_id);
    Ok(Json(AdminResultDto { result, view: admin_view(universe_id).await? }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurrencyBody {
    #[serde(default)]
    item_id: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

/// Monnaie choisie : un objet (identifiant) ou un nom (objet existant de ce nom, sinon créé).
pub fn currency_choice(body: &CurrencyBody) -> ApiResult<CurrencyChoice> {
    match (body.item_id.as_deref(), body.name.as_deref().map(str::trim).filter(|n| !n.is_empty())) {
        (Some(id), None) => Ok(CurrencyChoice::Existing(parse_object_id(id)?)),
        (None, Some(name)) => Ok(CurrencyChoice::Named(name.to_string())),
        _ => Err(ApiError::bad_request("activity__invalid_request")),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateShopBody {
    place_id: String,
    name: String,
    #[serde(default)]
    currency: Option<CurrencyBody>,
}

async fn create_shop(State(state): State<AppState>, Authed(s): Authed, body: Result<Json<CreateShopBody>, axum::extract::rejection::JsonRejection>) -> ApiResult<Json<AdminResultDto>> {
    let body = json_body(body)?;
    let place_id = parse_snowflake(&body.place_id)?;
    let currency = body.currency.as_ref().map(currency_choice).transpose()?;
    let (universe_id, _) = require(&state, &s, Need::Edit).await?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let http = bot_http(&state)?;
    service::create_shop(&http, universe_id, place_id, &body.name, s.user_id, currency, s.locale).await.map_err(|e| service_error(&e))?;
    done(&state, universe_id, "activity_ui__shop_created").await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NameBody {
    name: String,
}

async fn rename_shop(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>, body: Result<Json<NameBody>, axum::extract::rejection::JsonRejection>) -> ApiResult<Json<AdminResultDto>> {
    let body = json_body(body)?;
    let shop_id = parse_object_id(&id)?;
    let (universe_id, _) = require(&state, &s, Need::Edit).await?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    service::rename_shop(universe_id, s.user_id, shop_id, &body.name).await.map_err(|e| service_error(&e))?;
    done(&state, universe_id, "activity_ui__shop_saved").await
}

async fn delete_shop(State(state): State<AppState>, Authed(s): Authed, Path(id): Path<String>) -> ApiResult<Json<AdminResultDto>> {
    let shop_id = parse_object_id(&id)?;
    let (universe_id, _) = require(&state, &s, Need::Edit).await?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    service::delete_shop(universe_id, s.user_id, shop_id).await.map_err(|e| service_error(&e))?;
    done(&state, universe_id, "activity_ui__shop_deleted").await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntryBody {
    #[serde(default)]
    buy_price: Option<u64>,
    #[serde(default)]
    sell_price: Option<u64>,
    #[serde(default)]
    stock: Option<u64>,
}

/// Résultat d'une mise en rayon : la vue et les alertes qui concernent cet objet de ce shop.
#[derive(Serialize, Debug)]
pub struct EntryResultDto {
    pub result: &'static str,
    pub alerts: Vec<AlertDto>,
    pub view: AdminShopsDto,
}

async fn set_entry(State(state): State<AppState>, Authed(s): Authed, Path((id, item)): Path<(String, String)>, body: Result<Json<EntryBody>, axum::extract::rejection::JsonRejection>) -> ApiResult<Json<EntryResultDto>> {
    let body = json_body(body)?;
    let (shop_id, item_id) = (parse_object_id(&id)?, parse_object_id(&item)?);
    let (universe_id, _) = require(&state, &s, Need::Edit).await?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let entry = ShopEntry { item_id, buy_price: body.buy_price, sell_price: body.sell_price, stock: body.stock };
    let alerts = service::set_entry(universe_id, s.user_id, shop_id, entry).await.map_err(|e| service_error(&e))?;
    shops_changed(&state, universe_id);
    let view = admin_view(universe_id).await?;
    let items = service::items_by_id(universe_id).await.map_err(|e| service_error(&e))?;
    let names: HashMap<ObjectId, String> = view.shops.iter().filter_map(|s| Some((ObjectId::parse_str(&s.id).ok()?, s.name.clone()))).collect();
    Ok(Json(EntryResultDto { result: "activity_ui__shop_entry_saved", alerts: alert_dtos(&alerts, &items, &names), view }))
}

async fn remove_entry(State(state): State<AppState>, Authed(s): Authed, Path((id, item)): Path<(String, String)>) -> ApiResult<Json<AdminResultDto>> {
    let (shop_id, item_id) = (parse_object_id(&id)?, parse_object_id(&item)?);
    let (universe_id, _) = require(&state, &s, Need::Edit).await?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    service::remove_entry(universe_id, s.user_id, shop_id, item_id).await.map_err(|e| service_error(&e))?;
    done(&state, universe_id, "activity_ui__shop_entry_removed").await
}

async fn set_currency(State(state): State<AppState>, Authed(s): Authed, body: Result<Json<CurrencyBody>, axum::extract::rejection::JsonRejection>) -> ApiResult<Json<AdminResultDto>> {
    let body = json_body(body)?;
    let choice = currency_choice(&body)?;
    let (universe_id, _) = require(&state, &s, Need::Edit).await?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let http = bot_http(&state)?;
    service::set_currency(&http, universe_id, s.user_id, choice, s.locale).await.map_err(|e| service_error(&e))?;
    state.hub.publish(Event { kind: EventKind::InventoryUpdated, universe_id: Some(universe_id), users: vec![] });
    done(&state, universe_id, "activity_ui__currency_saved").await
}

async fn rename_currency(State(state): State<AppState>, Authed(s): Authed, body: Result<Json<NameBody>, axum::extract::rejection::JsonRejection>) -> ApiResult<Json<AdminResultDto>> {
    let body = json_body(body)?;
    let (universe_id, _) = require(&state, &s, Need::Edit).await?;
    let _guard = ActionGuard::acquire(&state, s.user_id)?;
    let http = bot_http(&state)?;
    service::rename_currency(&http, universe_id, s.user_id, &body.name).await.map_err(|e| service_error(&e))?;
    done(&state, universe_id, "activity_ui__currency_saved").await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_currency_is_either_an_item_or_a_name() {
        let id = ObjectId::new();
        let by_id = CurrencyBody { item_id: Some(id.to_hex()), name: None };
        assert!(matches!(currency_choice(&by_id), Ok(CurrencyChoice::Existing(x)) if x == id));
        let by_name = CurrencyBody { item_id: None, name: Some("  Écus ".into()) };
        assert!(matches!(currency_choice(&by_name), Ok(CurrencyChoice::Named(n)) if n == "Écus"));
        assert!(currency_choice(&CurrencyBody { item_id: None, name: Some("  ".into()) }).is_err());
        assert!(currency_choice(&CurrencyBody { item_id: Some(id.to_hex()), name: Some("x".into()) }).is_err());
        assert!(currency_choice(&CurrencyBody { item_id: Some("nope".into()), name: None }).is_err());
    }

    #[test]
    fn alerts_name_shops_and_items() {
        let (item, a, b) = (ObjectId::new(), ObjectId::new(), ObjectId::new());
        let alerts = vec![Arbitrage { item_id: item, buy_shop: a, buy_price: 2, sell_shop: Some(b), sell_price: 5 }, Arbitrage { item_id: item, buy_shop: a, buy_price: 2, sell_shop: None, sell_price: 4 }];
        let names = HashMap::from([(a, "Forge".to_string()), (b, "Taverne".to_string())]);
        let dtos = alert_dtos(&alerts, &HashMap::new(), &names);
        assert_eq!((dtos[0].buy_shop.as_str(), dtos[0].sell_shop.as_deref()), ("Forge", Some("Taverne")));
        assert_eq!(dtos[1].sell_shop, None);
    }
}
