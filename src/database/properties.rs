//! Propriétés privées (`docs/activity/PROPERTY_SPEC.md`, `crate::property`) : trois collections.
//!
//! - `properties` : un salon privé d'un lieu, possédé par un joueur ou par l'univers (à vendre ou
//!   non). Un salon n'est qu'une seule propriété (index unique `(universe_id, channel_id)`).
//! - `property_presence` : qui est **dans** une propriété (résident autorisé ou intrus entré).
//!   Un joueur n'est que dans une propriété à la fois (index unique `(universe_id, user_id)`).
//! - `property_intrusions` : tentatives d'effraction en cours (délai d'opposition). Supprimées à
//!   la fin, comme les vols ; un champ `active` (toujours vrai) sert aux index uniques partiels :
//!   **une** effraction par intrus et **une** par propriété.
//!
//! Les identifiants Discord sont des chaînes, comme ailleurs. Toute transition est une écriture
//! conditionnelle (état attendu dans le filtre).

use futures::TryStreamExt;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, Document};
use mongodb::options::{IndexOptions, ReturnDocument};
use mongodb::{ClientSession, Collection, IndexModel};
use serde::{Deserialize, Serialize};
use serde_with::{serde_as, DisplayFromStr};

use crate::database::db_client::get_db_client;
use crate::database::db_namespace::{PROPERTIES_COLLECTION_NAME, PROPERTY_INTRUSIONS_COLLECTION_NAME, PROPERTY_PRESENCE_COLLECTION_NAME, VERSEENGINE_DB_NAME};

// ---------------------------------------------------------------------------
// Propriétés
// ---------------------------------------------------------------------------

#[serde_as]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Property {
    #[serde(rename = "_id")]
    pub _id: ObjectId,
    pub universe_id: ObjectId,
    /// Catégorie du lieu.
    #[serde_as(as = "DisplayFromStr")]
    pub place_id: u64,
    #[serde_as(as = "DisplayFromStr")]
    pub server_id: u64,
    /// Salon textuel privé (dans la catégorie du lieu).
    #[serde_as(as = "DisplayFromStr")]
    pub channel_id: u64,
    pub name: String,
    /// `None` : appartient à l'univers.
    #[serde_as(as = "Option<DisplayFromStr>")]
    #[serde(default)]
    pub owner_id: Option<u64>,
    /// Prix de vente par l'univers. N'a d'effet que sans propriétaire (« à vendre ») ; conservé
    /// après l'achat (prix de remise en vente si le bien revient à l'univers).
    #[serde(default)]
    pub price: Option<u64>,
    /// Joueurs autorisés par le propriétaire (hors propriétaire).
    #[serde_as(as = "Vec<DisplayFromStr>")]
    #[serde(default)]
    pub authorized: Vec<u64>,
    /// Temps pour entrer (s), réglé par l'admin : le délai d'une effraction est
    /// `max(entry_secs, universe.theft_delay_secs)`.
    #[serde(default)]
    pub entry_secs: u64,
    #[serde_as(as = "DisplayFromStr")]
    pub created_by: u64,
    pub created_at: u64,
    #[serde(default)]
    pub acquired_at: Option<u64>,
}

async fn properties() -> Collection<Property> {
    get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<Property>(PROPERTIES_COLLECTION_NAME)
}

/// Filtre : la propriété `id` de l'univers.
pub fn by_id(universe_id: ObjectId, id: ObjectId) -> Document {
    doc! {"_id": id, "universe_id": universe_id}
}

pub async fn insert(p: &Property) -> mongodb::error::Result<()> {
    properties().await.insert_one(p).await.map(|_| ())
}

pub async fn get(universe_id: ObjectId, id: ObjectId) -> mongodb::error::Result<Option<Property>> {
    properties().await.find_one(by_id(universe_id, id)).await
}

/// Propriété par son seul identifiant (bouton d'un message privé).
pub async fn get_any(id: ObjectId) -> mongodb::error::Result<Option<Property>> {
    properties().await.find_one(doc! {"_id": id}).await
}

pub async fn by_channel(universe_id: ObjectId, channel_id: u64) -> mongodb::error::Result<Option<Property>> {
    properties().await.find_one(doc! {"universe_id": universe_id, "channel_id": channel_id.to_string()}).await
}

