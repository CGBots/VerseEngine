//! Lectures en base du tableau de bord : agrégations MongoDB qui ne renvoient que des lignes
//! déjà groupées (le journal peut être gros), et lecture des petites collections de la carte.
//! Les pipelines sont construits par des fonctions pures (testées) séparées de leur exécution.

use std::collections::{HashMap, HashSet};

use futures::TryStreamExt;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, Bson, Document, Regex};
use mongodb::{Collection, IndexModel};

use super::logic::{ActorRow, Explorer, Holder, PlaceRow, RoadLink, TradedRow, PLAYER_DOMAINS, PLAYER_KINDS, SHOP_KINDS, STAFF_KINDS, TRADED_KINDS};
use crate::database::audit_log::secs_to_datetime;
use crate::database::db_client::get_db_client;
use crate::database::db_namespace::*;

async fn coll(name: &str) -> Collection<Document> {
    get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<Document>(name)
}

/// Nombre lu dans un résultat d'agrégation (`$sum` rend un entier 32 ou 64 bits, ou un réel).
fn num(d: &Document, key: &str) -> i64 {
    match d.get(key) {
        Some(Bson::Int32(n)) => *n as i64,
        Some(Bson::Int64(n)) => *n,
        Some(Bson::Double(f)) => *f as i64,
        _ => 0,
    }
}

fn text(d: &Document, key: &str) -> Option<String> {
    match d.get(key) {
        Some(Bson::String(s)) => Some(s.clone()),
        Some(Bson::ObjectId(id)) => Some(id.to_hex()),
        Some(Bson::Int64(n)) => Some(n.to_string()),
        Some(Bson::Int32(n)) => Some(n.to_string()),
        _ => None,
    }
}

/// Index `(universe_id, item_id)` de l'inventaire : la monnaie en circulation se lit sans
/// parcourir tous les inventaires. Un échec est seulement journalisé (lecture plus lente).
pub async fn ensure_indexes() {
    let index = IndexModel::builder().keys(doc! {"universe_id": 1, "item_id": 1}).build();
    if let Err(e) = coll(INVENTORY_COLLECTION_NAME).await.create_index(index).await {
        tracing::warn!(error = %e, "tableau de bord : index de l'inventaire non créé");
    }
}

/// Filtre commun du journal : univers, types, période.
pub fn audit_match(universe_id: ObjectId, kinds: Bson, since: Option<u64>) -> Document {
    let mut m = doc! {"universe_id": universe_id, "kind": kinds};
    if let Some(since) = since {
        m.insert("at", doc! {"$gte": secs_to_datetime(since)});
    }
    m
}

// ---------------------------------------------------------------------------
// Monnaie
// ---------------------------------------------------------------------------

/// Monnaie de l'univers (`Universe.currency_item_id`) : identifiant et nom, si l'objet existe
/// encore dans cet univers (même règle que `shop::service::currency_of`).
pub async fn currency_item(universe_id: ObjectId) -> mongodb::error::Result<Option<(ObjectId, String)>> {
    let universe = coll(UNIVERSES_COLLECTION_NAME).await.find_one(doc! {"_id": universe_id}).projection(doc! {"currency_item_id": 1}).await?;
    let Some(id) = universe.and_then(|u| u.get_object_id("currency_item_id").ok()) else { return Ok(None) };
    let item = coll(ITEM_COLLECTION_NAME).await.find_one(doc! {"_id": id, "universe_id": universe_id}).projection(doc! {"item_name": 1}).await?;
    Ok(item.map(|i| (id, i.get_str("item_name").unwrap_or_default().to_string())))
}

pub fn currency_sums_pipeline(universe_id: ObjectId, currency: ObjectId) -> Vec<Document> {
    vec![
        doc! {"$match": {"universe_id": universe_id, "item_id": currency, "quantity": {"$gt": 0}}},
        doc! {"$group": {"_id": "$holder.holder_type", "total": {"$sum": "$quantity"}}},
    ]
}

