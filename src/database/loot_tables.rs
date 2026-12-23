use std::collections::HashMap;
use chrono::{DateTime, Utc};
use mongodb::bson::doc;
use mongodb::bson::oid::ObjectId;
use mongodb::results::UpdateResult;
use serde::{Deserialize, Serialize};
use serde_with::{serde_as, DisplayFromStr};
use crate::database::db_client::get_db_client;
use crate::database::db_namespace::{LOOT_TABLES_COLLECTION_NAME, VERSEENGINE_DB_NAME};

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct LootTableItem {
    pub name: String,
    pub probability: f64,
    pub min: u32,
    pub max: u32,
    pub stock: Option<u32>,
    pub secret: bool,
}

impl LootTableItem {
    pub fn is_out_of_stock(&self) -> bool {
        self.stock.map_or(false, |s| s == 0)
    }

    pub fn decrement_stock(&mut self) -> bool {
        if let Some(stock) = self.stock.as_mut() {
            if *stock > 0 {
                *stock -= 1;
                return true;
            }
        }
        false
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct LootTableSet {
    pub name: String,
    pub probability: f64,
    pub min: u32,
    pub max: u32,
    pub stock: Option<u32>,
    pub items: Vec<LootTableItem>,
    pub secret: bool,
}

impl LootTableSet {
    pub fn is_out_of_stock(&self) -> bool {
        self.stock.map_or(false, |s| s == 0)
    }

    pub fn decrement_stock(&mut self) -> bool {
        if let Some(stock) = self.stock.as_mut() {
            if *stock > 0 {
                *stock -= 1;
                return true;
            }
        }
        false
    }
}

/// Sans étiquette : la forme décide. **L'ensemble d'abord** : un ensemble a tous les champs d'un
/// objet (plus `items`), il serait donc lu comme un objet (et perdrait ses objets) si l'objet
/// était essayé en premier.
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(untagged)]
pub enum LootTableEntry {
    Set(LootTableSet),
    Item(LootTableItem),
}

impl LootTableEntry {
    pub fn is_out_of_stock(&self) -> bool {
        match self {
            LootTableEntry::Item(i) => i.is_out_of_stock(),
            LootTableEntry::Set(s) => s.is_out_of_stock(),
        }
    }
}

#[serde_as]
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct LootTable {
    #[serde(rename = "_id", skip_serializing_if = "Option::is_none")]
    pub _id: Option<ObjectId>,
    pub universe_id: ObjectId,
    #[serde_as(as = "DisplayFromStr")]
    pub channel_id: u64,
    pub entries: Vec<LootTableEntry>,
    pub raw_text: String,
    pub rate_limit: Option<u64>,
    pub delay: Option<u64>,
    pub last_loot: Option<HashMap<String, DateTime<Utc>>>,
}

impl LootTable {
    pub async fn save_or_update(&self) -> mongodb::error::Result<UpdateResult> {
        self.save_or_update_with_optional_session(None).await
    }

    async fn save_or_update_with_optional_session(&self, session: Option<&mut mongodb::ClientSession>) -> mongodb::error::Result<UpdateResult> {
        let db_client = get_db_client().await;
        let filter = doc! {
            "universe_id": self.universe_id,
            "channel_id": self.channel_id.to_string()
        };
        
        let mut doc = mongodb::bson::to_document(self).unwrap();
        doc.remove("_id");
        // Les dernières fouilles ne sont écrites qu'à la création : une table réenregistrée par
        // un admin n'efface pas une fouille faite entre sa lecture et son écriture.
        let last_loot = doc.remove("last_loot").unwrap_or(mongodb::bson::Bson::Null);

        let options = mongodb::options::UpdateOptions::builder().upsert(true).build();
        let collection = db_client
            .database(VERSEENGINE_DB_NAME)
            .collection::<LootTable>(LOOT_TABLES_COLLECTION_NAME);

        if let Some(s) = session {
            collection.update_one(filter, doc! { "$set": doc, "$setOnInsert": { "last_loot": last_loot } })
                .with_options(options)
                .session(s)
                .await
        } else {
            collection.update_one(filter, doc! { "$set": doc, "$setOnInsert": { "last_loot": last_loot } })
                .with_options(options)
                .await
        }
    }

