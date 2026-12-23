//! Service des adminshops et de la monnaie (`docs/activity/SHOP_SPEC.md`), partagé par les
//! commandes `/shop`, `/adminshop` et l'activité. Les droits (admin ou joueur) sont vérifiés par
//! l'appelant ; tout le reste (lieu, univers, bornes, stock, solde) l'est ici.

use std::collections::HashMap;
use std::time::Duration;

use mongodb::bson::oid::ObjectId;
use serenity::all::CacheHttp;

use crate::audit::{Audit, Dir};
use crate::database::admin_shops::{self, AdminShop, ShopEntry, MAX_SHOPS_PER_PLACE};
use crate::database::characters::get_character_by_user_id;
use crate::database::inventory::{HolderType, Inventory};
use crate::database::items::{get_item_by_id, get_item_by_name, get_items_by_universe, Item};
use crate::database::places::get_place_by_category_id;
use crate::database::universe::get_universe_by_id;
use crate::discord::poise_structs::Error;
use crate::item::service::{create_item, ItemFields, MAX_ITEM_VALUE};
use crate::item::ItemUsage;
use crate::shop::logic::{self, Arbitrage};
use crate::trade::service::{commit, ensure_not_trading, now_secs, place_of, TRANSACTION_ATTEMPTS};

// ---------------------------------------------------------------------------
// Monnaie
// ---------------------------------------------------------------------------

/// Objet monnaie de l'univers, s'il est défini (et existe encore).
pub async fn currency_of(universe_id: ObjectId) -> Result<Option<Item>, Error> {
    let universe = get_universe_by_id(universe_id).await?.ok_or("shop__universe_not_found")?;
    match universe.currency_item_id {
        Some(id) => Ok(get_item_by_id(universe_id, id).await?.filter(|i| i.universe_id == universe_id)),
        None => Ok(None),
    }
}

/// Objet à désigner comme monnaie.
#[derive(Debug, Clone)]
pub enum CurrencyChoice {
    Existing(ObjectId),
    /// Un objet de ce nom s'il existe, sinon créé (usage « aucun », valeur 1).
    Named(String),
}

/// Désigne la monnaie (création ou changement ; jamais d'effacement).
pub async fn set_currency(ctx: &impl CacheHttp, universe_id: ObjectId, by: u64, choice: CurrencyChoice, locale: &str) -> Result<Item, Error> {
    let before = currency_of(universe_id).await?;
    let item = match choice {
        CurrencyChoice::Existing(id) => get_item_by_id(universe_id, id).await?.filter(|i| i.universe_id == universe_id).ok_or("shop__item_not_found")?,
        CurrencyChoice::Named(name) => {
            let name = name.trim().to_string();
            match get_item_by_name(universe_id, &name).await? {
                Some(i) => i,
                None => {
                    let fields = ItemFields { usage: ItemUsage::None, description: None, secret: None, image: None, inventory_size: 0, effects_raw: String::new(), value: 1 };
                    create_item(ctx, universe_id, &name, fields, false, locale).await?.0
                }
            }
        }
    };
    if !crate::database::universe::set_currency(universe_id, item._id).await? {
        return Err("shop__universe_not_found".into());
    }
    // La monnaie ne se vend pas : retirée des rayons où elle était un objet ordinaire.
    admin_shops::remove_item_everywhere(universe_id, item._id).await?;
    Audit::new(universe_id, "shop.currency")
        .by(by)
        .named_item(Some(item._id), item.item_name.clone(), 0, None)
        .change("currency", before.map(|i| i.item_name).unwrap_or_default(), item.item_name.clone())
        .record();
    Ok(item)
}

/// Renomme la monnaie (l'objet lui-même).
pub async fn rename_currency(ctx: &impl CacheHttp, universe_id: ObjectId, by: u64, name: &str) -> Result<Item, Error> {
    let current = currency_of(universe_id).await?.ok_or("shop__no_currency")?;
    let renamed = crate::item::service::rename_item(ctx, universe_id, current._id, name).await?;
    Audit::new(universe_id, "shop.currency").by(by).named_item(Some(renamed._id), renamed.item_name.clone(), 0, None).change("name", current.item_name, renamed.item_name.clone()).record();
    Ok(renamed)
}

