use mongodb::bson::doc;
use serde_with::DisplayFromStr;
use mongodb::bson::oid::ObjectId;
use mongodb::Cursor;
use mongodb::results::InsertOneResult;
use serde::{Deserialize, Serialize};
use serde_with::serde_as;
use crate::database::db_client::{get_db_client};
use crate::database::db_namespace::{ROADS_COLLECTION_NAME, VERSEENGINE_DB_NAME};
use crate::database::modifiers::Modifier;

#[serde_as]
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Road{
    #[serde(rename = "_id")]
    pub _id: ObjectId,
    pub universe_id: ObjectId,
    #[serde_as(as = "DisplayFromStr")]
    pub server_id: u64,
    pub server_two_id: Option<String>,
    pub road_name: String,
    /// Ancien rôle d'accès au salon de la route. Les nouvelles routes n'en ont plus : l'accès se
    /// donne par une permission individuelle sur le salon (Q1). Seule la migration
    /// ([`crate::roads::migration`]) lit encore ce champ, puis le retire.
    #[serde_as(as = "Option<DisplayFromStr>")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_id: Option<u64>,
    #[serde_as(as = "DisplayFromStr")]
    pub channel_id: u64,
    #[serde_as(as = "DisplayFromStr")]
    pub place_one_id: u64,
    #[serde_as(as = "DisplayFromStr")]
    pub place_two_id: u64,
    #[serde_as(as = "DisplayFromStr")]
    pub distance: u64,
    pub secret: bool,
    pub modifiers: Vec<Modifier>,
    /// Infranchissable seul (mer, gouffre…) : un joueur ne peut pas s'y engager à pied ; seule une
    /// navette l'emprunte. Les routes maritimes le sont à l'import ; décoché par défaut sinon.
    #[serde(default)]
    pub impassable: bool,
    /// Condition de franchissement d'une route infranchissable (formule, `ITEM_ACTION_SPEC.md`),
    /// par exemple `joueur.subspatial >= 1` : un groupe dont chaque membre la remplit s'y engage
    /// à pied. Absente : seules les navettes passent. Les stats citées sont créées par l'admin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crossing: Option<String>,
    /// Fiche de la route : texte, dernière publication et posts du forum wiki (comme un lieu).
    #[serde(default, skip_serializing_if = "is_default_wiki")]
    pub wiki: crate::database::places::PlaceWiki,
}

fn is_default_wiki(w: &crate::database::places::PlaceWiki) -> bool {
    *w == crate::database::places::PlaceWiki::default()
}

impl Road{
    pub async fn update(self) -> mongodb::error::Result<mongodb::results::UpdateResult> {
        self.update_with_optional_session(None).await
    }

    pub async fn update_with_session(self, session: &mut mongodb::ClientSession) -> mongodb::error::Result<mongodb::results::UpdateResult> {
        self.update_with_optional_session(Some(session)).await
    }

    pub async fn update_with_optional_session(self, session: Option<&mut mongodb::ClientSession>) -> mongodb::error::Result<mongodb::results::UpdateResult> {
        let db_client = get_db_client().await;
        let filter = doc! {"_id": self._id};
        let coll = db_client
            .database(VERSEENGINE_DB_NAME)
            .collection::<Road>(ROADS_COLLECTION_NAME);
        match session {
            Some(s) => coll.replace_one(filter, self).session(s).await,
            None => coll.replace_one(filter, self).await,
        }
    }

    pub async fn insert(&self) -> mongodb::error::Result<InsertOneResult> {
        self.insert_with_optional_session(None).await
    }

    pub async fn insert_with_session(&self, session: &mut mongodb::ClientSession) -> mongodb::error::Result<InsertOneResult> {
        self.insert_with_optional_session(Some(session)).await
    }

    pub async fn insert_with_optional_session(&self, session: Option<&mut mongodb::ClientSession>) -> mongodb::error::Result<InsertOneResult> {
        let db_client = get_db_client().await;
        let coll = db_client
            .database(VERSEENGINE_DB_NAME)
            .collection::<Road>(ROADS_COLLECTION_NAME);
        match session {
            Some(s) => coll.insert_one(self).session(s).await,
            None => coll.insert_one(self).await,
        }
    }
}

pub async fn get_road_by_channel_id(universe_id: ObjectId, channel_id: u64) -> mongodb::error::Result<Option<Road>> {
    let filter = doc!{"channel_id": channel_id.to_string().as_str(), "universe_id": universe_id};
    let db_client = get_db_client().await;
    db_client
        .database(VERSEENGINE_DB_NAME)
        .collection::<Road>(ROADS_COLLECTION_NAME)
        .find_one(filter)
        .await
}

