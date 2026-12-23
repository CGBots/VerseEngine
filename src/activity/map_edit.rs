//! « Modifier la carte » (`docs/activity/MAP_EDIT_SPEC.md`) : l'admin rouvre la sauvegarde `.map`
//! gardée de l'univers dans Azgaar (intégré à l'activité), la modifie (bourgs et routes), puis la
//! renvoie ; elle est appliquée comme une **différence** avec l'univers actuel.
//!
//! - `GET /api/admin/map-edit` : édition possible ou non (et pourquoi), sauvegarde gardée,
//!   routes secrètes actuelles par paire de bourgs et zone enregistrée (pour préremplir l'aperçu) ;
//! - `GET /api/admin/map-edit/source` : la dernière sauvegarde `.map`, chargée dans Azgaar, avec
//!   les noms actuels des lieux (`map_sync::with_current_names`).
//!
//! La carte modifiée repart par l'envoi d'une carte (`POST /api/admin/import/map`), puis l'aperçu
//! et l'exécution de l'import avec `mode: "edit"` : mêmes droits, mêmes contrôles, même tâche de
//! fond. Ce module fournit au plan la carte d'origine ([`EditContext`]).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use futures::TryStreamExt;
use mongodb::bson::oid::ObjectId;

use crate::activity::admin_import::{require_importer, DraftView};
use crate::activity::error::{ApiError, ApiResult};
use crate::activity::http::{AppState, Authed};
use crate::activity::map::import_plan::{previous_map, PreviousMap};
use crate::activity::map::network::Zone;
use crate::database::map_sources::{self, MapSourceInfo};
use crate::database::universe_maps::{MapPosition, MapSource, RoadPath, UniverseMap};

/// Ce que l'édition reprend de l'univers : sa carte enregistrée (zone, informations gardées,
/// positions et tracés) et la carte d'origine à comparer.
pub struct EditContext {
    pub stored: UniverseMap,
    pub previous: Arc<PreviousMap>,
}

/// L'édition est-elle possible ? Il faut une carte Azgaar enregistrée et sa sauvegarde `.map`.
pub fn availability(stored: Option<&UniverseMap>, latest: Option<&MapSourceInfo>) -> Result<(), &'static str> {
    match stored {
        Some(m) if m.source == MapSource::Azgaar => {}
        _ => return Err("activity__map_edit_not_azgaar"),
    }
    latest.map(|_| ()).ok_or("activity__map_edit_no_source")
}

/// La carte renvoyée est-elle la carte gardée, modifiée ? Mêmes dimensions, et même graine
/// d'Azgaar quand elle est lisible des deux côtés (Azgaar la garde d'une sauvegarde à l'autre ;
/// une nouvelle carte en a une autre).
pub fn same_source(stored: (f64, f64), stored_seed: Option<&str>, edited: (f64, f64), edited_seed: Option<&str>) -> Result<(), &'static str> {
    if (stored.0 - edited.0).abs() > 1.0 || (stored.1 - edited.1).abs() > 1.0 {
        return Err("activity__map_edit_other_map");
    }
    if let (Some(a), Some(b)) = (stored_seed, edited_seed) {
        if a != b {
            return Err("activity__map_edit_other_map");
        }
    }
    Ok(())
}

