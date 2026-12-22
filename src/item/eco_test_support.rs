//! Données de test de l'économie (objets, contenants, butin, craft, groupes) : univers à
//! identifiants aléatoires, pour les tests d'intégration MongoDB (`#[ignore = "needs MongoDB"]`).

use std::sync::Arc;

use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, Document};
use serenity::all::Http;

use crate::database::characters::Character;
use crate::database::db_client::get_db_client;
use crate::database::db_namespace::*;
use crate::database::inventory::{HolderType, Inventory};
use crate::database::tool::Tool;
use crate::database::travel::{SpaceType, TravelGroup};
use crate::database::universe::Universe;
use crate::test_support::random_id;

pub async fn db() -> mongodb::Database {
    get_db_client().await.database(VERSEENGINE_DB_NAME)
}

/// Faux Discord local : répond 404 après `ms`. Aucun réseau sortant.
pub async fn fake_discord(ms: u64) -> Arc<Http> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = l.accept().await else { return };
            tokio::spawn(async move {
                let mut b = [0u8; 8192];
                let _ = s.read(&mut b).await;
                tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
                let body = "{\"message\":\"x\",\"code\":0}";
                let _ = s
                    .write_all(format!("HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes())
                    .await;
            });
        }
    });
    Arc::new(serenity::http::HttpBuilder::new("x").proxy(format!("http://127.0.0.1:{port}")).ratelimiter_disabled(true).build())
}

/// Univers et serveur neufs : `(univers, serveur)`.
pub async fn universe() -> (ObjectId, u64) {
    let (u, guild) = (ObjectId::new(), random_id());
    Universe {
        weather_climate: None,
        year_days: None,
        universe_id: u,
        name: "eco-test".into(),
        creator_id: 1,
        global_time_modifier: 100,
        time_origin_timestamp: 0,
        creation_timestamp: 0,
        fog_enabled: false,
        theft_delay_secs: 0,
        theft_ping_victim: false,
        currency_item_id: None,
        travel_attempt_cooldown_secs: 1,
    }
    .insert_universe()
    .await
    .unwrap();
    let mut s = crate::database::server::Server::default();
    s.server_id(guild).universe_id(u);
    s.insert_server().await.unwrap();
    (u, guild)
}

/// Personnage de `user`, seul dans un groupe arrêté au lieu `place`.
pub async fn player(u: ObjectId, user: u64, place: u64) -> ObjectId {
    let c = Character { _id: ObjectId::new(), user_id: user, universe_id: u, name: format!("P{}", user % 1000), stats: vec![], description: None, image: None };
    db().await.collection::<Character>(CHARACTERS_COLLECTION_NAME).insert_one(&c).await.unwrap();
    TravelGroup { _id: ObjectId::new(), universe_id: u, actual_space_type: SpaceType::Place, actual_space_id: place, members: vec![user], ..Default::default() }
        .insert()
        .await
        .unwrap();
    c._id
}

/// Déplace le groupe de `user` au lieu `place`.
pub async fn move_to(u: ObjectId, user: u64, place: u64) {
    db().await
        .collection::<Document>(TRAVELS_COLLECTION_NAME)
        .update_one(doc! {"universe_id": u, "members": user.to_string()}, doc! {"$set": {"actual_space_id": place as i64}})
        .await
        .unwrap();
}

pub async fn item(u: ObjectId, name: &str) -> ObjectId {
    let id = ObjectId::new();
    db().await
        .collection::<Document>(ITEM_COLLECTION_NAME)
        .insert_one(doc! {"_id": id, "universe_id": u, "item_name": name, "item_usage": "None", "effects": [], "description": null,
            "secret_informations": null, "image": null, "wiki_post_id": null, "inventory_id": null, "inventory_size": 0_i64, "value": 1_i64})
        .await
        .unwrap();
    id
}

/// Quantité totale d'un objet dans l'univers, tous porteurs confondus.
pub async fn total(u: ObjectId, it: ObjectId) -> u64 {
    Inventory::get_all_holders_by_item_id(u, it).await.unwrap().iter().map(|i| i.quantity).sum()
}

pub async fn has(u: ObjectId, h: ObjectId, t: HolderType, it: ObjectId) -> u64 {
    Inventory::get_by_holder(u, h, t).await.unwrap().iter().filter(|i| i.item_id == it).map(|i| i.quantity).sum()
}

/// Contenant de 100 places posé au lieu `place`.
pub async fn chest(u: ObjectId, place: u64, owner: Option<ObjectId>, protected: bool) -> Tool {
    let t = Tool {
        _id: Some(ObjectId::new()),
        universe_id: u,
        server_id: 1,
        owner_id: owner,
        category_id: place,
        channel_id: place + 1,
        area_id: None,
        original_item: ObjectId::new(),
        name: "Coffre".into(),
        chained: None,
        inventory_id: Some(ObjectId::new()),
        inventory_size: 100,
        protected,
    };
    t.clone().save().await.unwrap();
    t
}
