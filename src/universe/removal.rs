//! Suppression d'un univers et retrait d'un serveur.
//!
//! - `/univers supprimer nom:<nom exact>` : réservé au créateur, utilisable depuis n'importe quel
//!   serveur (même si l'univers n'en a plus) ; le nom tapé sert de confirmation. Tout ce que
//!   l'univers contient est effacé ([`crate::erasure::erase_universe`]) ; les salons et rôles
//!   Discord restent, à supprimer à la main.
//! - `/univers retirer_serveur` (sur le serveur à retirer) : réservé au créateur. Refusé tant que
//!   des lieux ou des routes sont sur ce serveur (les déplacer ou les supprimer par la carte), et
//!   pour le dernier serveur (supprimer l'univers).
//! - Bot retiré d'un serveur (`guild_delete`, hors panne) : même retrait, mêmes refus ; un refus
//!   est seulement journalisé (le créateur peut toujours supprimer l'univers).

use mongodb::bson::{doc, Document};

use crate::database::db_client::get_db_client;
use crate::database::db_namespace::{PLACES_COLLECTION_NAME, ROADS_COLLECTION_NAME, SERVERS_COLLECTION_NAME, VERSEENGINE_DB_NAME};
use crate::database::universe::{get_universe_by_server_id, Universe};
use crate::discord::poise_structs::{Context, Error};
use crate::utility::reply::reply;

#[poise::command(slash_command, guild_only, rename = "universe_delete")]
pub async fn delete_universe(ctx: Context<'_>, name: String) -> Result<(), Error> {
    let Ok(_) = ctx.defer_ephemeral().await else { return Err("reply__reply_failed".into()) };
    let result = _delete_universe(ctx.author().id.get(), &name).await;
    let Ok(_) = reply(ctx, result).await else { return Err("reply__reply_failed".into()) };
    Ok(())
}

/// Position de l'univers dont le nom est exactement `name` (espaces autour ignorés).
pub fn pick<'a>(names: impl IntoIterator<Item = &'a str>, name: &str) -> Result<usize, &'static str> {
    let mut found = names.into_iter().enumerate().filter(|(_, n)| n.trim() == name.trim());
    match (found.next(), found.next()) {
        (Some((i, _)), None) => Ok(i),
        (None, _) => Err("universe_delete__not_found"),
        (Some(_), Some(_)) => Err("universe_delete__ambiguous"),
    }
}

async fn _delete_universe(user_id: u64, name: &str) -> Result<&'static str, Error> {
    let universes = Universe::get_creator_universes(user_id).await;
    let universe = &universes[pick(universes.iter().map(|u| u.name.as_str()), name)?];
    delete(universe, user_id).await
}

/// Supprime l'univers (son créateur, `by`, a déjà été vérifié) et en détache les activités ouvertes.
pub async fn delete(universe: &Universe, by: u64) -> Result<&'static str, Error> {
    universe.delete().await?;
    tracing::info!(universe = %universe.universe_id, by, "univers supprimé");
    crate::activity::session::detach_universe(universe.universe_id);
    crate::activity::events::notify_universe_detached(universe.universe_id);
    crate::activity::events::notify_servers_changed();
    Ok("universe_delete__done")
}

#[poise::command(slash_command, required_permissions = "ADMINISTRATOR", guild_only, rename = "universe_remove_server")]
pub async fn remove_server(ctx: Context<'_>) -> Result<(), Error> {
    let Ok(_) = ctx.defer_ephemeral().await else { return Err("reply__reply_failed".into()) };
    let guild_id = ctx.guild_id().map(|g| g.get()).unwrap_or(0);
    let result = async {
        let universe = get_universe_by_server_id(guild_id).await?.ok_or("remove_server__not_bound")?;
        if universe.creator_id != ctx.author().id.get() {
            return Err("remove_server__not_creator".into());
        }
        unbind(guild_id).await
    }
    .await;
    let Ok(_) = reply(ctx, result).await else { return Err("reply__reply_failed".into()) };
    Ok(())
}

/// Ce qui empêche de retirer un serveur de son univers.
pub fn refusal(places: u64, roads: u64, servers: u64) -> Option<&'static str> {
    if servers <= 1 {
        Some("remove_server__last_server")
    } else if places > 0 || roads > 0 {
        Some("remove_server__not_empty")
    } else {
        None
    }
}

