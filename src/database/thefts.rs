//! Collection `thefts` : vols en cours (voir `docs/activity/THEFT_SPEC.md` et `crate::theft`).
//!
//! Un document n'existe que **pendant** le vol : il est supprimé à la fin (validé, arrêté,
//! abandonné, expiré), sans historique. Champs internes ajoutés au format de la spécification :
//! - `target_key` : la cible sous forme de chaîne (`player:<id>` ou `container:<id>`) ;
//! - `active` : toujours vrai (le document disparaît à la fin), pour les index uniques partiels
//!   qui garantissent en base **un seul vol actif par voleur et par cible**, même entre deux
//!   processus ;
//! - `ignored_by` : témoins qui ont « fermé les yeux » (l'alerte leur est masquée) ;
//! - `channel_id`, `message_id` : alerte postée dans le salon du lieu (supprimée à la fin).
//!
//! Toute transition est une écriture **conditionnelle** (`find_one_and_delete`,
//! `find_one_and_update` avec l'état attendu dans le filtre) : deux requêtes concurrentes ne
//! peuvent pas terminer deux fois le même vol.

use futures::TryStreamExt;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, Document};
use mongodb::options::{IndexOptions, ReturnDocument};
use mongodb::{ClientSession, Collection, IndexModel};
use serde::{Deserialize, Serialize};
use serde_with::{serde_as, DisplayFromStr};

use crate::database::db_client::get_db_client;
use crate::database::db_namespace::{THEFTS_COLLECTION_NAME, VERSEENGINE_DB_NAME};

/// Phase enregistrée d'un vol. La phase réelle se déduit aussi des heures (`opens_at`,
/// `closes_at`) : le passage en `open` est écrit par le balayage, avec quelques secondes de
/// retard au plus, alors que les règles se fondent toujours sur l'heure.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TheftStatus {
    /// Délai d'opposition en cours.
    Waiting,
    /// Le voleur choisit ce qu'il prend (toujours opposable).
    Open,
}

impl TheftStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            TheftStatus::Waiting => "waiting",
            TheftStatus::Open => "open",
        }
    }
}

/// Cible d'un vol.
#[serde_as]
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum TheftTarget {
    /// Un joueur présent au lieu.
    Player {
        #[serde_as(as = "DisplayFromStr")]
        user_id: u64,
    },
    /// Un contenant posé dans le lieu (`Tool` avec inventaire).
    Container { tool_id: ObjectId },
}

impl TheftTarget {
    /// Clé de l'index unique « une seule fois visée ».
    pub fn key(&self) -> String {
        match self {
            TheftTarget::Player { user_id } => format!("player:{user_id}"),
            TheftTarget::Container { tool_id } => format!("container:{}", tool_id.to_hex()),
        }
    }

    /// Le joueur visé, pour un vol de joueur.
    pub fn victim(&self) -> Option<u64> {
        match self {
            TheftTarget::Player { user_id } => Some(*user_id),
            TheftTarget::Container { .. } => None,
        }
    }
}

#[serde_as]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Theft {
    #[serde(rename = "_id")]
    pub _id: ObjectId,
    pub universe_id: ObjectId,
    /// Catégorie du lieu.
    #[serde_as(as = "DisplayFromStr")]
    pub place_id: u64,
    #[serde_as(as = "DisplayFromStr")]
    pub thief_id: u64,
    pub target: TheftTarget,
    pub target_key: String,
    pub status: TheftStatus,
    /// Secondes UNIX.
    pub started_at: u64,
    /// Fin du délai d'opposition.
    pub opens_at: u64,
    /// Fin de la phase `open` (le vol expire).
    pub closes_at: u64,
    #[serde_as(as = "Option<DisplayFromStr>")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<u64>,
    #[serde_as(as = "Option<DisplayFromStr>")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<u64>,
    /// Message privé envoyé à la victime (joueur) : supprimé à la fin, comme l'alerte.
    #[serde_as(as = "Option<DisplayFromStr>")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub victim_dm_channel_id: Option<u64>,
    #[serde_as(as = "Option<DisplayFromStr>")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub victim_dm_message_id: Option<u64>,
    #[serde_as(as = "Vec<DisplayFromStr>")]
    #[serde(default)]
    pub ignored_by: Vec<u64>,
    pub active: bool,
}

