//! Collection `admin_shops` : boutiques tenues par l'univers, placées dans un lieu
//! (`docs/activity/SHOP_SPEC.md`, logique dans `crate::shop`).
//!
//! Un shop porte son rayon (`entries`). Les prix absents suivent la valeur de l'objet ; un stock
//! absent est illimité. Le stock ne bouge que par des mises à jour **conditionnelles** (`$inc`
//! sous condition de quantité), dans la transaction de l'achat ou du rachat.

use futures::TryStreamExt;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, Document};
use mongodb::options::IndexOptions;
use mongodb::{ClientSession, Collection, IndexModel};
use serde::{Deserialize, Serialize};
use serde_with::{serde_as, DisplayFromStr};

use crate::database::db_client::get_db_client;
use crate::database::db_namespace::{ADMIN_SHOPS_COLLECTION_NAME, VERSEENGINE_DB_NAME};

/// Au plus tant d'objets en rayon dans un shop.
pub const MAX_ENTRIES: usize = 200;
/// Au plus tant de shops par lieu.
pub const MAX_SHOPS_PER_PLACE: usize = 20;

/// Un objet en rayon.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ShopEntry {
    pub item_id: ObjectId,
    /// Prix payé par le joueur pour acheter ; absent : valeur de l'objet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buy_price: Option<u64>,
    /// Prix payé au joueur pour un rachat ; absent : valeur de l'objet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sell_price: Option<u64>,
    /// Stock restant ; absent : illimité.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stock: Option<u64>,
}

#[serde_as]
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct AdminShop {
    #[serde(rename = "_id")]
    pub id: ObjectId,
    pub universe_id: ObjectId,
    /// Catégorie Discord du lieu.
    #[serde_as(as = "DisplayFromStr")]
    pub category_id: u64,
    pub name: String,
    /// Nom en minuscules : unicité dans le lieu, sans casse.
    pub name_key: String,
    #[serde_as(as = "DisplayFromStr")]
    pub created_by: u64,
    pub created_at: u64,
    #[serde(default)]
    pub entries: Vec<ShopEntry>,
}

impl AdminShop {
    pub fn entry(&self, item_id: ObjectId) -> Option<&ShopEntry> {
        self.entries.iter().find(|e| e.item_id == item_id)
    }
}

/// Clé d'unicité d'un nom de shop.
pub fn name_key(name: &str) -> String {
    name.trim().to_lowercase()
}

async fn collection() -> Collection<AdminShop> {
    get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<AdminShop>(ADMIN_SHOPS_COLLECTION_NAME)
}

fn by_id(universe_id: ObjectId, id: ObjectId) -> Document {
    doc! {"_id": id, "universe_id": universe_id}
}

/// Index : un nom par lieu (sans casse), recherche par lieu et par objet en rayon.
pub async fn ensure_indexes() {
    let coll = collection().await;
    let unique = IndexModel::builder()
        .keys(doc! {"universe_id": 1, "category_id": 1, "name_key": 1})
        .options(IndexOptions::builder().unique(true).name("one_shop_name_per_place".to_string()).build())
        .build();
    if let Err(e) = coll.create_index(unique).await {
        eprintln!("Could not create the unique index on `{ADMIN_SHOPS_COLLECTION_NAME}`: {e:?}");
    }
    if let Err(e) = coll.create_index(IndexModel::builder().keys(doc! {"universe_id": 1, "entries.item_id": 1}).build()).await {
        eprintln!("Could not create an index on `{ADMIN_SHOPS_COLLECTION_NAME}`: {e:?}");
    }
}

pub async fn insert(shop: &AdminShop) -> mongodb::error::Result<()> {
    collection().await.insert_one(shop).await.map(|_| ())
}

pub async fn get(universe_id: ObjectId, id: ObjectId) -> mongodb::error::Result<Option<AdminShop>> {
    collection().await.find_one(by_id(universe_id, id)).await
}

pub async fn get_with_session(session: &mut ClientSession, universe_id: ObjectId, id: ObjectId) -> mongodb::error::Result<Option<AdminShop>> {
    collection().await.find_one(by_id(universe_id, id)).session(session).await
}

/// Shops d'un lieu, par ordre de création.
pub async fn of_place(universe_id: ObjectId, category_id: u64) -> mongodb::error::Result<Vec<AdminShop>> {
    let mut shops: Vec<AdminShop> = collection().await.find(doc! {"universe_id": universe_id, "category_id": category_id.to_string()}).await?.try_collect().await?;
    shops.sort_by_key(|s| (s.created_at, s.id));
    Ok(shops)
}

