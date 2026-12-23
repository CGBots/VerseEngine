//! Le monde d'un univers, de la base au fichier (export) et du fichier à la base (import), pour
//! `docs/activity/EXPORT_SPEC.md`.
//!
//! - **Export** : [`load_snapshot`] lit tout le monde de l'univers (et, au besoin, les salons
//!   Discord pour situer les salons ajoutés à la main), puis [`build_file`] (pur) remplace chaque
//!   identifiant (Discord ou `ObjectId`) par une clé locale.
//! - **Import** : la chaîne de l'import de carte crée l'univers, les lieux et les routes ; puis
//!   [`prepare`] (pur) construit les documents du monde avec les nouveaux identifiants, et
//!   [`write_in_session`] les écrit dans **la transaction** de la carte (tout ou rien).

use std::collections::{HashMap, HashSet};

use futures::TryStreamExt;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, to_bson};
use serenity::all::Http;

use crate::activity::map::import_plan::ImportPlan;
use crate::activity::universe_file::*;
use crate::database::admin_shops::{AdminShop, ShopEntry};
use crate::database::areas::Area;
use crate::database::db_client::get_db_client;
use crate::database::db_namespace::*;
use crate::database::items::Item;
use crate::item::action::{action_text, parse_action, ItemAction};
use crate::database::loot_tables::LootTable;
use crate::database::modifiers::Modifier;
use crate::database::places::{Place, PlaceWiki};
use crate::database::recipe::{Recipe, RECIPE_COLLECTION_NAME};
use crate::database::road::Road;
use crate::database::server::Server;
use crate::database::stats::Stat;
use crate::database::universe::Universe;
use crate::database::universe_maps::{MapPosition, RoadPath, UniverseMap};

// ---------------------------------------------------------------------------
// Export
// ---------------------------------------------------------------------------

/// Tout ce que l'export lit, déjà chargé (le reste est pur et testé sans base).
pub struct Snapshot {
    pub universe: Universe,
    pub stats: Vec<Stat>,
    pub items: Vec<Item>,
    pub places: Vec<Place>,
    pub roads: Vec<Road>,
    pub areas: Vec<Area>,
    pub recipes: Vec<Recipe>,
    pub loot_tables: Vec<LootTable>,
    pub shops: Vec<AdminShop>,
    /// Réglages « utilisable sur quelqu'un » des objets.
    pub item_actions: Vec<ItemAction>,
    /// Carte enregistrée, ou placement calculé.
    pub map: UniverseMap,
    /// Salons Discord connus : salon → (catégorie parente, nom). Sert aux salons ajoutés à la main.
    pub channels: HashMap<u64, (Option<u64>, String)>,
    /// Dernière sauvegarde `.map` (nom, contenu), si demandée et pas trop grosse (X6).
    pub map_source: Option<(Option<String>, Vec<u8>)>,
}

async fn find_all<T>(collection: &str, universe_id: ObjectId) -> mongodb::error::Result<Vec<T>>
where
    T: serde::de::DeserializeOwned + Send + Sync,
{
    get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<T>(collection).find(doc! {"universe_id": universe_id}).await?.try_collect().await
}

/// Lit le monde de l'univers. `http` : pour situer les salons ajoutés à la main (facultatif ; sans
/// lui, leurs zones et tables sont comptées comme ignorées).
pub async fn load_snapshot(universe: Universe, http: Option<&Http>, include_map_source: bool, now: u64) -> mongodb::error::Result<Snapshot> {
    let id = universe.universe_id;
    // Ordre de création (`_id`) : l'ordre de lecture de MongoDB n'est pas garanti, et les clés
    // locales du fichier suivent cet ordre (deux exports du même univers sont identiques).
    let mut stats: Vec<Stat> = find_all(STATS_COLLECTION_NAME, id).await?;
    stats.sort_by_key(|x| x._id);
    let mut items: Vec<Item> = find_all(ITEM_COLLECTION_NAME, id).await?;
    items.sort_by_key(|x| x._id);
    let mut places: Vec<Place> = find_all(PLACES_COLLECTION_NAME, id).await?;
    places.sort_by_key(|x| x._id);
    let mut roads: Vec<Road> = find_all(ROADS_COLLECTION_NAME, id).await?;
    roads.sort_by_key(|x| x._id);
    let mut areas: Vec<Area> = find_all(AREAS_COLLECTION_NAME, id).await?;
    areas.sort_by_key(|x| x._id);
    let mut recipes: Vec<Recipe> = find_all(RECIPE_COLLECTION_NAME, id).await?;
    recipes.sort_by_key(|x| x._id);
    let mut loot_tables: Vec<LootTable> = find_all(LOOT_TABLES_COLLECTION_NAME, id).await?;
    loot_tables.sort_by_key(|x| x._id);
    let mut shops: Vec<AdminShop> = find_all(ADMIN_SHOPS_COLLECTION_NAME, id).await?;
    shops.sort_by_key(|x| x.id);

    // Carte : celle enregistrée, sauf un placement calculé périmé (comme l'activité l'affiche).
    let stored = crate::database::universe_maps::get_universe_map(id).await?;
    let hash = crate::activity::map_view::graph_hash(&places, &roads);
    let map = match stored {
        Some(m) if !crate::activity::map_view::needs_layout(Some(&m), &hash) => m,
        _ => crate::activity::map_view::computed_map(id, &places, &roads, now),
    };

    // Salons Discord : seulement si une zone ou une table vise un salon inconnu.
    let known = known_channels(&places, &roads);
    let unknown = areas.iter().map(|a| a.channel_id).chain(loot_tables.iter().map(|t| t.channel_id)).any(|c| !known.contains(&c));
    let mut channels = HashMap::new();
    if let (true, Some(http)) = (unknown, http) {
        let servers: Vec<Server> = find_all(SERVERS_COLLECTION_NAME, id).await?;
        for sv in servers {
            match http.get_channels(serenity::all::GuildId::new(sv.server_id)).await {
                Ok(list) => channels.extend(list.into_iter().map(|c| (c.id.get(), (c.parent_id.map(|p| p.get()), c.name)))),
                Err(e) => tracing::warn!(guild = sv.server_id, error = %e, "export d'univers : salons non lus"),
            }
        }
    }

    let mut map_source = None;
    if include_map_source {
        if let Some(latest) = crate::database::map_sources::list(id).await?.into_iter().next() {
            if latest.bytes as usize <= MAX_EXPORTED_MAP_SOURCE {
                map_source = Some((latest.name.clone(), crate::database::map_sources::read(latest.file_id).await?));
            }
        }
    }
    let item_actions = crate::database::item_actions::of_universe(id).await?;
    Ok(Snapshot { universe, stats, items, places, roads, areas, recipes, loot_tables, shops, item_actions, map, channels, map_source })
}

