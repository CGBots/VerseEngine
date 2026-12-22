//! Collections `item_actions` (réglage d'un objet utilisable sur quelqu'un, un document par
//! objet, `_id` = identifiant de l'objet) et `item_cooldowns` (fin de recharge d'un objet pour un
//! joueur). Voir `docs/activity/ITEM_ACTION_SPEC.md`.

use futures::TryStreamExt;
use mongodb::bson::doc;
use mongodb::bson::oid::ObjectId;
use mongodb::options::IndexOptions;
use mongodb::{ClientSession, Collection, IndexModel};
use serde::{Deserialize, Serialize};
use serde_with::{serde_as, DisplayFromStr};

use crate::database::db_client::get_db_client;
use crate::database::db_namespace::{ITEM_ACTIONS_COLLECTION_NAME, ITEM_COOLDOWNS_COLLECTION_NAME, VERSEENGINE_DB_NAME};
use crate::item::action::ItemAction;

#[serde_as]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ItemCooldown {
    pub universe_id: ObjectId,
    #[serde_as(as = "DisplayFromStr")]
    pub user_id: u64,
    pub item_id: ObjectId,
    /// Fin de la recharge (secondes Unix).
    pub until: u64,
}

async fn actions() -> Collection<ItemAction> {
    get_db_client().await.database(VERSEENGINE_DB_NAME).collection(ITEM_ACTIONS_COLLECTION_NAME)
}

async fn cooldowns() -> Collection<ItemCooldown> {
    get_db_client().await.database(VERSEENGINE_DB_NAME).collection(ITEM_COOLDOWNS_COLLECTION_NAME)
}

/// Index unique `(universe_id, user_id, item_id)` des recharges.
pub async fn ensure_indexes() {
    let index = IndexModel::builder()
        .keys(doc! {"universe_id": 1, "user_id": 1, "item_id": 1})
        .options(IndexOptions::builder().unique(true).name("one_cooldown_per_item".to_string()).build())
        .build();
    if let Err(e) = cooldowns().await.create_index(index).await {
        eprintln!("Could not create the unique index on `{ITEM_COOLDOWNS_COLLECTION_NAME}`: {e:?}");
    }
}

pub async fn get(item_id: ObjectId) -> mongodb::error::Result<Option<ItemAction>> {
    actions().await.find_one(doc! {"_id": item_id}).await
}

/// Réglages des objets d'un univers.
pub async fn of_universe(universe_id: ObjectId) -> mongodb::error::Result<Vec<ItemAction>> {
    actions().await.find(doc! {"universe_id": universe_id}).await?.try_collect().await
}

/// Enregistre le réglage d'un objet ; `None` le retire (l'objet ne s'utilise plus sur quelqu'un).
pub async fn set(universe_id: ObjectId, item_id: ObjectId, action: Option<&ItemAction>) -> mongodb::error::Result<()> {
    match action {
        Some(a) => {
            actions().await.replace_one(doc! {"_id": item_id, "universe_id": universe_id}, a).upsert(true).await?;
        }
        None => {
            actions().await.delete_one(doc! {"_id": item_id, "universe_id": universe_id}).await?;
            cooldowns().await.delete_many(doc! {"universe_id": universe_id, "item_id": item_id}).await?;
        }
    }
    Ok(())
}

/// Fin de recharge en cours d'un objet pour un joueur.
pub async fn cooldown_until(universe_id: ObjectId, user_id: u64, item_id: ObjectId) -> mongodb::error::Result<Option<u64>> {
    Ok(cooldowns().await.find_one(doc! {"universe_id": universe_id, "user_id": user_id.to_string(), "item_id": item_id}).await?.map(|c| c.until))
}

/// Recharges d'un joueur (toutes, même finies).
pub async fn cooldowns_of(universe_id: ObjectId, user_id: u64) -> mongodb::error::Result<Vec<ItemCooldown>> {
    cooldowns().await.find(doc! {"universe_id": universe_id, "user_id": user_id.to_string()}).await?.try_collect().await
}

/// Comme [`cooldown_until`], dans une transaction : deux usages simultanés écrivent la même recharge,
/// un seul aboutit.
pub async fn cooldown_until_with_session(session: &mut ClientSession, universe_id: ObjectId, user_id: u64, item_id: ObjectId) -> mongodb::error::Result<Option<u64>> {
    Ok(cooldowns().await.find_one(doc! {"universe_id": universe_id, "user_id": user_id.to_string(), "item_id": item_id}).session(session).await?.map(|c| c.until))
}

pub async fn set_cooldown_with_session(session: &mut ClientSession, universe_id: ObjectId, user_id: u64, item_id: ObjectId, until: u64) -> mongodb::error::Result<()> {
    cooldowns()
        .await
        .update_one(doc! {"universe_id": universe_id, "user_id": user_id.to_string(), "item_id": item_id}, doc! {"$set": {"until": until as i64}})
        .upsert(true)
        .session(session)
        .await?;
    Ok(())
}