/// Tous les shops de l'univers (alertes d'enrichissement, vue admin).
pub async fn of_universe(universe_id: ObjectId) -> mongodb::error::Result<Vec<AdminShop>> {
    let mut shops: Vec<AdminShop> = collection().await.find(doc! {"universe_id": universe_id}).await?.try_collect().await?;
    shops.sort_by_key(|s| (s.category_id, s.created_at, s.id));
    Ok(shops)
}

pub async fn count_in_place(universe_id: ObjectId, category_id: u64) -> mongodb::error::Result<u64> {
    collection().await.count_documents(doc! {"universe_id": universe_id, "category_id": category_id.to_string()}).await
}

pub async fn rename(universe_id: ObjectId, id: ObjectId, name: &str) -> mongodb::error::Result<bool> {
    let r = collection().await.update_one(by_id(universe_id, id), doc! {"$set": {"name": name, "name_key": name_key(name)}}).await?;
    Ok(r.matched_count > 0)
}

pub async fn delete(universe_id: ObjectId, id: ObjectId) -> mongodb::error::Result<bool> {
    Ok(collection().await.delete_one(by_id(universe_id, id)).await?.deleted_count > 0)
}

/// Met en rayon ou remplace un objet. `Ok(false)` : shop introuvable ou rayon plein.
pub async fn set_entry(universe_id: ObjectId, id: ObjectId, entry: &ShopEntry) -> mongodb::error::Result<bool> {
    let coll = collection().await;
    let bson = mongodb::bson::to_bson(entry).map_err(|e| mongodb::error::Error::custom(e.to_string()))?;
    let mut filter = by_id(universe_id, id);
    filter.insert("entries.item_id", entry.item_id);
    if coll.update_one(filter, doc! {"$set": {"entries.$": bson.clone()}}).await?.matched_count > 0 {
        return Ok(true);
    }
    let mut filter = by_id(universe_id, id);
    filter.insert("entries.item_id", doc! {"$ne": entry.item_id});
    filter.insert(format!("entries.{}", MAX_ENTRIES - 1), doc! {"$exists": false});
    Ok(coll.update_one(filter, doc! {"$push": {"entries": bson}}).await?.matched_count > 0)
}

/// Retire un objet du rayon. `Ok(false)` : il n'y était pas.
pub async fn remove_entry(universe_id: ObjectId, id: ObjectId, item_id: ObjectId) -> mongodb::error::Result<bool> {
    let mut filter = by_id(universe_id, id);
    filter.insert("entries.item_id", item_id);
    Ok(collection().await.update_one(filter, doc! {"$pull": {"entries": {"item_id": item_id}}}).await?.modified_count > 0)
}

/// Objet supprimé de l'univers : retiré de tous les rayons.
pub async fn remove_item_everywhere(universe_id: ObjectId, item_id: ObjectId) -> mongodb::error::Result<u64> {
    let r = collection().await.update_many(doc! {"universe_id": universe_id, "entries.item_id": item_id}, doc! {"$pull": {"entries": {"item_id": item_id}}}).await?;
    Ok(r.modified_count)
}

/// Retire `n` du stock **limité** d'un objet, s'il en reste assez. `Ok(false)` sinon.
pub async fn take_stock(session: &mut ClientSession, universe_id: ObjectId, id: ObjectId, item_id: ObjectId, n: u64) -> mongodb::error::Result<bool> {
    let mut filter = by_id(universe_id, id);
    filter.insert("entries", doc! {"$elemMatch": {"item_id": item_id, "stock": {"$gte": n as i64}}});
    let r = collection().await.update_one(filter, doc! {"$inc": {"entries.$.stock": -(n as i64)}}).session(session).await?;
    Ok(r.modified_count > 0)
}

/// Ajoute `n` au stock d'un objet, s'il est limité (sinon rien).
pub async fn give_stock(session: &mut ClientSession, universe_id: ObjectId, id: ObjectId, item_id: ObjectId, n: u64) -> mongodb::error::Result<()> {
    let mut filter = by_id(universe_id, id);
    filter.insert("entries", doc! {"$elemMatch": {"item_id": item_id, "stock": {"$exists": true, "$type": "number"}}});
    collection().await.update_one(filter, doc! {"$inc": {"entries.$.stock": n as i64}}).session(session).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unset_prices_and_stock_are_not_stored() {
        let e = ShopEntry { item_id: ObjectId::new(), buy_price: None, sell_price: Some(3), stock: None };
        let d = mongodb::bson::to_document(&e).unwrap();
        assert!(!d.contains_key("buy_price") && !d.contains_key("stock"));
        assert_eq!(d.get_i64("sell_price").ok().or(d.get_i32("sell_price").ok().map(i64::from)), Some(3));
        let back: ShopEntry = mongodb::bson::from_document(d).unwrap();
        assert_eq!(back, e);
    }

    #[test]
    fn names_are_unique_without_case() {
        assert_eq!(name_key("  Forge Naine "), "forge naine");
    }
}
