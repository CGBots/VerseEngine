use futures::TryStreamExt;
use mongodb::bson::{doc, to_document};
use mongodb::bson::oid::ObjectId;
use mongodb::results::{DeleteResult, InsertOneResult, UpdateResult};
use serde::{Deserialize, Serialize};
use serde_with::DisplayFromStr;
use serde_with::serde_as;
use crate::database::db_client::{get_db_client};
use crate::database::db_namespace::{TRAVELS_COLLECTION_NAME, VERSEENGINE_DB_NAME};

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub enum SpaceType{
    Road,
    #[default]
    Place
}

#[serde_as]
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct TravelGroup {
    #[serde(rename = "_id")]
    pub _id: ObjectId,
    pub universe_id: ObjectId,

    pub actual_space_id: u64,
    pub actual_space_type: SpaceType,

    pub is_in_move: bool,
    pub is_end: bool,

    pub step_start_timestamp: Option<u64>,
    pub step_end_timestamp: Option<u64>,

    /// Ancien rôle de la route : plus jamais renseigné (Q1), conservé pour relire les anciens
    /// documents. L'accès au salon se fait par permission individuelle.
    #[serde(default)]
    pub road_role_id: Option<u64>,
    pub road_id: Option<u64>,
    pub road_server_id: Option<u64>,

    pub destination_id: Option<u64>,
    pub destination_role_id: Option<u64>,
    pub destination_server_id: Option<u64>,

    pub source_id: Option<u64>,
    pub source_role_id: Option<u64>,
    pub source_server_id: Option<u64>,

    pub modified_speed: f64,
    pub distance_traveled: f64,
    #[serde_as(as = "Vec<DisplayFromStr>")]
    pub members: Vec<u64>,
    #[serde_as(as = "DisplayFromStr")]
    pub server_id: u64,
}

/// Groupes arrêtés dans un lieu (`category_id` de sa catégorie Discord).
pub async fn get_groups_at_place(universe_id: ObjectId, category_id: u64) -> mongodb::error::Result<Vec<TravelGroup>> {
    use futures::TryStreamExt;
    get_db_client().await
        .database(VERSEENGINE_DB_NAME)
        .collection::<TravelGroup>(TRAVELS_COLLECTION_NAME)
        .find(doc! {"universe_id": universe_id, "actual_space_type": "Place", "actual_space_id": category_id as i64})
        .await?
        .try_collect()
        .await
}

/// Groupes engagés sur une route (`channel_id` de son salon).
pub async fn get_groups_on_road(universe_id: ObjectId, channel_id: u64) -> mongodb::error::Result<Vec<TravelGroup>> {
    use futures::TryStreamExt;
    get_db_client().await
        .database(VERSEENGINE_DB_NAME)
        .collection::<TravelGroup>(TRAVELS_COLLECTION_NAME)
        .find(doc! {"universe_id": universe_id, "actual_space_type": "Road", "actual_space_id": channel_id as i64})
        .await?
        .try_collect()
        .await
}

/// Groupe de voyage d'un joueur dans un univers.
pub async fn get_group_of_user(universe_id: ObjectId, user_id: u64) -> mongodb::error::Result<Option<TravelGroup>> {
    get_db_client().await
        .database(VERSEENGINE_DB_NAME)
        .collection::<TravelGroup>(TRAVELS_COLLECTION_NAME)
        .find_one(doc! {"members": user_id.to_string(), "universe_id": universe_id})
        .await
}

/// Groupe par son identifiant, dans son univers.
pub async fn get_group_by_id(universe_id: ObjectId, id: ObjectId) -> mongodb::error::Result<Option<TravelGroup>> {
    get_db_client().await
        .database(VERSEENGINE_DB_NAME)
        .collection::<TravelGroup>(TRAVELS_COLLECTION_NAME)
        .find_one(doc! {"_id": id, "universe_id": universe_id})
        .await
}

fn members_bson(members: &[u64]) -> Vec<String> {
    members.iter().map(|m| m.to_string()).collect()
}

async fn travels() -> mongodb::Collection<mongodb::bson::Document> {
    get_db_client().await.database(VERSEENGINE_DB_NAME).collection(TRAVELS_COLLECTION_NAME)
}

/// Supprime le groupe (ses membres en rejoignent un autre) s'il a encore **exactement** ces membres et
/// s'il est toujours là où on l'a lu : une téléportation simultanée n'est pas défaite (audit n°7,
/// V4). Faux si le groupe a changé entre-temps.
pub async fn delete_if_unchanged_with_session(session: &mut mongodb::ClientSession, group: &TravelGroup) -> mongodb::error::Result<bool> {
    let filter = doc! {
        "_id": group._id,
        "universe_id": group.universe_id,
        "members": members_bson(&group.members),
        "actual_space_id": group.actual_space_id as i64,
        "actual_space_type": mongodb::bson::to_bson(&group.actual_space_type)?,
        "is_in_move": group.is_in_move,
        "road_id": group.road_id.map(|r| r as i64),
    };
    Ok(travels().await.delete_one(filter).session(session).await?.deleted_count == 1)
}