/// Retire le serveur de son univers (document du serveur). Recommençable.
pub async fn unbind(guild_id: u64) -> Result<&'static str, Error> {
    let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
    let servers = db.collection::<Document>(SERVERS_COLLECTION_NAME);
    let Some(server) = servers.find_one(doc! {"server_id": guild_id.to_string()}).await? else {
        return Ok("remove_server__done");
    };
    let universe_id = server.get_object_id("universe_id")?;
    let g = guild_id.to_string();
    let places = db.collection::<Document>(PLACES_COLLECTION_NAME).count_documents(doc! {"universe_id": universe_id, "server_id": &g}).await?;
    let roads = db.collection::<Document>(ROADS_COLLECTION_NAME).count_documents(doc! {"universe_id": universe_id, "$or": [{"server_id": &g}, {"server_two_id": &g}]}).await?;
    let count = servers.count_documents(doc! {"universe_id": universe_id}).await?;
    if let Some(key) = refusal(places, roads, count) {
        return Err(key.into());
    }
    servers.delete_one(doc! {"server_id": &g, "universe_id": universe_id}).await?;
    crate::audit::Audit::new(universe_id, "universe.remove_server").detail("server", g).record();
    crate::activity::session::detach_guild(guild_id);
    crate::activity::events::notify_universe_detached(universe_id);
    crate::activity::events::notify_servers_changed();
    Ok("remove_server__done")
}

/// Le bot a été retiré du serveur (pas une panne) : retrait si possible, sinon une trace.
pub async fn on_bot_removed(guild_id: u64) {
    match unbind(guild_id).await {
        Ok(_) => tracing::info!(guild = guild_id, "bot retiré : serveur détaché de son univers"),
        Err(e) => tracing::warn!(guild = guild_id, reason = %e, "bot retiré : serveur gardé dans son univers"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_is_removed_only_when_empty_and_not_the_last() {
        assert_eq!(refusal(0, 0, 2), None);
        assert_eq!(refusal(1, 0, 2), Some("remove_server__not_empty"));
        assert_eq!(refusal(0, 1, 2), Some("remove_server__not_empty"));
        assert_eq!(refusal(0, 0, 1), Some("remove_server__last_server"));
    }

    #[test]
    #[ignore = "integration test: needs a running MongoDB (MONGODB_* env vars); run with --ignored"]
    fn a_server_leaves_its_universe_once_empty() {
        crate::test_support::block_on(async {
            let u = mongodb::bson::oid::ObjectId::new();
            let (a, b) = (crate::test_support::random_id(), crate::test_support::random_id());
            let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
            let coll = |n: &str| db.collection::<Document>(n);
            for g in [a, b] {
                coll(SERVERS_COLLECTION_NAME).insert_one(doc! {"universe_id": u, "server_id": g.to_string()}).await.unwrap();
            }
            coll(PLACES_COLLECTION_NAME).insert_one(doc! {"universe_id": u, "server_id": b.to_string()}).await.unwrap();
            let result = async {
                assert_eq!(unbind(b).await.unwrap_err().to_string(), "remove_server__not_empty");
                coll(PLACES_COLLECTION_NAME).delete_many(doc! {"universe_id": u}).await.unwrap();
                assert_eq!(unbind(b).await.unwrap(), "remove_server__done");
                assert_eq!(coll(SERVERS_COLLECTION_NAME).count_documents(doc! {"universe_id": u}).await.unwrap(), 1);
                assert_eq!(unbind(b).await.unwrap(), "remove_server__done", "already gone");
                assert_eq!(unbind(a).await.unwrap_err().to_string(), "remove_server__last_server");
            };
            let outcome = futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(result)).await;
            crate::erasure::erase_universe(u).await.unwrap();
            outcome.unwrap();
        });
    }

    #[test]
    fn the_universe_is_picked_by_its_exact_name() {
        let all = ["Aube", "Crépuscule", "Nuit", "Nuit"];
        assert_eq!(pick(all, " Aube "), Ok(0));
        assert_eq!(pick(all, "Crépuscule"), Ok(1));
        assert_eq!(pick(all, "aube"), Err("universe_delete__not_found"));
        assert_eq!(pick(all, "Nuit"), Err("universe_delete__ambiguous"));
    }
}