/// Propriétés liées à un salon, tous univers confondus (salon supprimé sur Discord).
pub async fn by_channel_any(channel_id: u64) -> mongodb::error::Result<Vec<Property>> {
    properties().await.find(doc! {"channel_id": channel_id.to_string()}).await?.try_collect().await
}

pub async fn at_place(universe_id: ObjectId, place_id: u64) -> mongodb::error::Result<Vec<Property>> {
    properties().await.find(doc! {"universe_id": universe_id, "place_id": place_id.to_string()}).sort(doc! {"name": 1}).await?.try_collect().await
}

pub async fn of_universe(universe_id: ObjectId) -> mongodb::error::Result<Vec<Property>> {
    properties().await.find(doc! {"universe_id": universe_id}).sort(doc! {"name": 1}).await?.try_collect().await
}

/// Toutes les propriétés possédées (balayage : propriétaire sans personnage).
pub async fn owned(universe_id: Option<ObjectId>) -> mongodb::error::Result<Vec<Property>> {
    let mut filter = doc! {"owner_id": {"$ne": null}};
    if let Some(u) = universe_id {
        filter.insert("universe_id", u);
    }
    properties().await.find(filter).await?.try_collect().await
}

pub async fn all() -> mongodb::error::Result<Vec<Property>> {
    properties().await.find(doc! {}).await?.try_collect().await
}

pub async fn of_owner(universe_id: ObjectId, user_id: u64) -> mongodb::error::Result<Vec<Property>> {
    properties().await.find(doc! {"universe_id": universe_id, "owner_id": user_id.to_string()}).sort(doc! {"name": 1}).await?.try_collect().await
}

/// Applique `update` si la propriété correspond encore à `filter` ; renvoie le document modifié.
pub async fn update_if(filter: Document, update: Document) -> mongodb::error::Result<Option<Property>> {
    properties().await.find_one_and_update(filter, update).return_document(ReturnDocument::After).await
}

pub async fn update_if_with_session(session: &mut ClientSession, filter: Document, update: Document) -> mongodb::error::Result<Option<Property>> {
    properties().await.find_one_and_update(filter, update).return_document(ReturnDocument::After).session(session).await
}

pub async fn delete_if(filter: Document) -> mongodb::error::Result<Option<Property>> {
    properties().await.find_one_and_delete(filter).await
}

// ---------------------------------------------------------------------------
// Présence dans une propriété
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PresenceMode {
    /// Propriétaire ou joueur autorisé : voit l'historique, peut expulser.
    Resident,
    /// Effraction réussie : écrit sans voir l'historique ; ne peut expulser personne.
    Intruder,
}

impl PresenceMode {
    pub fn as_str(self) -> &'static str {
        match self {
            PresenceMode::Resident => "resident",
            PresenceMode::Intruder => "intruder",
        }
    }
}

#[serde_as]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Presence {
    pub universe_id: ObjectId,
    #[serde_as(as = "DisplayFromStr")]
    pub user_id: u64,
    pub property_id: ObjectId,
    #[serde_as(as = "DisplayFromStr")]
    pub place_id: u64,
    pub mode: PresenceMode,
    pub since: u64,
}

async fn presence() -> Collection<Presence> {
    get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<Presence>(PROPERTY_PRESENCE_COLLECTION_NAME)
}

/// Où est le joueur (une propriété au plus).
pub async fn presence_of(universe_id: ObjectId, user_id: u64) -> mongodb::error::Result<Option<Presence>> {
    presence().await.find_one(doc! {"universe_id": universe_id, "user_id": user_id.to_string()}).await
}

pub async fn presence_in(universe_id: ObjectId, property_id: ObjectId) -> mongodb::error::Result<Vec<Presence>> {
    presence().await.find(doc! {"universe_id": universe_id, "property_id": property_id}).await?.try_collect().await
}

pub async fn all_presence(universe_id: Option<ObjectId>) -> mongodb::error::Result<Vec<Presence>> {
    let filter = match universe_id {
        Some(u) => doc! {"universe_id": u},
        None => doc! {},
    };
    presence().await.find(filter).await?.try_collect().await
}

