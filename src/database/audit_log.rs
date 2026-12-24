//! Collection `audit_log` : journal des opérations de jeu, lu par les admins (`/journal`).
//! Voir `docs/activity/AUDIT_SPEC.md` et `crate::audit` (écriture en tâche de fond).
//!
//! Les identifiants Discord sont des chaînes (comme ailleurs en base) ; les noms (personnage,
//! lieu, objets) sont **figés** à l'écriture : un renommage ne réécrit pas l'histoire. Les
//! entrées disparaissent d'elles-mêmes après `AUDIT_RETENTION_DAYS` jours (index TTL sur `at`).

use futures::TryStreamExt;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, DateTime, Document};
use mongodb::options::IndexOptions;
use mongodb::{Collection, IndexModel};
use serde::{Deserialize, Serialize};

use crate::database::db_client::get_db_client;
use crate::database::db_namespace::{AUDIT_LOG_COLLECTION_NAME, VERSEENGINE_DB_NAME};

/// Conservation par défaut (jours).
pub const DEFAULT_RETENTION_DAYS: u64 = 90;
/// Nom de l'index TTL (pour le retrouver et le modifier).
const TTL_INDEX_NAME: &str = "audit_ttl_at";

/// Lieu de l'opération : un lieu (`id` = catégorie) ou une route (`road_id` = salon).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct AuditPlace {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub road_id: Option<String>,
    pub name: String,
}

/// Cible de l'opération (`player`, `container`, `place`, `road`, `item`, `recipe`, `track`…).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct AuditTarget {
    pub kind: String,
    pub id: String,
    pub name: String,
}

/// Objet concerné. `dir` : `in` (reçu par l'acteur), `out` (donné, consommé), absent sinon.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct AuditItem {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<ObjectId>,
    pub name: String,
    pub amount: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
}

/// Une ligne du journal.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct AuditEntry {
    #[serde(rename = "_id")]
    pub id: ObjectId,
    pub universe_id: ObjectId,
    pub at: DateTime,
    /// `<domaine>.<action>` (ex. `trade.done`).
    pub kind: String,
    /// Qui agit (identifiant Discord) ; `None` : le bot (expiration, balayage).
    pub actor: Option<String>,
    pub actor_name: Option<String>,
    pub place: Option<AuditPlace>,
    pub target: Option<AuditTarget>,
    #[serde(default)]
    pub items: Vec<AuditItem>,
    #[serde(default)]
    pub details: Document,
}

/// Filtres de lecture (tous facultatifs sauf l'univers).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AuditQuery {
    pub universe_id: ObjectId,
    /// Joueur : auteur **ou** cible de l'opération (un litige concerne les deux côtés).
    pub actor: Option<u64>,
    /// Domaine (`trade`) ou type complet (`trade.done`).
    pub kind_prefix: Option<String>,
    /// Bornes de `at` (secondes UNIX) : `since` incluse, `until` incluse.
    pub since: Option<u64>,
    pub until: Option<u64>,
    /// Lieu (catégorie) où l'opération a eu lieu.
    pub place_id: Option<u64>,
}

impl AuditQuery {
    /// Filtre MongoDB. Le type est un préfixe ancré (`^trade\.`) : l'index `(universe_id, kind)`
    /// sert, et `trade` ne prend jamais `trader.x`.
    pub fn filter(&self) -> Document {
        let mut f = doc! {"universe_id": self.universe_id};
        if let Some(actor) = self.actor {
            let id = actor.to_string();
            f.insert("$or", vec![doc! {"actor": &id}, doc! {"target.kind": "player", "target.id": &id}]);
        }
        if let Some(prefix) = self.kind_prefix.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
            let anchored = if prefix.contains('.') { prefix.to_string() } else { format!("{prefix}.") };
            f.insert("kind", doc! {"$regex": format!("^{}", regex::escape(&anchored))});
        }
        let mut at = Document::new();
        if let Some(since) = self.since {
            at.insert("$gte", secs_to_datetime(since));
        }
        if let Some(until) = self.until {
            at.insert("$lte", secs_to_datetime(until));
        }
        if !at.is_empty() {
            f.insert("at", at);
        }
        if let Some(place) = self.place_id {
            f.insert("place.id", place.to_string());
        }
        f
    }
}