fn known_channels(places: &[Place], roads: &[Road]) -> HashSet<u64> {
    places.iter().flat_map(|p| std::iter::once(p.category_id).chain(p.central_channel_id)).chain(roads.iter().map(|r| r.channel_id)).collect()
}

/// Clés locales : rang dans la liste lue.
fn keys<T>(list: &[T], id: impl Fn(&T) -> ObjectId) -> HashMap<ObjectId, u32> {
    list.iter().enumerate().map(|(i, x)| (id(x), i as u32)).collect()
}

fn file_modifiers(mods: &[Modifier], stat_key: &HashMap<ObjectId, u32>, skipped: &mut Skipped) -> Vec<FileModifier> {
    mods.iter()
        .filter_map(|m| match (m.end_timestamp, stat_key.get(&m.stat_id)) {
            (None, Some(&stat)) => Some(FileModifier { stat, value: m.value.clone(), kind: m.modifier_type.clone(), level: m.level.clone() }),
            _ => {
                skipped.modifiers += 1;
                None
            }
        })
        .collect()
}

/// Construit le fichier (pur). Voir le module.
pub fn build_file(s: &Snapshot, now: u64) -> UniverseFile {
    let mut skipped = Skipped::default();
    let stat_key = keys(&s.stats, |x| x._id);
    let item_key = keys(&s.items, |x| x._id);
    let place_key: HashMap<u64, u32> = s.places.iter().enumerate().map(|(i, p)| (p.category_id, i as u32)).collect();
    let central_key: HashMap<u64, u32> = s.places.iter().enumerate().filter_map(|(i, p)| p.central_channel_id.map(|c| (c, i as u32))).collect();
    // Routes entre deux lieux connus seulement (une route orpheline ne peut pas être recréée).
    let roads: Vec<&Road> = s.roads.iter().filter(|r| place_key.contains_key(&r.place_one_id) && place_key.contains_key(&r.place_two_id) && r.place_one_id != r.place_two_id).collect();
    let road_key: HashMap<u64, u32> = roads.iter().enumerate().map(|(i, r)| (r.channel_id, i as u32)).collect();

    let target = |channel: u64, skipped: &mut Skipped| -> Option<Target> {
        if let Some(&place) = place_key.get(&channel) {
            return Some(Target::Place { place });
        }
        if let Some(&place) = central_key.get(&channel) {
            return Some(Target::Central { place });
        }
        if let Some(&road) = road_key.get(&channel) {
            return Some(Target::Road { road });
        }
        match s.channels.get(&channel) {
            Some((Some(parent), name)) if place_key.contains_key(parent) => Some(Target::PlaceChannel { place: place_key[parent], name: name.chars().take(MAX_NAME).collect() }),
            _ => {
                skipped.channels += 1;
                None
            }
        }
    };

    let stats = s
        .stats
        .iter()
        .enumerate()
        .map(|(i, st)| FileStat {
            id: i as u32,
            name: st.name.clone(),
            base_value: st.base_value.clone(),
            formula: st.formula.clone(),
            min: st.min.clone(),
            max: st.max.clone(),
            modifiers: file_modifiers(&st.modifiers, &stat_key, &mut skipped),
            hidden: st.hidden,
        })
        .collect();
    let items = s
        .items
        .iter()
        .enumerate()
        .map(|(i, it)| FileItem {
            id: i as u32,
            name: it.item_name.clone(),
            usage: it.item_usage.clone(),
            effects: file_modifiers(&it.effects, &stat_key, &mut skipped),
            description: it.description.clone(),
            secret_informations: it.secret_informations.clone(),
            // Une image d'un ancien import, que l'import refuserait, n'empêche pas la reprise.
            image: it.image.clone().filter(|u| crate::item::service::valid_image_url(u)),
            inventory_size: it.inventory_size,
            value: it.value,
            action: s.item_actions.iter().find(|a| a.item_id == it._id).map(|a| action_text(a, &s.stats)),
        })
        .collect();

    // Positions : celles de la carte, sinon près des voisins déjà placés, sinon au centre.
    let pos: HashMap<u64, &MapPosition> = s.map.positions.iter().map(|p| (p.place_id, p)).collect();
    let capital_burgs: HashSet<u64> = s.map.style.iter().flat_map(|st| st.burgs.iter().filter(|b| b.capital).map(|b| b.burg_id)).collect();
    let fallback = |category: u64| -> (f64, f64) {
        let neighbours: Vec<(f64, f64)> = s
            .roads
            .iter()
            .filter_map(|r| match (r.place_one_id == category, r.place_two_id == category) {
                (true, _) => pos.get(&r.place_two_id),
                (_, true) => pos.get(&r.place_one_id),
                _ => None,
            })
            .map(|p| (p.x, p.y))
            .collect();
        if neighbours.is_empty() {
            (s.map.width / 2.0, s.map.height / 2.0)
        } else {
            let n = neighbours.len() as f64;
            (neighbours.iter().map(|p| p.0).sum::<f64>() / n, neighbours.iter().map(|p| p.1).sum::<f64>() / n)
        }
    };
    let places: Vec<FilePlace> = s
        .places
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let (x, y, z, burg) = match pos.get(&p.category_id) {
                Some(mp) => (mp.x, mp.y, mp.z, mp.azgaar_burg_id),
                None => {
                    let (x, y) = fallback(p.category_id);
                    (x, y, 0.0, None)
                }
            };
            FilePlace {
                id: i as u32,
                name: p.name.clone(),
                x,
                y,
                z,
                azgaar_burg_id: burg,
                capital: burg.is_some_and(|b| capital_burgs.contains(&b)),
                description: p.wiki.description.clone(),
                published: p.wiki.published.clone(),
                modifiers: file_modifiers(&p.modifiers, &stat_key, &mut skipped),
            }
        })
        .collect();
    let file_roads = roads
        .iter()
        .enumerate()
        .map(|(i, r)| {
            // Tracés enregistrés du plus petit identifiant de lieu vers le plus grand.
            let path = crate::activity::map_view::oriented_path(&s.map.road_paths, r.place_one_id, r.place_two_id).unwrap_or_default();
            FileRoad {
                id: i as u32,
                a: place_key[&r.place_one_id],
                b: place_key[&r.place_two_id],
                distance: r.distance.clamp(1, MAX_DISTANCE),
                secret: r.secret,
                impassable: r.impassable,
                crossing: r.crossing.clone(),
                description: r.wiki.description.clone(),
                published: r.wiki.published.clone(),
                path,
                modifiers: file_modifiers(&r.modifiers, &stat_key, &mut skipped),
            }
        })
        .collect();

    let areas = s
        .areas
        .iter()
        .filter_map(|a| {
            let target = target(a.channel_id, &mut skipped)?;
            Some(FileArea { target, modifiers: file_modifiers(&a.modifiers, &stat_key, &mut skipped) })
        })
        .collect();
    let item_ref = |id: &ObjectId, skipped: &mut Skipped| -> Option<u32> {
        let k = item_key.get(id).copied();
        if k.is_none() {
            skipped.references += 1;
        }
        k
    };
    let recipes = s
        .recipes
        .iter()
        .map(|r| FileRecipe {
            name: r.recipe_name.clone(),
            ingredients: r.ingredients.iter().filter_map(|(q, i)| Some((*q, item_ref(i, &mut skipped)?))).collect(),
            result: r.result.iter().filter_map(|(q, i)| Some((*q, item_ref(i, &mut skipped)?))).collect(),
            tools_needed: r.tools_needed.iter().filter_map(|i| item_ref(i, &mut skipped)).collect(),
            delay: r.delay,
            raw_text: r.raw_text.clone(),
        })
        .collect();
    let loot_tables = s
        .loot_tables
        .iter()
        .filter_map(|t| {
            let target = target(t.channel_id, &mut skipped)?;
            Some(FileLootTable { target, entries: t.entries.clone(), raw_text: t.raw_text.clone(), rate_limit: t.rate_limit, delay: t.delay })
        })
        .collect();
    let shops = s
        .shops
        .iter()
        .filter_map(|sh| {
            let Some(&place) = place_key.get(&sh.category_id) else {
                skipped.references += 1;
                return None;
            };
            let entries = sh
                .entries
                .iter()
                .filter_map(|e| Some(FileShopEntry { item: item_ref(&e.item_id, &mut skipped)?, buy_price: e.buy_price, sell_price: e.sell_price, stock: e.stock }))
                .collect();
            Some(FileShop { place, name: sh.name.clone(), entries })
        })
        .collect();

    let u = &s.universe;
    UniverseFile {
        format: FORMAT.into(),
        format_version: FORMAT_VERSION,
        exported_at: now,
        universe_name: u.name.clone(),
        settings: Settings {
            time_modifier: u.global_time_modifier,
            fog_enabled: u.fog_enabled,
            theft_delay_secs: u.theft_delay_secs,
                        theft_ping_victim: u.theft_ping_victim,
            travel_attempt_cooldown_secs: u.travel_attempt_cooldown_secs,
            currency_item: u.currency_item_id.and_then(|c| item_key.get(&c).copied()),
            weather_climate: u.weather_climate.clone(),
            year_days: u.year_days,
        },
        stats,
        items,
        places,
        roads: file_roads,
        areas,
        recipes,
        loot_tables,
        shops,
        map: FileMap {
            source: s.map.source,
            width: s.map.width,
            height: s.map.height,
            terrain: s.map.terrain.as_ref().map(FileTerrain::from_terrain),
            zone: s.map.zone.clone(),
            style: s.map.style.clone().map(FileStyle::from),
            kept: s.map.kept,
        },
        map_source: s.map_source.as_ref().map(|(name, bytes)| FileMapSource::new(name.clone(), bytes)),
        skipped,
        extensions: Default::default(),
    }
}

