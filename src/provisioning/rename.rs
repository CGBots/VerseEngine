//! Renommage d'un lieu sur Discord (édition de la carte, `docs/activity/MAP_EDIT_SPEC.md`) : son
//! rôle, sa catégorie, et les salons des routes qui le touchent (une route s'appelle
//! `lieu1-lieu2`). Le salon générique (`place-centrale`) ne porte pas le nom du lieu.
//!
//! Modifier un objet ne consomme pas le quota de créations de rôles (`IMPORT_SPEC.md` § 7.2).
//! Discord limite en revanche le renommage d'un même salon (environ 2 toutes les 10 minutes) :
//! une attente imposée plus longue que [`super::MAX_DISCORD_WAIT`] abandonne ce renommage
//! (compté comme reste), sans défaire le reste : la base est déjà à jour (point de non-retour).

use std::collections::{HashMap, HashSet};

use serenity::all::{ChannelId, EditChannel, EditRole, GuildId, Http, RoleId};

use crate::database::places::Place;
use crate::database::road::Road;
use crate::provisioning::place::discord_name;

/// Nom d'une route d'après le nom de ses lieux (même règle que [`super::road::road_name`]).
pub fn road_name_of(one: &str, two: &str) -> String {
    discord_name(&format!("{one}-{two}"))
}

/// Routes à renommer : celles qui touchent un lieu renommé, avec leur nouveau nom (`names` :
/// nom de chaque lieu après l'édition). Une route dont le nom ne change pas est laissée.
pub fn renamed_roads(roads: &[Road], names: &HashMap<u64, String>, renamed: &HashSet<u64>) -> Vec<(u64, String)> {
    roads
        .iter()
        .filter(|r| renamed.contains(&r.place_one_id) || renamed.contains(&r.place_two_id))
        .filter_map(|r| {
            let name = road_name_of(names.get(&r.place_one_id)?, names.get(&r.place_two_id)?);
            (name != r.road_name).then_some((r.channel_id, name))
        })
        .collect()
}

/// Noms des lieux renommés (`(catégorie, nom)`) et des salons de leurs routes, écrits dans la
/// transaction `session` (édition de la carte, renommage sur Discord).
pub async fn write_names_in_session(session: &mut mongodb::ClientSession, universe_id: mongodb::bson::oid::ObjectId, places: &[(u64, String)], roads: &[(u64, String)]) -> mongodb::error::Result<()> {
    use crate::database::db_namespace::{PLACES_COLLECTION_NAME, ROADS_COLLECTION_NAME, VERSEENGINE_DB_NAME};
    use mongodb::bson::{doc, Document};
    let db = crate::database::db_client::get_db_client().await.database(VERSEENGINE_DB_NAME);
    for (category_id, name) in places {
        db.collection::<Document>(PLACES_COLLECTION_NAME)
            .update_one(doc! {"universe_id": universe_id, "category_id": category_id.to_string()}, doc! {"$set": {"name": name}})
            .session(&mut *session)
            .await?;
    }
    for (channel_id, name) in roads {
        db.collection::<Document>(ROADS_COLLECTION_NAME)
            .update_one(doc! {"universe_id": universe_id, "channel_id": channel_id.to_string()}, doc! {"$set": {"road_name": name}})
            .session(&mut *session)
            .await?;
    }
    Ok(())
}

/// Renomme sur Discord le rôle et/ou la catégorie d'un lieu. Retourne le nombre d'objets non
/// renommés (journalisés). `on_step` : un objet traité.
pub async fn rename_place_parts(http: &Http, place: &Place, name: &str, role: bool, category: bool, on_step: &(dyn Fn() + Sync)) -> usize {
    let mut failed = 0;
    if role {
        let r = super::within_discord_limits(GuildId::new(place.server_id).edit_role(http, RoleId::new(place.role), EditRole::new().name(name))).await;
        if !matches!(r, Ok(Ok(_))) {
            tracing::warn!(place = place.category_id, "renommage : rôle du lieu non renommé");
            failed += 1;
        }
        on_step();
    }
    if category {
        let c = super::within_discord_limits(ChannelId::new(place.category_id).edit(http, EditChannel::new().name(name))).await;
        if !matches!(c, Ok(Ok(_))) {
            tracing::warn!(place = place.category_id, "renommage : catégorie du lieu non renommée");
            failed += 1;
        }
        on_step();
    }
    failed
}

/// Renomme sur Discord les salons des routes (`(salon, nom)`). Retourne le nombre d'échecs.
pub async fn rename_road_channels(http: &Http, roads: &[(u64, String)], on_step: &(dyn Fn() + Sync)) -> usize {
    let mut failed = 0;
    for (channel_id, name) in roads {
        let channel = super::within_discord_limits(ChannelId::new(*channel_id).edit(http, EditChannel::new().name(name))).await;
        if !matches!(channel, Ok(Ok(_))) {
            tracing::warn!(channel = channel_id, "renommage : salon de route non renommé");
            failed += 1;
        }
        on_step();
    }
    failed
}

/// Renomme sur Discord les lieux (`(lieu, nouveau nom)`) : rôle et catégorie, puis les salons
/// des routes. Retourne le nombre d'objets non renommés (journalisés). `on_step` : un objet traité.
pub async fn rename_on_discord(http: &Http, places: &[(Place, String)], roads: &[(u64, String)], on_step: &(dyn Fn() + Sync)) -> usize {
    let mut failed = 0;
    for (place, name) in places {
        failed += rename_place_parts(http, place, name, true, true, on_step).await;
    }
    failed + rename_road_channels(http, roads, on_step).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use mongodb::bson::oid::ObjectId;

    fn road(channel_id: u64, a: u64, b: u64, name: &str) -> Road {
        Road {
            _id: ObjectId::new(), universe_id: ObjectId::new(), server_id: 1, server_two_id: None, road_name: name.into(), role_id: None,
            channel_id, place_one_id: a, place_two_id: b, distance: 1, secret: false, modifiers: vec![], impassable: false, crossing: None, wiki: Default::default(),
        }
    }

    #[test]
    fn only_the_roads_of_a_renamed_place_are_renamed() {
        let names: HashMap<u64, String> = [(1, "Bourg-B".to_string()), (2, "A".to_string()), (3, "C".to_string())].into_iter().collect();
        let renamed: HashSet<u64> = [1].into_iter().collect();
        let roads = [road(10, 2, 1, "A-B"), road(11, 2, 3, "A-C"), road(12, 1, 3, "Bourg-B-C"), road(13, 1, 99, "B-?")];
        assert_eq!(renamed_roads(&roads, &names, &renamed), vec![(10, "A-Bourg-B".to_string())], "unchanged names and unknown places are left");
        assert_eq!(road_name_of(&"x".repeat(80), &"y".repeat(80)).chars().count(), 100);
    }
}
