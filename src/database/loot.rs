use mongodb::bson::{doc, to_document, oid::ObjectId};
use mongodb::results::{DeleteResult, InsertOneResult, UpdateResult};
use serde::{Deserialize, Serialize};
use serde_with::{serde_as, DisplayFromStr};
use crate::database::db_client::get_db_client;
use crate::database::db_namespace::{LOOTS_COLLECTION_NAME, VERSEENGINE_DB_NAME};

#[serde_as]
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct PlayerLoot {
    #[serde(rename = "_id", skip_serializing_if = "Option::is_none")]
    pub _id: Option<ObjectId>,
    pub universe_id: ObjectId,
    #[serde_as(as = "DisplayFromStr")]
    pub user_id: u64,
    #[serde_as(as = "DisplayFromStr")]
    pub server_id: u64,
    /// Objets trouvés, avec leur quantité (avant : un nom par exemplaire, toujours lu).
    #[serde(deserialize_with = "read_items")]
    pub items: crate::loot::Haul,
    /// Identifiants de ces objets (nom au moment de la fouille, identifiant) : un objet renommé
    /// entre-temps est quand même livré (audit n°6, E5). Absent des fouilles plus anciennes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub item_ids: Vec<(String, ObjectId)>,
    pub start_timestamp: u64,
    pub end_timestamp: u64,
    pub is_finished: bool,
}

fn read_items<'de, D: serde::Deserializer<'de>>(d: D) -> Result<crate::loot::Haul, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Line {
        Copy(String),
        Counted(String, u64),
    }
    let lines = Vec::<Line>::deserialize(d)?.into_iter().map(|l| match l {
        Line::Copy(name) => (name, 1),
        Line::Counted(name, n) => (name, n),
    });
    Ok(crate::loot::service::count_items(lines).into_iter().collect())
}

impl PlayerLoot {
    #[allow(dead_code)]
    pub async fn insert(self) -> mongodb::error::Result<InsertOneResult> {
        let db_client = get_db_client().await;
        let db = db_client.database(VERSEENGINE_DB_NAME);
        db.collection(LOOTS_COLLECTION_NAME)
            .insert_one(self)
            .await
    }

    pub async fn remove(&self) -> Result<DeleteResult, mongodb::error::Error> {
        self.remove_with_optional_session(None).await
    }

    pub async fn remove_with_session(&self, session: &mut mongodb::ClientSession) -> Result<DeleteResult, mongodb::error::Error> {
        self.remove_with_optional_session(Some(session)).await
    }

    async fn remove_with_optional_session(&self, session: Option<&mut mongodb::ClientSession>) -> Result<DeleteResult, mongodb::error::Error> {
        let db_client = get_db_client().await;
        let db = db_client.database(VERSEENGINE_DB_NAME);
        // **Ce** farm : un farm suivant du même joueur a un autre départ ou une autre échéance.
        let filter = doc! {
            "user_id": self.user_id.to_string(),
            "universe_id": self.universe_id,
            "start_timestamp": self.start_timestamp as i64,
            "end_timestamp": self.end_timestamp as i64,
        };
        let collection = db.collection::<PlayerLoot>(LOOTS_COLLECTION_NAME);
        if let Some(s) = session {
            collection.delete_one(filter).session(s).await
        } else {
            collection.delete_one(filter).await
        }
    }

    /// Enregistre la fouille dans la transaction qui a tiré son butin.
    pub async fn upsert_with_session(&self, session: &mut mongodb::ClientSession) -> mongodb::error::Result<UpdateResult> {
        let mut doc = to_document(self)?;
        doc.remove("_id");
        get_db_client()
            .await
            .database(VERSEENGINE_DB_NAME)
            .collection::<PlayerLoot>(LOOTS_COLLECTION_NAME)
            .update_one(doc! {"user_id": self.user_id.to_string(), "universe_id": self.universe_id}, doc! {"$set": doc})
            .upsert(true)
            .session(session)
            .await
    }

    /// Tous les éléments en cours, tous univers confondus (relecture de la file au démarrage). Un
    /// document illisible est signalé et sauté : il ne bloque pas les autres univers.
    pub async fn get_all_active() -> mongodb::error::Result<Vec<PlayerLoot>> {
        use futures::TryStreamExt;
        let mut cursor = get_db_client()
            .await
            .database(VERSEENGINE_DB_NAME)
            .collection::<mongodb::bson::Document>(LOOTS_COLLECTION_NAME)
            .find(doc! { "is_finished": false })
            .await?;
        let mut out = Vec::new();
        while let Some(d) = cursor.try_next().await? {
            match mongodb::bson::from_document::<PlayerLoot>(d.clone()) {
                Ok(x) => out.push(x),
                Err(e) => eprintln!("[file] document illisible ignoré ({:?}) : {e}", d.get("_id")),
            }
        }
        Ok(out)
    }

    #[allow(dead_code)]
    pub async fn get_active_loots(universe_id: ObjectId) -> mongodb::error::Result<Vec<PlayerLoot>> {
        let db_client = get_db_client().await;
        let filter = doc! { "is_finished": false, "universe_id": universe_id };
        let mut cursor = db_client.database(VERSEENGINE_DB_NAME)
            .collection::<PlayerLoot>(LOOTS_COLLECTION_NAME)
            .find(filter)
            .await?;

        let mut loots = Vec::new();
        use futures::TryStreamExt;
        while let Some(l) = cursor.try_next().await? {
            loots.push(l);
        }
        Ok(loots)
    }

    pub async fn get_by_user_id(universe_id: ObjectId, user_id: u64) -> mongodb::error::Result<Option<PlayerLoot>> {
        let db_client = get_db_client().await;
        let filter = doc! {"user_id": user_id.to_string(), "universe_id": universe_id, "is_finished": false};
        db_client.database(VERSEENGINE_DB_NAME)
            .collection::<PlayerLoot>(LOOTS_COLLECTION_NAME)
            .find_one(filter)
            .await
    }
}