/// Exporte l'univers : fichier compressé et validé (un export doit toujours pouvoir être réimporté).
pub async fn export_universe(universe: Universe, http: Option<&Http>, include_map_source: bool, now: u64) -> Result<(UniverseFile, Vec<u8>), FileError> {
    let snapshot = load_snapshot(universe, http, include_map_source, now).await.map_err(|e| FileError { key: "activity__internal_error", detail: e.to_string() })?;
    let file = tokio::task::spawn_blocking(move || build_file(&snapshot, now)).await.map_err(|e| FileError { key: "activity__internal_error", detail: e.to_string() })?;
    validate(&file)?;
    let bytes = encode(&file)?;
    Ok((file, bytes))
}

// ---------------------------------------------------------------------------
// Import
// ---------------------------------------------------------------------------

/// Documents du monde à écrire dans la transaction de l'import.
#[derive(Debug, Clone)]
pub struct WorldWrites {
    pub universe_id: ObjectId,
    pub theft_delay_secs: u64,
    pub theft_ping_victim: bool,
    pub travel_attempt_cooldown_secs: u64,
    pub currency_item_id: Option<ObjectId>,
    pub weather_climate: Option<String>,
    pub year_days: Option<u32>,
    /// Stats qui existent déjà dans le nouvel univers (`speed`) : remplacées, même identifiant.
    pub replaced_stats: Vec<Stat>,
    pub new_stats: Vec<Stat>,
    pub items: Vec<Item>,
    /// Réglages « utilisable sur quelqu'un » des objets créés.
    pub item_actions: Vec<ItemAction>,
    /// Lieu → (fiche, modificateurs).
    pub places: Vec<(ObjectId, PlaceWiki, Vec<Modifier>)>,
    /// Route → (secret, infranchissable, modificateurs, condition de franchissement, fiche).
    pub roads: Vec<(ObjectId, bool, bool, Vec<Modifier>, Option<String>, PlaceWiki)>,
    pub areas: Vec<Area>,
    pub recipes: Vec<Recipe>,
    pub loot_tables: Vec<LootTable>,
    pub shops: Vec<AdminShop>,
}

/// Lieux créés par le plan, par clé du fichier.
pub fn places_by_key(f: &UniverseFile, place_of_burg: &HashMap<u64, Place>) -> Result<HashMap<u32, Place>, &'static str> {
    f.places.iter().map(|p| place_of_burg.get(&burg_of(p.id)).cloned().map(|pl| (p.id, pl)).ok_or("activity__universe_file_plan_mismatch")).collect()
}