pub fn currency_holders_pipeline(universe_id: ObjectId, currency: ObjectId, top: usize) -> Vec<Document> {
    vec![
        doc! {"$match": {"universe_id": universe_id, "item_id": currency, "quantity": {"$gt": 0}, "holder.holder_type": "Character"}},
        doc! {"$group": {"_id": "$holder.holder_id", "total": {"$sum": "$quantity"}}},
        doc! {"$sort": {"total": -1, "_id": 1}},
        doc! {"$limit": top as i64},
    ]
}

/// Sommes par type de détenteur, et plus gros détenteurs (personnages) avec leur nom.
pub async fn currency(universe_id: ObjectId, currency: ObjectId, top: usize) -> mongodb::error::Result<(Vec<(String, i64)>, Vec<Holder>)> {
    let inventory = coll(INVENTORY_COLLECTION_NAME).await;
    let sums: Vec<Document> = inventory.aggregate(currency_sums_pipeline(universe_id, currency)).await?.try_collect().await?;
    let sums = sums.iter().map(|d| (text(d, "_id").unwrap_or_default(), num(d, "total"))).collect();
    let rows: Vec<Document> = inventory.aggregate(currency_holders_pipeline(universe_id, currency, top)).await?.try_collect().await?;
    let ids: Vec<ObjectId> = rows.iter().filter_map(|d| d.get_object_id("_id").ok()).collect();
    let names: HashMap<ObjectId, String> = coll(CHARACTERS_COLLECTION_NAME)
        .await
        .find(doc! {"_id": {"$in": &ids}})
        .projection(doc! {"name": 1})
        .await?
        .try_collect::<Vec<Document>>()
        .await?
        .into_iter()
        .filter_map(|d| Some((d.get_object_id("_id").ok()?, d.get_str("name").ok()?.to_string())))
        .collect();
    let holders = rows
        .iter()
        .filter_map(|d| {
            let id = d.get_object_id("_id").ok()?;
            Some(Holder { name: names.get(&id).cloned().unwrap_or_else(|| "?".into()), amount: num(d, "total") })
        })
        .collect();
    Ok((sums, holders))
}

// ---------------------------------------------------------------------------
// Objets échangés
// ---------------------------------------------------------------------------

/// Une ligne par (objet, type) : quantité et nombre d'entrées. La monnaie est retirée des
/// entrées d'adminshop (c'est le prix). Les objets sans identifiant sont groupés par nom.
pub fn traded_pipeline(universe_id: ObjectId, since: Option<u64>, currency: Option<ObjectId>) -> Vec<Document> {
    let mut p = vec![doc! {"$match": audit_match(universe_id, Bson::Document(doc! {"$in": TRADED_KINDS.to_vec()}), since)}, doc! {"$unwind": "$items"}];
    if let Some(c) = currency {
        p.push(doc! {"$match": {"$nor": [{"kind": {"$in": SHOP_KINDS.to_vec()}, "items.item_id": c}]}});
    }
    p.push(doc! {"$group": {
        "_id": {"e": "$_id", "item": {"$ifNull": ["$items.item_id", "$items.name"]}, "kind": "$kind"},
        "q": {"$sum": "$items.amount"},
        "name": {"$last": "$items.name"},
        "at": {"$max": "$at"},
    }});
    p.push(doc! {"$sort": {"at": 1}});
    p.push(doc! {"$group": {
        "_id": {"item": "$_id.item", "kind": "$_id.kind"},
        "q": {"$sum": "$q"},
        "ops": {"$sum": 1},
        "name": {"$last": "$name"},
    }});
    p
}

pub async fn traded(universe_id: ObjectId, since: Option<u64>, currency: Option<ObjectId>) -> mongodb::error::Result<Vec<TradedRow>> {
    let rows: Vec<Document> = coll(AUDIT_LOG_COLLECTION_NAME).await.aggregate(traded_pipeline(universe_id, since, currency)).allow_disk_use(true).await?.try_collect().await?;
    Ok(rows
        .iter()
        .filter_map(|d| {
            let id = d.get_document("_id").ok()?;
            Some(TradedRow {
                key: text(id, "item").unwrap_or_default(),
                name: text(d, "name").unwrap_or_default(),
                kind: text(id, "kind").unwrap_or_default(),
                quantity: num(d, "q"),
                operations: num(d, "ops").max(0) as u64,
            })
        })
        .collect())
}