/// Routes secrètes de l'univers, par paire de bourgs (`a < b`) : l'aperçu de l'édition part de
/// ces secrets. `burg_of` : lieu (`category_id`) → bourg.
pub fn secret_pairs(burg_of: &HashMap<u64, u64>, roads: &[(u64, u64, bool)]) -> Vec<[u64; 2]> {
    let mut out: Vec<[u64; 2]> = roads
        .iter()
        .filter(|r| r.2)
        .filter_map(|&(a, b, _)| {
            let (x, y) = (*burg_of.get(&a)?, *burg_of.get(&b)?);
            Some([x.min(y), x.max(y)])
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Carte enregistrée après l'édition : la carte recalculée depuis la sauvegarde modifiée, plus
/// la position des lieux et le tracé des routes **qui ne viennent pas de la carte** (ajoutés à la
/// main) et qui existent toujours. `live_roads` : paires de lieux (`a < b`) des routes restantes.
pub fn keep_untouched(mut map: UniverseMap, previous: &UniverseMap, removed_places: &HashSet<u64>, live_roads: &HashSet<(u64, u64)>) -> UniverseMap {
    let placed: HashSet<u64> = map.positions.iter().map(|p| p.place_id).collect();
    let extra: Vec<MapPosition> = previous.positions.iter().filter(|p| !placed.contains(&p.place_id) && !removed_places.contains(&p.place_id)).cloned().collect();
    map.positions.extend(extra);
    let drawn: HashSet<(u64, u64)> = map.road_paths.iter().map(|r| (r.a.min(r.b), r.a.max(r.b))).collect();
    let paths: Vec<RoadPath> = previous
        .road_paths
        .iter()
        .filter(|r| {
            let k = (r.a.min(r.b), r.a.max(r.b));
            !drawn.contains(&k) && live_roads.contains(&k) && !removed_places.contains(&r.a) && !removed_places.contains(&r.b)
        })
        .cloned()
        .collect();
    map.road_paths.extend(paths);
    map
}

/// Lieux faits à la main dont la carte envoyée porte un bourg créé pour eux (M16) : rattachés à
/// ce bourg, la différence les garde (ni création ni suppression).
pub fn link_placed(places: &mut [crate::activity::map::import_plan::ExistingPlace], placed: &HashMap<u64, u64>) {
    for p in places.iter_mut().filter(|p| p.burg_id.is_none()) {
        p.burg_id = placed.get(&p.category_id).copied();
    }
}

// ---------------------------------------------------------------------------
// Bourgs à créer pour les lieux faits à la main (M16)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct PlaceToCreate {
    #[serde(serialize_with = "crate::place::wiki::as_string")]
    pub place_id: u64,
    pub name: String,
    /// Points proposés (coordonnées de la carte), du meilleur au moins bon.
    pub points: Vec<[f64; 2]>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct RoadToDraw {
    #[serde(serialize_with = "crate::place::wiki::as_string")]
    pub channel_id: u64,
    pub name: String,
    #[serde(serialize_with = "crate::place::wiki::as_string")]
    pub a: u64,
    #[serde(serialize_with = "crate::place::wiki::as_string")]
    pub b: u64,
}

/// Ce que l'activité demande à Azgaar avant l'édition : bourgs à créer, routes à tracer (ligne
/// directe, marquée), et bourgs déjà connus des lieux concernés (lieu → bourg).
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize)]
pub struct Placement {
    pub places: Vec<PlaceToCreate>,
    pub roads: Vec<RoadToDraw>,
    pub burgs: HashMap<String, u64>,
}

/// Route de l'univers : salon, nom, lieux, distance (km).
pub type UniverseRoad = (u64, String, u64, u64, u64);

/// Calcule le placement (logique pure). `places` : lieux de l'univers (catégorie, nom) ;
/// `linked` : lieu → (x, y, bourg) des lieux qui ont un bourg ; `map` : la sauvegarde gardée.
/// Routes tracées : celles d'un lieu sans bourg, et les routes faites à la main entre deux lieux
/// de la carte qui n'y sont pas (antérieures à leur écriture automatique, M14).
pub fn placement(places: &[(u64, String)], linked: &HashMap<u64, (f64, f64, u64)>, roads: &[UniverseRoad], map: &crate::activity::map::azgaar::AzgaarMap, zone: &Zone) -> Placement {
    use crate::activity::map::placement::{place_all, Unplaced};
    let unplaced: Vec<Unplaced> = places
        .iter()
        .filter(|(id, _)| !linked.contains_key(id))
        .map(|(id, _)| Unplaced {
            place_id: *id,
            neighbors: roads.iter().filter_map(|r| if r.2 == *id { Some((r.3, r.4 as f64)) } else if r.3 == *id { Some((r.2, r.4 as f64)) } else { None }).collect(),
        })
        .collect();
    let on_map: HashSet<(u64, u64)> = previous_map(map, zone).roads.into_keys().collect();
    let pair_of = |a: u64, b: u64| -> Option<(u64, u64)> {
        let (x, y) = (linked.get(&a)?.2, linked.get(&b)?.2);
        Some((x.min(y), x.max(y)))
    };
    let missing_hand_roads = roads.iter().any(|r| pair_of(r.2, r.3).is_some_and(|p| !on_map.contains(&p)));
    if unplaced.is_empty() && !missing_hand_roads {
        return Placement::default();
    }
    let km = crate::activity::map::network::unit_to_km(map.distance_unit.as_deref()) * map.distance_scale.unwrap_or(1.0);
    let units_per_km = if km > 0.0 { 1.0 / km } else { 1.0 };
    let candidates: Vec<(f64, f64)> = map.cells.iter().filter(|c| c.2 >= crate::activity::map::azgaar::LAND_HEIGHT && zone.contains(c.0, c.1)).map(|c| (c.0, c.1)).collect();
    let occupied: Vec<(f64, f64)> = map.burgs.iter().map(|b| (b.x, b.y)).collect();
    let gap = if map.cells.is_empty() { 1.0 } else { (map.width * map.height / map.cells.len() as f64).sqrt() };
    let known: HashMap<u64, (f64, f64)> = linked.iter().map(|(id, p)| (*id, (p.0, p.1))).collect();
    let names: HashMap<u64, &str> = places.iter().map(|(id, n)| (*id, n.as_str())).collect();
    let created: Vec<PlaceToCreate> = place_all(&unplaced, &known, &candidates, &occupied, units_per_km, gap, (map.width / 2.0, map.height / 2.0))
        .into_iter()
        .filter(|p| !p.points.is_empty())
        .map(|p| PlaceToCreate { place_id: p.place_id, name: names.get(&p.place_id).copied().unwrap_or_default().to_string(), points: p.points.iter().map(|q| [q.0, q.1]).collect() })
        .collect();
    let will_have_burg = |id: u64| linked.contains_key(&id) || created.iter().any(|c| c.place_id == id);
    let mut drawn: Vec<RoadToDraw> = roads
        .iter()
        .filter(|r| will_have_burg(r.2) && will_have_burg(r.3))
        .filter(|r| match pair_of(r.2, r.3) {
            Some(p) => !on_map.contains(&p),
            None => true,
        })
        .map(|r| RoadToDraw { channel_id: r.0, name: r.1.clone(), a: r.2, b: r.3 })
        .collect();
    drawn.sort_by_key(|r| r.channel_id);
    let burgs = drawn.iter().flat_map(|r| [r.a, r.b]).filter_map(|id| Some((id.to_string(), linked.get(&id)?.2))).collect();
    Placement { places: created, roads: drawn, burgs }
}

// ---------------------------------------------------------------------------
// Carte d'origine (lue une fois par sauvegarde)
// ---------------------------------------------------------------------------

/// Cartes d'origine déjà lues, par sauvegarde (`file_id`) : relire 30 Mio à chaque aperçu
/// serait inutile. Bornée et datée.
static PREVIOUS: Mutex<Vec<(ObjectId, Instant, Arc<PreviousMap>)>> = Mutex::new(Vec::new());
const PREVIOUS_TTL: Duration = Duration::from_secs(3600);
const PREVIOUS_MAX: usize = 4;

async fn previous_of(user_id: u64, source: &MapSourceInfo, zone: Zone) -> ApiResult<Arc<PreviousMap>> {
    {
        let mut cache = PREVIOUS.lock().unwrap_or_else(|p| p.into_inner());
        cache.retain(|(_, at, _)| at.elapsed() < PREVIOUS_TTL);
        if let Some((_, _, p)) = cache.iter().find(|(id, ..)| *id == source.file_id) {
            return Ok(p.clone());
        }
    }
    let bytes = map_sources::read(source.file_id).await?;
    // Lecture et routes de la carte d'origine : dans la file des imports (audit n°3, M2).
    let previous = crate::activity::heavy::run(user_id, crate::activity::heavy::PLAN_BUDGET, move || crate::activity::map::azgaar_file::parse_map_file(&bytes).map(|f| previous_map(&f.map, &zone)))
        .await?
        .map_err(|_| ApiError::bad_request("activity__map_edit_source_unreadable"))?;
    let previous = Arc::new(previous);
    let mut cache = PREVIOUS.lock().unwrap_or_else(|p| p.into_inner());
    if cache.len() >= PREVIOUS_MAX {
        cache.remove(0);
    }
    cache.push((source.file_id, Instant::now(), previous.clone()));
    Ok(previous)
}

/// Contexte d'une édition : la carte envoyée (`draft`) doit être une sauvegarde Azgaar de la
/// même carte que celle gardée pour l'univers.
pub async fn edit_context(user_id: u64, universe_id: ObjectId, draft: &DraftView) -> ApiResult<EditContext> {
    let stored = crate::database::universe_maps::get_universe_map(universe_id).await?;
    let latest = map_sources::list(universe_id).await?.into_iter().next();
    availability(stored.as_ref(), latest.as_ref()).map_err(ApiError::bad_request)?;
    let (Some(stored), Some(source)) = (stored, latest) else { return Err(ApiError::bad_request("activity__map_edit_no_source")) };
    let Some(bytes) = draft.source.as_ref().filter(|_| draft.world.is_none() && draft.explicit_roads.is_none()) else {
        return Err(ApiError::bad_request("activity__map_edit_not_azgaar"));
    };
    let edited_seed = map_sources::read_header(bytes).0;
    same_source((stored.width, stored.height), source.seed.as_deref(), (draft.map.width, draft.map.height), edited_seed.as_deref()).map_err(ApiError::bad_request)?;
    let zone = Zone { polygon: stored.zone.as_ref().map(|z| z.polygon.iter().map(|p| (p[0], p[1])).collect()).unwrap_or_default() };
    let previous = previous_of(user_id, &source, zone).await?;
    Ok(EditContext { stored, previous })
}

// ---------------------------------------------------------------------------
// Routes
// ---------------------------------------------------------------------------

async fn info_route(State(state): State<AppState>, Authed(s): Authed) -> ApiResult<Json<serde_json::Value>> {
    // Relit et analyse la sauvegarde gardée : débit limité comme les autres calculs de l'import.
    state.write_limiter.check(&format!("user:{}", s.user_id)).map_err(ApiError::too_many)?;
    let ctx = require_importer(&state, &s).await?;
    let universe = ctx.universe.ok_or_else(|| ApiError::not_found("activity__server_not_linked"))?;
    let stored = crate::database::universe_maps::get_universe_map(universe.universe_id).await?;
    let latest = map_sources::list(universe.universe_id).await?.into_iter().next();
    let available = availability(stored.as_ref(), latest.as_ref());
    let (secret, place) = match (&stored, available, &latest) {
        (Some(m), Ok(()), Some(source)) => {
            let burg_of: HashMap<u64, u64> = m.positions.iter().filter_map(|p| Some((p.place_id, p.azgaar_burg_id?))).collect();
            let roads: Vec<crate::database::road::Road> = crate::database::road::get_roads_by_universe(universe.universe_id).await?.try_collect().await?;
            let secret = secret_pairs(&burg_of, &roads.iter().map(|r| (r.place_one_id, r.place_two_id, r.secret)).collect::<Vec<_>>());
            // Lieux faits à la main : où créer leur bourg dans Azgaar (M16).
            let places: Vec<crate::database::places::Place> = crate::database::places::get_places_by_universe_id(universe.universe_id).await?.try_collect().await?;
            let places: Vec<(u64, String)> = places.into_iter().map(|p| (p.category_id, p.name)).collect();
            let linked: HashMap<u64, (f64, f64, u64)> = m.positions.iter().filter_map(|p| Some((p.place_id, (p.x, p.y, p.azgaar_burg_id?)))).collect();
            let roads: Vec<UniverseRoad> = roads.into_iter().map(|r| (r.channel_id, r.road_name, r.place_one_id, r.place_two_id, r.distance)).collect();
            let zone = Zone { polygon: m.zone.as_ref().map(|z| z.polygon.iter().map(|p| (p[0], p[1])).collect()).unwrap_or_default() };
            let bytes = map_sources::read(source.file_id).await?;
            let place = crate::activity::heavy::run(s.user_id, crate::activity::heavy::PLAN_BUDGET, move || {
                let map = crate::activity::map::azgaar_file::parse_map_file(&bytes).ok()?.map;
                Some(placement(&places, &linked, &roads, &map, &zone))
            })
            .await?
            .unwrap_or_default();
            (secret, place)
        }
        _ => (vec![], Placement::default()),
    };
    Ok(Json(serde_json::json!({
        "available": available.is_ok(),
        "reason": available.err(),
        "source": latest,
        "secret": secret,
        // Zone (lasso) enregistrée : point de départ de l'aperçu, modifiable.
        "zone": stored.as_ref().and_then(|m| m.zone.as_ref()).map(|z| z.polygon.clone()).unwrap_or_default(),
        // Bourgs à créer et routes à tracer dans Azgaar avant l'édition (M16).
        "placement": place,
        "universe_name": universe.name,
    })))
}

/// La sauvegarde elle-même : jamais servie aux joueurs (droits de l'import, revérifiés).
async fn source_route(State(state): State<AppState>, Authed(s): Authed) -> ApiResult<Response> {
    state.write_limiter.check(&format!("user:{}", s.user_id)).map_err(ApiError::too_many)?;
    let ctx = require_importer(&state, &s).await?;
    let universe = ctx.universe.ok_or_else(|| ApiError::not_found("activity__server_not_linked"))?;
    let latest = map_sources::list(universe.universe_id).await?.into_iter().next().ok_or_else(|| ApiError::not_found("activity__map_edit_no_source"))?;
    let bytes = crate::activity::map_sync::with_current_names(universe.universe_id, map_sources::read(latest.file_id).await?).await;
    Ok(([(header::CONTENT_TYPE, "application/octet-stream"), (header::CACHE_CONTROL, "no-store")], bytes).into_response())
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/admin/map-edit", get(info_route)).route("/admin/map-edit/source", get(source_route))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::universe_maps::{MapZone, OutsideZone};

    fn stored(source: MapSource) -> UniverseMap {
        let pos = |place: u64, burg: Option<u64>| MapPosition { place_id: place, x: 1.0, y: 1.0, z: 0.0, azgaar_burg_id: burg };
        UniverseMap {
            id: ObjectId::new(), universe_id: ObjectId::new(), source, width: 1000.0, height: 500.0,
            positions: vec![pos(1, Some(3)), pos(2, Some(7)), pos(9, None), pos(8, Some(4))],
            terrain: None, zone: Some(MapZone { polygon: vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]], outside: OutsideZone::Grey }),
            graph_hash: None,
            road_paths: vec![RoadPath { a: 1, b: 2, points: vec![] }, RoadPath { a: 1, b: 9, points: vec![[5.0, 5.0]] }, RoadPath { a: 2, b: 8, points: vec![] }],
            background: None, style: None, updated_at: 1, kept: Default::default(),
        }
    }

    fn info() -> MapSourceInfo {
        MapSourceInfo { file_id: ObjectId::new(), seed: Some("42".into()), name: None, version: None, bytes: 1, saved_at: 1 }
    }

    #[test]
    fn an_edit_needs_a_stored_azgaar_map_and_its_save() {
        assert_eq!(availability(Some(&stored(MapSource::Azgaar)), Some(&info())), Ok(()));
        assert_eq!(availability(Some(&stored(MapSource::Azgaar)), None), Err("activity__map_edit_no_source"), "imported before saves were kept");
        assert_eq!(availability(Some(&stored(MapSource::Manual)), Some(&info())), Err("activity__map_edit_not_azgaar"), "a generated map");
        assert_eq!(availability(None, None), Err("activity__map_edit_not_azgaar"));
    }

    #[test]
    fn only_the_same_azgaar_map_is_accepted() {
        assert_eq!(same_source((1000.0, 500.0), Some("42"), (1000.4, 500.0), Some("42")), Ok(()));
        assert_eq!(same_source((1000.0, 500.0), Some("42"), (1000.0, 500.0), Some("43")), Err("activity__map_edit_other_map"), "a new map");
        assert_eq!(same_source((1000.0, 500.0), Some("42"), (1200.0, 500.0), Some("42")), Err("activity__map_edit_other_map"));
        assert_eq!(same_source((1000.0, 500.0), None, (1000.0, 500.0), Some("43")), Ok(()), "unreadable seed: dimensions only");
    }

    #[test]
    fn secrets_are_given_by_pair_of_burgs() {
        let burg_of: HashMap<u64, u64> = [(1, 3), (2, 7), (8, 4)].into_iter().collect();
        let roads = [(2, 1, true), (1, 8, false), (2, 9, true), (8, 2, true)];
        assert_eq!(secret_pairs(&burg_of, &roads), vec![[3, 7], [4, 7]], "public roads and hand-made places are left out");
    }

    #[test]
    fn hand_made_places_get_a_burg_and_their_roads_are_drawn() {
        use crate::activity::map::azgaar::{AzgaarMap, Burg};
        // Carte 100 × 100 de terre, bourgs 1 (10, 50) et 2 (90, 50), sans route ; 1 km par unité.
        let cells: Vec<(f64, f64, u8)> = (0..=20).flat_map(|x| (0..=20).map(move |y| (x as f64 * 5.0, y as f64 * 5.0, 40))).collect();
        let burg = |id: u64, x: f64| Burg { id, name: format!("B{id}"), x, y: 50.0, cell: None, capital: false };
        let map = AzgaarMap { name: None, width: 100.0, height: 100.0, distance_scale: Some(1.0), distance_unit: Some("km".into()), burgs: vec![burg(1, 10.0), burg(2, 90.0)], cells, routes: vec![], style: None };
        let places = vec![(10, "Un".to_string()), (20, "Deux".to_string()), (30, "Manuel".to_string())];
        let linked: HashMap<u64, (f64, f64, u64)> = [(10, (10.0, 50.0, 1)), (20, (90.0, 50.0, 2))].into_iter().collect();
        // Manuel : à 40 km de Un et de Deux ; route Un–Deux faite à la main, absente de la carte.
        let roads: Vec<UniverseRoad> = vec![(500, "Un-Manuel".into(), 10, 30, 40), (501, "Deux-Manuel".into(), 20, 30, 40), (502, "Un-Deux".into(), 10, 20, 80)];
        let p = placement(&places, &linked, &roads, &map, &Zone::default());
        assert_eq!(p.places.len(), 1);
        let best = p.places[0].points[0];
        assert!((best[0] - 50.0).abs() <= 5.0 && (dist2(best, [10.0, 50.0]) - 40.0).abs() < 5.0, "{best:?}");
        assert_eq!(p.roads.iter().map(|r| r.channel_id).collect::<Vec<_>>(), vec![500, 501, 502]);
        assert_eq!(p.burgs, [("10".to_string(), 1), ("20".to_string(), 2)].into_iter().collect());
        // Tout le monde a un bourg, et la route est sur la carte : rien à faire.
        let mut with_road = map.clone();
        with_road.burgs[0].cell = Some(1);
        with_road.burgs[1].cell = Some(2);
        with_road.routes = vec![crate::activity::map::azgaar::Route { id: Some(0), group: Some("roads".into()), length: None, points: vec![
            crate::activity::map::azgaar::RoutePoint { x: 10.0, y: 50.0, cell: Some(1) }, crate::activity::map::azgaar::RoutePoint { x: 90.0, y: 50.0, cell: Some(2) }] }];
        assert_eq!(placement(&places[..2], &linked, &roads[2..], &with_road, &Zone::default()), Placement::default());
        // Rattachement à la carte envoyée.
        let mut existing = vec![crate::activity::map::import_plan::ExistingPlace { category_id: 30, name: "Manuel".into(), server_id: 1, burg_id: None }];
        link_placed(&mut existing, &[(30, 7)].into_iter().collect());
        assert_eq!(existing[0].burg_id, Some(7));
    }

    fn dist2(a: [f64; 2], b: [f64; 2]) -> f64 {
        (a[0] - b[0]).hypot(a[1] - b[1])
    }

    #[test]
    fn hand_made_places_and_roads_keep_their_position_and_path() {
        let previous = stored(MapSource::Azgaar);
        let mut new = stored(MapSource::Azgaar);
        // Carte recalculée : lieux 1 et 2 seulement (8 supprimé, 9 manuel), route 1–2.
        new.positions.retain(|p| p.place_id == 1 || p.place_id == 2);
        new.road_paths.retain(|r| (r.a, r.b) == (1, 2));
        let removed: HashSet<u64> = [8].into_iter().collect();
        let live: HashSet<(u64, u64)> = [(1, 2), (1, 9)].into_iter().collect();
        let out = keep_untouched(new, &previous, &removed, &live);
        let mut placed: Vec<u64> = out.positions.iter().map(|p| p.place_id).collect();
        placed.sort();
        assert_eq!(placed, vec![1, 2, 9]);
        let paths: Vec<(u64, u64)> = out.road_paths.iter().map(|r| (r.a, r.b)).collect();
        assert_eq!(paths, vec![(1, 2), (1, 9)]);
    }

    /// Bout en bout à travers le routeur, contre MongoDB, avec un faux Discord (aucun appel réel) :
    /// univers importé (2 lieux, 1 route secrète, sauvegarde gardée), puis la carte modifiée
    /// (bourg renommé, bourg et route ajoutés) donne l'aperçu attendu ; une autre carte est refusée.
    mod routes_integration {
        use super::*;
        use crate::activity::discord_api::*;
        use crate::activity::permissions::AccessLevel;
        use crate::activity::session::{test_session, Session};
        use crate::database::db_client::get_db_client;
        use crate::database::db_namespace::*;
        use crate::test_support::{block_on, random_id};
        use axum::body::{to_bytes, Body};
        use axum::http::{Request, StatusCode};
        use mongodb::bson::doc;
        use tower::ServiceExt;

        struct Fake {
            guild: u64,
        }

        impl DiscordGateway for Fake {
            fn exchange_code<'a>(&'a self, _c: &'a str) -> BoxFuture<'a, Result<TokenGrant, DiscordError>> {
                Box::pin(async { Err(DiscordError::Rejected) })
            }
            fn current_user<'a>(&'a self, _t: &'a str) -> BoxFuture<'a, Result<DiscordUser, DiscordError>> {
                Box::pin(async { Err(DiscordError::Rejected) })
            }
            fn activity_instance<'a>(&'a self, _i: &'a str) -> BoxFuture<'a, Result<ActivityInstance, DiscordError>> {
                Box::pin(async { Err(DiscordError::Rejected) })
            }
            fn member<'a>(&'a self, g: u64, _u: u64) -> BoxFuture<'a, Result<Option<MemberInfo>, DiscordError>> {
                let known = g == self.guild;
                Box::pin(async move {
                    Ok(known.then(|| MemberInfo { roles: vec![77], guild_owner_id: 1, guild_roles: vec![(g, 0), (77, crate::activity::permissions::ADMINISTRATOR)] }))
                })
            }
            fn bot_guilds<'a>(&'a self, _l: usize) -> BoxFuture<'a, Result<Vec<GuildSummary>, DiscordError>> {
                let g = self.guild;
                Box::pin(async move { Ok(vec![GuildSummary { id: g, name: "G".into() }]) })
            }
            fn guild_counts<'a>(&'a self, _g: u64) -> BoxFuture<'a, Result<GuildCounts, DiscordError>> {
                Box::pin(async { Ok(GuildCounts { channels: 20, roles: 8 }) })
            }
        }

        async fn call(app: &Router, method: &str, uri: &str, token: &str, body: Body, json: bool) -> (StatusCode, Vec<u8>) {
            let mut req = Request::builder().method(method).uri(uri).header("authorization", format!("Bearer {token}"));
            if json {
                req = req.header("content-type", "application/json");
            }
            let res = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
            let status = res.status();
            (status, to_bytes(res.into_body(), 64 << 20).await.unwrap().to_vec())
        }

        fn doc_coll_places(db: &mongodb::Database) -> mongodb::Collection<mongodb::bson::Document> {
            db.collection(PLACES_COLLECTION_NAME)
        }

        fn json(bytes: &[u8]) -> serde_json::Value {
            serde_json::from_slice(bytes).unwrap_or(serde_json::Value::Null)
        }

        /// La sauvegarde d'exemple, avec une grille de terre de 20 × 13 cellules (pas de 80) : il
        /// faut de la terre libre pour placer un lieu fait à la main.
        fn base() -> String {
            let points: Vec<String> = (0..20).flat_map(|x| (0..13).map(move |y| format!("[{},{}]", x * 80 + 40, y * 80 + 40))).collect();
            let grid = format!(r#"{{"spacing":80,"cellsX":20,"cellsY":13,"points":[{}]}}"#, points.join(","));
            let heights = vec!["40"; points.len()].join(",");
            crate::activity::map::azgaar_file::tests::sample_map_text()
                .replace(r#"{"spacing":10,"cellsX":2,"cellsY":1,"points":[[100,100],[900,500]]}"#, &grid)
                .replace("\r\n5,60\r\n", &format!("\r\n{heights}\r\n"))
        }

        /// La sauvegarde d'exemple, modifiée dans « Azgaar » : Westham renommé, bourg Nouvelle
        /// ajouté au bout de la route.
        fn edited(seed: &str) -> String {
            base()
                .replace("|424242|", &format!("|{seed}|"))
                .replace(r#""name":"Westham""#, r#""name":"Westham-sur-Mer""#)
                .replace(r#",{"i":3,"name":"Ruine","x":1,"y":1,"removed":true}]"#, r#",{"i":3,"name":"Ruine","x":1,"y":1,"removed":true},{"i":4,"name":"Nouvelle","x":130,"y":420,"cell":4}]"#)
                .replace("[130,300,3]]}]", "[130,300,3],[130,420,4]]}]")
        }

        #[test]
        #[ignore = "integration test: needs a running MongoDB (MONGODB_* env vars); run with --ignored"]
        fn an_edited_map_is_previewed_as_a_diff() {
            block_on(async {
                let (guild, uid) = (random_id(), ObjectId::new());
                let (c1, c2, road) = (random_id(), random_id(), random_id());
                let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
                // Univers importé : Harwick (bourg 1) et Westham (bourg 2), route secrète.
                let universe = crate::database::universe::Universe { weather_climate: None, year_days: None,
                    universe_id: uid, name: "Édition de carte (test)".into(), creator_id: 42, global_time_modifier: 100, time_origin_timestamp: 0, creation_timestamp: 0,
                    fog_enabled: false, theft_delay_secs: crate::database::universe::DEFAULT_THEFT_DELAY_SECS,                     theft_ping_victim: false, currency_item_id: None, travel_attempt_cooldown_secs: crate::database::universe::DEFAULT_TRAVEL_ATTEMPT_COOLDOWN_SECS,
                };
                universe.insert_universe().await.unwrap();
                let mut sv = crate::database::server::Server::default();
                sv.server_id(guild).universe_id(uid);
                sv.insert_server().await.unwrap();
                let place = |cat: u64, name: &str| crate::database::places::Place {
                    _id: ObjectId::new(), universe_id: uid, server_id: guild, category_id: cat, role: cat + 1, name: name.into(), modifiers: vec![], central_channel_id: None, wiki: Default::default(),
                };
                place(c1, "Harwick").insert().await.unwrap();
                place(c2, "Westham").insert().await.unwrap();
                // Lieu fait à la main (sans bourg), relié à Harwick par une route de 50 km.
                let (c3, road3) = (random_id(), random_id());
                place(c3, "Manuel").insert().await.unwrap();
                crate::database::road::Road {
                    _id: ObjectId::new(), universe_id: uid, server_id: guild, server_two_id: None, road_name: "Harwick-Manuel".into(), role_id: None,
                    channel_id: road3, place_one_id: c1, place_two_id: c3, distance: 50, secret: false, modifiers: vec![], impassable: false, crossing: None, wiki: Default::default(),
                }
                .insert()
                .await
                .unwrap();
                let original = crate::activity::map::azgaar_file::parse_map_file(base().as_bytes()).unwrap().map;
                let distance = previous_map(&original, &Zone::default()).roads[&(1, 2)];
                crate::database::road::Road {
                    _id: ObjectId::new(), universe_id: uid, server_id: guild, server_two_id: None, road_name: "Harwick-Westham".into(), role_id: None,
                    channel_id: road, place_one_id: c1, place_two_id: c2, distance, secret: true, modifiers: vec![], impassable: false, crossing: None, wiki: Default::default(),
                }
                .insert()
                .await
                .unwrap();
                let pos = |place_id: u64, burg: u64| MapPosition { place_id, x: 0.0, y: 0.0, z: 0.0, azgaar_burg_id: Some(burg) };
                crate::database::universe_maps::save_universe_map(&UniverseMap {
                    id: ObjectId::new(), universe_id: uid, source: MapSource::Azgaar, width: 1600.0, height: 1000.0, positions: vec![pos(c1, 1), pos(c2, 2)],
                    terrain: None, zone: None, graph_hash: None, road_paths: vec![], background: None, style: None, updated_at: 1, kept: Default::default(),
                })
                .await
                .unwrap();
                map_sources::save(uid, base().as_bytes(), Some("Intreaulet"), 42, 1).await.unwrap();

                let state = AppState::new(Arc::new(Fake { guild }), Duration::from_secs(60));
                let token = state.sessions.create(Session { user_id: 42, guild_id: guild, universe_id: Some(uid), access: AccessLevel::Admin, ..test_session(42) });
                let app = crate::activity::http::router(state);

                let result: Result<(), String> = async {
                    let (st, body) = call(&app, "GET", "/api/admin/map-edit", &token, Body::empty(), false).await;
                    let info = json(&body);
                    if st != StatusCode::OK || info["available"] != true || info["secret"] != serde_json::json!([[1, 2]]) {
                        return Err(format!("info: {st} {info}"));
                    }
                    // Le lieu fait à la main reçoit des points proposés, et sa route est à tracer.
                    let placement = &info["placement"];
                    let ok = placement["places"][0]["place_id"] == c3.to_string()
                        && !placement["places"][0]["points"].as_array().unwrap().is_empty()
                        && placement["roads"].as_array().unwrap().iter().any(|r| r["channel_id"] == road3.to_string())
                        && placement["burgs"][c1.to_string()] == 1;
                    if !ok {
                        return Err(format!("placement: {placement}"));
                    }
                    let (st, body) = call(&app, "GET", "/api/admin/map-edit/source", &token, Body::empty(), false).await;
                    if st != StatusCode::OK || body != base().into_bytes() {
                        return Err(format!("source: {st}"));
                    }
                    tokio::time::sleep(Duration::from_millis(1100)).await;
                    let (st, body) = call(&app, "POST", "/api/admin/import/map", &token, Body::from(edited("424242")), false).await;
                    if st != StatusCode::OK {
                        return Err(format!("upload: {st} {}", json(&body)));
                    }
                    tokio::time::sleep(Duration::from_millis(1100)).await;
                    let (st, body) = call(&app, "POST", "/api/admin/import/plan", &token, Body::from(r#"{"mode":"edit","secret":[[1,2]]}"#), true).await;
                    let plan = json(&body);
                    if st != StatusCode::OK {
                        return Err(format!("plan: {st} {plan}"));
                    }
                    let edit = &plan["edit"];
                    let expected = serde_json::json!({
                        "created_places": ["Nouvelle"],
                        "renamed_places": [{"from": "Westham", "to": "Westham-sur-Mer"}],
                        "removed_places": [],
                        "out_of_zone_places": [],
                        "created_roads": ["Westham-sur-Mer – Nouvelle"],
                        "updated_roads": [],
                        "removed_roads": [],
                    });
                    if *edit != expected {
                        return Err(format!("edit summary: {edit}"));
                    }
                    let kept = plan["plan"]["roads"].as_array().unwrap().iter().any(|r| r["action"]["kind"] == "keep" && r["secret"] == true);
                    if !kept || plan["removal"] != serde_json::Value::Null {
                        return Err(format!("plan: {plan}"));
                    }
                    // Azgaar a créé le bourg 5 pour le lieu fait à la main (marqué) : il est reconnu
                    // comme ce lieu, ni créé ni supprimé.
                    let with_placed = edited("424242").replace(
                        r#",{"i":4,"name":"Nouvelle","x":130,"y":420,"cell":4}]"#,
                        &format!(r#",{{"i":4,"name":"Nouvelle","x":130,"y":420,"cell":4}},{{"i":5,"name":"Manuel","x":700,"y":500,"cell":9,"verseengine_place":"{c3}"}}]"#),
                    );
                    tokio::time::sleep(Duration::from_millis(1100)).await;
                    call(&app, "POST", "/api/admin/import/map", &token, Body::from(with_placed), false).await;
                    tokio::time::sleep(Duration::from_millis(1100)).await;
                    let (st, body) = call(&app, "POST", "/api/admin/import/plan", &token, Body::from(r#"{"mode":"edit","secret":[[1,2]]}"#), true).await;
                    let plan = json(&body);
                    let manual = plan["plan"]["places"].as_array().unwrap().iter().find(|p| p["burg_id"] == 5).cloned().unwrap_or_default();
                    if st != StatusCode::OK || plan["edit"]["created_places"] != serde_json::json!(["Nouvelle"]) || manual["action"]["category_id"] != c3.to_string() {
                        return Err(format!("placed burg: {st} {plan}"));
                    }

                    // Une autre carte (autre graine) : refusée, renvoyée vers l'import.
                    tokio::time::sleep(Duration::from_millis(1100)).await;
                    call(&app, "POST", "/api/admin/import/map", &token, Body::from(edited("777")), false).await;
                    tokio::time::sleep(Duration::from_millis(1100)).await;
                    let (st, body) = call(&app, "POST", "/api/admin/import/plan", &token, Body::from(r#"{"mode":"edit"}"#), true).await;
                    if st != StatusCode::BAD_REQUEST || json(&body)["error"] != "activity__map_edit_other_map" {
                        return Err(format!("other map: {st} {}", json(&body)));
                    }

                    // Synchronisation (MAP_EDIT_SPEC.md § 9) : un lieu renommé (ici en base, comme
                    // après un renommage suivi) renomme son bourg dans la sauvegarde gardée…
                    let stored_names = || async {
                        let latest = map_sources::list(uid).await.unwrap().into_iter().next().unwrap();
                        let bytes = map_sources::read(latest.file_id).await.unwrap();
                        (map_sources::list(uid).await.unwrap().len(), crate::activity::map::azgaar_file::parse_map_file(&bytes).unwrap().map)
                    };
                    doc_coll_places(&db).update_one(doc! {"category_id": c1.to_string()}, doc! {"$set": {"name": "Harwick-le-Haut"}}).await.unwrap();
                    crate::activity::map_sync::sync_burg_names(uid).await;
                    let (count, map) = stored_names().await;
                    if count != 1 || map.burgs.iter().find(|b| b.id == 1).map(|b| b.name.as_str()) != Some("Harwick-le-Haut") {
                        return Err(format!("sync: {count} {:?}", map.burgs));
                    }
                    // … et la sauvegarde servie pour une édition porte ce nom.
                    let (_, body) = call(&app, "GET", "/api/admin/map-edit/source", &token, Body::empty(), false).await;
                    if !String::from_utf8_lossy(&body).contains("Harwick-le-Haut") {
                        return Err("served map without the current name".into());
                    }
                    // Route ajoutée à la main : écrite dans la sauvegarde, une seule fois.
                    let hand = crate::database::road::Road {
                        _id: ObjectId::new(), universe_id: uid, server_id: guild, server_two_id: None, road_name: "Harwick-le-Haut-Westham".into(), role_id: None,
                        channel_id: 999, place_one_id: c1, place_two_id: c2, distance: 3, secret: false, modifiers: vec![], impassable: false, crossing: None, wiki: Default::default(),
                    };
                    crate::activity::map_sync::add_road(uid, &hand).await;
                    crate::activity::map_sync::add_road(uid, &hand).await;
                    let (count, map) = stored_names().await;
                    if count != 1 || map.routes.len() != 2 {
                        return Err(format!("road: {count} saves, {} routes", map.routes.len()));
                    }
                    Ok(())
                }
                .await;

                // Nettoyage, quoi qu'il arrive.
                let doc_coll = |name: &str| db.collection::<mongodb::bson::Document>(name);
                doc_coll(UNIVERSES_COLLECTION_NAME).delete_one(doc! {"_id": uid}).await.unwrap();
                doc_coll(SERVERS_COLLECTION_NAME).delete_many(doc! {"server_id": guild.to_string()}).await.unwrap();
                doc_coll(PLACES_COLLECTION_NAME).delete_many(doc! {"universe_id": uid}).await.unwrap();
                doc_coll(ROADS_COLLECTION_NAME).delete_many(doc! {"universe_id": uid}).await.unwrap();
                doc_coll(UNIVERSE_MAPS_COLLECTION_NAME).delete_many(doc! {"universe_id": uid}).await.unwrap();
                for f in map_sources::list(uid).await.unwrap() {
                    doc_coll("map_sources.chunks").delete_many(doc! {"files_id": f.file_id}).await.unwrap();
                    doc_coll("map_sources.files").delete_one(doc! {"_id": f.file_id}).await.unwrap();
                }
                result.unwrap();
            });
        }
    }
}
