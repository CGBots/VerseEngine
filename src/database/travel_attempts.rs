//! Collection `travel_attempts` : fin du délai d'un joueur après une tentative de voyage sans
//! chemin (recherche de routes secrètes, voir `travel::service::start`).

use mongodb::bson::doc;
use mongodb::bson::oid::ObjectId;
use mongodb::options::IndexOptions;
use mongodb::{Collection, IndexModel};

use crate::database::db_client::get_db_client;
use crate::database::db_namespace::{TRAVEL_ATTEMPTS_COLLECTION_NAME, VERSEENGINE_DB_NAME};

async fn collection() -> Collection<mongodb::bson::Document> {
    get_db_client().await.database(VERSEENGINE_DB_NAME).collection(TRAVEL_ATTEMPTS_COLLECTION_NAME)
}

/// Un document par joueur et par univers.
pub async fn ensure_indexes() {
    let model = IndexModel::builder()
        .keys(doc! {"universe_id": 1, "user_id": 1})
        .options(IndexOptions::builder().unique(true).build())
        .build();
    if let Err(e) = collection().await.create_index(model).await {
        eprintln!("Could not create the unique index on `{TRAVEL_ATTEMPTS_COLLECTION_NAME}`: {e:?}");
    }
}

/// Fin (secondes UNIX) du délai du joueur, s'il en a un (même passé).
pub async fn cooldown_until(universe_id: ObjectId, user_id: u64) -> mongodb::error::Result<Option<u64>> {
    let found = collection().await.find_one(doc! {"universe_id": universe_id, "user_id": user_id.to_string()}).await?;
    Ok(found.and_then(|d| d.get_i64("until").ok()).map(|u| u.max(0) as u64))
}

/// Enregistre la fin du délai du joueur.
pub async fn set_cooldown(universe_id: ObjectId, user_id: u64, until: u64) -> mongodb::error::Result<()> {
    collection()
        .await
        .update_one(doc! {"universe_id": universe_id, "user_id": user_id.to_string()}, doc! {"$set": {"until": until as i64}})
        .upsert(true)
        .await
        .map(|_| ())
}