/// Règle la valeur d'un objet. Renvoie l'objet et vrai si aucune monnaie n'est définie
/// (avertissement à afficher).
pub async fn set_value(universe_id: ObjectId, by: u64, item_id: ObjectId, value: u64) -> Result<(Item, bool), Error> {
    if value > MAX_ITEM_VALUE {
        return Err("item_value__invalid".into());
    }
    let mut item = get_item_by_id(universe_id, item_id).await?.filter(|i| i.universe_id == universe_id).ok_or("shop__item_not_found")?;
    let before = item.value;
    item.value = value;
    if !Item::set_fields(universe_id, item._id, mongodb::bson::Document::new(), mongodb::bson::doc! {"value": value as i64}).await? {
        return Err("shop__item_not_found".into());
    }
    Audit::new(universe_id, "item.value").by(by).named_item(Some(item._id), item.item_name.clone(), 0, None).change("value", before as i64, value as i64).record();
    let no_currency = value > 0 && currency_of(universe_id).await?.is_none();
    Ok((item, no_currency))
}

// ---------------------------------------------------------------------------
// Gestion des shops (admin)
// ---------------------------------------------------------------------------

/// Place un shop au lieu `category_id`. Sans monnaie définie, `currency` est obligatoire
/// (`shop__currency_required`) et devient la monnaie de l'univers.
pub async fn create_shop(
    ctx: &impl CacheHttp,
    universe_id: ObjectId,
    category_id: u64,
    name: &str,
    by: u64,
    currency: Option<CurrencyChoice>,
    locale: &str,
) -> Result<AdminShop, Error> {
    let name = name.trim();
    if !logic::valid_shop_name(name) {
        return Err("shop__invalid_name".into());
    }
    let place = get_place_by_category_id(universe_id, category_id).await?.ok_or("shop__place_not_found")?;
    if admin_shops::count_in_place(universe_id, category_id).await? as usize >= MAX_SHOPS_PER_PLACE {
        return Err("shop__too_many_shops".into());
    }
    if currency_of(universe_id).await?.is_none() {
        let choice = currency.ok_or("shop__currency_required")?;
        set_currency(ctx, universe_id, by, choice, locale).await?;
    }
    let shop = AdminShop {
        id: ObjectId::new(),
        universe_id,
        category_id,
        name: name.to_string(),
        name_key: admin_shops::name_key(name),
        created_by: by,
        created_at: now_secs(),
        entries: vec![],
    };
    if let Err(e) = admin_shops::insert(&shop).await {
        return Err(if crate::database::trades::is_duplicate_key(&e) { "shop__name_taken".into() } else { e.into() });
    }
    Audit::new(universe_id, "shop.create").by(by).at_place_named(category_id, place.name).target("shop", shop.id.to_hex(), shop.name.clone()).record();
    Ok(shop)
}

async fn shop_of(universe_id: ObjectId, shop_id: ObjectId) -> Result<AdminShop, Error> {
    Ok(admin_shops::get(universe_id, shop_id).await?.ok_or("shop__not_found")?)
}

pub async fn rename_shop(universe_id: ObjectId, by: u64, shop_id: ObjectId, name: &str) -> Result<AdminShop, Error> {
    let name = name.trim();
    if !logic::valid_shop_name(name) {
        return Err("shop__invalid_name".into());
    }
    let shop = shop_of(universe_id, shop_id).await?;
    match admin_shops::rename(universe_id, shop_id, name).await {
        Ok(true) => {}
        Ok(false) => return Err("shop__not_found".into()),
        Err(e) if crate::database::trades::is_duplicate_key(&e) => return Err("shop__name_taken".into()),
        Err(e) => return Err(e.into()),
    }
    Audit::new(universe_id, "shop.rename").by(by).at_place(shop.category_id).target("shop", shop_id.to_hex(), name.to_string()).change("name", shop.name.clone(), name.to_string()).record();
    Ok(AdminShop { name: name.to_string(), name_key: admin_shops::name_key(name), ..shop })
}

pub async fn delete_shop(universe_id: ObjectId, by: u64, shop_id: ObjectId) -> Result<AdminShop, Error> {
    let shop = shop_of(universe_id, shop_id).await?;
    if !admin_shops::delete(universe_id, shop_id).await? {
        return Err("shop__not_found".into());
    }
    Audit::new(universe_id, "shop.delete").by(by).at_place(shop.category_id).target("shop", shop_id.to_hex(), shop.name.clone()).record();
    Ok(shop)
}

