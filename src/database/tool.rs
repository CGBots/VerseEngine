use mongodb::bson::doc;
use mongodb::bson::oid::ObjectId;
use mongodb::results::InsertOneResult;
use serde::{Deserialize, Serialize};
use crate::database::db_client::get_db_client;
use crate::database::db_namespace::{AREAS_COLLECTION_NAME, PLACED_ITEMS_COLLECTION_NAME, VERSEENGINE_DB_NAME};
use futures::TryStreamExt;

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Tool{
    #[serde(rename = "_id", skip_serializing_if = "Option::is_none")]
    pub _id: Option<ObjectId>,
    pub universe_id: ObjectId,
    pub server_id: u64,
    pub owner_id: Option<ObjectId>,
    pub category_id: u64,
    pub channel_id: u64,
    pub area_id: Option<ObjectId>,
    pub original_item: ObjectId,
    pub name: String,
    pub chained: Option<ObjectId>,
    pub inventory_id: Option<ObjectId>,
    pub inventory_size: u64,
    /// Contenant protégé du vol par un admin (`docs/activity/THEFT_SPEC.md`). Absent des objets
    /// posés avant : non protégé.
    #[serde(default)]
    pub protected: bool,
}

impl Tool {
    #[cfg(test)] // seulement utilisé par les tests
    pub async fn save(self) -> mongodb::error::Result<InsertOneResult> {
        let db_client = get_db_client().await;
        db_client
            .database(VERSEENGINE_DB_NAME)
            .collection::<Tool>(PLACED_ITEMS_COLLECTION_NAME)
            .insert_one(self)
            .await
    }

    pub async fn save_with_session(self, session: &mut mongodb::ClientSession) -> mongodb::error::Result<InsertOneResult> {
        let db_client = get_db_client().await;
        db_client
            .database(VERSEENGINE_DB_NAME)
            .collection::<Tool>(PLACED_ITEMS_COLLECTION_NAME)
            .insert_one(self)
            .session(&mut *session)
            .await
    }

    pub async fn get_by_channel_id(universe_id: ObjectId, channel_id: u64) -> mongodb::error::Result<Vec<Tool>> {
        let db_client = get_db_client().await;
        let collection = db_client
            .database(VERSEENGINE_DB_NAME)
            .collection::<mongodb::bson::Document>(PLACED_ITEMS_COLLECTION_NAME);

        let pipeline = vec![
            doc! {
                "$match": {
                    "universe_id": universe_id,
                    "channel_id": channel_id as i64,
                }
            },
            doc! {
                "$lookup": {
                    "from": AREAS_COLLECTION_NAME,
                    "let": { "tool_channel": { "$toString": "$channel_id" }, "tool_universe": "$universe_id" },
                    "pipeline": [
                        {
                            "$match": {
                                "$expr": {
                                    "$and": [
                                        { "$eq": ["$channel_id", "$$tool_channel"] },
                                        { "$eq": ["$universe_id", "$$tool_universe"] }
                                    ]
                                }
                            }
                        }
                    ],
                    "as": "area"
                }
            }
        ];

        let mut cursor = collection.aggregate(pipeline).await?;
        let mut results = Vec::new();
        while let Some(doc) = cursor.try_next().await? {
            let tool: Tool = mongodb::bson::from_document(doc)?;
            results.push(tool);
        }
        Ok(results)
    }

    /// Outils posés dans un lieu, tous salons de sa catégorie confondus (activité : le joueur
    /// n'est dans aucun salon précis).
    pub async fn get_by_category_id(universe_id: ObjectId, category_id: u64) -> mongodb::error::Result<Vec<Tool>> {
        let db_client = get_db_client().await;
        db_client
            .database(VERSEENGINE_DB_NAME)
            .collection::<Tool>(PLACED_ITEMS_COLLECTION_NAME)
            .find(doc! { "universe_id": universe_id, "category_id": category_id as i64 })
            .await?
            .try_collect()
            .await
    }

    /// Contenants (objets posés avec un inventaire) de l'univers.
    pub async fn get_containers(universe_id: ObjectId) -> mongodb::error::Result<Vec<Tool>> {
        get_db_client()
            .await
            .database(VERSEENGINE_DB_NAME)
            .collection::<Tool>(PLACED_ITEMS_COLLECTION_NAME)
            .find(doc! { "universe_id": universe_id, "inventory_id": { "$ne": null } })
            .await?
            .try_collect()
            .await
    }

    /// Protège (ou non) un contenant du vol. Renvoie faux si l'objet n'existe pas dans l'univers.
    pub async fn set_protected(universe_id: ObjectId, tool_id: ObjectId, protected: bool) -> mongodb::error::Result<bool> {
        let res = get_db_client()
            .await
            .database(VERSEENGINE_DB_NAME)
            .collection::<Tool>(PLACED_ITEMS_COLLECTION_NAME)
            .update_one(doc! { "_id": tool_id, "universe_id": universe_id }, doc! { "$set": { "protected": protected } })
            .await?;
        Ok(res.matched_count > 0)
    }

    /// Objet posé de l'univers (jamais par son seul identifiant : un identifiant affiché ou
    /// recopié ne doit pas ouvrir l'objet d'un autre univers).
    pub async fn get_by_id(universe_id: ObjectId, tool_id: ObjectId) -> mongodb::error::Result<Option<Tool>> {
        get_db_client()
            .await
            .database(VERSEENGINE_DB_NAME)
            .collection::<Tool>(PLACED_ITEMS_COLLECTION_NAME)
            .find_one(doc! { "_id": tool_id, "universe_id": universe_id })
            .await
    }

    /// Contenant relu dans une transaction **qui va en changer le contenu**. Le document est écrit :
    /// deux changements simultanés (dépôt, prise, reprise, protection) entrent en conflit au lieu de
    /// s'ignorer (audit n°5, E6 et E7).
    pub async fn claim_with_session(session: &mut mongodb::ClientSession, universe_id: ObjectId, tool_id: ObjectId) -> mongodb::error::Result<Option<Tool>> {
        get_db_client()
            .await
            .database(VERSEENGINE_DB_NAME)
            .collection::<Tool>(PLACED_ITEMS_COLLECTION_NAME)
            .find_one_and_update(doc! { "_id": tool_id, "universe_id": universe_id }, doc! { "$inc": { "changes": 1 } })
            .session(&mut *session)
            .await
    }
}
