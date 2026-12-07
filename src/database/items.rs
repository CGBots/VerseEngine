use mongodb::bson::doc;
use mongodb::bson::oid::ObjectId;
use mongodb::results::InsertOneResult;
use serde::{Deserialize, Serialize};
use serde_with::serde_as;
use crate::database::db_client::get_db_client;
use crate::database::db_namespace::{ITEM_COLLECTION_NAME, VERSEENGINE_DB_NAME};
use crate::database::modifiers::Modifier;
use crate::item::ItemUsage;

#[serde_as]
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Item {
    pub _id: ObjectId,
    pub universe_id: ObjectId,
    pub item_name: String,
    pub item_usage: ItemUsage,
    pub effects: Vec<Modifier>,
    pub description: Option<String>,
    pub secret_informations: Option<String>, //Only displayed when player got the item and look the item sheet
    pub image: Option<String>,
    pub wiki_post_id: Option<ObjectId>,
    pub inventory_id: Option<ObjectId>,
    pub inventory_size: u64,
    /// Valeur de l'objet en monnaie de l'univers (`docs/activity/SHOP_SPEC.md`) : prix par
    /// défaut dans les adminshops. Absente des objets antérieurs : 0.
    #[serde(default)]
    pub value: u64,
}

pub async fn get_item_by_name(universe_id: ObjectId, item_name: &str) -> mongodb::error::Result<Option<Item>> {
    let db_client = get_db_client().await;
    let filter = doc! {"universe_id": universe_id, "item_name": item_name};
    db_client
        .database(VERSEENGINE_DB_NAME)
        .collection::<Item>(ITEM_COLLECTION_NAME)
        .find_one(filter)
        .await
}

pub async fn get_item_by_id(item_id: ObjectId) -> mongodb::error::Result<Option<Item>> {
    let db_client = get_db_client().await;
    let filter = doc! {"_id": item_id};
    db_client
        .database(VERSEENGINE_DB_NAME)
        .collection::<Item>(ITEM_COLLECTION_NAME)
        .find_one(filter)
        .await
}

/// Tous les objets d'un univers (noms des ingrédients du livre de recettes, cartes d'inventaire).
pub async fn get_items_by_universe(universe_id: ObjectId) -> mongodb::error::Result<Vec<Item>> {
    use futures::TryStreamExt;
    let db_client = get_db_client().await;
    db_client
        .database(VERSEENGINE_DB_NAME)
        .collection::<Item>(ITEM_COLLECTION_NAME)
        .find(doc! {"universe_id": universe_id})
        .await?
        .try_collect()
        .await
}

impl Item {
    pub async fn save(self) -> mongodb::error::Result<InsertOneResult> {
        self.save_with_optional_session(None).await
    }

    pub async fn save_with_optional_session(self, session: Option<&mut mongodb::ClientSession>) -> mongodb::error::Result<InsertOneResult> {
        let db_client = get_db_client().await;
        let coll = db_client
            .database(VERSEENGINE_DB_NAME)
            .collection::<Item>(ITEM_COLLECTION_NAME);
        match session {
            Some(s) => coll.insert_one(self).session(s).await,
            None => coll.insert_one(self).await,
        }
    }

    #[cfg(test)] // seulement utilisé par les tests
    pub async fn delete(universe_id: ObjectId, item_name: &str) -> mongodb::error::Result<bool> {
        Self::delete_with_optional_session(universe_id, item_name, None).await
    }

    pub async fn delete_with_session(universe_id: ObjectId, item_name: &str, session: &mut mongodb::ClientSession) -> mongodb::error::Result<bool> {
        Self::delete_with_optional_session(universe_id, item_name, Some(session)).await
    }

    pub async fn delete_with_optional_session(universe_id: ObjectId, item_name: &str, session: Option<&mut mongodb::ClientSession>) -> mongodb::error::Result<bool> {
        let db_client = get_db_client().await;
        let filter = doc! {"universe_id": universe_id, "item_name": item_name};
        let coll = db_client
            .database(VERSEENGINE_DB_NAME)
            .collection::<Item>(ITEM_COLLECTION_NAME);
        let result = match session {
            Some(s) => coll.delete_one(filter).session(s).await?,
            None => coll.delete_one(filter).await?,
        };
        Ok(result.deleted_count > 0)
    }

    /// Remplace l'objet de même `_id` (éditeur d'objets de l'activité).
    pub async fn replace(self) -> mongodb::error::Result<mongodb::results::UpdateResult> {
        get_db_client().await
            .database(VERSEENGINE_DB_NAME)
            .collection::<Item>(ITEM_COLLECTION_NAME)
            .replace_one(doc! {"_id": self._id, "universe_id": self.universe_id}, &self)
            .await
    }
}