/// Ajoute des membres au groupe, s'il est toujours à l'endroit attendu. Seule la liste des membres
/// change, jamais réécrite en entier : un départ simultané du groupe n'est pas effacé.
pub async fn add_members_with_session(session: &mut mongodb::ClientSession, expected: &TravelGroup, members: &[u64]) -> mongodb::error::Result<bool> {
    let filter = doc! {
        "_id": expected._id,
        "universe_id": expected.universe_id,
        "actual_space_id": expected.actual_space_id as i64,
        "actual_space_type": mongodb::bson::to_bson(&expected.actual_space_type)?,
    };
    let update = doc! {"$addToSet": {"members": {"$each": members_bson(members)}}};
    Ok(travels().await.update_one(filter, update).session(session).await?.matched_count == 1)
}

/// Retire `user_id` du groupe s'il y est encore avec au moins un autre membre.
pub async fn pull_member_with_session(session: &mut mongodb::ClientSession, universe_id: ObjectId, id: ObjectId, user_id: u64) -> mongodb::error::Result<bool> {
    let filter = doc! {"_id": id, "universe_id": universe_id, "members": user_id.to_string(), "members.1": {"$exists": true}};
    let update = doc! {"$pull": {"members": user_id.to_string()}};
    Ok(travels().await.update_one(filter, update).session(session).await?.matched_count == 1)
}

/// Retire des groupes en trop les joueurs qui sont dans plusieurs groupes d'un même univers (créés
/// avant l'index `one_group_per_player`). Le groupe gardé est le premier, celui que lisait
/// [`get_group_of_user`] ; un groupe vidé disparaît. Rend le nombre de joueurs corrigés.
pub async fn merge_duplicates() -> mongodb::error::Result<u64> {
    let coll = get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<mongodb::bson::Document>(TRAVELS_COLLECTION_NAME);
    let pipeline = [
        doc! {"$project": {"universe_id": 1, "members": 1}},
        doc! {"$unwind": "$members"},
        doc! {"$group": {"_id": {"universe_id": "$universe_id", "member": "$members"}, "groups": {"$addToSet": "$_id"}}},
        doc! {"$match": {"groups.1": {"$exists": true}}},
    ];
    let found: Vec<mongodb::bson::Document> = coll.aggregate(pipeline).allow_disk_use(true).await?.try_collect().await?;
    for d in &found {
        let Ok(id) = d.get_document("_id") else { continue };
        let (Some(universe_id), Some(member)) = (id.get("universe_id"), id.get("member")) else { continue };
        let Some(kept) = coll.find_one(doc! {"universe_id": universe_id, "members": member}).await? else { continue };
        let others = doc! {"universe_id": universe_id, "members": member, "_id": {"$ne": kept.get("_id")}};
        coll.update_many(others, doc! {"$pull": {"members": member}}).await?;
        coll.delete_many(doc! {"universe_id": universe_id, "members": []}).await?;
    }
    Ok(found.len() as u64)
}

impl TravelGroup {
    pub async fn insert(self) -> mongodb::error::Result<InsertOneResult> {
        let db_client = get_db_client().await;
        let db = db_client.database(VERSEENGINE_DB_NAME);
        db.collection(TRAVELS_COLLECTION_NAME)
            .insert_one(self)
            .await
    }

    pub async fn insert_with_session(&self, session: &mut mongodb::ClientSession) -> mongodb::error::Result<InsertOneResult> {
        let db_client = get_db_client().await;
        let db = db_client.database(VERSEENGINE_DB_NAME);
        db.collection::<TravelGroup>(TRAVELS_COLLECTION_NAME)
            .insert_one(self)
            .session(session)
            .await
    }

    /// Écrit ce groupe d'un seul joueur, après l'avoir retiré de celui où il était dans cet univers
    /// (l'index `one_group_per_player` refuse d'en avoir deux).
    pub async fn insert_alone(&self) -> mongodb::error::Result<()> {
        let coll = get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<TravelGroup>(TRAVELS_COLLECTION_NAME);
        for user_id in self.members.iter().map(u64::to_string) {
            coll.delete_many(doc! {"universe_id": self.universe_id, "members": [user_id.clone()]}).await?;
            coll.update_many(doc! {"universe_id": self.universe_id, "members": user_id.clone()}, doc! {"$pull": {"members": user_id}}).await?;
        }
        self.upsert().await.map(|_| ())
    }