async fn collection() -> Collection<Theft> {
    get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<Theft>(THEFTS_COLLECTION_NAME)
}

/// Filtre : le vol `id` de l'univers.
pub fn by_id(universe_id: ObjectId, id: ObjectId) -> Document {
    doc! {"_id": id, "universe_id": universe_id}
}

/// Crée les index de la collection. Un échec est journalisé : le verrou par joueur
/// (`occupation::lock`) protège déjà « un seul vol par voleur » dans ce processus.
pub async fn ensure_indexes() {
    let coll = collection().await;
    let unique = |keys: Document, name: &str| {
        IndexModel::builder()
            .keys(keys)
            .options(IndexOptions::builder().unique(true).partial_filter_expression(doc! {"active": true}).name(name.to_string()).build())
            .build()
    };
    let indexes = [
        unique(doc! {"universe_id": 1, "thief_id": 1}, "one_active_theft_per_thief"),
        unique(doc! {"universe_id": 1, "target_key": 1}, "one_active_theft_per_target"),
        IndexModel::builder().keys(doc! {"universe_id": 1, "place_id": 1}).build(),
        IndexModel::builder().keys(doc! {"status": 1, "opens_at": 1}).build(),
        IndexModel::builder().keys(doc! {"closes_at": 1}).build(),
    ];
    for index in indexes {
        if let Err(e) = coll.create_index(index).await {
            eprintln!("Could not create an index on `{THEFTS_COLLECTION_NAME}`: {e:?}");
        }
    }
}

pub use crate::database::trades::is_duplicate_key;

pub async fn insert(theft: &Theft) -> mongodb::error::Result<()> {
    collection().await.insert_one(theft).await.map(|_| ())
}

/// Vol par son seul identifiant (bouton d'un message privé : pas de serveur pour trouver l'univers).
pub async fn get_any(id: ObjectId) -> mongodb::error::Result<Option<Theft>> {
    collection().await.find_one(doc! {"_id": id}).await
}

pub async fn get(universe_id: ObjectId, id: ObjectId) -> mongodb::error::Result<Option<Theft>> {
    collection().await.find_one(by_id(universe_id, id)).await
}

/// Vol en cours du voleur `user_id`.
pub async fn of_thief(universe_id: ObjectId, user_id: u64) -> mongodb::error::Result<Option<Theft>> {
    collection().await.find_one(doc! {"universe_id": universe_id, "thief_id": user_id.to_string()}).await
}

/// Vol qui vise `target`.
pub async fn targeting(universe_id: ObjectId, target: &TheftTarget) -> mongodb::error::Result<Option<Theft>> {
    collection().await.find_one(doc! {"universe_id": universe_id, "target_key": target.key()}).await
}

/// Vols en cours dans un lieu.
pub async fn at_place(universe_id: ObjectId, place_id: u64) -> mongodb::error::Result<Vec<Theft>> {
    collection().await.find(doc! {"universe_id": universe_id, "place_id": place_id.to_string()}).await?.try_collect().await
}

/// Vols (de tout univers, ou d'un seul) dont le délai d'opposition est fini mais encore notés `waiting`.
pub async fn opening(universe_id: Option<ObjectId>, now: u64) -> mongodb::error::Result<Vec<Theft>> {
    let mut filter = doc! {"status": "waiting", "opens_at": {"$lte": now as i64}};
    if let Some(u) = universe_id {
        filter.insert("universe_id", u);
    }
    readable(filter).await
}

