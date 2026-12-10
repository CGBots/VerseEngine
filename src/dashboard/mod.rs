//! # Tableau de bord de l'univers (équipe seulement)
//!
//! Voir `docs/activity/DASHBOARD_SPEC.md`. Monnaie en circulation, objets les plus échangés,
//! joueurs actifs, lieux les plus visités et exploration de la carte. Partagé par l'activité
//! (`activity::dashboard_api`, fenêtre « Tableau de bord » du mode admin) et la commande
//! Discord `/tableau_de_bord` ([`command`]).
//!
//! - [`logic`] : calculs purs (période, classements, exploration), testés ;
//! - [`queries`] : agrégations MongoDB (seules les lignes groupées reviennent au bot) ;
//! - [`build`] : assemble le tout, requêtes indépendantes en parallèle.
//!
//! Les pourcentages d'exploration ne doivent **jamais** être montrés aux joueurs.

pub mod command;
pub mod logic;
pub mod queries;

use mongodb::bson::oid::ObjectId;

use crate::database::audit_log::retention_secs;
use logic::{Dashboard, Period, TOP};

pub use queries::ensure_indexes;

/// Tableau de bord de l'univers pour `period`, calculé à l'instant `now` (secondes UNIX).
pub async fn build(universe_id: ObjectId, period: Period, now: u64) -> mongodb::error::Result<Dashboard> {
    let since = period.since(now);
    // Monnaie : l'objet désigné, s'il existe encore dans cet univers (comme `shop::service::currency_of`).
    let currency = queries::currency_item(universe_id).await?;
    let currency_id = currency.as_ref().map(|c| c.0);

    let currency_rows = async {
        match currency_id {
            Some(id) => queries::currency(universe_id, id, TOP).await.map(Some),
            None => Ok(None),
        }
    };
    let (currency_rows, traded, active, places, map) = tokio::try_join!(
        currency_rows,
        queries::traded(universe_id, since, currency_id),
        queries::active(universe_id, since),
        queries::places(universe_id, since, TOP),
        queries::map_data(universe_id),
    )?;

    let place_ids = map.places.keys().copied().collect();
    Ok(Dashboard {
        period,
        generated_at: now,
        since,
        retention_days: retention_secs(std::env::var("AUDIT_RETENTION_DAYS").ok().as_deref()) / 86_400,
        currency: match (currency, currency_rows) {
            (Some((_, name)), Some((sums, holders))) => Some(logic::currency_stats(name, &sums, holders)),
            _ => None,
        },
        traded: logic::rank_traded(traded, TOP),
        activity: logic::activity(&active, &map.characters, map.characters.len() as u64, TOP),
        places: logic::rank_places(places, &map.places, TOP),
        exploration: logic::exploration(&place_ids, &map.roads, &map.explorers, &map.characters),
    })
}

/// Test d'intégration MongoDB : univers de test semé (monnaie, inventaires, journal, carte),
/// tableau calculé, puis tout est supprimé.
#[cfg(test)]
mod integration {
    use super::*;
    use crate::database::audit_log::{insert, secs_to_datetime, AuditEntry, AuditItem, AuditPlace};
    use crate::database::db_client::get_db_client;
    use crate::database::db_namespace::*;
    use crate::test_support::{block_on, random_id};
    use mongodb::bson::{doc, Document};

    fn entry(u: ObjectId, at: u64, kind: &str, actor: u64, items: Vec<AuditItem>) -> AuditEntry {
        AuditEntry {
            id: ObjectId::new(),
            universe_id: u,
            at: secs_to_datetime(at),
            kind: kind.into(),
            actor: Some(actor.to_string()),
            actor_name: None,
            place: None,
            target: None,
            items,
            details: Document::new(),
        }
    }

    fn line(id: ObjectId, name: &str, amount: i64, dir: &str) -> AuditItem {
        AuditItem { item_id: Some(id), name: name.into(), amount, dir: Some(dir.into()) }
    }

