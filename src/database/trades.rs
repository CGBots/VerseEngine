//! Collection `trades` : échanges d'objets entre deux joueurs (voir
//! `docs/activity/TRADE_SPEC.md` et `crate::trade`).
//!
//! Les documents sont gardés après la fin de l'échange, pour l'historique. Deux champs internes
//! s'ajoutent au format de la spécification :
//! - `participants` : les deux joueurs, pour trouver l'échange d'un joueur qu'il soit proposant
//!   ou destinataire ;
//! - `active` : vrai tant que l'échange est `pending` ou `open`. Un index unique partiel sur
//!   `(universe_id, participants)` restreint aux échanges actifs garantit, en base, qu'un joueur
//!   n'a jamais deux échanges actifs, même si deux propositions se croisaient.
//!
//! Toute transition passe par une mise à jour **conditionnelle** (statut et `version` attendus
//! dans le filtre) : deux requêtes concurrentes ne peuvent pas appliquer toutes deux un changement
//! calculé sur le même état.

use futures::TryStreamExt;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, Document};
use mongodb::options::{IndexOptions, ReturnDocument};
use mongodb::{ClientSession, Collection, IndexModel};
use serde::{Deserialize, Serialize};
use serde_with::{serde_as, DisplayFromStr};

use crate::database::db_client::get_db_client;
use crate::database::db_namespace::{TRADES_COLLECTION_NAME, VERSEENGINE_DB_NAME};

/// État d'un échange.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TradeStatus {
    /// Proposition envoyée, en attente de réponse du destinataire.
    Pending,
    /// Acceptée : les deux joueurs composent leurs offres.
    Open,
    Done,
    Cancelled,
    Declined,
    Expired,
}

impl TradeStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            TradeStatus::Pending => "pending",
            TradeStatus::Open => "open",
            TradeStatus::Done => "done",
            TradeStatus::Cancelled => "cancelled",
            TradeStatus::Declined => "declined",
            TradeStatus::Expired => "expired",
        }
    }

    /// `pending` ou `open` : l'échange compte comme l'échange actif de ses deux joueurs.
    pub fn is_active(self) -> bool {
        matches!(self, TradeStatus::Pending | TradeStatus::Open)
    }
}

/// Une ligne d'offre : `amount` exemplaires de l'objet `item_id`.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub struct TradeLine {
    pub item_id: ObjectId,
    pub amount: u64,
}

/// Un côté de l'échange.
#[serde_as]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct TradeSide {
    #[serde_as(as = "DisplayFromStr")]
    pub user_id: u64,
    pub items: Vec<TradeLine>,
    pub validated: bool,
    /// Propriétés offertes (`crate::property`, `docs/activity/PROPERTY_SPEC.md`). Absent des
    /// échanges antérieurs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<ObjectId>,
}

impl TradeSide {
    pub fn new(user_id: u64) -> Self {
        Self { user_id, items: vec![], validated: false, properties: vec![] }
    }
}

#[serde_as]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Trade {
    #[serde(rename = "_id")]
    pub _id: ObjectId,
    pub universe_id: ObjectId,
    /// Proposant.
    pub a: TradeSide,
    /// Destinataire.
    pub b: TradeSide,
    pub status: TradeStatus,
    /// Catégorie du lieu où l'échange a été proposé.
    #[serde_as(as = "DisplayFromStr")]
    pub place_id: u64,
    pub version: u64,
    /// Secondes UNIX.
    pub created_at: u64,
    pub updated_at: u64,
    /// Fin de la proposition (`pending` seulement).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    /// Les deux joueurs (`a`, `b`), en chaînes comme les autres identifiants Discord.
    #[serde_as(as = "Vec<DisplayFromStr>")]
    pub participants: Vec<u64>,
    pub active: bool,
}

async fn collection() -> Collection<Trade> {
    get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<Trade>(TRADES_COLLECTION_NAME)
}

/// Filtre : l'échange `id` de l'univers.
pub fn by_id(universe_id: ObjectId, id: ObjectId) -> Document {
    doc! {"_id": id, "universe_id": universe_id}
}

/// Crée les index de la collection. Un échec est journalisé : le verrou par joueur
/// (`occupation::lock`) protège déjà la règle « un seul échange actif » dans ce processus.
pub async fn ensure_indexes() {
    let coll = collection().await;
    let unique_active = IndexModel::builder()
        .keys(doc! {"universe_id": 1, "participants": 1})
        .options(IndexOptions::builder().unique(true).partial_filter_expression(doc! {"active": true}).name("one_active_trade_per_player".to_string()).build())
        .build();
    let others = [doc! {"universe_id": 1, "status": 1}, doc! {"a.user_id": 1}, doc! {"b.user_id": 1}, doc! {"active": 1, "status": 1, "updated_at": 1}];
    if let Err(e) = coll.create_index(unique_active).await {
        eprintln!("Could not create the unique index on `{TRADES_COLLECTION_NAME}`: {e:?}");
    }
    for keys in others {
        if let Err(e) = coll.create_index(IndexModel::builder().keys(keys).build()).await {
            eprintln!("Could not create an index on `{TRADES_COLLECTION_NAME}`: {e:?}");
        }
    }
}

