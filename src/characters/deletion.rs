//! # Suppression définitive d'un personnage par son joueur
//!
//! Personnage, inventaire (monnaie comprise), place dans son groupe et données du joueur dans
//! l'univers ([`player_collections`] : routes connues, délais de voyage, dernière visite de
//! l'activité, salon local, recharges d'objets ; ses échanges terminés) partent **ensemble**, dans
//! une transaction. Ses propriétés reviennent à l'univers et ses clés lui sont retirées (le
//! balayage des propriétés rattrape un échec), puis le bot retire ses rôles. Les objets posés
//! dans le monde et le journal des opérations (purgé après `AUDIT_RETENTION_DAYS`) restent.
//!
//! L'effacement est noté dans le journal des effacements (`crate::erasure`) : après la
//! restauration d'une sauvegarde, [`erase_again`] le refait.
//!
//! Refusé pendant un voyage, une navette, un craft, une fouille, un échange ouvert ou un vol.
//! Les erreurs sont des clés Fluent (`character_delete__…`).

use std::sync::Arc;

use futures::TryStreamExt;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, Document};
use serenity::all::{EditMember, GuildId, Http, UserId};

use crate::activity::events::{notify_users, EventKind};
use crate::audit::Audit;
use crate::database::characters::{get_character_by_user_id, Character};
use crate::database::db_client::get_db_client;
use crate::database::db_namespace::*;
use crate::database::properties;
use crate::database::travel::{get_group_of_user, SpaceType};
use crate::discord::poise_structs::Error;
use crate::occupation;
use crate::teleport::service::{previous_access, PreviousAccess};
use crate::travel::logic::{manage_roles, revoke_road_access};

/// Supprime le personnage du joueur. `name` : nom retapé, qui doit être exactement le sien.
///
/// # Errors
/// `character_delete__not_found`, `character_delete__wrong_name`, `character_delete__busy`.
pub async fn delete(http: Option<Arc<Http>>, universe_id: ObjectId, user_id: u64, name: &str) -> Result<(), Error> {
    let _lock = occupation::lock(universe_id, user_id).await;
    let character = get_character_by_user_id(universe_id, user_id).await?.ok_or("character_delete__not_found")?;
    if name.trim() != character.name.trim() {
        return Err("character_delete__wrong_name".into());
    }
    if occupation::busy(universe_id, user_id).await? != occupation::Busy::default() {
        return Err("character_delete__busy".into());
    }
    let group = get_group_of_user(universe_id, user_id).await?;
    let access = match &group {
        Some(g) => previous_access(g).await?,
        None => PreviousAccess::Nothing,
    };
    // Propositions en attente et vols dont il est la cible : plus personne en face.
    crate::trade::service::cancel_all_of(universe_id, user_id).await?;
    crate::theft::service::cancel_targeting(universe_id, user_id).await?;
    let _ = crate::property::service::abort(universe_id, user_id).await;

    erase(&character).await?;
    crate::erasure::record(crate::erasure::Kind::Character, universe_id, Some(user_id));

    let audit = Audit::new(universe_id, "character.delete").by_named(user_id, character.name.clone()).target("player", user_id, character.name.clone());
    match &group {
        Some(g) if g.actual_space_type == SpaceType::Place => audit.at_place(g.actual_space_id),
        _ => audit,
    }
    .record();

    let _ = crate::property::service::leave(universe_id, user_id).await;
    if let Err(e) = release_properties(universe_id, user_id).await {
        tracing::warn!(error = %e, "personnage supprimé : propriétés à reprendre par le balayage");
    }
    for kind in [EventKind::CharacterUpdated, EventKind::InventoryUpdated] {
        notify_users(kind, universe_id, vec![user_id]);
    }
    let companions = group.map(|g| g.members).unwrap_or_else(|| vec![user_id]);
    notify_users(EventKind::TravelUpdated, universe_id, companions);

    if let Some(http) = http {
        tokio::spawn(async move { remove_access(&http, &character, access).await });
    }
    Ok(())
}

/// Collections des données d'un joueur dans un univers, effacées avec son personnage
/// (`{ universe_id, user_id }`, identifiant en texte).
pub fn player_collections() -> Vec<&'static str> {
    vec![
        KNOWN_ROADS_COLLECTION_NAME,
        TRAVEL_ATTEMPTS_COLLECTION_NAME,
        ITEM_COOLDOWNS_COLLECTION_NAME,
        crate::activity::away::VISITS_COLLECTION_NAME,
        crate::database::player_channels::COLLECTION,
        crate::characters::review::COLLECTION,
    ]
}