    /// Après un tirage : réécrit seulement les stocks et les dernières fouilles, dans la
    /// transaction où la table a été lue.
    pub async fn save_roll_with_session(&self, session: &mut mongodb::ClientSession) -> mongodb::error::Result<UpdateResult> {
        let set = doc! {
            "entries": mongodb::bson::to_bson(&self.entries)?,
            "last_loot": mongodb::bson::to_bson(&self.last_loot)?,
        };
        get_db_client()
            .await
            .database(VERSEENGINE_DB_NAME)
            .collection::<LootTable>(LOOT_TABLES_COLLECTION_NAME)
            .update_one(doc! { "universe_id": self.universe_id, "channel_id": self.channel_id.to_string() }, doc! { "$set": set })
            .session(session)
            .await
    }

    pub async fn delete(&self) -> mongodb::error::Result<mongodb::results::DeleteResult> {
        self.delete_with_optional_session(None).await
    }

    pub async fn delete_with_session(&self, session: &mut mongodb::ClientSession) -> mongodb::error::Result<mongodb::results::DeleteResult> {
        self.delete_with_optional_session(Some(session)).await
    }

    async fn delete_with_optional_session(&self, session: Option<&mut mongodb::ClientSession>) -> mongodb::error::Result<mongodb::results::DeleteResult> {
        let db_client = get_db_client().await;
        let filter = doc! {
            "universe_id": self.universe_id,
            "channel_id": self.channel_id.to_string()
        };

        let collection = db_client
            .database(VERSEENGINE_DB_NAME)
            .collection::<LootTable>(LOOT_TABLES_COLLECTION_NAME);

        if let Some(s) = session {
            collection.delete_one(filter)
                .session(s)
                .await
        } else {
            collection.delete_one(filter)
                .await
        }
    }

    pub async fn remove_item_from_all_tables_with_session(universe_id: ObjectId, item_name: &str, session: &mut mongodb::ClientSession) -> mongodb::error::Result<UpdateResult> {
        Self::remove_item_from_all_tables_with_optional_session(universe_id, item_name, Some(session)).await
    }