// ---------------------------------------------------------------------------
// Joueurs actifs
// ---------------------------------------------------------------------------

/// Types d'opérations de jeu : préfixes ancrés (l'index `(universe_id, kind, at)` sert) et types
/// précis.
pub fn player_kinds() -> Bson {
    let mut any: Vec<Bson> = PLAYER_DOMAINS.iter().map(|d| Bson::RegularExpression(Regex { pattern: format!(r"^{d}\."), options: String::new() })).collect();
    any.extend(PLAYER_KINDS.iter().map(|k| Bson::String(k.to_string())));
    Bson::Document(doc! {"$in": any, "$nin": STAFF_KINDS.to_vec()})
}

/// Un identifiant par ligne : acteur ou membre d'un groupe ; `ops` compte les fois où il agit.
pub fn active_pipeline(universe_id: ObjectId, since: Option<u64>) -> Vec<Document> {
    vec![
        doc! {"$match": audit_match(universe_id, player_kinds(), since)},
        doc! {"$project": {
            "actor": 1,
            "who": {"$setUnion": [
                {"$cond": [{"$eq": [{"$type": "$actor"}, "string"]}, ["$actor"], []]},
                {"$cond": [{"$isArray": "$details.members"}, "$details.members", []]},
            ]},
        }},
        doc! {"$unwind": "$who"},
        doc! {"$group": {"_id": "$who", "ops": {"$sum": {"$cond": [{"$eq": ["$who", "$actor"]}, 1, 0]}}}},
    ]
}

pub async fn active(universe_id: ObjectId, since: Option<u64>) -> mongodb::error::Result<Vec<ActorRow>> {
    let rows: Vec<Document> = coll(AUDIT_LOG_COLLECTION_NAME).await.aggregate(active_pipeline(universe_id, since)).allow_disk_use(true).await?.try_collect().await?;
    Ok(rows.iter().filter_map(|d| Some(ActorRow { user_id: text(d, "_id")?, operations: num(d, "ops").max(0) as u64 })).collect())
}

// ---------------------------------------------------------------------------
// Lieux visités
// ---------------------------------------------------------------------------

pub fn places_pipeline(universe_id: ObjectId, since: Option<u64>, top: usize) -> Vec<Document> {
    vec![
        doc! {"$match": audit_match(universe_id, Bson::String("travel.arrive".into()), since)},
        doc! {"$sort": {"at": 1}},
        doc! {"$group": {
            "_id": "$place.id",
            "arrivals": {"$sum": 1},
            "travellers": {"$sum": {"$max": [1, {"$size": {"$cond": [{"$isArray": "$details.members"}, "$details.members", []]}}]}},
            "name": {"$last": "$place.name"},
        }},
        doc! {"$sort": {"arrivals": -1, "travellers": -1}},
        // Marge : des lieux du classement peuvent avoir le même nombre d'arrivées.
        doc! {"$limit": (top * 2) as i64},
    ]
}

pub async fn places(universe_id: ObjectId, since: Option<u64>, top: usize) -> mongodb::error::Result<Vec<PlaceRow>> {
    let rows: Vec<Document> = coll(AUDIT_LOG_COLLECTION_NAME).await.aggregate(places_pipeline(universe_id, since, top)).allow_disk_use(true).await?.try_collect().await?;
    Ok(rows
        .iter()
        .map(|d| PlaceRow {
            place_id: text(d, "_id"),
            name: text(d, "name").unwrap_or_default(),
            arrivals: num(d, "arrivals").max(0) as u64,
            travellers: num(d, "travellers").max(0) as u64,
        })
        .collect())
}

// ---------------------------------------------------------------------------
// Carte et personnages
// ---------------------------------------------------------------------------