    pub async fn remove(&self) -> Result<DeleteResult, mongodb::error::Error> {
        let db_client = get_db_client().await;
        let db = db_client.database(VERSEENGINE_DB_NAME);
        let filter = doc! {"_id": self._id};
        db.collection::<TravelGroup>(TRAVELS_COLLECTION_NAME)
            .delete_one(filter)
            .await
    }

    pub async fn remove_with_session(&self, session: &mut mongodb::ClientSession) -> Result<DeleteResult, mongodb::error::Error> {
        let db_client = get_db_client().await;
        let db = db_client.database(VERSEENGINE_DB_NAME);
        let filter = doc! {"_id": self._id};
        db.collection::<TravelGroup>(TRAVELS_COLLECTION_NAME)
            .delete_one(filter)
            .session(session)
            .await
    }

    /// Mise à jour de tout le groupe, **sauf ses membres** : ils ne sont écrits qu'à la création.
    /// Une copie lue plus tôt ne peut donc ni ramener un joueur parti, ni effacer un arrivant
    /// (audit n°6, V1 et V2). Les membres changent par [`add_members_with_session`] et
    /// [`pull_member_with_session`].
    fn update_document(&self) -> mongodb::error::Result<mongodb::bson::Document> {
        let mut doc = to_document(self)?;
        doc.remove("_id");
        let members = doc.remove("members").unwrap_or_default();
        Ok(doc! {"$set": doc, "$setOnInsert": {"members": members}})
    }

    pub async fn upsert(&self) -> mongodb::error::Result<UpdateResult> {
        travels().await.update_one(doc! {"_id": self._id}, self.update_document()?).upsert(true).await
    }

    pub async fn upsert_with_session(&self, session: &mut mongodb::ClientSession) -> mongodb::error::Result<UpdateResult> {
        travels().await.update_one(doc! {"_id": self._id}, self.update_document()?).upsert(true).session(session).await
    }

    /// Écrit ce groupe s'il existe encore et vérifie `expected` ; le rend tel qu'il est en base
    /// (ses membres sont ceux de la base). `None` : il a disparu ou changé, rien n'est écrit.
    async fn save_if(&self, expected: mongodb::bson::Document) -> mongodb::error::Result<Option<TravelGroup>> {
        let mut filter = doc! {"_id": self._id, "universe_id": self.universe_id};
        filter.extend(expected);
        let mut set = to_document(self)?;
        set.remove("_id");
        set.remove("members");
        get_db_client().await
            .database(VERSEENGINE_DB_NAME)
            .collection::<TravelGroup>(TRAVELS_COLLECTION_NAME)
            .find_one_and_update(filter, doc! {"$set": set})
            .return_document(mongodb::options::ReturnDocument::After)
            .await
    }

    /// Étape d'un voyage : le groupe doit être encore en route sur cette route.
    pub async fn save_step(&self) -> mongodb::error::Result<Option<TravelGroup>> {
        self.save_if(doc! {"is_in_move": true, "road_id": self.road_id.map(|r| r as i64)}).await
    }

    /// Déplacement d'un groupe arrêté au lieu `category_id` (téléportation).
    pub async fn save_from_place(&self, category_id: u64) -> mongodb::error::Result<Option<TravelGroup>> {
        self.save_if(doc! {"is_in_move": false, "actual_space_type": "Place", "actual_space_id": category_id as i64}).await
    }

    /// Départ : le groupe doit être à l'arrêt, au lieu d'où part la route ou déjà dessus, et compter
    /// exactement les membres dont le départ a été contrôlé (audit n°7, V1).
    pub async fn save_departure(&self) -> mongodb::error::Result<Option<TravelGroup>> {
        self.save_if(doc! {"is_in_move": false, "members": members_bson(&self.members), "$or": [
            {"actual_space_type": "Place", "actual_space_id": self.source_id.map(|s| s as i64)},
            {"actual_space_type": "Road", "actual_space_id": self.road_id.map(|r| r as i64)},
        ]}).await
    }

    pub async fn get_active_moves(universe_id: ObjectId) -> mongodb::error::Result<Vec<TravelGroup>> {
        let db_client = get_db_client().await;
        let filter = doc! { "is_in_move": true, "universe_id":  universe_id };
        let mut cursor = db_client.database(VERSEENGINE_DB_NAME)
            .collection::<TravelGroup>(TRAVELS_COLLECTION_NAME)
            .find(filter)
            .await?;

        let mut moves = Vec::new();
        use futures::TryStreamExt;
        while let Some(m) = cursor.try_next().await? {
            moves.push(m);
        }
        Ok(moves)
    }
}