    pub async fn remove_item_from_all_tables_with_optional_session(universe_id: ObjectId, item_name: &str, session: Option<&mut mongodb::ClientSession>) -> mongodb::error::Result<UpdateResult> {
        let db_client = get_db_client().await;
        let filter = doc! { "universe_id": universe_id };
        let coll = db_client
            .database(VERSEENGINE_DB_NAME)
            .collection::<LootTable>(LOOT_TABLES_COLLECTION_NAME);

        let pull1 = doc! { "$pull": { "entries": { "name": item_name } } };
        let pull2 = doc! { "$pull": { "entries.$[].items": { "name": item_name } } };

        match session {
            Some(s) => {
                coll.update_many(filter.clone(), pull1).session(&mut *s).await?;
                coll.update_many(filter, pull2).session(s).await
            },
            None => {
                coll.update_many(filter.clone(), pull1).await?;
                coll.update_many(filter, pull2).await
            }
        }
    }
}

/// Réunit les tables en double d'un même lieu (deux premiers lâchers simultanés, audit n°5, E9) :
/// toutes les entrées passent dans une seule, avec les dernières fouilles.
pub async fn merge_duplicates() -> mongodb::error::Result<()> {
    use futures::TryStreamExt;
    let client = get_db_client().await;
    let coll = client.database(VERSEENGINE_DB_NAME).collection::<LootTable>(LOOT_TABLES_COLLECTION_NAME);
    let pipeline = [
        doc! {"$group": {"_id": {"universe_id": "$universe_id", "channel_id": "$channel_id"}, "n": {"$sum": 1}}},
        doc! {"$match": {"n": {"$gt": 1}}},
    ];
    let twice: Vec<mongodb::bson::Document> = coll.aggregate(pipeline).await?.try_collect().await?;
    for key in twice.iter().filter_map(|d| d.get_document("_id").ok()) {
        let mut tables: Vec<LootTable> = coll.find(key.clone()).sort(doc! {"_id": 1}).await?.try_collect().await?;
        if tables.len() < 2 {
            continue;
        }
        let mut kept = tables.remove(0);
        for t in tables {
            kept.entries.extend(t.entries);
            kept.rate_limit = kept.rate_limit.or(t.rate_limit);
            kept.delay = kept.delay.or(t.delay);
            for (character, at) in t.last_loot.unwrap_or_default() {
                let last = kept.last_loot.get_or_insert_default().entry(character).or_insert(at);
                *last = (*last).max(at);
            }
        }
        kept.raw_text = crate::loot_table::service::to_raw_text(&kept.entries);
        let mut session = client.start_session().await?;
        session.start_transaction().await?;
        let mut others = key.clone();
        others.insert("_id", doc! {"$ne": kept._id});
        coll.delete_many(others).session(&mut session).await?;
        coll.replace_one(doc! {"_id": kept._id}, &kept).session(&mut session).await?;
        crate::trade::service::commit(&mut session).await?;
    }
    Ok(())
}

/// Renomme un objet dans une table : relue, modifiée, puis écrite seulement si ses entrées sont
/// encore celles lues (une fouille simultanée a pu baisser un stock) ; sinon on recommence.
pub async fn rename_in_table(universe_id: ObjectId, channel_id: u64, from: &str, to: &str) -> mongodb::error::Result<()> {
    let coll = get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<LootTable>(LOOT_TABLES_COLLECTION_NAME);
    for _ in 0..5 {
        let Some(mut table) = get_loot_table_by_channel_id(universe_id, channel_id).await? else { return Ok(()) };
        let before = mongodb::bson::to_bson(&table.entries)?;
        if !rename_in_entries(&mut table.entries, from, to) {
            return Ok(());
        }
        let raw_text = crate::loot_table::service::to_raw_text(&table.entries);
        let filter = doc! {"universe_id": universe_id, "channel_id": channel_id.to_string(), "entries": before};
        let set = doc! {"entries": mongodb::bson::to_bson(&table.entries)?, "raw_text": raw_text};
        if coll.update_one(filter, doc! {"$set": set}).await?.matched_count == 1 {
            return Ok(());
        }
    }
    Ok(())
}

/// Toutes les tables de l'univers (renommage d'un objet).
pub async fn get_by_universe(universe_id: ObjectId) -> mongodb::error::Result<Vec<LootTable>> {
    use futures::TryStreamExt;
    get_db_client().await
        .database(VERSEENGINE_DB_NAME)
        .collection::<LootTable>(LOOT_TABLES_COLLECTION_NAME)
        .find(doc! {"universe_id": universe_id})
        .await?
        .try_collect()
        .await
}

/// Renomme l'objet `from` en `to` dans des entrées de table (les ensembles gardent leur nom).
/// Vrai si une entrée a changé.
pub fn rename_in_entries(entries: &mut [LootTableEntry], from: &str, to: &str) -> bool {
    let mut changed = false;
    let mut rename = |i: &mut LootTableItem| {
        if i.name == from {
            i.name = to.to_string();
            changed = true;
        }
    };
    for e in entries.iter_mut() {
        match e {
            LootTableEntry::Item(i) => rename(i),
            LootTableEntry::Set(s) => s.items.iter_mut().for_each(&mut rename),
        }
    }
    changed
}

/// Même chose dans une transaction (fouille : la table est relue, tirée et réécrite dans la même
/// transaction, un tirage concurrent entre en conflit d'écriture et recommence).
pub async fn get_loot_table_by_channel_id_with_session(session: &mut mongodb::ClientSession, universe_id: ObjectId, channel_id: u64) -> mongodb::error::Result<Option<LootTable>> {
    get_db_client()
        .await
        .database(VERSEENGINE_DB_NAME)
        .collection::<LootTable>(LOOT_TABLES_COLLECTION_NAME)
        .find_one(doc! { "universe_id": universe_id, "channel_id": channel_id.to_string() })
        .session(session)
        .await
}

pub async fn get_loot_table_by_channel_id(universe_id: ObjectId, channel_id: u64) -> mongodb::error::Result<Option<LootTable>> {
    let db_client = get_db_client().await;
    let filter = doc! {
        "universe_id": universe_id,
        "channel_id": channel_id.to_string()
    };
    db_client
        .database(VERSEENGINE_DB_NAME)
        .collection::<LootTable>(LOOT_TABLES_COLLECTION_NAME)
        .find_one(filter)
        .await
}
