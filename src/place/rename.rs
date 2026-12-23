//! Renommage d'un lieu hors édition de la carte (`docs/activity/MAP_EDIT_SPEC.md`, § 9) : un
//! admin renomme sur Discord la **catégorie** ou le **rôle** d'un lieu (ce qui l'identifie : sa
//! catégorie, `category_id`, et son rôle, `role` ; le salon générique ne porte pas son nom).
//!
//! Le bot suit : nom du lieu et noms des routes qui le touchent (une transaction), l'autre objet
//! Discord (rôle ou catégorie) et les salons de ces routes, posts du forum wiki republiés, nom du
//! bourg dans la sauvegarde `.map` gardée.
//!
//! Pas de boucle : un renommage fait par le bot déclenche aussi l'évènement Discord, mais le nom
//! reçu est alors déjà celui de la base (`discord_rename` → `None`).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use futures::TryStreamExt;
use mongodb::bson::doc;
use mongodb::bson::oid::ObjectId;
use serenity::all::Http;

use crate::database::db_client::get_db_client;
use crate::database::db_namespace::{PLACES_COLLECTION_NAME, VERSEENGINE_DB_NAME};
use crate::database::places::Place;
use crate::provisioning::place::discord_name;

/// Objet Discord renommé à la main.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenameSource {
    Category,
    Role,
}

impl RenameSource {
    fn as_str(self) -> &'static str {
        match self {
            RenameSource::Category => "category",
            RenameSource::Role => "role",
        }
    }
}

/// Nouveau nom du lieu après un renommage sur Discord ; `None` s'il n'y a rien à faire : même nom
/// qu'en base (dont un renommage fait par le bot lui-même) ou nom vide.
pub fn discord_rename(current: &str, discord: &str) -> Option<String> {
    let name = discord_name(discord);
    (!name.is_empty() && name != current).then_some(name)
}

/// Lieu dont la catégorie (ou le rôle) est `id`. Les identifiants Discord sont uniques : pas
/// besoin de l'univers.
async fn place_by(source: RenameSource, id: u64) -> mongodb::error::Result<Option<Place>> {
    let field = match source {
        RenameSource::Category => "category_id",
        RenameSource::Role => "role",
    };
    get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<Place>(PLACES_COLLECTION_NAME).find_one(doc! {field: id.to_string()}).await
}

/// Évènement Discord : catégorie ou rôle renommé. Sans lieu derrière, ou sans changement de
/// nom (couleur, permissions, position…) : rien.
pub async fn on_discord_rename(http: Arc<Http>, source: RenameSource, id: u64, name: String) {
    let place = match place_by(source, id).await {
        Ok(Some(p)) => p,
        Ok(None) => return,
        Err(e) => return tracing::warn!(id, error = %e, "renommage : lieu illisible"),
    };
    let Some(new_name) = discord_rename(&place.name, &name) else { return };
    if let Err(e) = rename_place(&http, place, &new_name, Some(source)).await {
        tracing::warn!(id, error = %e, "renommage du lieu non suivi");
    }
}