/// Place le joueur dans une propriété (remplace sa présence précédente).
pub async fn set_presence(p: &Presence) -> mongodb::error::Result<()> {
    presence()
        .await
        .replace_one(doc! {"universe_id": p.universe_id, "user_id": p.user_id.to_string()}, p)
        .upsert(true)
        .await
        .map(|_| ())
}

/// Sort le joueur de `property_id` (de n'importe quelle propriété si `None`). Renvoie sa présence.
pub async fn remove_presence(universe_id: ObjectId, user_id: u64, property_id: Option<ObjectId>) -> mongodb::error::Result<Option<Presence>> {
    let mut filter = doc! {"universe_id": universe_id, "user_id": user_id.to_string()};
    if let Some(p) = property_id {
        filter.insert("property_id", p);
    }
    presence().await.find_one_and_delete(filter).await
}

/// Vide une propriété (sauf les joueurs `keep`). Renvoie les présences retirées.
pub async fn clear_presence(universe_id: ObjectId, property_id: ObjectId, keep: &[u64]) -> mongodb::error::Result<Vec<Presence>> {
    let gone: Vec<Presence> = presence_in(universe_id, property_id).await?.into_iter().filter(|p| !keep.contains(&p.user_id)).collect();
    for p in &gone {
        presence().await.delete_one(doc! {"universe_id": universe_id, "user_id": p.user_id.to_string(), "property_id": property_id}).await?;
    }
    Ok(gone)
}

// ---------------------------------------------------------------------------
// Effractions
// ---------------------------------------------------------------------------

/// Message posté par le bot (alerte dans un salon, message privé).
#[serde_as]
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Posted {
    #[serde_as(as = "DisplayFromStr")]
    pub channel_id: u64,
    #[serde_as(as = "DisplayFromStr")]
    pub message_id: u64,
}

#[serde_as]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Intrusion {
    #[serde(rename = "_id")]
    pub _id: ObjectId,
    pub universe_id: ObjectId,
    pub property_id: ObjectId,
    #[serde_as(as = "DisplayFromStr")]
    pub place_id: u64,
    #[serde_as(as = "DisplayFromStr")]
    pub intruder_id: u64,
    pub started_at: u64,
    /// Fin du délai d'opposition : l'intrus entre s'il n'a pas été arrêté.
    pub ends_at: u64,
    /// Alertes postées dans les salons du lieu (supprimées à la fin).
    #[serde(default)]
    pub alerts: Vec<Posted>,
    /// Message privé du propriétaire (supprimé à la fin).
    #[serde(default)]
    pub owner_dm: Option<Posted>,
    /// Témoins qui ont masqué l'alerte.
    #[serde_as(as = "Vec<DisplayFromStr>")]
    #[serde(default)]
    pub ignored_by: Vec<u64>,
    pub active: bool,
}

async fn intrusions() -> Collection<Intrusion> {
    get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<Intrusion>(PROPERTY_INTRUSIONS_COLLECTION_NAME)
}

pub fn intrusion_by_id(universe_id: ObjectId, id: ObjectId) -> Document {
    doc! {"_id": id, "universe_id": universe_id}
}

pub async fn insert_intrusion(i: &Intrusion) -> mongodb::error::Result<()> {
    intrusions().await.insert_one(i).await.map(|_| ())
}

pub async fn get_intrusion(universe_id: ObjectId, id: ObjectId) -> mongodb::error::Result<Option<Intrusion>> {
    intrusions().await.find_one(intrusion_by_id(universe_id, id)).await
}

pub async fn get_intrusion_any(id: ObjectId) -> mongodb::error::Result<Option<Intrusion>> {
    intrusions().await.find_one(doc! {"_id": id}).await
}

pub async fn intrusion_of(universe_id: ObjectId, intruder: u64) -> mongodb::error::Result<Option<Intrusion>> {
    intrusions().await.find_one(doc! {"universe_id": universe_id, "intruder_id": intruder.to_string()}).await
}

pub async fn intrusion_on(universe_id: ObjectId, property_id: ObjectId) -> mongodb::error::Result<Option<Intrusion>> {
    intrusions().await.find_one(doc! {"universe_id": universe_id, "property_id": property_id}).await
}