    #[test]
    #[ignore = "integration test: needs a running MongoDB (MONGODB_* env vars); run with --ignored"]
    fn the_dashboard_is_computed_from_seeded_data() {
        block_on(async {
            let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
            let u = ObjectId::new();
            let (gold, bread, chest) = (ObjectId::new(), ObjectId::new(), ObjectId::new());
            let (alice, bob, carl, admin) = (random_id(), random_id(), random_id(), random_id());
            let (alice_c, bob_c, carl_c) = (ObjectId::new(), ObjectId::new(), ObjectId::new());
            let (p1, p2, p3) = (random_id(), random_id(), random_id());
            let (r1, r2) = (random_id(), random_id());
            let now = crate::trade::service::now_secs();

            // Univers complet : un document partiel ferait échouer, pendant ce test, la relecture de
            // tous les univers par les autres tests (file de craft au démarrage).
            crate::database::universe::Universe { weather_climate: None, year_days: None,
                universe_id: u,
                name: "dashboard test".into(),
                creator_id: random_id(),
                global_time_modifier: 100,
                time_origin_timestamp: 0,
                creation_timestamp: 0, fog_enabled: false, theft_delay_secs: crate::database::universe::DEFAULT_THEFT_DELAY_SECS, theft_ping_victim: false, currency_item_id: Some(gold), travel_attempt_cooldown_secs: crate::database::universe::DEFAULT_TRAVEL_ATTEMPT_COOLDOWN_SECS
            }.insert_universe().await.unwrap();
            db.collection::<Document>(ITEM_COLLECTION_NAME).insert_one(doc! {"_id": gold, "universe_id": u, "item_name": "Or"}).await.unwrap();
            let chars = db.collection::<Document>(CHARACTERS_COLLECTION_NAME);
            for (id, user, name) in [(alice_c, alice, "Alice"), (bob_c, bob, "Bob"), (carl_c, carl, "Carl")] {
                chars.insert_one(doc! {"_id": id, "universe_id": u, "user_id": user.to_string(), "name": name, "stats": []}).await.unwrap();
            }
            let inv = db.collection::<Document>(INVENTORY_COLLECTION_NAME);
            for (holder_type, holder, q) in [("Character", alice_c, 100i64), ("Character", bob_c, 40), ("Item", chest, 25), ("Character", carl_c, 0)] {
                inv.insert_one(doc! {"universe_id": u, "holder": {"holder_type": holder_type, "holder_id": holder}, "item_id": gold, "quantity": q}).await.unwrap();
            }
            inv.insert_one(doc! {"universe_id": u, "holder": {"holder_type": "Character", "holder_id": alice_c}, "item_id": bread, "quantity": 9i64}).await.unwrap();

            // Journal : achats (la monnaie est ignorée), échange, voyages, réglage d'admin, et une
            // entrée hors période.
            insert(&entry(u, now - 60, "shop.buy", alice, vec![line(bread, "Pain", 3, "in"), line(gold, "Or", 30, "out")])).await.unwrap();
            insert(&entry(u, now - 50, "shop.sell", bob, vec![line(bread, "Pain", 2, "out"), line(gold, "Or", 10, "in")])).await.unwrap();
            insert(&entry(u, now - 40, "trade.done", bob, vec![line(gold, "Or", 5, "out"), line(bread, "Pain", 1, "in")])).await.unwrap();
            let mut arrive = entry(u, now - 30, "travel.arrive", alice, vec![]);
            arrive.place = Some(AuditPlace { id: Some(p2.to_string()), road_id: None, name: "Ancien nom".into() });
            arrive.details = doc! {"members": [alice.to_string(), carl.to_string()]};
            insert(&arrive).await.unwrap();
            insert(&entry(u, now - 20, "settings.universe", admin, vec![])).await.unwrap();
            insert(&entry(u, now - 10 * 86_400, "shop.buy", carl, vec![line(bread, "Pain", 50, "in")])).await.unwrap();

            // Carte : p1 —r1— p2 —r2(secrète)— p3 ; Alice a emprunté r1.
            let places = db.collection::<Document>(PLACES_COLLECTION_NAME);
            for (p, name) in [(p1, "Port"), (p2, "Forêt"), (p3, "Grotte")] {
                places.insert_one(doc! {"universe_id": u, "category_id": p.to_string(), "name": name}).await.unwrap();
            }
            let roads = db.collection::<Document>(ROADS_COLLECTION_NAME);
            roads.insert_one(doc! {"universe_id": u, "channel_id": r1.to_string(), "place_one_id": p1.to_string(), "place_two_id": p2.to_string(), "secret": false}).await.unwrap();
            roads.insert_one(doc! {"universe_id": u, "channel_id": r2.to_string(), "place_one_id": p2.to_string(), "place_two_id": p3.to_string(), "secret": true}).await.unwrap();
            crate::database::known_roads::remember_road(u, &[alice], r1).await.unwrap();

            ensure_indexes().await;
            let week = build(u, Period::Week, now).await;
            let all = build(u, Period::All, now).await;

            for name in [UNIVERSES_COLLECTION_NAME] {
                db.collection::<Document>(name).delete_many(doc! {"_id": u}).await.unwrap();
            }
            for name in [ITEM_COLLECTION_NAME, CHARACTERS_COLLECTION_NAME, INVENTORY_COLLECTION_NAME, AUDIT_LOG_COLLECTION_NAME, PLACES_COLLECTION_NAME, ROADS_COLLECTION_NAME, KNOWN_ROADS_COLLECTION_NAME] {
                db.collection::<Document>(name).delete_many(doc! {"universe_id": u}).await.unwrap();
            }

            let d = week.unwrap();
            let c = d.currency.expect("currency");
            assert_eq!((c.name.as_str(), c.total, c.in_characters, c.in_containers), ("Or", 165, 140, 25));
            assert_eq!(c.holders.iter().map(|h| (h.name.as_str(), h.amount)).collect::<Vec<_>>(), vec![("Alice", 100), ("Bob", 40)]);

            let names: Vec<_> = d.traded.iter().map(|i| (i.name.as_str(), i.quantity, i.operations)).collect();
            assert_eq!(names, vec![("Pain", 6, 3), ("Or", 5, 1)], "currency counted in trades, not as a shop price");

            // Alice (acheteuse, voyage), Bob (vente, échange), Carl (membre du groupe) ; pas l'admin.
            assert_eq!((d.activity.active, d.activity.characters), (3, 3));
            let mut top: Vec<_> = d.activity.top.iter().map(|p| (p.name.as_str(), p.operations)).collect();
            top.sort();
            assert_eq!(top, vec![("Alice", 2), ("Bob", 2)], "Carl only travelled with Alice");

            assert_eq!(d.places.len(), 1);
            assert_eq!((d.places[0].name.as_str(), d.places[0].arrivals, d.places[0].travellers), ("Forêt", 1, 2));

            let e = &d.exploration;
            assert_eq!((e.places, e.discoverable, e.discovered, e.percent), (3, 2, 2, 100.0));
            assert_eq!((e.secret_roads, e.secret_found), (1, 0));
            assert_eq!(e.players[0].name, "Alice");
            assert_eq!(e.players[0].percent, 100.0);
            assert_eq!(e.players[1].percent, 0.0);

            let all = all.unwrap();
            assert_eq!(all.traded[0].quantity, 56, "the old purchase is in « all »");
            assert_eq!(all.since, None);
        });
    }
}
