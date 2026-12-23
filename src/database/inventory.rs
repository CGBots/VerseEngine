use futures::TryStreamExt;
use mongodb::bson::doc;
use mongodb::bson::oid::ObjectId;
use mongodb::ClientSession;
use serde::{Deserialize, Serialize};
use crate::database::db_client::get_db_client;
use crate::database::db_namespace::{INVENTORY_COLLECTION_NAME, VERSEENGINE_DB_NAME};

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum HolderType{
    Character,
    Item
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Holder{
    pub holder_type: HolderType,
    pub holder_id: ObjectId
}

impl PartialEq<ObjectId> for Holder {
    fn eq(&self, other: &ObjectId) -> bool {
        self.holder_id == *other
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Inventory {
    #[serde(rename = "_id", skip_serializing_if = "Option::is_none")]
    pub _id: Option<ObjectId>,
    pub universe_id: ObjectId,
    pub holder: Holder,
    pub item_id: ObjectId,
    pub quantity: u64,
}

impl Inventory {
    pub async fn _add_item(universe_id: ObjectId, character_id: ObjectId, item_id: ObjectId, amount: u64) -> mongodb::error::Result<()> {
        let db_client = get_db_client().await;
        let collection = db_client
            .database(VERSEENGINE_DB_NAME)
            .collection::<Inventory>(INVENTORY_COLLECTION_NAME);

        let filter = doc! {
            "universe_id": universe_id,
            "holder.holder_id": character_id,
            "holder.holder_type": "Character",
            "item_id": item_id,
        };

        let update = doc! {
            "$inc": { "quantity": amount as i64 },
            "$setOnInsert": {
                "universe_id": universe_id,
                "holder.holder_id": character_id,
                "holder.holder_type": "Character",
                "item_id": item_id,
            }
        };

        let options = mongodb::options::UpdateOptions::builder().upsert(true).build();

        let _ = collection.update_one(filter, update).with_options(options).await?;

        Ok(())
    }

    pub async fn add_item_to_inventory_with_session(session: &mut ClientSession, universe_id: ObjectId, holder_id: ObjectId, holder_type: HolderType, item_id: ObjectId, amount: u64) -> mongodb::error::Result<ObjectId> {
        let db_client = get_db_client().await;
        let collection = db_client
            .database(VERSEENGINE_DB_NAME)
            .collection::<Inventory>(INVENTORY_COLLECTION_NAME);

        let filter = doc! {
            "universe_id": universe_id,
            "holder.holder_id": holder_id,
            "holder.holder_type": match holder_type {
                HolderType::Character => "Character",
                HolderType::Item => "Item",
            },
            "item_id": item_id,
        };

        let update = doc! {
            "$inc": { "quantity": amount as i64 },
            "$setOnInsert": {
                "universe_id": universe_id,
                "holder.holder_id": holder_id,
                "holder.holder_type": match holder_type {
                    HolderType::Character => "Character",
                    HolderType::Item => "Item",
                },
                "item_id": item_id,
            }
        };

        let options = mongodb::options::FindOneAndUpdateOptions::builder().upsert(true).build();

        let result = collection.find_one_and_update(filter, update).with_options(options).session(&mut *session).await?;

        if let Some(inv) = result {
            Ok(inv._id.unwrap())
        } else {
            let filter = doc! {
                "universe_id": universe_id,
                "holder.holder_id": holder_id,
                "holder.holder_type": match holder_type {
                    HolderType::Character => "Character",
                    HolderType::Item => "Item",
                },
                "item_id": item_id,
            };
            let inv = collection.find_one(filter).session(session).await?.unwrap();
            Ok(inv._id.unwrap())
        }
    }

    pub async fn remove_item_from_holder_with_session(session: &mut ClientSession, universe_id: ObjectId, holder_id: ObjectId, holder_type: HolderType, item_id: ObjectId, amount: u64) -> mongodb::error::Result<bool> {
        let db_client = get_db_client().await;
        let collection = db_client
            .database(VERSEENGINE_DB_NAME)
            .collection::<Inventory>(INVENTORY_COLLECTION_NAME);

        let filter = doc! {
            "universe_id": universe_id,
            "holder.holder_id": holder_id,
            "holder.holder_type": match holder_type {
                HolderType::Character => "Character",
                HolderType::Item => "Item",
            },
            "item_id": item_id,
            "quantity": { "$gte": amount as i64 }
        };

        let update = doc! {
            "$inc": { "quantity": -(amount as i64) }
        };

        let result = collection.update_one(filter, update).session(session).await?;
        Ok(result.modified_count > 0)
    }

    #[cfg(test)]
    pub async fn add_item_to_inventory(universe_id: ObjectId, holder_id: ObjectId, holder_type: HolderType, item_id: ObjectId, amount: u64) -> mongodb::error::Result<ObjectId> {
        let db_client = get_db_client().await;
        let collection = db_client
            .database(VERSEENGINE_DB_NAME)
            .collection::<Inventory>(INVENTORY_COLLECTION_NAME);

        let filter = doc! {
            "universe_id": universe_id,
            "holder.holder_id": holder_id,
            "holder.holder_type": match holder_type {
                HolderType::Character => "Character",
                HolderType::Item => "Item",
            },
            "item_id": item_id,
        };

        let update = doc! {
            "$inc": { "quantity": amount as i64 },
            "$setOnInsert": {
                "universe_id": universe_id,
                "holder.holder_id": holder_id,
                "holder.holder_type": match holder_type {
                    HolderType::Character => "Character",
                    HolderType::Item => "Item",
                },
                "item_id": item_id,
            }
        };

        let options = mongodb::options::FindOneAndUpdateOptions::builder().upsert(true).build();

        let result = collection.find_one_and_update(filter, update).with_options(options).await?;
        
        if let Some(inv) = result {
            Ok(inv._id.unwrap())
        } else {
            // If it was an upsert and didn't return the document, we might need to find it
            let filter = doc! {
                "universe_id": universe_id,
                "holder.holder_id": holder_id,
                "holder.holder_type": match holder_type {
                    HolderType::Character => "Character",
                    HolderType::Item => "Item",
                },
                "item_id": item_id,
            };
            let inv = collection.find_one(filter).await?.unwrap();
            Ok(inv._id.unwrap())
        }
    }

    pub async fn remove_item_with_session(session: &mut ClientSession, universe_id: ObjectId, inventory_id: ObjectId, amount: u64) -> mongodb::error::Result<bool> {
        let db_client = get_db_client().await;
        let collection = db_client
            .database(VERSEENGINE_DB_NAME)
            .collection::<Inventory>(INVENTORY_COLLECTION_NAME);

        let filter = doc! {
            "_id": inventory_id,
            "universe_id": universe_id,
            "quantity": { "$gte": amount as i64 }
        };

        let update = doc! {
            "$inc": { "quantity": -(amount as i64) }
        };

        let result = collection.update_one(filter, update).session(&mut *session).await?;
        Ok(result.modified_count > 0)
    }

    #[cfg(test)] // seulement utilisé par les tests
    pub async fn remove_item_from_holder(universe_id: ObjectId, holder_id: ObjectId, holder_type: HolderType, item_id: ObjectId, amount: u64) -> mongodb::error::Result<bool> {
        let db_client = get_db_client().await;
        let collection = db_client
            .database(VERSEENGINE_DB_NAME)
            .collection::<Inventory>(INVENTORY_COLLECTION_NAME);

        let filter = doc! {
            "universe_id": universe_id,
            "holder.holder_id": holder_id,
            "holder.holder_type": match holder_type {
                HolderType::Character => "Character",
                HolderType::Item => "Item",
            },
            "item_id": item_id,
            "quantity": { "$gte": amount as i64 }
        };

        let update = doc! {
            "$inc": { "quantity": -(amount as i64) }
        };

        let result = collection.update_one(filter, update).await?;
        Ok(result.modified_count > 0)
    }

    #[cfg(test)] // seulement utilisé par les tests
    pub async fn create_empty_inventory(universe_id: ObjectId, holder_type: HolderType, holder_id: ObjectId) -> mongodb::error::Result<ObjectId> {
        let db_client = get_db_client().await;
        let collection = db_client
            .database(VERSEENGINE_DB_NAME)
            .collection::<Inventory>(INVENTORY_COLLECTION_NAME);

        let inv = Inventory {
            _id: Some(ObjectId::new()),
            universe_id,
            holder: Holder {
                holder_type,
                holder_id,
            },
            item_id: ObjectId::from_bytes([0; 12]), // Dummy item_id
            quantity: 0,
        };
        
        let res = collection.insert_one(inv.clone()).await?;
        Ok(res.inserted_id.as_object_id().unwrap())
    }

    pub async fn create_empty_inventory_with_session(session: &mut ClientSession, universe_id: ObjectId, holder_type: HolderType, holder_id: ObjectId) -> mongodb::error::Result<ObjectId> {
        let db_client = get_db_client().await;
        let collection = db_client
            .database(VERSEENGINE_DB_NAME)
            .collection::<Inventory>(INVENTORY_COLLECTION_NAME);

        let inv = Inventory {
            _id: Some(ObjectId::new()),
            universe_id,
            holder: Holder {
                holder_type,
                holder_id,
            },
            item_id: ObjectId::from_bytes([0; 12]), // Dummy item_id
            quantity: 0,
        };
        
        let res = collection.insert_one(inv.clone()).session(&mut *session).await?;
        Ok(res.inserted_id.as_object_id().unwrap())
    }

    pub async fn get_by_character_id(universe_id: ObjectId, character_id: ObjectId) -> mongodb::error::Result<Vec<Inventory>> {
        let db_client = get_db_client().await;
        let collection = db_client
            .database(VERSEENGINE_DB_NAME)
            .collection::<Inventory>(INVENTORY_COLLECTION_NAME);

        let filter = doc! {
            "universe_id": universe_id,
            "holder.holder_id": character_id,
            "holder.holder_type": "Character",
            "quantity": { "$gt": 0 }
        };

        let cursor = collection.find(filter).await?;
        cursor.try_collect().await
    }

    pub async fn get_by_id(universe_id: ObjectId, id: ObjectId) -> mongodb::error::Result<Option<Inventory>> {
        let db_client = get_db_client().await;
        let collection = db_client
            .database(VERSEENGINE_DB_NAME)
            .collection::<Inventory>(INVENTORY_COLLECTION_NAME);

        let filter = doc! {
            "_id": id,
            "universe_id": universe_id,
            "quantity": { "$gt": 0 }
        };

        collection.find_one(filter).await
    }

    pub async fn get_by_holder_with_session(session: &mut ClientSession, universe_id: ObjectId, holder_id: ObjectId, holder_type: HolderType) -> mongodb::error::Result<Vec<Inventory>> {
        let db_client = get_db_client().await;
        let collection = db_client
            .database(VERSEENGINE_DB_NAME)
            .collection::<Inventory>(INVENTORY_COLLECTION_NAME);

        let filter = doc! {
            "universe_id": universe_id,
            "holder.holder_id": holder_id,
            "holder.holder_type": match holder_type {
                HolderType::Character => "Character",
                HolderType::Item => "Item",
            },
            "quantity": { "$gt": 0 }
        };

        let mut cursor = collection.find(filter).session(&mut *session).await?;
        let mut results = Vec::new();
        while let Some(item) = cursor.next(&mut *session).await {
            results.push(item?);
        }
        Ok(results)
    }

    pub async fn get_by_holder(universe_id: ObjectId, holder_id: ObjectId, holder_type: HolderType) -> mongodb::error::Result<Vec<Inventory>> {
        let db_client = get_db_client().await;
        let collection = db_client
            .database(VERSEENGINE_DB_NAME)
            .collection::<Inventory>(INVENTORY_COLLECTION_NAME);

        let filter = doc! {
            "universe_id": universe_id,
            "holder.holder_id": holder_id,
            "holder.holder_type": match holder_type {
                HolderType::Character => "Character",
                HolderType::Item => "Item",
            },
            "quantity": { "$gt": 0 }
        };

        let cursor = collection.find(filter).await?;
        cursor.try_collect().await
    }

    pub async fn remove_all_by_item_id_with_session(session: &mut ClientSession, universe_id: ObjectId, item_id: ObjectId) -> mongodb::error::Result<u64> {
        Self::remove_all_by_item_id_with_optional_session(universe_id, item_id, Some(session)).await
    }

    async fn remove_all_by_item_id_with_optional_session(universe_id: ObjectId, item_id: ObjectId, session: Option<&mut ClientSession>) -> mongodb::error::Result<u64> {
        let db_client = get_db_client().await;
        let filter = doc! {
            "universe_id": universe_id,
            "item_id": item_id
        };
        let coll = db_client
            .database(VERSEENGINE_DB_NAME)
            .collection::<Inventory>(INVENTORY_COLLECTION_NAME);

        let result = match session {
            Some(s) => coll.delete_many(filter).session(s).await?,
            None => coll.delete_many(filter).await?,
        };

        Ok(result.deleted_count)
    }

    pub async fn get_all_holders_by_item_id(universe_id: ObjectId, item_id: ObjectId) -> mongodb::error::Result<Vec<Inventory>> {
        let db_client = get_db_client().await;
        let filter = doc! {
            "universe_id": universe_id,
            "item_id": item_id,
            "quantity": { "$gt": 0 }
        };

        let cursor = db_client
            .database(VERSEENGINE_DB_NAME)
            .collection::<Inventory>(INVENTORY_COLLECTION_NAME)
            .find(filter)
            .await?;

        cursor.try_collect().await
    }
    pub async fn get_by_id_with_session(session: &mut ClientSession, universe_id: ObjectId, id: ObjectId) -> mongodb::error::Result<Option<Inventory>> {
        let db_client = get_db_client().await;
        let collection = db_client
            .database(VERSEENGINE_DB_NAME)
            .collection::<Inventory>(INVENTORY_COLLECTION_NAME);

        let filter = doc! {
            "_id": id,
            "universe_id": universe_id,
            "quantity": { "$gt": 0 }
        };

        collection.find_one(filter).session(&mut *session).await
    }
}

/// Clés d'une ligne d'inventaire : une seule ligne par porteur et par objet.
fn line_keys() -> mongodb::bson::Document {
    doc! {"universe_id": 1, "holder.holder_type": 1, "holder.holder_id": 1, "item_id": 1}
}

/// Fusionne les lignes en double (même porteur, même objet) : la première garde la somme des
/// quantités, les autres sont supprimées, dans une transaction par pile. Renvoie le nombre de
/// piles fusionnées.
pub async fn merge_duplicate_lines() -> mongodb::error::Result<u64> {
    let client = get_db_client().await;
    let coll = client.database(VERSEENGINE_DB_NAME).collection::<mongodb::bson::Document>(INVENTORY_COLLECTION_NAME);
    let pipeline = vec![
        doc! {"$group": {
            "_id": {"u": "$universe_id", "t": "$holder.holder_type", "h": "$holder.holder_id", "i": "$item_id"},
            "ids": {"$push": "$_id"},
            "n": {"$sum": 1},
        }},
        doc! {"$match": {"n": {"$gt": 1}}},
    ];
    let groups: Vec<mongodb::bson::Document> = coll.aggregate(pipeline).await?.try_collect().await?;
    let mut merged = 0;
    for g in groups {
        let ids: Vec<ObjectId> = g.get_array("ids").map(|a| a.iter().filter_map(|b| b.as_object_id()).collect()).unwrap_or_default();
        let Some((keep, rest)) = ids.split_first() else { continue };
        let mut session = client.start_session().await?;
        session.start_transaction().await?;
        let result: mongodb::error::Result<()> = async {
            let lines: Vec<Inventory> = client
                .database(VERSEENGINE_DB_NAME)
                .collection::<Inventory>(INVENTORY_COLLECTION_NAME)
                .find(doc! {"_id": {"$in": &ids}})
                .session(&mut session)
                .await?
                .stream(&mut session)
                .try_collect()
                .await?;
            let total: u64 = lines.iter().map(|l| l.quantity).sum();
            coll.update_one(doc! {"_id": keep}, doc! {"$set": {"quantity": total as i64}}).session(&mut session).await?;
            coll.delete_many(doc! {"_id": {"$in": rest}}).session(&mut session).await?;
            Ok(())
        }
        .await;
        match result {
            Ok(()) => {
                crate::trade::service::commit(&mut session).await?;
                merged += 1;
            }
            Err(e) => {
                let _ = session.abort_transaction().await;
                eprintln!("Could not merge duplicate inventory lines {ids:?}: {e:?}");
            }
        }
    }
    Ok(merged)
}

/// Index unique de l'inventaire (audit n°3, E5) : deux premiers ajouts simultanés du même objet
/// au même porteur ne coupent plus la pile en deux lignes (le second entre en conflit et sa
/// transaction échoue au lieu d'écrire une seconde ligne). Les doublons existants sont fusionnés
/// d'abord.
pub async fn ensure_indexes() {
    match merge_duplicate_lines().await {
        Ok(0) => {}
        Ok(n) => println!("Inventaire : {n} pile(s) en double fusionnée(s)."),
        Err(e) => eprintln!("Could not merge duplicate inventory lines: {e:?}"),
    }
    let index = mongodb::IndexModel::builder()
        .keys(line_keys())
        .options(mongodb::options::IndexOptions::builder().unique(true).name("one_line_per_holder_and_item".to_string()).build())
        .build();
    if let Err(e) = get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<Inventory>(INVENTORY_COLLECTION_NAME).create_index(index).await {
        eprintln!("Could not create the unique index on `{INVENTORY_COLLECTION_NAME}`: {e:?}");
    }
}