pub async fn intrusions_at_place(universe_id: ObjectId, place_id: u64) -> mongodb::error::Result<Vec<Intrusion>> {
    intrusions().await.find(doc! {"universe_id": universe_id, "place_id": place_id.to_string()}).await?.try_collect().await
}

pub async fn intrusions_on_properties(universe_id: ObjectId, ids: &[ObjectId]) -> mongodb::error::Result<Vec<Intrusion>> {
    intrusions().await.find(doc! {"universe_id": universe_id, "property_id": {"$in": ids.to_vec()}}).await?.try_collect().await
}

/// Effractions (d'un univers ou de tous) : toutes, pour le balayage (fin du délai, intrus parti).
pub async fn all_intrusions(universe_id: Option<ObjectId>) -> mongodb::error::Result<Vec<Intrusion>> {
    let filter = match universe_id {
        Some(u) => doc! {"universe_id": u},
        None => doc! {},
    };
    intrusions().await.find(filter).await?.try_collect().await
}

pub async fn update_intrusion_if(filter: Document, update: Document) -> mongodb::error::Result<Option<Intrusion>> {
    intrusions().await.find_one_and_update(filter, update).return_document(ReturnDocument::After).await
}

/// Termine l'effraction si elle correspond encore à `filter` : seule la première fin l'obtient.
pub async fn delete_intrusion_if(filter: Document) -> mongodb::error::Result<Option<Intrusion>> {
    intrusions().await.find_one_and_delete(filter).await
}

// ---------------------------------------------------------------------------
// Index et nettoyage
// ---------------------------------------------------------------------------

pub use crate::database::trades::is_duplicate_key;

/// Crée les index. Un échec est journalisé (le verrou par joueur protège déjà ce processus).
pub async fn ensure_indexes() {
    let unique = |keys: Document, name: &str| IndexModel::builder().keys(keys).options(IndexOptions::builder().unique(true).name(name.to_string()).build()).build();
    let unique_active = |keys: Document, name: &str| {
        IndexModel::builder()
            .keys(keys)
            .options(IndexOptions::builder().unique(true).partial_filter_expression(doc! {"active": true}).name(name.to_string()).build())
            .build()
    };
    let plain = |keys: Document| IndexModel::builder().keys(keys).build();
    let p = properties().await;
    for index in [unique(doc! {"universe_id": 1, "channel_id": 1}, "one_property_per_channel"), plain(doc! {"universe_id": 1, "place_id": 1}), plain(doc! {"universe_id": 1, "owner_id": 1})] {
        if let Err(e) = p.create_index(index).await {
            eprintln!("Could not create an index on `{PROPERTIES_COLLECTION_NAME}`: {e:?}");
        }
    }
    let pr = presence().await;
    for index in [unique(doc! {"universe_id": 1, "user_id": 1}, "one_position_per_player"), plain(doc! {"universe_id": 1, "property_id": 1})] {
        if let Err(e) = pr.create_index(index).await {
            eprintln!("Could not create an index on `{PROPERTY_PRESENCE_COLLECTION_NAME}`: {e:?}");
        }
    }
    let i = intrusions().await;
    for index in [
        unique_active(doc! {"universe_id": 1, "intruder_id": 1}, "one_intrusion_per_intruder"),
        unique_active(doc! {"universe_id": 1, "property_id": 1}, "one_intrusion_per_property"),
        plain(doc! {"universe_id": 1, "place_id": 1}),
    ] {
        if let Err(e) = i.create_index(index).await {
            eprintln!("Could not create an index on `{PROPERTY_INTRUSIONS_COLLECTION_NAME}`: {e:?}");
        }
    }
}

/// Supprime les trois collections d'un univers (suppression de l'univers).
pub async fn delete_universe(universe_id: ObjectId) -> mongodb::error::Result<()> {
    let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
    for name in [PROPERTIES_COLLECTION_NAME, PROPERTY_PRESENCE_COLLECTION_NAME, PROPERTY_INTRUSIONS_COLLECTION_NAME] {
        db.collection::<Document>(name).delete_many(doc! {"universe_id": universe_id}).await?;
    }
    Ok(())
}