/// Vrai si l'erreur est une violation d'index unique (E11000).
pub fn is_duplicate_key(e: &mongodb::error::Error) -> bool {
    use mongodb::error::{ErrorKind, WriteFailure};
    match e.kind.as_ref() {
        ErrorKind::Write(WriteFailure::WriteError(w)) => w.code == 11000,
        ErrorKind::Command(c) => c.code == 11000,
        _ => false,
    }
}

pub async fn insert(trade: &Trade) -> mongodb::error::Result<()> {
    collection().await.insert_one(trade).await.map(|_| ())
}

pub async fn get(universe_id: ObjectId, id: ObjectId) -> mongodb::error::Result<Option<Trade>> {
    collection().await.find_one(by_id(universe_id, id)).await
}

/// Échange actif (`pending` ou `open`) d'un joueur, qu'il soit proposant ou destinataire.
pub async fn active_of(universe_id: ObjectId, user_id: u64) -> mongodb::error::Result<Option<Trade>> {
    collection().await.find_one(doc! {"universe_id": universe_id, "participants": user_id.to_string(), "active": true}).await
}

/// Propositions reçues par `user_id`, encore en attente.
pub async fn pending_for(universe_id: ObjectId, user_id: u64) -> mongodb::error::Result<Vec<Trade>> {
    collection()
        .await
        .find(doc! {"universe_id": universe_id, "b.user_id": user_id.to_string(), "status": "pending", "active": true})
        .await?
        .try_collect()
        .await
}

/// Dernier échange terminé de `user_id` depuis `since` (secondes UNIX).
pub async fn last_finished(universe_id: ObjectId, user_id: u64, since: u64) -> mongodb::error::Result<Option<Trade>> {
    collection()
        .await
        .find_one(doc! {"universe_id": universe_id, "participants": user_id.to_string(), "active": false, "updated_at": {"$gte": since as i64}})
        .sort(doc! {"updated_at": -1})
        .await
}

/// Le joueur a-t-il un échange `open` dont la dernière action est postérieure à `cutoff` ?
/// Un échange inactif depuis plus longtemps est expiré, même si le balayage ne l'a pas encore vu.
pub async fn has_open_trade(universe_id: ObjectId, user_id: u64, cutoff: u64) -> mongodb::error::Result<bool> {
    let found = collection()
        .await
        .find_one(doc! {"universe_id": universe_id, "participants": user_id.to_string(), "active": true, "status": "open", "updated_at": {"$gt": cutoff as i64}})
        .await?;
    Ok(found.is_some())
}

/// Échanges actifs arrivés à échéance : propositions dont `expires_at` est passé, échanges
/// ouverts dont la dernière action date de `cutoff` ou avant.
pub async fn overdue(now: u64, cutoff: u64) -> mongodb::error::Result<Vec<Trade>> {
    collection()
        .await
        .find(doc! {"active": true, "$or": [
            {"status": "pending", "expires_at": {"$lte": now as i64}},
            {"status": "open", "updated_at": {"$lte": cutoff as i64}},
        ]})
        .await?
        .try_collect()
        .await
}

/// Applique `update` si l'échange correspond encore à `filter` ; renvoie le document modifié.
pub async fn update_if(filter: Document, update: Document) -> mongodb::error::Result<Option<Trade>> {
    collection().await.find_one_and_update(filter, update).return_document(ReturnDocument::After).await
}

/// Même chose dans une transaction.
pub async fn update_if_with_session(session: &mut ClientSession, filter: Document, update: Document) -> mongodb::error::Result<Option<Trade>> {
    collection().await.find_one_and_update(filter, update).return_document(ReturnDocument::After).session(session).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_are_stored_in_lowercase() {
        for (s, name) in [
            (TradeStatus::Pending, "pending"),
            (TradeStatus::Open, "open"),
            (TradeStatus::Done, "done"),
            (TradeStatus::Cancelled, "cancelled"),
            (TradeStatus::Declined, "declined"),
            (TradeStatus::Expired, "expired"),
        ] {
            assert_eq!(mongodb::bson::to_bson(&s).unwrap(), mongodb::bson::Bson::String(name.into()));
            assert_eq!(s.as_str(), name);
        }
    }

    #[test]
    fn user_ids_are_stored_as_strings() {
        let t = Trade {
            _id: ObjectId::new(),
            universe_id: ObjectId::new(),
            a: TradeSide::new(11),
            b: TradeSide::new(12),
            status: TradeStatus::Pending,
            place_id: 5,
            version: 0,
            created_at: 1,
            updated_at: 1,
            expires_at: Some(121),
            participants: vec![11, 12],
            active: true,
        };
        let d = mongodb::bson::to_document(&t).unwrap();
        assert_eq!(d.get_document("a").unwrap().get_str("user_id").unwrap(), "11");
        assert_eq!(d.get_str("place_id").unwrap(), "5");
        assert_eq!(d.get_array("participants").unwrap().len(), 2);
        let back: Trade = mongodb::bson::from_document(d).unwrap();
        assert_eq!(back, t);
    }
}