/// Met en rayon (ou modifie) un objet. Renvoie les alertes d'enrichissement qui le concernent.
pub async fn set_entry(universe_id: ObjectId, by: u64, shop_id: ObjectId, entry: ShopEntry) -> Result<Vec<Arbitrage>, Error> {
    logic::check_entry(&entry)?;
    let shop = shop_of(universe_id, shop_id).await?;
    let item = get_item_by_id(universe_id, entry.item_id).await?.filter(|i| i.universe_id == universe_id).ok_or("shop__item_not_found")?;
    if currency_of(universe_id).await?.is_some_and(|c| c._id == item._id) {
        return Err("shop__currency_not_sellable".into());
    }
    if !admin_shops::set_entry(universe_id, shop_id, &entry).await? {
        return Err("shop__full".into());
    }
    let opt = |p: Option<u64>| p.map(|p| p as i64);
    Audit::new(universe_id, "shop.entry")
        .by(by)
        .at_place(shop.category_id)
        .target("shop", shop_id.to_hex(), shop.name.clone())
        .named_item(Some(item._id), item.item_name.clone(), 0, None)
        .change("buy_price", opt(shop.entry(item._id).and_then(|e| e.buy_price)), opt(entry.buy_price))
        .change("sell_price", opt(shop.entry(item._id).and_then(|e| e.sell_price)), opt(entry.sell_price))
        .change("stock", opt(shop.entry(item._id).and_then(|e| e.stock)), opt(entry.stock))
        .record();
    let all = arbitrage_of_universe(universe_id).await?;
    Ok(logic::arbitrage_for(&all, shop_id, item._id))
}

pub async fn remove_entry(universe_id: ObjectId, by: u64, shop_id: ObjectId, item_id: ObjectId) -> Result<(), Error> {
    let shop = shop_of(universe_id, shop_id).await?;
    if !admin_shops::remove_entry(universe_id, shop_id, item_id).await? {
        return Err("shop__not_sold".into());
    }
    let name = get_item_by_id(universe_id, item_id).await?.map(|i| i.item_name).unwrap_or_default();
    Audit::new(universe_id, "shop.entry").by(by).at_place(shop.category_id).target("shop", shop_id.to_hex(), shop.name).named_item(Some(item_id), name, 0, Some(Dir::Out)).record();
    Ok(())
}

/// Valeur de chaque objet de l'univers.
pub async fn item_values(universe_id: ObjectId) -> Result<HashMap<ObjectId, u64>, Error> {
    Ok(get_items_by_universe(universe_id).await?.into_iter().map(|i| (i._id, i.value)).collect())
}

/// Alertes d'enrichissement de tout l'univers.
pub async fn arbitrage_of_universe(universe_id: ObjectId) -> Result<Vec<Arbitrage>, Error> {
    let shops = admin_shops::of_universe(universe_id).await?;
    Ok(logic::arbitrage(&shops, &item_values(universe_id).await?))
}

// ---------------------------------------------------------------------------
// Achat et rachat (joueur)
// ---------------------------------------------------------------------------

/// Résultat d'un achat ou d'un rachat.
#[derive(Debug, Clone)]
pub struct Deal {
    pub item: Item,
    pub currency: Item,
    pub quantity: u64,
    pub total: u64,
    /// Monnaie du joueur après l'opération.
    pub balance: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// Le joueur achète au shop.
    Buy,
    /// Le joueur revend au shop.
    Sell,
}

/// Quantité d'un objet dans l'inventaire du personnage.
pub async fn held(universe_id: ObjectId, character_id: ObjectId, item_id: ObjectId) -> Result<u64, Error> {
    Ok(Inventory::get_by_holder(universe_id, character_id, HolderType::Character).await?.iter().filter(|i| i.item_id == item_id).map(|i| i.quantity).sum())
}