/// Routes créées par le plan, par clé du fichier. Le plan garde l'ordre des routes dessinées
/// (`explicit_roads`) : la route `i` du plan est la route `i` du fichier, vérifié par ses lieux.
pub fn roads_by_key(f: &UniverseFile, plan: &ImportPlan, created: &[Option<Road>]) -> Result<HashMap<u32, Road>, &'static str> {
    if plan.roads.len() != f.roads.len() || created.len() != f.roads.len() {
        return Err("activity__universe_file_plan_mismatch");
    }
    let mut out = HashMap::new();
    for ((r, planned), road) in f.roads.iter().zip(&plan.roads).zip(created) {
        let same = (planned.burg_a, planned.burg_b) == (burg_of(r.a), burg_of(r.b));
        let road = road.clone().filter(|_| same).ok_or("activity__universe_file_plan_mismatch")?;
        out.insert(r.id, road);
    }
    Ok(out)
}

fn modifiers(mods: &[FileModifier], stat_id: &HashMap<u32, ObjectId>, source: ObjectId) -> Vec<Modifier> {
    mods.iter()
        .map(|m| Modifier { stat_id: stat_id[&m.stat], value: m.value.clone(), modifier_type: m.kind.clone(), end_timestamp: None, source, level: m.level.clone() })
        .collect()
}

/// Documents du monde avec les identifiants du nouvel univers (pur). `existing_stats` : stats
/// déjà créées avec l'univers, par nom. Le fichier doit avoir été validé.
pub fn prepare(
    f: &UniverseFile,
    universe_id: ObjectId,
    places: &HashMap<u32, Place>,
    roads: &HashMap<u32, Road>,
    existing_stats: &HashMap<String, ObjectId>,
    user_id: u64,
    now: u64,
) -> Result<WorldWrites, &'static str> {
    let stat_id: HashMap<u32, ObjectId> = f.stats.iter().map(|s| (s.id, existing_stats.get(&s.name).copied().unwrap_or_else(ObjectId::new))).collect();
    let item_id: HashMap<u32, ObjectId> = f.items.iter().map(|i| (i.id, ObjectId::new())).collect();
    let place = |k: &u32| places.get(k).ok_or("activity__universe_file_plan_mismatch");
    let road = |k: &u32| roads.get(k).ok_or("activity__universe_file_plan_mismatch");

    let (mut replaced_stats, mut new_stats) = (vec![], vec![]);
    for s in &f.stats {
        let id = stat_id[&s.id];
        let st = Stat { _id: id, universe_id, name: s.name.clone(), base_value: s.base_value.clone(), formula: s.formula.clone(), min: s.min.clone(), max: s.max.clone(), modifiers: modifiers(&s.modifiers, &stat_id, id), hidden: s.hidden };
        if existing_stats.contains_key(&s.name) { replaced_stats.push(st) } else { new_stats.push(st) }
    }
    let items = f
        .items
        .iter()
        .map(|i| {
            let id = item_id[&i.id];
            Item {
                _id: id,
                universe_id,
                item_name: i.name.clone(),
                item_usage: i.usage.clone(),
                effects: modifiers(&i.effects, &stat_id, id),
                description: i.description.clone(),
                secret_informations: i.secret_informations.clone(),
                image: i.image.clone(),
                wiki_post_id: None,
                inventory_id: None,
                inventory_size: i.inventory_size,
                value: i.value,
            }
        })
        .collect::<Vec<Item>>();
    // Les actions citent les stats et les objets par leur nom : relues avec ceux du nouvel univers.
    let all_stats: Vec<Stat> = replaced_stats.iter().chain(new_stats.iter()).cloned().collect();
    let item_names: Vec<String> = items.iter().map(|i| i.item_name.clone()).collect();
    let mut item_actions = vec![];
    for i in &f.items {
        if let Some(text) = &i.action {
            match parse_action(text, item_id[&i.id], universe_id, &all_stats, &item_names) {
                Ok(Some(a)) => item_actions.push(a),
                Ok(None) => {}
                Err(_) => return Err("activity__universe_file_bad_action"),
            }
        }
    }
    let mut place_writes = vec![];
    for p in &f.places {
        let pl = place(&p.id)?;
        let wiki = PlaceWiki { description: p.description.clone(), published: p.published.clone(), posts: vec![] };
        let mods = modifiers(&p.modifiers, &stat_id, pl._id);
        if wiki != PlaceWiki::default() || !mods.is_empty() {
            place_writes.push((pl._id, wiki, mods));
        }
    }
    let mut road_writes = vec![];
    for r in &f.roads {
        let rd = road(&r.id)?;
        let wiki = PlaceWiki { description: r.description.clone(), published: r.published.clone(), posts: vec![] };
        road_writes.push((rd._id, r.secret, r.impassable, modifiers(&r.modifiers, &stat_id, rd._id), r.crossing.clone(), wiki));
    }
    // Salon d'une cible, dans le nouvel univers.
    let channel = |t: &Target| -> Result<u64, &'static str> {
        Ok(match t {
            Target::Place { place: p } => place(p)?.category_id,
            Target::Central { place: p } | Target::PlaceChannel { place: p, .. } => {
                let pl = place(p)?;
                pl.central_channel_id.unwrap_or(pl.category_id)
            }
            Target::Road { road: r } => road(r)?.channel_id,
        })
    };
    let (area_targets, _) = resolve_targets(f.areas.iter().map(|a| &a.target));
    let mut areas = vec![];
    for (a, t) in f.areas.iter().zip(area_targets) {
        let Some(t) = t else { continue };
        let id = ObjectId::new();
        areas.push(Area { _id: id, universe_id, channel_id: channel(&t)?, modifiers: modifiers(&a.modifiers, &stat_id, id) });
    }
    let recipes = f
        .recipes
        .iter()
        .map(|r| Recipe {
            _id: Some(ObjectId::new()),
            universe_id,
            tool_id: None,
            ingredients: r.ingredients.iter().map(|(q, i)| (*q, item_id[i])).collect(),
            result: r.result.iter().map(|(q, i)| (*q, item_id[i])).collect(),
            tools_needed: r.tools_needed.iter().map(|i| item_id[i]).collect(),
            delay: r.delay,
            raw_text: r.raw_text.clone(),
            recipe_name: r.name.clone(),
            wiki_posts_id: None,
        })
        .collect();
    let (loot_targets, _) = resolve_targets(f.loot_tables.iter().map(|t| &t.target));
    let mut loot_tables = vec![];
    for (t, target) in f.loot_tables.iter().zip(loot_targets) {
        let Some(target) = target else { continue };
        loot_tables.push(LootTable {
            _id: Some(ObjectId::new()),
            universe_id,
            channel_id: channel(&target)?,
            entries: t.entries.clone(),
            raw_text: t.raw_text.clone(),
            rate_limit: t.rate_limit,
            delay: t.delay,
            last_loot: None,
        });
    }
    let mut shops = vec![];
    for sh in &f.shops {
        shops.push(AdminShop {
            id: ObjectId::new(),
            universe_id,
            category_id: place(&sh.place)?.category_id,
            name: sh.name.trim().to_string(),
            name_key: crate::database::admin_shops::name_key(&sh.name),
            created_by: user_id,
            created_at: now,
            entries: sh.entries.iter().map(|e| ShopEntry { item_id: item_id[&e.item], buy_price: e.buy_price, sell_price: e.sell_price, stock: e.stock }).collect(),
        });
    }
    let s = &f.settings;
    Ok(WorldWrites {
        universe_id,
        theft_delay_secs: s.theft_delay_secs,
                theft_ping_victim: s.theft_ping_victim,
        travel_attempt_cooldown_secs: s.travel_attempt_cooldown_secs,
        currency_item_id: s.currency_item.map(|c| item_id[&c]),
        weather_climate: s.weather_climate.clone(),
        year_days: s.year_days,
        replaced_stats,
        new_stats,
        items,
        item_actions,
        places: place_writes,
        roads: road_writes,
        areas,
        recipes,
        loot_tables,
        shops,
    })
}