/// Vols qui correspondent à `filter`, tous univers confondus : un document illisible est signalé
/// et sauté, il ne bloque pas les vols des autres univers (audit n°3, U6).
async fn readable(filter: Document) -> mongodb::error::Result<Vec<Theft>> {
    let docs: Vec<Document> = collection().await.clone_with_type::<Document>().find(filter).await?.try_collect().await?;
    Ok(docs
        .into_iter()
        .filter_map(|d| match mongodb::bson::from_document::<Theft>(d.clone()) {
            Ok(t) => Some(t),
            Err(e) => {
                tracing::warn!(id = ?d.get("_id"), error = %e, "theft: vol illisible ignoré");
                None
            }
        })
        .collect())
}

/// Vols arrivés au bout de leur phase `open`.
pub async fn overdue(universe_id: Option<ObjectId>, now: u64) -> mongodb::error::Result<Vec<Theft>> {
    let mut filter = doc! {"closes_at": {"$lte": now as i64}};
    if let Some(u) = universe_id {
        filter.insert("universe_id", u);
    }
    readable(filter).await
}

/// Applique `update` si le vol correspond encore à `filter` ; renvoie le document modifié.
pub async fn update_if(filter: Document, update: Document) -> mongodb::error::Result<Option<Theft>> {
    collection().await.find_one_and_update(filter, update).return_document(ReturnDocument::After).await
}

/// Supprime le vol s'il correspond encore à `filter` ; renvoie le document supprimé. Seule la
/// première de deux suppressions concurrentes le reçoit : c'est elle qui « termine » le vol.
pub async fn delete_if(filter: Document) -> mongodb::error::Result<Option<Theft>> {
    collection().await.find_one_and_delete(filter).await
}

/// Même chose dans une transaction.
pub async fn delete_if_with_session(session: &mut ClientSession, filter: Document) -> mongodb::error::Result<Option<Theft>> {
    collection().await.find_one_and_delete(filter).session(session).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(target: TheftTarget) -> Theft {
        Theft {
            _id: ObjectId::new(),
            universe_id: ObjectId::new(),
            place_id: 5,
            thief_id: 11,
            target,
            target_key: target.key(),
            status: TheftStatus::Waiting,
            started_at: 1,
            opens_at: 61,
            closes_at: 361,
            channel_id: Some(7),
            message_id: None,
            victim_dm_channel_id: None,
            victim_dm_message_id: None,
            ignored_by: vec![12],
            active: true,
        }
    }

    #[test]
    fn a_theft_round_trips_with_ids_as_strings() {
        let t = sample(TheftTarget::Player { user_id: 12 });
        let d = mongodb::bson::to_document(&t).unwrap();
        assert_eq!(d.get_str("thief_id").unwrap(), "11");
        assert_eq!(d.get_str("place_id").unwrap(), "5");
        assert_eq!(d.get_str("status").unwrap(), "waiting");
        let target = d.get_document("target").unwrap();
        assert_eq!((target.get_str("kind").unwrap(), target.get_str("user_id").unwrap()), ("player", "12"));
        assert!(!d.contains_key("message_id"));
        let back: Theft = mongodb::bson::from_document(d).unwrap();
        assert_eq!(back, t);

        let tool_id = ObjectId::new();
        let c = sample(TheftTarget::Container { tool_id });
        let d = mongodb::bson::to_document(&c).unwrap();
        assert_eq!(d.get_document("target").unwrap().get_object_id("tool_id").unwrap(), tool_id);
        assert_eq!(mongodb::bson::from_document::<Theft>(d).unwrap(), c);
    }

    #[test]
    fn target_keys_tell_players_and_containers_apart() {
        let id = ObjectId::new();
        assert_eq!(TheftTarget::Player { user_id: 3 }.key(), "player:3");
        assert_eq!(TheftTarget::Container { tool_id: id }.key(), format!("container:{}", id.to_hex()));
        assert_eq!(TheftTarget::Player { user_id: 3 }.victim(), Some(3));
        assert_eq!(TheftTarget::Container { tool_id: id }.victim(), None);
    }
}
