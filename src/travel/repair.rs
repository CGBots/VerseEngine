//! Joueurs sans position : jusqu'à l'audit n°6 (V2), rejoindre à plusieurs un groupe en route pouvait
//! effacer un arrivant de tous les groupes. Il ne pouvait plus ni voyager ni rejoindre personne.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use futures::TryStreamExt;
use mongodb::bson::{doc, oid::ObjectId, DateTime, Document};
use mongodb::Collection;
use serenity::all::Http;

use crate::database::audit_log::AuditEntry;
use crate::database::db_client::get_db_client;
use crate::database::db_namespace::{AUDIT_LOG_COLLECTION_NAME, CHARACTERS_COLLECTION_NAME, TRAVELS_COLLECTION_NAME, VERSEENGINE_DB_NAME};
use crate::database::places::{get_place_by_category_id, Place};
use crate::database::travel::{get_group_of_user, SpaceType};
use crate::discord::poise_structs::Error;

async fn collection<T: Send + Sync>(name: &str) -> Collection<T> {
    get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<T>(name)
}

/// Personnages sans groupe : (univers, joueur, création du personnage).
async fn without_group() -> mongodb::error::Result<Vec<(ObjectId, u64, DateTime)>> {
    let mut placed: HashMap<ObjectId, HashSet<String>> = HashMap::new();
    let mut groups = collection::<Document>(TRAVELS_COLLECTION_NAME).await.find(doc! {}).projection(doc! {"universe_id": 1, "members": 1}).await?;
    while let Some(g) = groups.try_next().await? {
        let (Ok(universe_id), Ok(members)) = (g.get_object_id("universe_id"), g.get_array("members")) else { continue };
        placed.entry(universe_id).or_default().extend(members.iter().filter_map(|m| m.as_str()).map(String::from));
    }
    let mut lost = vec![];
    let mut characters = collection::<Document>(CHARACTERS_COLLECTION_NAME).await.find(doc! {}).projection(doc! {"universe_id": 1, "user_id": 1}).await?;
    while let Some(c) = characters.try_next().await? {
        let (Ok(id), Ok(universe_id), Ok(user_id)) = (c.get_object_id("_id"), c.get_object_id("universe_id"), c.get_str("user_id")) else { continue };
        if !placed.get(&universe_id).is_some_and(|p| p.contains(user_id)) {
            lost.extend(user_id.parse().ok().map(|user| (universe_id, user, id.timestamp())));
        }
    }
    Ok(lost)
}

/// Lieu où remettre `user_id` : là où en est le groupe qu'il avait rejoint, sinon un bout de la
/// route. `None` s'il n'a rejoint personne depuis la création de son personnage : il n'a sans doute
/// pas encore de lieu de départ, et ce n'est pas à nous de le choisir.
async fn last_known_place(universe_id: ObjectId, user_id: u64, since: DateTime) -> Result<Option<Place>, Error> {
    let user = user_id.to_string();
    let joined = collection::<AuditEntry>(AUDIT_LOG_COLLECTION_NAME).await
        .find_one(doc! {"universe_id": universe_id, "kind": "travel.join", "at": {"$gte": since}, "$or": [{"actor": &user}, {"details.members": &user}]})
        .sort(doc! {"at": -1})
        .await?;
    let Some(joined) = joined else { return Ok(None) };
    let mut places: Vec<u64> = vec![];
    for mate in joined.details.get_array("members").into_iter().flatten().filter_map(|m| m.as_str()?.parse::<u64>().ok()) {
        if let Some(g) = get_group_of_user(universe_id, mate).await? {
            match g.actual_space_type {
                SpaceType::Place => places.push(g.actual_space_id),
                SpaceType::Road => places.extend(g.source_id.into_iter().chain(g.destination_id)),
            }
        }
    }
    let id = |raw: &Option<String>| raw.as_deref().and_then(|s| s.parse::<u64>().ok());
    if let Some(at) = &joined.place {
        places.extend(id(&at.id));
        if let Some(road) = id(&at.road_id) {
            if let Some(road) = crate::database::road::get_road_by_channel_id(universe_id, road).await? {
                places.extend([road.place_one_id, road.place_two_id]);
            }
        }
    }
    for category_id in places {
        if let Some(place) = get_place_by_category_id(universe_id, category_id).await? {
            return Ok(Some(place));
        }
    }
    Ok(None)
}

/// Remet dans un lieu les joueurs qui n'ont plus aucun groupe (accès Discord compris). `bot` : auteur
/// de la téléportation, dans le journal.
pub async fn place_lost_players(http: &Arc<Http>, bot: u64) -> Result<usize, Error> {
    let mut repaired = 0;
    for (universe_id, user_id, since) in without_group().await? {
        // Un joueur impossible à replacer n'empêche pas les autres.
        let placed: Result<bool, Error> = async {
            let Some(place) = last_known_place(universe_id, user_id, since).await? else { return Ok(false) };
            // Il a pu rejoindre un groupe depuis la lecture (audit n°7, V6).
            if crate::database::travel::get_group_of_user(universe_id, user_id).await?.is_some() {
                return Ok(false);
            }
            crate::teleport::service::teleport_player(http, universe_id, bot, user_id, &place, false).await?;
            Ok(true)
        }
        .await;
        match placed {
            Ok(done) => repaired += usize::from(done),
            Err(e) => tracing::warn!(user = user_id, error = %e, "voyage : joueur sans position non replacé"),
        }
    }
    if repaired > 0 {
        println!("[travel repair] {repaired} player(s) without a position placed again");
    }
    Ok(repaired)
}