/// Ce que l'exploration lit : lieux (catégorie → nom), routes, routes connues des joueurs,
/// personnages (joueur → nom).
pub struct MapData {
    pub places: HashMap<u64, String>,
    pub roads: Vec<RoadLink>,
    pub explorers: Vec<Explorer>,
    pub characters: HashMap<u64, String>,
}

fn id_of(d: &Document, key: &str) -> Option<u64> {
    text(d, key)?.parse().ok()
}

pub async fn map_data(universe_id: ObjectId) -> mongodb::error::Result<MapData> {
    let find = |name: &'static str, projection: Document| async move {
        coll(name).await.find(doc! {"universe_id": universe_id}).projection(projection).await?.try_collect::<Vec<Document>>().await
    };
    let (places, roads, known, characters) = tokio::try_join!(
        find(PLACES_COLLECTION_NAME, doc! {"category_id": 1, "name": 1}),
        find(ROADS_COLLECTION_NAME, doc! {"channel_id": 1, "place_one_id": 1, "place_two_id": 1, "secret": 1}),
        find(KNOWN_ROADS_COLLECTION_NAME, doc! {"user_id": 1, "road_ids": 1, "map_completed_at": 1}),
        find(CHARACTERS_COLLECTION_NAME, doc! {"user_id": 1, "name": 1}),
    )?;
    Ok(MapData {
        places: places.iter().filter_map(|d| Some((id_of(d, "category_id")?, d.get_str("name").unwrap_or_default().to_string()))).collect(),
        roads: roads
            .iter()
            .filter_map(|d| Some(RoadLink { channel_id: id_of(d, "channel_id")?, a: id_of(d, "place_one_id")?, b: id_of(d, "place_two_id")?, secret: d.get_bool("secret").unwrap_or(false) }))
            .collect(),
        explorers: known
            .iter()
            .filter_map(|d| {
                let roads: HashSet<u64> = d.get_array("road_ids").map(|a| a.iter().filter_map(|b| b.as_str()?.parse().ok()).collect()).unwrap_or_default();
                Some(Explorer { user_id: id_of(d, "user_id")?, roads, completed: d.contains_key("map_completed_at") })
            })
            .collect(),
        characters: characters.iter().filter_map(|d| Some((id_of(d, "user_id")?, d.get_str("name").ok()?.to_string()))).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_audit_filter_uses_the_kind_index() {
        let u = ObjectId::new();
        let m = audit_match(u, Bson::String("travel.arrive".into()), Some(10));
        assert_eq!(m.keys().collect::<Vec<_>>(), vec!["universe_id", "kind", "at"]);
        assert_eq!(m.get_document("at").unwrap().get_datetime("$gte").unwrap().timestamp_millis(), 10_000);
        assert!(!audit_match(u, Bson::Null, None).contains_key("at"), "all the log");
    }

    #[test]
    fn the_currency_line_is_dropped_from_shop_entries_only() {
        let c = ObjectId::new();
        let p = traded_pipeline(ObjectId::new(), None, Some(c));
        let drop = p[2].get_document("$match").unwrap().get_array("$nor").unwrap()[0].as_document().unwrap().clone();
        assert_eq!(drop.get_object_id("items.item_id").unwrap(), c);
        assert_eq!(drop.get_document("kind").unwrap().get_array("$in").unwrap().len(), 2);
        assert_eq!(traded_pipeline(ObjectId::new(), None, None).len(), p.len() - 1, "no currency, nothing dropped");
    }

    #[test]
    fn staff_kinds_are_not_player_activity() {
        let k = player_kinds();
        let k = k.as_document().unwrap();
        let any = k.get_array("$in").unwrap();
        assert!(any.iter().any(|b| matches!(b, Bson::RegularExpression(r) if r.pattern == r"^travel\.")));
        assert!(any.contains(&Bson::String("shop.buy".into())));
        assert!(!any.iter().any(|b| matches!(b, Bson::RegularExpression(r) if r.pattern.contains("settings"))));
        assert!(k.get_array("$nin").unwrap().contains(&Bson::String("character.accept".into())));
    }
}