/// Secondes UNIX → date BSON (saturée : jamais de dépassement).
pub fn secs_to_datetime(secs: u64) -> DateTime {
    DateTime::from_millis((secs.min(i64::MAX as u64 / 1000) as i64) * 1000)
}

/// Durée de conservation lue dans `AUDIT_RETENTION_DAYS` (en secondes). Valeur absente, nulle ou
/// illisible : 90 jours (un journal qui s'efface aussitôt ne servirait à rien).
pub fn retention_secs(raw: Option<&str>) -> u64 {
    let days = raw.and_then(|r| r.trim().parse::<u64>().ok()).filter(|d| *d > 0 && *d <= 36_500).unwrap_or(DEFAULT_RETENTION_DAYS);
    days * 86_400
}

async fn collection() -> Collection<AuditEntry> {
    get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<AuditEntry>(AUDIT_LOG_COLLECTION_NAME)
}

pub async fn insert(entry: &AuditEntry) -> mongodb::error::Result<()> {
    collection().await.insert_one(entry).await?;
    crate::metrics::counters::action(&entry.kind);
    Ok(())
}

/// Entrées correspondant à `query`, la plus récente d'abord, `skip` puis au plus `limit`.
pub async fn find(query: &AuditQuery, skip: u64, limit: i64) -> mongodb::error::Result<Vec<AuditEntry>> {
    collection().await.find(query.filter()).sort(doc! {"at": -1, "_id": -1}).skip(skip).limit(limit).await?.try_collect().await
}

/// Une entrée telle qu'enregistrée (document brut), si elle appartient à l'univers.
pub async fn get_raw(universe_id: ObjectId, id: ObjectId) -> mongodb::error::Result<Option<Document>> {
    get_db_client()
        .await
        .database(VERSEENGINE_DB_NAME)
        .collection::<Document>(AUDIT_LOG_COLLECTION_NAME)
        .find_one(doc! {"_id": id, "universe_id": universe_id})
        .await
}

pub async fn count(query: &AuditQuery) -> mongodb::error::Result<u64> {
    collection().await.count_documents(query.filter()).await
}

/// Que faire de l'index TTL existant (clé `{at: 1}`) ?
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TtlAction {
    Create,
    Keep,
    /// Même clé, autre durée : `collMod` (repli : suppression puis recréation).
    Modify,
}

pub fn ttl_action(existing: Option<Option<u64>>, wanted: u64) -> TtlAction {
    match existing {
        None => TtlAction::Create,
        Some(Some(secs)) if secs == wanted => TtlAction::Keep,
        Some(_) => TtlAction::Modify,
    }
}