/// Supprime les propriétés (présences, effractions) des lieux `place_ids`, dans la transaction
/// de l'import qui supprime ces lieux.
pub async fn delete_places_with_session(session: &mut ClientSession, universe_id: ObjectId, place_ids: &[String]) -> mongodb::error::Result<()> {
    let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
    for name in [PROPERTIES_COLLECTION_NAME, PROPERTY_PRESENCE_COLLECTION_NAME, PROPERTY_INTRUSIONS_COLLECTION_NAME] {
        db.collection::<Document>(name)
            .delete_many(doc! {"universe_id": universe_id, "place_id": {"$in": place_ids.to_vec()}})
            .session(&mut *session)
            .await?;
    }
    Ok(())
}

/// Personnages de l'univers : `(joueur, nom)` (recherche d'un joueur à autoriser).
pub async fn characters_of(universe_id: ObjectId) -> mongodb::error::Result<Vec<(u64, String)>> {
    let coll = get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<Document>(crate::database::db_namespace::CHARACTERS_COLLECTION_NAME);
    let docs: Vec<Document> = coll.find(doc! {"universe_id": universe_id}).projection(doc! {"user_id": 1, "name": 1}).await?.try_collect().await?;
    let mut out: Vec<(u64, String)> = docs
        .iter()
        .filter_map(|d| {
            let user = match d.get("user_id")? {
                mongodb::bson::Bson::String(s) => s.parse().ok()?,
                mongodb::bson::Bson::Int64(i) => u64::try_from(*i).ok()?,
                _ => return None,
            };
            Some((user, d.get_str("name").unwrap_or_default().to_string()))
        })
        .collect();
    out.sort_by_key(|(_, n)| n.to_lowercase());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_property_round_trips_with_ids_as_strings() {
        let p = Property {
            _id: ObjectId::new(),
            universe_id: ObjectId::new(),
            place_id: 5,
            server_id: 6,
            channel_id: 7,
            name: "Maison".into(),
            owner_id: Some(8),
            price: Some(100),
            authorized: vec![9, 10],
            entry_secs: 30,
            created_by: 1,
            created_at: 2,
            acquired_at: Some(3),
        };
        let d = mongodb::bson::to_document(&p).unwrap();
        assert_eq!(d.get_str("channel_id").unwrap(), "7");
        assert_eq!(d.get_str("owner_id").unwrap(), "8");
        assert_eq!(d.get_array("authorized").unwrap()[0].as_str(), Some("9"));
        assert_eq!(mongodb::bson::from_document::<Property>(d).unwrap(), p);
        // Document minimal (champs ajoutés plus tard absents) : valeurs par défaut.
        let min = doc! {"_id": ObjectId::new(), "universe_id": ObjectId::new(), "place_id": "1", "server_id": "2", "channel_id": "3", "name": "x", "created_by": "1", "created_at": 0_i64};
        let p: Property = mongodb::bson::from_document(min).unwrap();
        assert!(p.owner_id.is_none() && p.price.is_none() && p.authorized.is_empty());
    }

    #[test]
    fn presence_and_intrusions_round_trip() {
        let pr = Presence { universe_id: ObjectId::new(), user_id: 4, property_id: ObjectId::new(), place_id: 5, mode: PresenceMode::Intruder, since: 1 };
        let d = mongodb::bson::to_document(&pr).unwrap();
        assert_eq!(d.get_str("mode").unwrap(), "intruder");
        assert_eq!(mongodb::bson::from_document::<Presence>(d).unwrap(), pr);
        let i = Intrusion {
            _id: ObjectId::new(),
            universe_id: ObjectId::new(),
            property_id: ObjectId::new(),
            place_id: 1,
            intruder_id: 2,
            started_at: 3,
            ends_at: 4,
            alerts: vec![Posted { channel_id: 5, message_id: 6 }],
            owner_dm: None,
            ignored_by: vec![],
            active: true,
        };
        let d = mongodb::bson::to_document(&i).unwrap();
        assert_eq!(d.get_str("intruder_id").unwrap(), "2");
        assert_eq!(mongodb::bson::from_document::<Intrusion>(d).unwrap(), i);
    }
}