/// Après une restauration : efface de nouveau le personnage du joueur et ses données (sans
/// vérification de nom ni d'occupation, ni rôles Discord : ils ont été retirés la première fois).
pub async fn erase_again(universe_id: ObjectId, user_id: u64) -> Result<(), Error> {
    if let Some(character) = get_character_by_user_id(universe_id, user_id).await? {
        crate::trade::service::cancel_all_of(universe_id, user_id).await?;
        crate::theft::service::cancel_targeting(universe_id, user_id).await?;
        let _ = crate::property::service::abort(universe_id, user_id).await;
        // En route au moment de la sauvegarde : le groupe est retiré avec lui.
        let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
        db.collection::<Document>(TRAVELS_COLLECTION_NAME).update_many(doc! {"universe_id": universe_id, "members": user_id.to_string()}, doc! {"$set": {"is_in_move": false}}).await?;
        erase(&character).await?;
        let _ = crate::property::service::leave(universe_id, user_id).await;
        release_properties(universe_id, user_id).await?;
    }
    // Données restées sans personnage (rien si tout est déjà effacé).
    let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
    let mine = doc! {"universe_id": universe_id, "user_id": user_id.to_string()};
    for name in player_collections() {
        db.collection::<Document>(name).delete_many(mine.clone()).await?;
    }
    // Craft et fouille en cours au moment de la sauvegarde.
    for name in [CRAFTS_COLLECTION_NAME, LOOTS_COLLECTION_NAME] {
        db.collection::<Document>(name).delete_many(mine.clone()).await?;
    }
    db.collection::<Document>(TRADES_COLLECTION_NAME).delete_many(doc! {"universe_id": universe_id, "participants": user_id.to_string(), "active": false}).await?;
    Ok(())
}

/// Tout ou rien. Le groupe n'est touché que s'il est arrêté : s'il vient de partir, rien n'est fait.
async fn erase(c: &Character) -> Result<(), Error> {
    crate::database::db_client::retrying(|| erase_once(c)).await
}

async fn erase_once(c: &Character) -> Result<(), Error> {
    let client = get_db_client().await;
    let db = client.database(VERSEENGINE_DB_NAME);
    let coll = |name: &str| db.collection::<Document>(name);
    let mine = doc! {"universe_id": c.universe_id, "user_id": c.user_id.to_string()};
    let mut session = client.start_session().await?;
    session.start_transaction().await?;
    let written: Result<(), Error> = async {
        let found = coll(CHARACTERS_COLLECTION_NAME).delete_one(doc! {"_id": c._id}).session(&mut session).await?;
        if found.deleted_count == 0 {
            return Err("character_delete__not_found".into());
        }
        let holder = doc! {"universe_id": c.universe_id, "holder.holder_id": c._id, "holder.holder_type": "Character"};
        coll(INVENTORY_COLLECTION_NAME).delete_many(holder).session(&mut session).await?;
        let groups = doc! {"universe_id": c.universe_id, "members": c.user_id.to_string()};
        if coll(TRAVELS_COLLECTION_NAME).find_one(doc! {"universe_id": c.universe_id, "members": c.user_id.to_string(), "is_in_move": true}).session(&mut session).await?.is_some() {
            return Err("character_delete__busy".into());
        }
        // Sans lui, un groupe vide n'a plus lieu d'être ; les autres continuent.
        coll(TRAVELS_COLLECTION_NAME).delete_many(doc! {"universe_id": c.universe_id, "members": [c.user_id.to_string()]}).session(&mut session).await?;
        coll(TRAVELS_COLLECTION_NAME).update_many(groups, doc! {"$pull": {"members": c.user_id.to_string()}}).session(&mut session).await?;
        for name in player_collections() {
            coll(name).delete_many(mine.clone()).session(&mut session).await?;
        }
        // Ses échanges terminés (ceux en cours ont été annulés avant).
        coll(TRADES_COLLECTION_NAME).delete_many(doc! {"universe_id": c.universe_id, "participants": c.user_id.to_string(), "active": false}).session(&mut session).await?;
        Ok(())
    }
    .await;
    match written {
        Ok(()) => Ok(crate::trade::service::commit(&mut session).await?),
        Err(e) => {
            let _ = session.abort_transaction().await;
            Err(e)
        }
    }
}