/// Crée les index (dont le TTL sur `at`) et met la durée du TTL à jour si elle a changé. Les
/// échecs sont journalisés : le journal reste écrit, seulement plus lent à lire.
pub async fn ensure_indexes() {
    let coll = collection().await;
    let plain = |keys: Document| IndexModel::builder().keys(keys).build();
    for index in [
        plain(doc! {"universe_id": 1, "at": -1}),
        plain(doc! {"universe_id": 1, "actor": 1, "at": -1}),
        plain(doc! {"universe_id": 1, "kind": 1, "at": -1}),
        plain(doc! {"universe_id": 1, "place.id": 1, "at": -1}),
    ] {
        if let Err(e) = coll.create_index(index).await {
            tracing::warn!(error = %e, "audit : index non créé");
        }
    }

    let wanted = retention_secs(std::env::var("AUDIT_RETENTION_DAYS").ok().as_deref());
    let existing = match coll.list_indexes().await {
        Ok(cursor) => cursor.try_collect::<Vec<IndexModel>>().await.unwrap_or_default(),
        Err(_) => vec![],
    };
    let ttl = existing.iter().find(|i| i.keys.len() == 1 && i.keys.contains_key("at"));
    let current = ttl.map(|i| i.options.as_ref().and_then(|o| o.expire_after).map(|d| d.as_secs()));
    let create = || {
        IndexModel::builder()
            .keys(doc! {"at": 1})
            .options(IndexOptions::builder().expire_after(std::time::Duration::from_secs(wanted)).name(TTL_INDEX_NAME.to_string()).build())
            .build()
    };
    match ttl_action(current, wanted) {
        TtlAction::Keep => {}
        TtlAction::Create => {
            if let Err(e) = coll.create_index(create()).await {
                tracing::warn!(error = %e, "audit : index TTL non créé");
            }
        }
        TtlAction::Modify => {
            let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
            let cmd = doc! {"collMod": AUDIT_LOG_COLLECTION_NAME, "index": {"keyPattern": {"at": 1}, "expireAfterSeconds": wanted as i64}};
            if let Err(e) = db.run_command(cmd).await {
                tracing::warn!(error = %e, "audit : collMod refusé, index TTL recréé");
                let name = ttl.and_then(|i| i.options.as_ref()).and_then(|o| o.name.clone());
                if let Some(name) = name {
                    let _ = coll.drop_index(name).await;
                }
                if let Err(e) = coll.create_index(create()).await {
                    tracing::warn!(error = %e, "audit : index TTL non recréé");
                }
            }
            tracing::info!(days = wanted / 86_400, "audit : durée de conservation mise à jour");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retention_defaults_to_ninety_days() {
        assert_eq!(retention_secs(None), 90 * 86_400);
        assert_eq!(retention_secs(Some("30")), 30 * 86_400);
        assert_eq!(retention_secs(Some(" 7 ")), 7 * 86_400);
        for bad in ["0", "-3", "abc", "", "99999999"] {
            assert_eq!(retention_secs(Some(bad)), 90 * 86_400, "{bad}");
        }
    }

    #[test]
    fn the_ttl_index_is_created_kept_or_modified() {
        assert_eq!(ttl_action(None, 100), TtlAction::Create);
        assert_eq!(ttl_action(Some(Some(100)), 100), TtlAction::Keep);
        assert_eq!(ttl_action(Some(Some(50)), 100), TtlAction::Modify);
        assert_eq!(ttl_action(Some(None), 100), TtlAction::Modify, "an index on `at` without TTL");
    }

    #[test]
    fn filters_are_built_from_the_query() {
        let u = ObjectId::new();
        assert_eq!(AuditQuery { universe_id: u, ..Default::default() }.filter(), doc! {"universe_id": u});
        let q = AuditQuery { universe_id: u, actor: Some(42), kind_prefix: Some("trade".into()), since: Some(10), until: Some(20), place_id: Some(7) };
        let f = q.filter();
        assert_eq!(f.get_array("$or").unwrap().len(), 2);
        assert_eq!(f.get_document("kind").unwrap().get_str("$regex").unwrap(), r"^trade\.");
        let at = f.get_document("at").unwrap();
        assert_eq!(at.get_datetime("$gte").unwrap().timestamp_millis(), 10_000);
        assert_eq!(at.get_datetime("$lte").unwrap().timestamp_millis(), 20_000);
        assert_eq!(f.get_str("place.id").unwrap(), "7");
        let exact = AuditQuery { universe_id: u, kind_prefix: Some("theft.done".into()), ..Default::default() }.filter();
        assert_eq!(exact.get_document("kind").unwrap().get_str("$regex").unwrap(), r"^theft\.done");
        let blank = AuditQuery { universe_id: u, kind_prefix: Some("  ".into()), ..Default::default() }.filter();
        assert!(!blank.contains_key("kind"));
    }

    #[test]
    fn an_entry_round_trips() {
        let e = AuditEntry {
            id: ObjectId::new(),
            universe_id: ObjectId::new(),
            at: secs_to_datetime(1_700_000_000),
            kind: "trade.done".into(),
            actor: Some("12".into()),
            actor_name: Some("Alice".into()),
            place: Some(AuditPlace { id: Some("5".into()), road_id: None, name: "Port".into() }),
            target: Some(AuditTarget { kind: "player".into(), id: "13".into(), name: "Bob".into() }),
            items: vec![AuditItem { item_id: Some(ObjectId::new()), name: "pain".into(), amount: 3, dir: Some("in".into()) }],
            details: doc! {"version": 2},
        };
        let d = mongodb::bson::to_document(&e).unwrap();
        assert!(!d.get_document("place").unwrap().contains_key("road_id"));
        assert_eq!(mongodb::bson::from_document::<AuditEntry>(d).unwrap(), e);
        assert_eq!(secs_to_datetime(u64::MAX).timestamp_millis() / 1000, i64::MAX / 1000);
    }
}

/// Test d'intégration MongoDB : écriture puis lecture filtrée et paginée.
#[cfg(test)]
mod integration {
    use super::*;
    use crate::test_support::{block_on, random_id};

    fn entry(universe_id: ObjectId, at: u64, kind: &str, actor: u64, place: u64) -> AuditEntry {
        AuditEntry {
            id: ObjectId::new(),
            universe_id,
            at: secs_to_datetime(at),
            kind: kind.into(),
            actor: Some(actor.to_string()),
            actor_name: Some("A".into()),
            place: Some(AuditPlace { id: Some(place.to_string()), road_id: None, name: "P".into() }),
            target: None,
            items: vec![],
            details: Document::new(),
        }
    }

    #[test]
    #[ignore = "integration test: needs a running MongoDB (MONGODB_* env vars); run with --ignored"]
    fn entries_are_filtered_and_paginated() {
        block_on(async {
            ensure_indexes().await;
            let u = ObjectId::new();
            let (alice, bob, place) = (random_id(), random_id(), random_id());
            let now = 1_800_000_000;
            for i in 0..5 {
                insert(&entry(u, now - i, "trade.done", alice, place)).await.unwrap();
            }
            insert(&entry(u, now - 100, "travel.start", bob, place + 1)).await.unwrap();
            let mut targeted = entry(u, now - 200, "theft.done", bob, place);
            targeted.target = Some(AuditTarget { kind: "player".into(), id: alice.to_string(), name: "A".into() });
            insert(&targeted).await.unwrap();
            // Autre univers : jamais lu.
            insert(&entry(ObjectId::new(), now, "trade.done", alice, place)).await.unwrap();

            let q = |f: fn(&mut AuditQuery)| {
                let mut q = AuditQuery { universe_id: u, ..Default::default() };
                f(&mut q);
                q
            };
            let all = q(|_| {});
            assert_eq!(count(&all).await.unwrap(), 7);
            let page1 = find(&all, 0, 3).await.unwrap();
            let page3 = find(&all, 6, 3).await.unwrap();
            assert_eq!(page1.len(), 3);
            assert_eq!(page1[0].at, secs_to_datetime(now), "newest first");
            assert_eq!(page3.len(), 1);
            assert_eq!(page3[0].kind, "theft.done", "oldest last");

            let mut by_alice = all.clone();
            by_alice.actor = Some(alice);
            assert_eq!(count(&by_alice).await.unwrap(), 6, "author or target");
            assert_eq!(count(&q(|q| q.kind_prefix = Some("travel".into()))).await.unwrap(), 1);
            let mut since = all.clone();
            since.since = Some(now - 3);
            assert_eq!(count(&since).await.unwrap(), 4);
            let mut at_place = all.clone();
            at_place.place_id = Some(place + 1);
            assert_eq!(find(&at_place, 0, 15).await.unwrap()[0].kind, "travel.start");

            let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
            db.collection::<Document>(AUDIT_LOG_COLLECTION_NAME).delete_many(doc! {"universe_id": u}).await.unwrap();
            db.collection::<Document>(AUDIT_LOG_COLLECTION_NAME).delete_many(doc! {"actor": alice.to_string()}).await.unwrap();
        });
    }
}