/// Toutes les routes d'un univers, **secrètes comprises** (carte, côté serveur uniquement).
pub async fn get_roads_by_universe(universe_id: ObjectId) -> mongodb::error::Result<Cursor<Road>> {
    get_db_client().await
        .database(VERSEENGINE_DB_NAME)
        .collection::<Road>(ROADS_COLLECTION_NAME)
        .find(doc! {"universe_id": universe_id})
        .await
}

/// Toutes les routes d'un lieu, **secrètes comprises** : à filtrer avec
/// `travel::service::road_is_visible` avant de les montrer à un joueur.
pub async fn get_roads_of_place(universe_id: ObjectId, place_id: u64) -> mongodb::error::Result<Cursor<Road>> {
    let db_client = get_db_client().await;
    let filter = doc! {
        "universe_id": universe_id,
        "$or": [
            { "place_one_id": place_id.to_string() },
            { "place_two_id": place_id.to_string() },
        ],
    };
    db_client.database(VERSEENGINE_DB_NAME)
        .collection::<Road>(ROADS_COLLECTION_NAME)
        .find(filter)
        .await
}

pub async fn get_road(universe_id: ObjectId, place_one: u64, place_two: u64) -> mongodb::error::Result<Option<Road>> {
    let db_client = get_db_client().await;
    let filter = doc! {
        "$or": [
            {
                "place_one_id": place_one.to_string(),
                "place_two_id": place_two.to_string(),
                "universe_id": universe_id,
            },
            {
                "place_one_id": place_two.to_string(),
                "place_two_id": place_one.to_string(),
                "universe_id": universe_id,
            }
        ]
    };
    db_client.database(VERSEENGINE_DB_NAME)
        .collection::<Road>(ROADS_COLLECTION_NAME)
        .find_one(filter)
        .await
}

pub async fn count_non_secret_roads_for_place(universe_id: ObjectId, place_id: u64) -> mongodb::error::Result<u64> {
    let db_client = get_db_client().await;
    let filter = doc! {
        "$or": [
            { "place_one_id": place_id.to_string(), "universe_id": universe_id },
            { "place_two_id": place_id.to_string(), "universe_id": universe_id },
        ],
        "secret": false
    };
    db_client.database(VERSEENGINE_DB_NAME)
        .collection::<Road>(ROADS_COLLECTION_NAME)
        .count_documents(filter)
        .await
}

/// Paramètres d'une route (fenêtre de la route, mode admin) ; faux si la route n'existe pas.
/// `crossing` : condition de passage (`None` : aucune).
pub async fn set_road_settings(universe_id: ObjectId, channel_id: u64, secret: bool, impassable: bool, crossing: Option<&str>) -> mongodb::error::Result<bool> {
    let mut update = doc! {"$set": {"secret": secret, "impassable": impassable}};
    match crossing {
        Some(c) => update.get_document_mut("$set").expect("set").insert("crossing", c),
        None => update.insert("$unset", doc! {"crossing": ""}),
    };
    let r = roads().await.update_one(doc! {"universe_id": universe_id, "channel_id": channel_id.to_string()}, update).await?;
    Ok(r.matched_count > 0)
}

/// Texte (brouillon) de la fiche d'une route ; `None` l'efface.
pub async fn set_road_description(universe_id: ObjectId, channel_id: u64, description: Option<&str>) -> mongodb::error::Result<bool> {
    let update = match description {
        Some(d) => doc! {"$set": {"wiki.description": d}},
        None => doc! {"$unset": {"wiki.description": ""}},
    };
    let r = roads().await.update_one(doc! {"universe_id": universe_id, "channel_id": channel_id.to_string()}, update).await?;
    Ok(r.matched_count > 0)
}

/// Publication de la fiche d'une route : texte publié et posts du forum.
pub async fn set_road_publication(universe_id: ObjectId, channel_id: u64, published: &crate::database::places::PublishedText, posts: &[crate::database::places::WikiPost]) -> mongodb::error::Result<bool> {
    let published = doc! {"text": &published.text, "at": published.at as i64};
    let posts: Vec<mongodb::bson::Document> = posts.iter().map(|p| doc! {"server_id": p.server_id.to_string(), "thread_id": p.thread_id.to_string()}).collect();
    let r = roads()
        .await
        .update_one(doc! {"universe_id": universe_id, "channel_id": channel_id.to_string()}, doc! {"$set": {"wiki.published": published, "wiki.posts": posts}})
        .await?;
    Ok(r.matched_count > 0)
}

async fn roads() -> mongodb::Collection<Road> {
    get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<Road>(ROADS_COLLECTION_NAME)
}