/// Ses propriétés reviennent à l'univers ; il perd les clés de celles des autres.
async fn release_properties(universe_id: ObjectId, user_id: u64) -> Result<(), Error> {
    for p in properties::of_owner(universe_id, user_id).await? {
        crate::property::service::reclaim(universe_id, None, p._id, None, "owner_gone").await?;
    }
    for p in properties::of_universe(universe_id).await?.into_iter().filter(|p| p.authorized.contains(&user_id)) {
        let pull = doc! {"$pull": {"authorized": user_id.to_string()}};
        if let Some(after) = properties::update_if(properties::by_id(universe_id, p._id), pull).await? {
            crate::property::service::resync(&after).await;
        }
    }
    Ok(())
}

/// Surnom posé par le bot à l'acceptation : « Personnage│Joueur », ou le nom seul s'il est trop long.
fn is_bot_nickname(nick: &str, character: &str) -> bool {
    nick == character || nick.strip_prefix(character).is_some_and(|rest| rest.starts_with('│'))
}

/// Rôles, accès au salon de la route et surnom. Un échec est journalisé : la base fait foi.
async fn remove_access(http: &Arc<Http>, c: &Character, access: PreviousAccess) {
    match access {
        PreviousAccess::PlaceRole { server_id, role_id } => manage_roles(http.clone(), server_id, c.user_id, None, Some(role_id)).await,
        PreviousAccess::Road { channel_id } => revoke_road_access(http, channel_id, c.user_id).await,
        PreviousAccess::Nothing => {}
    }
    let servers: Vec<crate::database::server::Server> = match crate::database::universe::get_servers_from_universe(&c.universe_id).await {
        Ok(cursor) => cursor.try_collect().await.unwrap_or_default(),
        Err(_) => vec![],
    };
    for s in servers {
        if let Some(role) = s.player_role_id {
            manage_roles(http.clone(), s.server_id, c.user_id, None, Some(role.id)).await;
        }
        let guild = GuildId::new(s.server_id);
        let Ok(member) = http.get_member(guild, UserId::new(c.user_id)).await else { continue };
        if member.nick.as_deref().is_some_and(|n| is_bot_nickname(n, &c.name)) {
            if let Err(e) = guild.edit_member(http, UserId::new(c.user_id), EditMember::new().nickname("")).await {
                tracing::warn!(error = %e, "personnage supprimé : surnom non retiré");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::inventory::{HolderType, Inventory};
    use crate::database::travel::TravelGroup;
    use crate::test_support::{block_on, random_id};

    #[test]
    fn only_the_nickname_given_by_the_bot_is_removed() {
        assert!(is_bot_nickname("Aldric", "Aldric"));
        assert!(is_bot_nickname("Aldric│cg", "Aldric"));
        assert!(!is_bot_nickname("Aldrich", "Aldric"));
        assert!(!is_bot_nickname("cg", "Aldric"));
    }

    #[test]
    #[ignore = "integration test: needs a running MongoDB replica set (MONGODB_* env vars); run with --ignored"]
    fn a_character_is_erased_with_everything_it_held() {
        block_on(async {
            let u = ObjectId::new();
            let (me, friend, place) = (random_id(), random_id(), random_id() >> 8);
            let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
            let coll = |n: &str| db.collection::<Document>(n);
            let mut ids = vec![];
            for (user_id, name) in [(me, "Aldric"), (friend, "Mirelle")] {
                let c = Character { _id: ObjectId::new(), user_id, universe_id: u, name: name.into(), stats: vec![], description: None, image: None };
                db.collection::<Character>(CHARACTERS_COLLECTION_NAME).insert_one(&c).await.unwrap();
                Inventory::add_item_to_inventory(u, c._id, HolderType::Character, ObjectId::new(), 3).await.unwrap();
                ids.push(c._id);
            }
            let group = TravelGroup { _id: ObjectId::new(), universe_id: u, actual_space_id: place, members: vec![me, friend], is_in_move: true, ..Default::default() };
            group.clone().insert().await.unwrap();
            crate::database::known_roads::remember_road(u, &[me, friend], 5).await.unwrap();
            // Données du joueur dans l'univers, et un échange terminé avec le compagnon.
            let player_doc = |user: u64| doc! {"universe_id": u, "user_id": user.to_string(), "place_id": "1", "channel_id": "2", "item_id": ObjectId::new(), "until": 1_i64};
            for name in player_collections() {
                for user in [me, friend] {
                    let key = doc! {"universe_id": u, "user_id": user.to_string()};
                    coll(name).update_one(key, doc! {"$setOnInsert": player_doc(user)}).upsert(true).await.unwrap();
                }
            }
            coll(TRADES_COLLECTION_NAME).insert_one(doc! {"universe_id": u, "participants": [me.to_string(), friend.to_string()], "active": false}).await.unwrap();
            let count = |name: &'static str, user: u64| {
                let c = coll(name);
                async move { c.count_documents(doc! {"universe_id": u, "user_id": user.to_string()}).await.unwrap() }
            };
            let result = async {
                assert_eq!(delete(None, u, me, "Aldrik").await.unwrap_err().to_string(), "character_delete__wrong_name");
                // En voyage : refusé, rien n'a bougé.
                assert_eq!(delete(None, u, me, "Aldric").await.unwrap_err().to_string(), "character_delete__busy");
                assert!(get_character_by_user_id(u, me).await.unwrap().is_some());
                coll(TRAVELS_COLLECTION_NAME).update_one(doc! {"_id": group._id}, doc! {"$set": {"is_in_move": false}}).await.unwrap();

                delete(None, u, me, " Aldric ").await.unwrap();
                assert!(get_character_by_user_id(u, me).await.unwrap().is_none());
                assert!(Inventory::get_by_character_id(u, ids[0]).await.unwrap().is_empty());
                assert!(crate::database::known_roads::known_road_ids(u, me).await.unwrap().is_empty());
                for name in player_collections() {
                    assert_eq!(count(name, me).await, 0, "{name} erased");
                    assert_eq!(count(name, friend).await, 1, "{name} of the companion kept");
                }
                assert_eq!(coll(TRADES_COLLECTION_NAME).count_documents(doc! {"universe_id": u}).await.unwrap(), 0, "finished trades erased");
                // Le compagnon garde tout, dans le même groupe.
                assert_eq!(get_group_of_user(u, friend).await.unwrap().unwrap().members, vec![friend]);
                assert_eq!(Inventory::get_by_character_id(u, ids[1]).await.unwrap().len(), 1);
                assert_eq!(crate::database::known_roads::known_road_ids(u, friend).await.unwrap().len(), 1);
                assert_eq!(delete(None, u, me, "Aldric").await.unwrap_err().to_string(), "character_delete__not_found");

                // Restauration simulée : le personnage et ses données reviennent, puis sont refaits.
                let back = Character { _id: ids[0], user_id: me, universe_id: u, name: "Aldric".into(), stats: vec![], description: None, image: None };
                db.collection::<Character>(CHARACTERS_COLLECTION_NAME).insert_one(&back).await.unwrap();
                Inventory::add_item_to_inventory(u, back._id, HolderType::Character, ObjectId::new(), 1).await.unwrap();
                coll(crate::activity::away::VISITS_COLLECTION_NAME).insert_one(player_doc(me)).await.unwrap();
                erase_again(u, me).await.unwrap();
                assert!(get_character_by_user_id(u, me).await.unwrap().is_none());
                assert!(Inventory::get_by_character_id(u, ids[0]).await.unwrap().is_empty());
                assert_eq!(count(crate::activity::away::VISITS_COLLECTION_NAME, me).await, 0);
                erase_again(u, me).await.unwrap();

                // Dernier du groupe : le groupe disparaît.
                delete(None, u, friend, "Mirelle").await.unwrap();
                assert!(get_group_of_user(u, friend).await.unwrap().is_none());
                assert_eq!(coll(TRAVELS_COLLECTION_NAME).count_documents(doc! {"universe_id": u}).await.unwrap(), 0);
            };
            let outcome = futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(result)).await;
            for n in [CHARACTERS_COLLECTION_NAME, INVENTORY_COLLECTION_NAME, TRAVELS_COLLECTION_NAME, AUDIT_LOG_COLLECTION_NAME, TRADES_COLLECTION_NAME].into_iter().chain(player_collections()) {
                coll(n).delete_many(doc! {"universe_id": u}).await.unwrap();
            }
            outcome.unwrap();
        });
    }
}