/// Achète ou revend `quantity` exemplaires de `item_id` au shop `shop_id`. `expected_price` :
/// prix unitaire affiché au joueur ; s'il a changé, refus `shop__price_changed`.
///
/// # Errors
/// `shop__not_found`, `shop__not_here`, `trade__busy`, `shop__no_character`, `shop__no_currency`,
/// `shop__not_sold`, `shop__price_changed`, `shop__invalid_quantity`, `shop__too_expensive`,
/// `shop__out_of_stock`, `shop__not_enough_money`, `shop__not_enough_items`.
pub async fn deal(universe_id: ObjectId, user_id: u64, shop_id: ObjectId, item_id: ObjectId, quantity: u64, expected_price: Option<u64>, side: Side) -> Result<Deal, Error> {
    let quantity = logic::check_quantity(quantity)?;
    let shop = shop_of(universe_id, shop_id).await?;
    let character = get_character_by_user_id(universe_id, user_id).await?.ok_or("shop__no_character")?;
    let currency = currency_of(universe_id).await?.ok_or("shop__no_currency")?;
    // Un rayon enregistré avant que l'objet devienne la monnaie (audit n°5, E4).
    if currency._id == item_id {
        return Err("shop__currency_not_sellable".into());
    }

    // Vérifications puis transaction sans qu'une autre action du joueur s'intercale.
    let _lock = crate::occupation::lock(universe_id, user_id).await;
    if place_of(universe_id, user_id).await? != Some(shop.category_id) {
        return Err("shop__not_here".into());
    }
    ensure_not_trading(universe_id, user_id).await?;
    let entry = shop.entry(item_id).ok_or("shop__not_sold")?.clone();
    let item = get_item_by_id(universe_id, item_id).await?.filter(|i| i.universe_id == universe_id).ok_or("shop__not_sold")?;
    let unit_price = match side {
        Side::Buy => logic::buy_price(&entry, item.value),
        Side::Sell => logic::sell_price(&entry, item.value),
    };
    if expected_price.is_some_and(|p| p != unit_price) {
        return Err("shop__price_changed".into());
    }
    let total = logic::total(unit_price, quantity)?;

    for attempt in 1..=TRANSACTION_ATTEMPTS {
        match run_deal(&shop, character._id, &item, &currency, quantity, unit_price, total, side).await {
            Ok(()) => {
                let balance = held(universe_id, character._id, currency._id).await?;
                let (kind, item_dir, money_dir) = match side {
                    Side::Buy => ("shop.buy", Dir::In, Dir::Out),
                    Side::Sell => ("shop.sell", Dir::Out, Dir::In),
                };
                Audit::new(universe_id, kind)
                    .by(user_id)
                    .at_place(shop.category_id)
                    .target("shop", shop.id.to_hex(), shop.name.clone())
                    .item(item._id, quantity, Some(item_dir))
                    .item(currency._id, total, Some(money_dir))
                    .detail_n("unit_price", unit_price)
                    .record();
                return Ok(Deal { item, currency, quantity, total, balance });
            }
            Err(DealError::Refused(key)) => return Err(key.into()),
            Err(DealError::Db(e)) if e.contains_label(mongodb::error::TRANSIENT_TRANSACTION_ERROR) && attempt < TRANSACTION_ATTEMPTS => {
                tokio::time::sleep(Duration::from_millis(20 * attempt as u64)).await;
            }
            Err(DealError::Db(e)) => return Err(e.into()),
        }
    }
    Err("shop__busy".into())
}

