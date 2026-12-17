//! Synchronisation de la sauvegarde `.map` gardée avec l'univers (`docs/activity/MAP_EDIT_SPEC.md`,
//! § 9) : la carte reste la référence cohérente de la prochaine édition.
//!
//! - Lieu renommé (sur Discord, ou par le bot) : le nom de son bourg est mis à jour.
//! - Route ajoutée à la main (`/route créer`) : une route Azgaar est écrite entre les deux bourgs.
//! - À l'ouverture pour une édition : la sauvegarde servie porte les noms actuels des lieux, même
//!   si une synchronisation a été manquée (bot arrêté, renommage antérieur à cette règle).
//!
//! Sans sauvegarde gardée (ou lieu sans bourg) : rien à faire. Un échec est journalisé, jamais
//! remonté : la synchronisation ne bloque ni un renommage ni une création de route.

use std::collections::HashMap;

use futures::TryStreamExt;
use mongodb::bson::oid::ObjectId;

use crate::activity::map::azgaar::AzgaarError;
use crate::database::map_sources;

/// Une modification de la sauvegarde à la fois (lecture, modification, remplacement).
static PATCHING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Bourg → nom actuel du lieu rattaché.
async fn linked_names(universe_id: ObjectId) -> mongodb::error::Result<HashMap<u64, String>> {
    let Some(map) = crate::database::universe_maps::get_universe_map(universe_id).await? else { return Ok(HashMap::new()) };
    let places: Vec<crate::database::places::Place> = crate::database::places::get_places_by_universe_id(universe_id).await?.try_collect().await?;
    let names: HashMap<u64, String> = places.into_iter().map(|p| (p.category_id, p.name)).collect();
    Ok(map.positions.iter().filter_map(|p| Some((p.azgaar_burg_id?, names.get(&p.place_id)?.clone()))).collect())
}

/// Applique `change` à la dernière sauvegarde gardée et la remplace si elle a changé.
async fn patch_latest(universe_id: ObjectId, what: &'static str, change: impl FnOnce(&[u8]) -> Result<Option<Vec<u8>>, AzgaarError> + Send + 'static) {
    let _guard = PATCHING.lock().await;
    let result: Result<bool, String> = async {
        let Some(latest) = map_sources::list(universe_id).await.map_err(|e| e.to_string())?.into_iter().next() else { return Ok(false) };
        let bytes = map_sources::read(latest.file_id).await.map_err(|e| e.to_string())?;
        let patched = tokio::task::spawn_blocking(move || change(&bytes)).await.map_err(|e| e.to_string())?.map_err(|e| e.key().to_string())?;
        let Some(patched) = patched else { return Ok(false) };
        map_sources::replace_content(universe_id, &latest, &patched, crate::activity::http::now_secs()).await.map_err(|e| e.to_string())?;
        Ok(true)
    }
    .await;
    match result {
        Ok(true) => tracing::info!(universe = %universe_id, what, "sauvegarde .map synchronisée"),
        Ok(false) => {}
        Err(e) => tracing::warn!(universe = %universe_id, what, error = %e, "sauvegarde .map non synchronisée"),
    }
}

/// Noms des bourgs mis à jour d'après les lieux (tous ceux qui diffèrent).
pub async fn sync_burg_names(universe_id: ObjectId) {
    let linked = match linked_names(universe_id).await {
        Ok(l) if !l.is_empty() => l,
        Ok(_) => return,
        Err(e) => return tracing::warn!(universe = %universe_id, error = %e, "sauvegarde .map : noms des lieux illisibles"),
    };
    patch_latest(universe_id, "noms des bourgs", move |bytes| crate::activity::map::azgaar_file::rename_burgs(bytes, &linked)).await;
}

/// Route ajoutée à la main : écrite dans la sauvegarde si ses deux lieux ont un bourg (M14).
pub async fn add_road(universe_id: ObjectId, road: &crate::database::road::Road) {
    let burgs = match crate::database::universe_maps::get_universe_map(universe_id).await {
        Ok(Some(m)) => m.positions.iter().filter_map(|p| Some((p.place_id, p.azgaar_burg_id?))).collect::<HashMap<u64, u64>>(),
        Ok(None) => return,
        Err(e) => return tracing::warn!(universe = %universe_id, error = %e, "sauvegarde .map : carte illisible"),
    };
    let (Some(&a), Some(&b)) = (burgs.get(&road.place_one_id), burgs.get(&road.place_two_id)) else { return };
    let (channel, name) = (road.channel_id, road.road_name.clone());
    patch_latest(universe_id, "route ajoutée", move |bytes| crate::activity::map::azgaar_file::add_universe_road(bytes, a, b, channel, &name)).await;
}

/// Sauvegarde servie pour une édition : noms des bourgs remplacés par les noms actuels des
/// lieux (sans réécrire la sauvegarde gardée). En cas d'échec, la sauvegarde telle quelle.
pub async fn with_current_names(universe_id: ObjectId, bytes: Vec<u8>) -> Vec<u8> {
    let Ok(linked) = linked_names(universe_id).await else { return bytes };
    if linked.is_empty() {
        return bytes;
    }
    let fallback = bytes.clone();
    tokio::task::spawn_blocking(move || match crate::activity::map::azgaar_file::rename_burgs(&bytes, &linked) {
        Ok(Some(patched)) => patched,
        _ => bytes,
    })
    .await
    .unwrap_or(fallback)
}
