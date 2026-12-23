use mongodb::bson::{doc, to_document, oid::ObjectId};
use mongodb::results::{DeleteResult, InsertOneResult, UpdateResult};
use serde::{Deserialize, Serialize};
use serde_with::{serde_as, DisplayFromStr};
use crate::database::db_client::get_db_client;
use crate::database::db_namespace::{CRAFTS_COLLECTION_NAME, VERSEENGINE_DB_NAME};

#[serde_as]
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct PlayerCraft {
    #[serde(rename = "_id")]
    pub _id: ObjectId,
    pub universe_id: ObjectId,
    #[serde_as(as = "DisplayFromStr")]
    pub user_id: u64,
    #[serde_as(as = "DisplayFromStr")]
    pub server_id: u64,
    pub recipe_id: ObjectId,
    pub start_timestamp: u64,
    pub end_timestamp: u64,
    pub is_finished: bool,
    /// Exemplaires fabriqués l'un après l'autre. Absent des crafts d'avant ce champ : 1.
    #[serde(default = "one")]
    pub quantity: u64,
    /// Durée d'un exemplaire (s). 0 pour les crafts d'avant ce champ : déduite de start/end.
    #[serde(default)]
    pub unit_delay: u64,
    /// Ingrédients consommés pour un exemplaire, copiés au départ : l'arrêt rend ce qui a été
    /// pris, même si la recette a changé depuis. `None` pour les crafts d'avant ce champ.
    #[serde(default)]
    pub ingredients: Option<Vec<(u64, ObjectId)>>,
}

fn one() -> u64 {
    1
}

impl PlayerCraft {
    #[allow(dead_code)]
    pub async fn insert(self) -> mongodb::error::Result<InsertOneResult> {
        let db_client = get_db_client().await;
        let db = db_client.database(VERSEENGINE_DB_NAME);
        db.collection(CRAFTS_COLLECTION_NAME)
            .insert_one(self)
            .await
    }

    /// Filtre de **ce** craft : un craft suivant du même joueur (même univers) a un autre départ,
    /// une autre échéance ou une autre recette. L'`_id` en mémoire ne sert pas : `upsert` le
    /// retire, celui de la base peut être différent.
    fn own_filter(&self) -> mongodb::bson::Document {
        // Crafts d'avant le champ `quantity` : absent, lu comme 1.
        let quantity = if self.quantity == 1 { mongodb::bson::Bson::from(doc! {"$in": [1_i64, mongodb::bson::Bson::Null]}) } else { mongodb::bson::Bson::Int64(self.quantity as i64) };
        doc! {
            "user_id": self.user_id.to_string(),
            "universe_id": self.universe_id,
            "recipe_id": self.recipe_id,
            "start_timestamp": self.start_timestamp as i64,
            "end_timestamp": self.end_timestamp as i64,
            "quantity": quantity,
        }
    }

    #[cfg(test)]
    pub async fn remove(&self) -> Result<DeleteResult, mongodb::error::Error> {
        get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<PlayerCraft>(CRAFTS_COLLECTION_NAME).delete_one(self.own_filter()).await
    }

    pub async fn remove_with_session(&self, session: &mut mongodb::ClientSession) -> Result<DeleteResult, mongodb::error::Error> {
        let db_client = get_db_client().await;
        let db = db_client.database(VERSEENGINE_DB_NAME);
        db.collection::<PlayerCraft>(CRAFTS_COLLECTION_NAME)
            .delete_one(self.own_filter())
            .session(session)
            .await
    }

    pub async fn upsert(&self) -> mongodb::error::Result<UpdateResult> {
        let mut doc = to_document(self)?;
        doc.remove("_id");
        let filter = doc! {"user_id": self.user_id.to_string(), "universe_id": self.universe_id};
        let update = doc! {"$set": doc};
        let options = mongodb::options::UpdateOptions::builder().upsert(true).build();

        let db_client = get_db_client().await;
        let db = db_client.database(VERSEENGINE_DB_NAME);
        db.collection::<PlayerCraft>(CRAFTS_COLLECTION_NAME)
            .update_one(filter, update)
            .with_options(options)
            .await
    }

    pub async fn upsert_with_session(&self, session: &mut mongodb::ClientSession) -> mongodb::error::Result<UpdateResult> {
        let mut doc = to_document(self)?;
        doc.remove("_id");
        let filter = doc! {"user_id": self.user_id.to_string(), "universe_id": self.universe_id};
        let update = doc! {"$set": doc};
        let options = mongodb::options::UpdateOptions::builder().upsert(true).build();

        let db_client = get_db_client().await;
        let db = db_client.database(VERSEENGINE_DB_NAME);
        db.collection::<PlayerCraft>(CRAFTS_COLLECTION_NAME)
            .update_one(filter, update)
            .with_options(options)
            .session(session)
            .await
    }

    /// Tous les éléments en cours, tous univers confondus (relecture de la file au démarrage). Un
    /// document illisible est signalé et sauté : il ne bloque pas les autres univers.
    pub async fn get_all_active() -> mongodb::error::Result<Vec<PlayerCraft>> {
        use futures::TryStreamExt;
        let mut cursor = get_db_client()
            .await
            .database(VERSEENGINE_DB_NAME)
            .collection::<mongodb::bson::Document>(CRAFTS_COLLECTION_NAME)
            .find(doc! { "is_finished": false })
            .await?;
        let mut out = Vec::new();
        while let Some(d) = cursor.try_next().await? {
            match mongodb::bson::from_document::<PlayerCraft>(d.clone()) {
                Ok(x) => out.push(x),
                Err(e) => eprintln!("[file] document illisible ignoré ({:?}) : {e}", d.get("_id")),
            }
        }
        Ok(out)
    }

    #[allow(dead_code)]
    pub async fn get_active_crafts(universe_id: ObjectId) -> mongodb::error::Result<Vec<PlayerCraft>> {
        let db_client = get_db_client().await;
        let filter = doc! { "is_finished": false, "universe_id": universe_id };
        let mut cursor = db_client.database(VERSEENGINE_DB_NAME)
            .collection::<PlayerCraft>(CRAFTS_COLLECTION_NAME)
            .find(filter)
            .await?;

        let mut crafts = Vec::new();
        use futures::TryStreamExt;
        while let Some(c) = cursor.try_next().await? {
            crafts.push(c);
        }
        Ok(crafts)
    }

    pub async fn get_by_user_id(universe_id: ObjectId, user_id: u64) -> mongodb::error::Result<Option<PlayerCraft>> {
        let db_client = get_db_client().await;
        let filter = doc! {"user_id": user_id.to_string(), "universe_id": universe_id, "is_finished": false};
        db_client.database(VERSEENGINE_DB_NAME)
            .collection::<PlayerCraft>(CRAFTS_COLLECTION_NAME)
            .find_one(filter)
            .await
    }

}