/// Carte du nouvel univers : celle du fichier, positions et tracés remappés sur les nouveaux
/// lieux. `keep` : informations d'Azgaar gardées (choix de l'assistant, en plus de celles du fichier).
pub fn universe_map(f: &UniverseFile, universe_id: ObjectId, places: &HashMap<u32, Place>, keep: crate::database::universe_maps::KeptInfo, now: u64) -> UniverseMap {
    let positions = f
        .places
        .iter()
        .filter_map(|p| Some(MapPosition { place_id: places.get(&p.id)?.category_id, x: p.x, y: p.y, z: p.z, azgaar_burg_id: p.azgaar_burg_id }))
        .collect();
    let road_paths = f
        .roads
        .iter()
        .filter(|r| r.path.len() >= 2)
        .filter_map(|r| {
            let (a, b) = (places.get(&r.a)?.category_id, places.get(&r.b)?.category_id);
            let mut points = r.path.clone();
            // Tracé orienté du plus petit identifiant de lieu vers le plus grand (comme l'import).
            if a > b {
                points.reverse();
            }
            Some(RoadPath { a: a.min(b), b: a.max(b), points })
        })
        .collect();
    let kept = crate::database::universe_maps::KeptInfo {
        nations: keep.nations && f.map.kept.nations,
        populations: keep.populations && f.map.kept.populations,
        cultures: keep.cultures && f.map.kept.cultures,
        city_details: keep.city_details && f.map.kept.city_details,
    };
    UniverseMap {
        id: ObjectId::new(),
        universe_id,
        source: f.map.source,
        width: f.map.width,
        height: f.map.height,
        positions,
        terrain: f.map.terrain.as_ref().and_then(FileTerrain::to_terrain),
        zone: f.map.zone.clone(),
        // Placement calculé : recalculé sur le nouvel univers (même graphe, même résultat).
        graph_hash: None,
        road_paths,
        background: None,
        style: f.map.style.clone().map(|s| crate::database::universe_maps::strip_style(s.into(), kept)),
        updated_at: now,
        kept,
    }
}

/// Stats déjà présentes dans le nouvel univers (la vitesse, créée avec lui), par nom.
pub async fn existing_stats(universe_id: ObjectId) -> mongodb::error::Result<HashMap<String, ObjectId>> {
    let stats: Vec<Stat> = find_all(STATS_COLLECTION_NAME, universe_id).await?;
    Ok(stats.into_iter().map(|s| (s.name, s._id)).collect())
}