enum DealError {
    Refused(&'static str),
    Db(mongodb::error::Error),
}

impl From<mongodb::error::Error> for DealError {
    fn from(e: mongodb::error::Error) -> Self {
        DealError::Db(e)
    }
}

/// Une tentative de la transaction : le rayon est relu dans la transaction (objet toujours en
/// vente, même prix), puis stock, monnaie et objet bougent ensemble ou pas du tout.
#[allow(clippy::too_many_arguments)]
async fn run_deal(shop: &AdminShop, character_id: ObjectId, item: &Item, currency: &Item, quantity: u64, unit_price: u64, total: u64, side: Side) -> Result<(), DealError> {
    let universe_id = shop.universe_id;
    let client = crate::database::db_client::get_db_client().await;
    let mut session = client.start_session().await?;
    session.start_transaction().await?;
    let result: Result<(), DealError> = async {
        let current = admin_shops::get_with_session(&mut session, universe_id, shop.id).await?.ok_or(DealError::Refused("shop__not_found"))?;
        let entry = current.entry(item._id).ok_or(DealError::Refused("shop__not_sold"))?;
        let price_now = match side {
            Side::Buy => logic::buy_price(entry, item.value),
            Side::Sell => logic::sell_price(entry, item.value),
        };
        if price_now != unit_price {
            return Err(DealError::Refused("shop__price_changed"));
        }
        let limited = entry.stock.is_some();
        let character = HolderType::Character;
        match side {
            Side::Buy => {
                if limited && !admin_shops::take_stock(&mut session, universe_id, shop.id, item._id, quantity).await? {
                    return Err(DealError::Refused("shop__out_of_stock"));
                }
                if total > 0 && !Inventory::remove_item_from_holder_with_session(&mut session, universe_id, character_id, character.clone(), currency._id, total).await? {
                    return Err(DealError::Refused("shop__not_enough_money"));
                }
                Inventory::add_item_to_inventory_with_session(&mut session, universe_id, character_id, character, item._id, quantity).await?;
            }
            Side::Sell => {
                if !Inventory::remove_item_from_holder_with_session(&mut session, universe_id, character_id, character.clone(), item._id, quantity).await? {
                    return Err(DealError::Refused("shop__not_enough_items"));
                }
                if total > 0 {
                    Inventory::add_item_to_inventory_with_session(&mut session, universe_id, character_id, character, currency._id, total).await?;
                }
                if limited {
                    admin_shops::give_stock(&mut session, universe_id, shop.id, item._id, quantity).await?;
                }
            }
        }
        Ok(())
    }
    .await;
    match result {
        Ok(()) => Ok(commit(&mut session).await?),
        Err(e) => {
            let _ = session.abort_transaction().await;
            Err(e)
        }
    }
}

// ---------------------------------------------------------------------------
// Vues
// ---------------------------------------------------------------------------

/// Un objet en rayon, prix résolus.
#[derive(Debug, Clone)]
pub struct EntryView {
    pub item: Item,
    pub buy_price: u64,
    pub sell_price: u64,
    pub stock: Option<u64>,
}

/// Rayon d'un shop, par nom d'objet. Les objets supprimés n'y figurent pas.
pub fn entry_views(shop: &AdminShop, items: &HashMap<ObjectId, Item>) -> Vec<EntryView> {
    let mut views: Vec<EntryView> = shop
        .entries
        .iter()
        .filter_map(|e| {
            let item = items.get(&e.item_id)?;
            Some(EntryView {
                item: item.clone(),
                buy_price: logic::buy_price(e, item.value),
                sell_price: logic::sell_price(e, item.value),
                stock: e.stock,
            })
        })
        .collect();
    views.sort_by_key(|v| v.item.item_name.to_lowercase());
    views
}

/// Objets de l'univers, par identifiant.
pub async fn items_by_id(universe_id: ObjectId) -> Result<HashMap<ObjectId, Item>, Error> {
    Ok(get_items_by_universe(universe_id).await?.into_iter().map(|i| (i._id, i)).collect())
}

/// Shop désigné par une saisie (autocomplétion : identifiant ; sinon nom, sans casse) parmi
/// ceux d'un lieu.
pub fn resolve_shop<'a>(shops: &'a [AdminShop], input: &str) -> Option<&'a AdminShop> {
    let input = input.trim();
    ObjectId::parse_str(input)
        .ok()
        .and_then(|id| shops.iter().find(|s| s.id == id))
        .or_else(|| shops.iter().find(|s| s.name_key == admin_shops::name_key(input)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shop(name: &str) -> AdminShop {
        AdminShop { id: ObjectId::new(), universe_id: ObjectId::new(), category_id: 1, name: name.into(), name_key: admin_shops::name_key(name), created_by: 1, created_at: 0, entries: vec![] }
    }

    #[test]
    fn shops_are_found_by_id_or_name() {
        let shops = vec![shop("Forge"), shop("Herboriste")];
        assert_eq!(resolve_shop(&shops, &shops[1].id.to_hex()).unwrap().name, "Herboriste");
        assert_eq!(resolve_shop(&shops, " forge ").unwrap().name, "Forge");
        assert!(resolve_shop(&shops, "Taverne").is_none());
    }
}

#[cfg(test)]
mod integration {
    use super::*;
    use crate::database::characters::Character;
    use crate::database::db_client::get_db_client;
    use crate::database::db_namespace::*;
    use crate::database::travel::TravelGroup;
    use crate::database::universe::Universe;
    use crate::test_support::{block_on, random_id};
    use mongodb::bson::{doc, Document};

    struct World {
        universe_id: ObjectId,
        user: u64,
        character: ObjectId,
        place: u64,
        coin: ObjectId,
        bread: ObjectId,
    }

    async fn insert_item(universe_id: ObjectId, id: ObjectId, name: &str, value: i64) {
        get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<Document>(ITEM_COLLECTION_NAME)
            .insert_one(doc! {"_id": id, "universe_id": universe_id, "item_name": name, "item_usage": "None", "effects": [], "description": null,
                "secret_informations": null, "image": null, "wiki_post_id": null, "inventory_id": null, "inventory_size": 0_i64, "value": value})
            .await
            .unwrap();
    }

    async fn setup() -> World {
        admin_shops::ensure_indexes().await;
        let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
        let universe_id = ObjectId::new();
        Universe { weather_climate: None, year_days: None,
            universe_id, name: "Shop test".into(), creator_id: 1, global_time_modifier: 100, time_origin_timestamp: 0, creation_timestamp: 0, fog_enabled: false,
            theft_delay_secs: 0, theft_ping_victim: false, currency_item_id: None, travel_attempt_cooldown_secs: crate::database::universe::DEFAULT_TRAVEL_ATTEMPT_COOLDOWN_SECS,
        }
        .insert_universe()
        .await
        .unwrap();
        let (user, place, character) = (random_id(), random_id(), ObjectId::new());
        let c = Character { _id: character, user_id: user, universe_id, name: "Alice".into(), stats: vec![], description: None, image: None };
        db.collection::<Character>(CHARACTERS_COLLECTION_NAME).insert_one(&c).await.unwrap();
        TravelGroup { _id: ObjectId::new(), universe_id, actual_space_id: place, members: vec![user], ..Default::default() }.insert().await.unwrap();
        db.collection::<Document>(PLACES_COLLECTION_NAME)
            .insert_one(doc! {"_id": ObjectId::new(), "universe_id": universe_id, "server_id": "1", "category_id": place.to_string(), "role": "1", "name": "Port", "modifiers": []})
            .await
            .unwrap();
        let (coin, bread) = (ObjectId::new(), ObjectId::new());
        insert_item(universe_id, coin, "Ecu", 1).await;
        insert_item(universe_id, bread, "Pain", 4).await;
        Inventory::add_item_to_inventory(universe_id, character, HolderType::Character, coin, 20).await.unwrap();
        World { universe_id, user, character, place, coin, bread }
    }

    async fn cleanup(w: &World) {
        let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
        for name in [CHARACTERS_COLLECTION_NAME, TRAVELS_COLLECTION_NAME, ITEM_COLLECTION_NAME, INVENTORY_COLLECTION_NAME, PLACES_COLLECTION_NAME, ADMIN_SHOPS_COLLECTION_NAME, AUDIT_LOG_COLLECTION_NAME] {
            db.collection::<Document>(name).delete_many(doc! {"universe_id": w.universe_id}).await.unwrap();
        }
        db.collection::<Document>(UNIVERSES_COLLECTION_NAME).delete_one(doc! {"_id": w.universe_id}).await.unwrap();
    }

    /// Création (monnaie obligatoire), achat, rachat, stock limité, solde : la monnaie et les
    /// objets bougent exactement comme annoncé, et rien ne bouge en cas de refus.
    #[test]
    #[ignore = "integration test: needs a running MongoDB replica set (MONGODB_* env vars); run with --ignored"]
    fn buying_and_selling_move_money_and_items_exactly() {
        block_on(async {
            let w = setup().await;
            let result = async {
                let http = serenity::all::Http::new("");
                let u = w.universe_id;
                // Pas de monnaie : obligatoire au premier shop.
                let err = create_shop(&http, u, w.place, "Boulangerie", 1, None, "fr").await.unwrap_err();
                assert_eq!(err.to_string(), "shop__currency_required");
                let shop = create_shop(&http, u, w.place, "Boulangerie", 1, Some(CurrencyChoice::Existing(w.coin)), "fr").await.unwrap();
                assert_eq!(currency_of(u).await.unwrap().map(|c| c._id), Some(w.coin));
                assert_eq!(create_shop(&http, u, w.place, "boulangerie", 1, None, "fr").await.unwrap_err().to_string(), "shop__name_taken");

                // Rayon : la monnaie ne se vend pas ; pain à 4 (valeur), rachat à 3, stock 2.
                let coin_entry = ShopEntry { item_id: w.coin, buy_price: None, sell_price: None, stock: None };
                assert_eq!(set_entry(u, 1, shop.id, coin_entry).await.unwrap_err().to_string(), "shop__currency_not_sellable");
                let alerts = set_entry(u, 1, shop.id, ShopEntry { item_id: w.bread, buy_price: None, sell_price: Some(3), stock: Some(2) }).await.unwrap();
                assert!(alerts.is_empty());

                let money = |n| async move { held(u, w.character, w.coin).await.unwrap() == n };
                let deal = deal(u, w.user, shop.id, w.bread, 2, Some(4), Side::Buy).await.unwrap();
                assert_eq!((deal.total, deal.balance), (8, 12));
                assert_eq!(held(u, w.character, w.bread).await.unwrap(), 2);
                // Stock épuisé : refus, rien ne bouge.
                assert_eq!(super::deal(u, w.user, shop.id, w.bread, 1, None, Side::Buy).await.unwrap_err().to_string(), "shop__out_of_stock");
                assert!(money(12).await);
                // Prix annoncé périmé.
                assert_eq!(super::deal(u, w.user, shop.id, w.bread, 1, Some(9), Side::Sell).await.unwrap_err().to_string(), "shop__price_changed");
                // Rachat : le stock remonte, la monnaie est créée (shop illimité).
                let sold = super::deal(u, w.user, shop.id, w.bread, 1, Some(3), Side::Sell).await.unwrap();
                assert_eq!((sold.total, sold.balance), (3, 15));
                assert_eq!(admin_shops::get(u, shop.id).await.unwrap().unwrap().entry(w.bread).unwrap().stock, Some(1));
                assert_eq!(super::deal(u, w.user, shop.id, w.bread, 5, None, Side::Sell).await.unwrap_err().to_string(), "shop__not_enough_items");

                // Pas assez de monnaie : le stock n'est pas entamé.
                set_entry(u, 1, shop.id, ShopEntry { item_id: w.bread, buy_price: Some(100), sell_price: Some(3), stock: Some(1) }).await.unwrap();
                assert_eq!(super::deal(u, w.user, shop.id, w.bread, 1, None, Side::Buy).await.unwrap_err().to_string(), "shop__not_enough_money");
                assert_eq!(admin_shops::get(u, shop.id).await.unwrap().unwrap().entry(w.bread).unwrap().stock, Some(1));
                assert!(money(15).await);

                // Achat moins cher que la valeur : alerte d'enrichissement.
                let alerts = set_entry(u, 1, shop.id, ShopEntry { item_id: w.bread, buy_price: Some(2), sell_price: None, stock: None }).await.unwrap();
                assert_eq!(alerts.len(), 1);
                assert_eq!((alerts[0].buy_price, alerts[0].sell_price, alerts[0].sell_shop), (2, 4, None));

                // Ailleurs qu'au lieu du shop : refus.
                crate::database::db_client::get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<Document>(TRAVELS_COLLECTION_NAME)
                    .update_many(doc! {"universe_id": u}, doc! {"$set": {"actual_space_id": 42_i64}}).await.unwrap();
                assert_eq!(super::deal(u, w.user, shop.id, w.bread, 1, None, Side::Buy).await.unwrap_err().to_string(), "shop__not_here");

                // La monnaie se change mais ne disparaît pas ; elle ne se supprime pas.
                let renamed = set_currency(&http, u, 1, CurrencyChoice::Existing(w.bread), "fr").await.unwrap();
                assert_eq!(renamed._id, w.bread);
                // Devenu la monnaie, l'objet quitte les étals (audit n°5, E4) ; remis de force, il ne se vend pas.
                assert!(admin_shops::get(u, shop.id).await.unwrap().unwrap().entry(w.bread).is_none());
                admin_shops::set_entry(u, shop.id, &ShopEntry { item_id: w.bread, buy_price: Some(1), sell_price: Some(2), stock: None }).await.unwrap();
                assert_eq!(super::deal(u, w.user, shop.id, w.bread, 1, None, Side::Sell).await.unwrap_err().to_string(), "shop__currency_not_sellable");
                assert!(crate::audit::wait_for(u, "shop.buy").await.len() == 1);
                assert!(crate::audit::wait_for(u, "shop.sell").await.len() == 1);
            }
            .await;
            cleanup(&w).await;
            result
        });
    }
}