/// Renomme le lieu partout (voir le module). `source` : l'objet déjà renommé sur Discord, qui
/// n'est pas renommé une seconde fois ; `None` : renommage demandé au bot (rôle et catégorie).
pub async fn rename_place(http: &Arc<Http>, place: Place, new_name: &str, source: Option<RenameSource>) -> mongodb::error::Result<()> {
    let universe_id = place.universe_id;
    let roads: Vec<crate::database::road::Road> = crate::database::road::get_roads_by_universe(universe_id).await?.try_collect().await?;
    let places: Vec<Place> = crate::database::places::get_places_by_universe_id(universe_id).await?.try_collect().await?;
    let mut names: HashMap<u64, String> = places.into_iter().map(|p| (p.category_id, p.name)).collect();
    names.insert(place.category_id, new_name.to_string());
    let renamed: HashSet<u64> = [place.category_id].into_iter().collect();
    let road_names = crate::provisioning::rename::renamed_roads(&roads, &names, &renamed);

    let client = get_db_client().await;
    let mut session = client.start_session().await?;
    session.start_transaction().await?;
    let written = crate::provisioning::rename::write_names_in_session(&mut session, universe_id, &[(place.category_id, new_name.to_string())], &road_names).await;
    match written {
        Ok(()) => crate::trade::service::commit(&mut session).await?,
        Err(e) => {
            let _ = session.abort_transaction().await;
            return Err(e);
        }
    }

    let failed = crate::provisioning::rename::rename_place_parts(http, &place, new_name, source != Some(RenameSource::Role), source != Some(RenameSource::Category), &|| {}).await
        + crate::provisioning::rename::rename_road_channels(http, &road_names, &|| {}).await;
    republish_wiki(http, universe_id, place.category_id).await;
    crate::activity::map_sync::sync_burg_names(universe_id).await;
    crate::audit::Audit::new(universe_id, "map.place_rename")
        .detail("from", place.name.chars().take(100).collect::<String>())
        .detail("to", new_name.to_string())
        .detail("source", source.map_or("bot", RenameSource::as_str))
        .detail_n("roads", road_names.len() as u64)
        .record();
    tracing::info!(universe = %universe_id, place = place.category_id, roads = road_names.len(), failed, "lieu renommé");
    Ok(())
}

/// Republie les posts du forum wiki d'un lieu renommé (titre du fil et fiche), avec le **texte
/// déjà publié** (pas le brouillon en cours). Sans publication : rien.
pub async fn republish_wiki(http: &Arc<Http>, universe_id: ObjectId, category_id: u64) {
    use crate::place::wiki;
    let place = match crate::database::places::get_place_by_category_id(universe_id, category_id).await {
        Ok(Some(p)) => p,
        _ => return,
    };
    let Some(published) = place.wiki.published.clone() else { return };
    if place.wiki.posts.is_empty() {
        return;
    }
    let burg = match crate::database::universe_maps::get_universe_map(universe_id).await {
        Ok(Some(map)) => {
            let burg_id = map.positions.iter().find(|p| p.place_id == category_id).and_then(|p| p.azgaar_burg_id);
            burg_id.and_then(|b| map.style.as_ref()?.burgs.iter().find(|s| s.burg_id == b).cloned())
        }
        _ => None,
    };
    let servers: Vec<wiki::ServerTarget> = match crate::database::universe::get_servers_from_universe(&universe_id).await {
        Ok(c) => c.try_collect::<Vec<_>>().await.unwrap_or_default().into_iter().map(|sv| wiki::ServerTarget { server_id: sv.server_id, forum_id: sv.rp_wiki_channel_id.map(|c| c.id) }).collect(),
        Err(_) => return,
    };
    let build = |locale: &str| {
        let label = |k: &str| crate::translation::get_by_locale(locale, k, None, None);
        wiki::build_post(&place.name, &published.text, burg.as_ref(), &label)
    };
    let forum = wiki::LiveForum(http.clone(), crate::discord::channels::PLACE_TAG);
    let (posts, _) = wiki::publish(&forum, &servers, &place.wiki.posts, &build).await;
    if let Err(e) = crate::database::places::set_place_publication(universe_id, category_id, &published, &posts).await {
        tracing::warn!(place = category_id, error = %e, "wiki : posts du lieu renommé non enregistrés");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_real_name_change_is_followed() {
        assert_eq!(discord_rename("Bree", "Bree-la-Grande"), Some("Bree-la-Grande".into()));
        assert_eq!(discord_rename("Bree", "Bree"), None, "the bot's own rename comes back: no loop");
        assert_eq!(discord_rename("Bree", "  Bree "), None);
        assert_eq!(discord_rename("Bree", "   "), None);
        assert_eq!(discord_rename("Bree", &"x".repeat(120)).unwrap().chars().count(), 100);
    }
}