/// Écrit le monde dans la transaction de l'import (point de non-retour, tout ou rien).
pub async fn write_in_session(session: &mut mongodb::ClientSession, w: &WorldWrites) -> mongodb::error::Result<()> {
    let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
    let universes = db.collection::<Universe>(UNIVERSES_COLLECTION_NAME);
    if let Some(mut u) = universes.find_one(doc! {"_id": w.universe_id}).session(&mut *session).await? {
        u.theft_delay_secs = w.theft_delay_secs;
        u.theft_ping_victim = w.theft_ping_victim;
        u.travel_attempt_cooldown_secs = w.travel_attempt_cooldown_secs;
        u.currency_item_id = w.currency_item_id;
        u.weather_climate = w.weather_climate.clone();
        u.year_days = w.year_days;
        universes.replace_one(doc! {"_id": w.universe_id}, &u).session(&mut *session).await?;
    }
    let stats = db.collection::<Stat>(STATS_COLLECTION_NAME);
    for s in &w.replaced_stats {
        stats.replace_one(doc! {"_id": s._id, "universe_id": w.universe_id}, s).session(&mut *session).await?;
    }
    if !w.new_stats.is_empty() {
        stats.insert_many(&w.new_stats).session(&mut *session).await?;
    }
    if !w.items.is_empty() {
        db.collection::<Item>(ITEM_COLLECTION_NAME).insert_many(&w.items).session(&mut *session).await?;
    }
    if !w.item_actions.is_empty() {
        db.collection::<ItemAction>(ITEM_ACTIONS_COLLECTION_NAME).insert_many(&w.item_actions).session(&mut *session).await?;
    }
    let places = db.collection::<mongodb::bson::Document>(PLACES_COLLECTION_NAME);
    for (id, wiki, mods) in &w.places {
        let set = doc! {"wiki": to_bson(wiki)?, "modifiers": to_bson(mods)?};
        places.update_one(doc! {"_id": id, "universe_id": w.universe_id}, doc! {"$set": set}).session(&mut *session).await?;
    }
    let roads = db.collection::<mongodb::bson::Document>(ROADS_COLLECTION_NAME);
    for (id, secret, impassable, mods, crossing, wiki) in &w.roads {
        let update = match crossing {
            Some(c) => doc! {"$set": {"secret": secret, "impassable": impassable, "modifiers": to_bson(mods)?, "crossing": c, "wiki": to_bson(wiki)?}},
            None => doc! {"$set": {"secret": secret, "impassable": impassable, "modifiers": to_bson(mods)?, "wiki": to_bson(wiki)?}, "$unset": {"crossing": ""}},
        };
        roads.update_one(doc! {"_id": id, "universe_id": w.universe_id}, update).session(&mut *session).await?;
    }
    if !w.areas.is_empty() {
        db.collection::<Area>(AREAS_COLLECTION_NAME).insert_many(&w.areas).session(&mut *session).await?;
    }
    if !w.recipes.is_empty() {
        db.collection::<Recipe>(RECIPE_COLLECTION_NAME).insert_many(&w.recipes).session(&mut *session).await?;
    }
    if !w.loot_tables.is_empty() {
        db.collection::<LootTable>(LOOT_TABLES_COLLECTION_NAME).insert_many(&w.loot_tables).session(&mut *session).await?;
    }
    if !w.shops.is_empty() {
        db.collection::<AdminShop>(ADMIN_SHOPS_COLLECTION_NAME).insert_many(&w.shops).session(&mut *session).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::activity::universe_file::tests::sample;
    use crate::database::stats::StatValue;
    use crate::database::universe_maps::MapSource;

    fn place(universe_id: ObjectId, category: u64, name: &str) -> Place {
        Place { _id: ObjectId::new(), universe_id, server_id: 7, category_id: category, role: category + 1, name: name.into(), modifiers: vec![], central_channel_id: Some(category + 2), wiki: Default::default() }
    }

    fn road(universe_id: ObjectId, channel: u64, a: u64, b: u64, distance: u64) -> Road {
        Road { _id: ObjectId::new(), universe_id, server_id: 7, server_two_id: None, road_name: String::new(), role_id: None, channel_id: channel, place_one_id: a, place_two_id: b, distance, secret: false, modifiers: vec![], impassable: false, crossing: None, wiki: Default::default() }
    }

    /// Lieux et routes « créés » pour le fichier d'exemple : catégories 100, 200, 300 ; salons
    /// génériques 102, 202, 302 ; routes 9000, 9001.
    fn created(universe_id: ObjectId) -> (HashMap<u32, Place>, HashMap<u32, Road>) {
        let f = sample();
        let places: HashMap<u32, Place> = f.places.iter().map(|p| (p.id, place(universe_id, (p.id as u64 + 1) * 100, &p.name))).collect();
        let roads = f.roads.iter().map(|r| (r.id, road(universe_id, 9000 + r.id as u64, places[&r.a].category_id, places[&r.b].category_id, r.distance))).collect();
        (places, roads)
    }

    #[test]
    fn the_world_is_remapped_onto_the_new_universe() {
        let f = sample();
        let u = ObjectId::new();
        let (places, roads) = created(u);
        let speed = ObjectId::new();
        let existing: HashMap<String, ObjectId> = [("speed".to_string(), speed)].into_iter().collect();
        let w = prepare(&f, u, &places, &roads, &existing, 42, 1000).unwrap();
        // La vitesse créée avec l'univers est remplacée (même identifiant), la force est nouvelle.
        assert_eq!(w.replaced_stats.len(), 1);
        assert_eq!((w.replaced_stats[0]._id, &w.replaced_stats[0].base_value), (speed, &StatValue::I64(5)));
        assert_eq!(w.new_stats.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), vec!["force"]);
        let force = w.new_stats[0]._id;
        let item = |name: &str| w.items.iter().find(|i| i.item_name == name).unwrap()._id;
        assert!(w.items.iter().all(|i| i.universe_id == u && i.wiki_post_id.is_none()));
        assert_eq!(w.currency_item_id, Some(item("Or")));
        // Recette : objets remappés.
        assert_eq!(w.recipes[0].ingredients, vec![(2, item("Or"))]);
        assert_eq!(w.recipes[0].result, vec![(1, item("Épée"))]);
        // Table de fouille sur la catégorie de Bree, zone sur le salon générique d'Archet.
        assert_eq!(w.loot_tables[0].channel_id, 100);
        assert!(w.loot_tables[0].last_loot.is_none(), "no player state");
        assert_eq!(w.areas[0].channel_id, 202);
        assert_eq!(w.areas[0].modifiers[0].stat_id, force);
        // Shop dans Bree, rayon remappé, créé par l'importateur.
        assert_eq!((w.shops[0].category_id, w.shops[0].created_by, w.shops[0].entries[0].item_id), (100, 42, item("Épée")));
        // Lieu : fiche et modificateurs (source : le lieu) ; route : secret et modificateurs.
        let bree = w.places.iter().find(|p| p.0 == places[&0]._id).unwrap();
        assert_eq!(bree.1.description.as_deref(), Some("Une ville.\nAnimée."));
        assert_eq!((bree.2[0].stat_id, bree.2[0].source), (force, places[&0]._id));
        assert_eq!(w.roads.iter().map(|r| r.1).collect::<Vec<_>>(), vec![false, true]);
        assert_eq!(w.roads.iter().map(|r| r.2).collect::<Vec<_>>(), vec![false, true], "impassable kept");
        assert_eq!(w.roads[0].3[0].stat_id, speed);
        // Réglages.
        assert_eq!((w.theft_delay_secs, w.theft_ping_victim, w.travel_attempt_cooldown_secs), (3600, true, 60));
    }

    #[test]
    fn the_map_follows_the_new_places() {
        let f = sample();
        let u = ObjectId::new();
        let (places, _) = created(u);
        let map = universe_map(&f, u, &places, Default::default(), 5);
        assert_eq!(map.positions.len(), 3);
        let bree = map.positions.iter().find(|p| p.place_id == 100).unwrap();
        assert_eq!((bree.x, bree.y, bree.azgaar_burg_id), (0.0, 10.0, Some(40)));
        assert_eq!(map.road_paths.len(), 1, "only the road with a stored path");
        assert_eq!((map.road_paths[0].a, map.road_paths[0].b), (100, 200));
        assert_eq!(map.terrain.unwrap().heights, vec![0, 64, 128, 255]);
        assert_eq!(map.source, MapSource::Manual);
    }

    #[test]
    fn plan_roads_are_matched_to_the_file_in_order() {
        use crate::activity::map::import_plan::{build_plan, ImportOptions, KnownServer};
        use crate::activity::map::partition::ServerLoad;
        let f = sample();
        let (map, roads) = to_import_map(&f);
        let options = ImportOptions { servers: vec![KnownServer { guild_id: 1, load: ServerLoad { channels: 14, roles: 8 } }], explicit_roads: Some(roads), ..Default::default() };
        let plan = build_plan(&map, &options, &[], &[]).unwrap();
        let u = ObjectId::new();
        let (_, by_key) = created(u);
        let created_roads: Vec<Option<Road>> = f.roads.iter().map(|r| Some(by_key[&r.id].clone())).collect();
        let out = roads_by_key(&f, &plan, &created_roads).unwrap();
        assert_eq!(out[&1].channel_id, 9001);
        assert!(roads_by_key(&f, &plan, &created_roads[..1]).is_err());
        let mut missing = created_roads.clone();
        missing[1] = None;
        assert_eq!(roads_by_key(&f, &plan, &missing).unwrap_err(), "activity__universe_file_plan_mismatch");
    }

    /// Un « univers source » construit à partir du fichier, comme l'import l'écrirait.
    fn snapshot_of(f: &UniverseFile) -> Snapshot {
        let u = ObjectId::new();
        let (places, roads) = created(u);
        let w = prepare(f, u, &places, &roads, &HashMap::new(), 1, 0).unwrap();
        let mut place_docs: Vec<Place> = f.places.iter().map(|p| places[&p.id].clone()).collect();
        for (id, wiki, mods) in &w.places {
            let p = place_docs.iter_mut().find(|p| p._id == *id).unwrap();
            p.wiki = wiki.clone();
            p.modifiers = mods.clone();
        }
        let mut road_docs: Vec<Road> = f.roads.iter().map(|r| roads[&r.id].clone()).collect();
        for (id, secret, impassable, mods, crossing, wiki) in &w.roads {
            let r = road_docs.iter_mut().find(|r| r._id == *id).unwrap();
            r.wiki = wiki.clone();
            r.secret = *secret;
            r.impassable = *impassable;
            r.crossing = crossing.clone();
            r.modifiers = mods.clone();
        }
        Snapshot {
            universe: universe(u, f, &w),
            stats: w.new_stats.clone(),
            items: w.items.clone(),
            places: place_docs,
            roads: road_docs,
            areas: w.areas.clone(),
            recipes: w.recipes.clone(),
            loot_tables: w.loot_tables.clone(),
            shops: w.shops.clone(),
            item_actions: w.item_actions.clone(),
            map: universe_map(f, u, &places, Default::default(), 0),
            channels: HashMap::new(),
            map_source: f.map_source.as_ref().map(|m| (m.name.clone(), m.bytes().unwrap())),
        }
    }

    fn universe(id: ObjectId, f: &UniverseFile, w: &WorldWrites) -> Universe {
        Universe { weather_climate: w.weather_climate.clone(), year_days: w.year_days,
            universe_id: id,
            name: f.universe_name.clone(),
            creator_id: 1,
            global_time_modifier: f.settings.time_modifier,
            time_origin_timestamp: 0,
            creation_timestamp: 0,
            fog_enabled: f.settings.fog_enabled,
            theft_delay_secs: w.theft_delay_secs,
                        theft_ping_victim: w.theft_ping_victim,
            currency_item_id: w.currency_item_id,
            travel_attempt_cooldown_secs: w.travel_attempt_cooldown_secs,
        }
    }

    #[test]
    fn import_then_export_gives_the_same_file() {
        let f = sample();
        assert_eq!(build_file(&snapshot_of(&f), f.exported_at), f);
    }

    #[test]
    fn hand_made_channels_and_timed_modifiers_are_handled_at_export() {
        let f = sample();
        let mut s = snapshot_of(&f);
        let bree = s.places[0].category_id;
        // Zone sur un salon ajouté à la main dans Bree, table sur un salon hors lieu.
        s.areas.push(Area { _id: ObjectId::new(), universe_id: s.universe.universe_id, channel_id: 777, modifiers: vec![] });
        s.channels.insert(777, (Some(bree), "forge".into()));
        let mut table = s.loot_tables[0].clone();
        table.channel_id = 888;
        s.loot_tables.push(table);
        let mut timed = s.places[0].modifiers[0].clone();
        timed.end_timestamp = Some(10);
        s.places[0].modifiers.push(timed);
        let out = build_file(&s, 0);
        assert_eq!(out.areas.last().unwrap().target, Target::PlaceChannel { place: 0, name: "forge".into() });
        assert_eq!(out.loot_tables.len(), 1, "unknown channel skipped");
        assert_eq!(out.skipped, Skipped { channels: 1, modifiers: 1, references: 0 });
        assert_eq!(out.places[0].modifiers.len(), 1);
        validate(&out).unwrap();
    }

    /// Bout en bout contre la base de test (sans Discord) : un univers semé est exporté, le
    /// fichier relu, puis son monde écrit dans un nouvel univers par la transaction de l'import
    /// (lieux et routes « créés » directement en base, comme le ferait le `Provisioner`) ; le
    /// nouvel univers, exporté à son tour, redonne le même monde. Tout est supprimé ensuite.
    #[test]
    #[ignore = "integration test: needs a running MongoDB (MONGODB_* env vars); run with --ignored"]
    fn a_seeded_universe_round_trips_through_the_database() {
        use crate::test_support::{block_on, random_id};
        block_on(async {
            let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
            let f = sample();
            // Restes d'un essai interrompu (même signature exacte : créateur 1, « Moria », 200 %).
            let leftovers: Vec<mongodb::bson::Document> = db
                .collection::<mongodb::bson::Document>(UNIVERSES_COLLECTION_NAME)
                .find(doc! {"name": "Moria", "creator_id": "1", "global_time_modifier": "200", "theft_delay_secs": 3600_i64})
                .await
                .unwrap()
                .try_collect()
                .await
                .unwrap();
            for d in leftovers {
                let id = d.get_object_id("_id").unwrap();
                db.collection::<mongodb::bson::Document>(UNIVERSES_COLLECTION_NAME).delete_one(doc! {"_id": id}).await.unwrap();
                for coll in [STATS_COLLECTION_NAME, PLACES_COLLECTION_NAME, ROADS_COLLECTION_NAME].into_iter().chain(crate::provisioning::universe_world_collections()) {
                    db.collection::<mongodb::bson::Document>(coll).delete_many(doc! {"universe_id": id}).await.unwrap();
                }
            }
            // 1. Univers source semé en base, identifiants Discord aléatoires.
            let source = snapshot_of(&f);
            let src_id = source.universe.universe_id;
            let remap: HashMap<u64, u64> = source.places.iter().map(|p| (p.category_id, random_id())).collect();
            let mut places = source.places.clone();
            for p in places.iter_mut() {
                p.category_id = remap[&p.category_id];
                p.central_channel_id = Some(random_id());
            }
            let mut roads = source.roads.clone();
            for r in roads.iter_mut() {
                r.place_one_id = remap[&r.place_one_id];
                r.place_two_id = remap[&r.place_two_id];
                r.channel_id = random_id();
            }
            let mut map = source.map.clone();
            for p in map.positions.iter_mut() {
                p.place_id = remap[&p.place_id];
            }
            for rp in map.road_paths.iter_mut() {
                let (a, b) = (remap[&rp.a], remap[&rp.b]);
                if a > b {
                    rp.points.reverse();
                }
                (rp.a, rp.b) = (a.min(b), a.max(b));
            }
            let mut loot = source.loot_tables.clone();
            loot[0].channel_id = places[0].category_id;
            let mut areas = source.areas.clone();
            areas[0].channel_id = places[1].central_channel_id.unwrap();
            let mut shops = source.shops.clone();
            shops[0].category_id = places[0].category_id;
            db.collection::<Universe>(UNIVERSES_COLLECTION_NAME).insert_one(&source.universe).await.unwrap();
            db.collection::<Stat>(STATS_COLLECTION_NAME).insert_many(&source.stats).await.unwrap();
            db.collection::<Item>(ITEM_COLLECTION_NAME).insert_many(&source.items).await.unwrap();
            db.collection::<ItemAction>(ITEM_ACTIONS_COLLECTION_NAME).insert_many(&source.item_actions).await.unwrap();
            db.collection::<Place>(PLACES_COLLECTION_NAME).insert_many(&places).await.unwrap();
            db.collection::<Road>(ROADS_COLLECTION_NAME).insert_many(&roads).await.unwrap();
            db.collection::<Area>(AREAS_COLLECTION_NAME).insert_many(&areas).await.unwrap();
            db.collection::<Recipe>(RECIPE_COLLECTION_NAME).insert_many(&source.recipes).await.unwrap();
            db.collection::<LootTable>(LOOT_TABLES_COLLECTION_NAME).insert_many(&loot).await.unwrap();
            db.collection::<AdminShop>(ADMIN_SHOPS_COLLECTION_NAME).insert_many(&shops).await.unwrap();
            crate::database::universe_maps::save_universe_map(&map).await.unwrap();

            // 2. Export, puis relecture du fichier (sans la sauvegarde `.map`, non demandée).
            let src_universe = crate::database::universe::get_universe_by_id(src_id).await.unwrap().unwrap();
            let (exported, bytes) = export_universe(src_universe, None, false, f.exported_at).await.unwrap();
            let file = read(&bytes).unwrap();
            assert_eq!(file, exported);
            assert_eq!(file, UniverseFile { map_source: None, ..f.clone() }, "the world of the seeded universe");

            // 3. Import : univers neuf avec sa vitesse (comme `create_universe`), lieux et routes
            //    « créés », puis l'écriture du monde dans une transaction avec la carte.
            let dst_id = ObjectId::new();
            let blank = WorldWrites { universe_id: dst_id, theft_delay_secs: 1, theft_ping_victim: false, travel_attempt_cooldown_secs: 0, currency_item_id: None, weather_climate: None, year_days: None, replaced_stats: vec![], new_stats: vec![], items: vec![], item_actions: vec![], places: vec![], roads: vec![], areas: vec![], recipes: vec![], loot_tables: vec![], shops: vec![] };
            db.collection::<Universe>(UNIVERSES_COLLECTION_NAME).insert_one(&universe(dst_id, &file, &blank)).await.unwrap();
            let speed = Stat { _id: ObjectId::new(), universe_id: dst_id, name: "speed".into(), base_value: StatValue::I64(3), formula: None, min: Some(StatValue::I64(0)), max: None, modifiers: vec![], hidden: false };
            db.collection::<Stat>(STATS_COLLECTION_NAME).insert_one(&speed).await.unwrap();
            let new_places: HashMap<u32, Place> = file.places.iter().map(|p| (p.id, place(dst_id, random_id(), &p.name))).collect();
            let new_roads: HashMap<u32, Road> =
                file.roads.iter().map(|r| (r.id, road(dst_id, random_id(), new_places[&r.a].category_id, new_places[&r.b].category_id, r.distance))).collect();
            let ordered_places: Vec<Place> = file.places.iter().map(|p| new_places[&p.id].clone()).collect();
            let ordered_roads: Vec<Road> = file.roads.iter().map(|r| new_roads[&r.id].clone()).collect();
            db.collection::<Place>(PLACES_COLLECTION_NAME).insert_many(&ordered_places).await.unwrap();
            db.collection::<Road>(ROADS_COLLECTION_NAME).insert_many(&ordered_roads).await.unwrap();
            let existing = existing_stats(dst_id).await.unwrap();
            let writes = prepare(&file, dst_id, &new_places, &new_roads, &existing, 42, 0).unwrap();
            assert_eq!(writes.replaced_stats[0]._id, speed._id, "the speed stat of the new universe is reused");
            let new_map = universe_map(&file, dst_id, &new_places, Default::default(), 0);
            let client = get_db_client().await;
            let mut session = client.start_session().await.unwrap();
            session.start_transaction().await.unwrap();
            db.collection::<UniverseMap>(UNIVERSE_MAPS_COLLECTION_NAME).insert_one(&new_map).session(&mut session).await.unwrap();
            write_in_session(&mut session, &writes).await.unwrap();
            crate::trade::service::commit(&mut session).await.unwrap();

            // 4. Le nouvel univers redonne le même monde.
            let dst_universe = crate::database::universe::get_universe_by_id(dst_id).await.unwrap().unwrap();
            assert_eq!(dst_universe.currency_item_id, writes.currency_item_id);
            let (again, _) = export_universe(dst_universe, None, false, f.exported_at).await.unwrap();

            // Nettoyage (avant les vérifications, pour ne rien laisser en cas d'échec).
            for id in [src_id, dst_id] {
                db.collection::<mongodb::bson::Document>(UNIVERSES_COLLECTION_NAME).delete_one(doc! {"_id": id}).await.unwrap();
                for coll in [STATS_COLLECTION_NAME, PLACES_COLLECTION_NAME, ROADS_COLLECTION_NAME].into_iter().chain(crate::provisioning::universe_world_collections()) {
                    db.collection::<mongodb::bson::Document>(coll).delete_many(doc! {"universe_id": id}).await.unwrap();
                }
            }
            let left = db.collection::<mongodb::bson::Document>(UNIVERSES_COLLECTION_NAME).count_documents(doc! {"name": "Moria", "creator_id": "1"}).await.unwrap();
            assert_eq!(left, 0, "nothing left in the test database");
            assert_eq!(again, file, "same world after a round trip");
        });
    }
}
