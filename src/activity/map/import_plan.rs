//! Plan d'import d'une carte Azgaar (étape E3 de `docs/activity/IMPORT_SPEC.md`) : à partir de la
//! carte et des choix de l'admin, ce qu'il faut créer, garder, mettre à jour ou supprimer, et sur
//! quel serveur. Logique pure : aucun appel à Discord ni à la base. L'aperçu (E4, E5) affiche ce
//! plan ; la création (E4) l'exécute avec le `Provisioner`.
//!
//! Trois modes :
//! - [`ImportMode::Replace`] (« Supprimer les lieux existants », I15) : tout l'existant est
//!   listé pour suppression, tout est créé ;
//! - [`ImportMode::Merge`] (« Créer en plus », I16) : les lieux existants rattachés à un bourg
//!   par l'admin sont gardés (`Attach`), les autres bourgs sont créés ;
//! - [`ImportMode::Reimport`] (I10) : les lieux issus d'un import précédent (bourg connu) sont
//!   gardés, avec leur nom ; ce qui a disparu de la carte est retiré ; rien n'est recréé.
//! - [`ImportMode::Edit`] (« Modifier la carte », `docs/activity/MAP_EDIT_SPEC.md`) : comme le
//!   ré-import, mais la différence est calculée **par rapport à la sauvegarde `.map` gardée**
//!   ([`PreviousMap`]) : un bourg renommé dans Azgaar renomme le lieu, seules les routes changées
//!   sur la carte sont mises à jour ou retirées, et ce qui n'a jamais été sur la carte (lieux et
//!   routes ajoutés à la main, distances retouchées) n'est pas touché.
//!
//! Distances : celles du tracé Azgaar, arrondies au km, 1 km au moins (I8 : aucun
//! multiplicateur).

use std::collections::{HashMap, HashSet};

use serde_with::{serde_as, DisplayFromStr};

use crate::activity::map::azgaar::AzgaarMap;
use crate::activity::map::network::{road_candidates, Zone};
use crate::activity::map::partition::{partition, Edge, Node, PartitionError, PartitionInput, ServerBudget, ServerLoad, ServerShape, DEFAULT_MAX_PLACES_PER_SERVER};

/// Distance maximale (pixels) entre un bourg et le point de route le plus proche pour l'y relier.
pub const SNAP_PX: f64 = 6.0;

/// Bourgs retenus au plus par un import : 50 serveurs de 60 lieux. Au-delà, l'admin choisit une
/// zone ou des bourgs (audit n°3, M2 : le calcul des routes croît vite avec leur nombre).
pub const MAX_PLAN_BURGS: usize = 3000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportMode {
    Replace,
    Merge,
    Reimport,
    /// Édition de la carte gardée (MAP_EDIT_SPEC.md).
    Edit,
}

/// Ce que l'édition compare : la carte d'origine (dernière sauvegarde `.map` gardée), réduite à
/// ce qui sert au calcul de la différence.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PreviousMap {
    /// Distance enregistrable ([`road_distance`]) de chaque route candidate de la carte
    /// d'origine, par paire de bourgs (routes terrestres d'abord, puis maritimes).
    pub roads: HashMap<(u64, u64), u64>,
}

/// Résumé de la carte d'origine, sur la zone importée.
pub fn previous_map(map: &AzgaarMap, zone: &Zone) -> PreviousMap {
    let burgs: Vec<&crate::activity::map::azgaar::Burg> = map.burgs.iter().filter(|b| zone.contains(b.x, b.y)).collect();
    let ids: Vec<u64> = burgs.iter().map(|b| b.id).collect();
    let mut roads = HashMap::new();
    for sea in [false, true] {
        for c in road_candidates(map, &ids, zone, sea, SNAP_PX) {
            roads.entry(pair(c.burg_a, c.burg_b)).or_insert(road_distance(c.distance_km));
        }
    }
    PreviousMap { roads }
}

/// Nouveau nom d'un lieu gardé, s'il faut le renommer : la carte modifiée est la source de
/// vérité au moment de l'édition (MAP_EDIT_SPEC.md, M4) : un lieu dont le nom diffère de son
/// bourg prend le nom du bourg. La sauvegarde rouverte porte déjà les noms actuels des lieux
/// (synchronisation et correction à l'ouverture) : sans retouche dans Azgaar, rien ne change.
pub fn edit_rename(current: &str, new: &str) -> Option<String> {
    let new_name = crate::provisioning::place::discord_name(new);
    (!new_name.is_empty() && new_name != current).then_some(new_name)
}

/// Routes candidates d'une édition. Sans « routes maritimes » : les routes terrestres, plus les
/// routes maritimes **déjà dans l'univers** (un import précédent les avait incluses : décocher la
/// case ne doit pas les supprimer). Avec : toutes, comme à l'import.
fn edit_candidates(map: &AzgaarMap, burg_ids: &[u64], zone: &Zone, include_sea: bool, existing: &HashSet<(u64, u64)>) -> Vec<crate::activity::map::network::RoadCandidate> {
    if include_sea {
        return road_candidates(map, burg_ids, zone, true, SNAP_PX);
    }
    let mut out = road_candidates(map, burg_ids, zone, false, SNAP_PX);
    let land: HashSet<(u64, u64)> = out.iter().map(|c| pair(c.burg_a, c.burg_b)).collect();
    out.extend(road_candidates(map, burg_ids, zone, true, SNAP_PX).into_iter().filter(|c| {
        let k = pair(c.burg_a, c.burg_b);
        c.uses_sea && existing.contains(&k) && !land.contains(&k)
    }));
    out
}

/// Lieu déjà présent dans l'univers.
#[derive(Debug, Clone, PartialEq)]
pub struct ExistingPlace {
    pub category_id: u64,
    pub name: String,
    pub server_id: u64,
    /// Bourg Azgaar d'origine (import précédent, `universe_maps.positions`).
    pub burg_id: Option<u64>,
}

/// Route déjà présente dans l'univers (lieux désignés par `category_id`).
#[derive(Debug, Clone, PartialEq)]
pub struct ExistingRoad {
    pub channel_id: u64,
    pub place_a: u64,
    pub place_b: u64,
    pub distance: u64,
    pub secret: bool,
    pub server_id: u64,
}

/// Serveur choisi par l'admin (I9), avec ce qu'il contient déjà.
#[derive(Debug, Clone, PartialEq)]
pub struct KnownServer {
    pub guild_id: u64,
    pub load: ServerLoad,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImportOptions {
    pub mode: ImportMode,
    pub zone: Zone,
    /// Routes maritimes incluses (I7, décoché par défaut).
    pub include_sea: bool,
    /// Bourgs retenus ; `None` : tous ceux de la zone.
    pub burgs: Option<Vec<u64>>,
    /// Routes secrètes choisies dans l'aperçu (paires de bourgs).
    pub secret: HashSet<(u64, u64)>,
    /// Mode `Merge` : bourg → lieu existant, choisi par l'admin (proposé par `match_places`).
    pub attach: HashMap<u64, u64>,
    pub servers: Vec<KnownServer>,
    /// Charge d'un serveur à ajouter (son installation, `setup_budget`).
    pub new_server_load: ServerLoad,
    pub max_places: usize,
    /// Carte générée (E7) : routes telles que dessinées par l'admin, au lieu de les déduire du
    /// réseau Azgaar (aucun détour retiré).
    pub explicit_roads: Option<Vec<crate::activity::map::network::RoadCandidate>>,
    /// Mode `Edit` : la carte d'origine.
    pub previous: Option<std::sync::Arc<PreviousMap>>,
}

impl Default for ImportOptions {
    fn default() -> Self {
        Self {
            mode: ImportMode::Replace,
            zone: Zone::default(),
            include_sea: false,
            burgs: None,
            secret: HashSet::new(),
            attach: HashMap::new(),
            servers: vec![],
            new_server_load: ServerLoad { channels: 11, roles: 4 },
            max_places: DEFAULT_MAX_PLACES_PER_SERVER,
            explicit_roads: None,
            previous: None,
        }
    }
}

#[serde_as]
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PlaceAction {
    Create,
    /// Lieu d'un import précédent, gardé (son nom ne change pas).
    Keep {
        #[serde_as(as = "DisplayFromStr")]
        category_id: u64,
    },
    /// Lieu existant rattaché à ce bourg.
    Attach {
        #[serde_as(as = "DisplayFromStr")]
        category_id: u64,
    },
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct PlannedPlace {
    pub burg_id: u64,
    pub name: String,
    pub x: f64,
    pub y: f64,
    pub capital: bool,
    pub action: PlaceAction,
    /// Index du serveur dans [`ImportPlan::servers`].
    pub server: usize,
    /// Mode `Edit` : lieu gardé renommé (`name` est le nouveau nom) ; son ancien nom.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub renamed_from: Option<String>,
}

#[serde_as]
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RoadAction {
    Create,
    Keep {
        #[serde_as(as = "DisplayFromStr")]
        channel_id: u64,
    },
    /// Route existante dont la distance ou le secret change.
    Update {
        #[serde_as(as = "DisplayFromStr")]
        channel_id: u64,
    },
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct PlannedRoad {
    pub burg_a: u64,
    pub burg_b: u64,
    pub distance: u64,
    pub uses_sea: bool,
    pub secret: bool,
    pub path: Vec<(f64, f64)>,
    pub action: RoadAction,
    /// Serveur qui héberge le salon.
    pub host: usize,
}

#[serde_as]
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct PlannedServer {
    /// `None` : serveur à créer par l'admin (un bot ne peut pas créer de serveur).
    #[serde_as(as = "Option<DisplayFromStr>")]
    pub guild_id: Option<u64>,
    pub budget: ServerBudget,
    /// Lieux, morceaux et routes vers d'autres serveurs (aperçu).
    pub shape: ServerShape,
}

#[serde_as]
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ImportPlan {
    pub places: Vec<PlannedPlace>,
    pub roads: Vec<PlannedRoad>,
    /// Lieux existants à supprimer (`category_id`).
    #[serde_as(as = "Vec<DisplayFromStr>")]
    pub remove_places: Vec<u64>,
    /// Routes existantes à supprimer (`channel_id`).
    #[serde_as(as = "Vec<DisplayFromStr>")]
    pub remove_roads: Vec<u64>,
    pub servers: Vec<PlannedServer>,
    /// Routes entre deux serveurs.
    pub cut_roads: usize,
    /// Bourgs retenus qu'aucune route ne relie.
    pub isolated: Vec<u64>,
}

impl ImportPlan {
    /// Nombre de serveurs que l'admin doit encore créer et où inviter le bot.
    pub fn servers_to_create(&self) -> usize {
        self.servers.iter().filter(|s| s.guild_id.is_none()).count()
    }

    /// Objets Discord à créer : 3 par lieu (rôle, catégorie, salon), 1 par route, plus les
    /// catégories de routes. Sert au total de la barre de progression.
    pub fn discord_objects_to_create(&self) -> u32 {
        let places = self.places.iter().filter(|p| p.action == PlaceAction::Create).count() as u32;
        let roads = self.roads.iter().filter(|r| r.action == RoadAction::Create).count() as u32;
        let cats: u32 = self.servers.iter().map(|s| s.budget.road_categories).sum();
        3 * places + roads + cats
    }

    /// Objets Discord à supprimer (estimation) : par lieu, sa catégorie, son salon et son rôle ;
    /// une route = un salon. Le nombre exact de salons d'un lieu n'est connu qu'à l'exécution.
    pub fn discord_objects_to_delete(&self) -> u32 {
        3 * self.remove_places.len() as u32 + self.remove_roads.len() as u32
    }

    /// Durée estimée de l'import (s), d'après les imports mesurés (journaux des tâches) : un lieu
    /// coûte ~1,8 s (les rôles sont espacés de 1,5 s ; catégorie et salon se font pendant
    /// l'attente), une route ou une catégorie ~0,45 s, une suppression ~0,5 s, plus ~10 s fixes.
    pub fn estimated_secs(&self) -> u32 {
        let places = self.places.iter().filter(|p| p.action == PlaceAction::Create).count() as f64;
        let roads = self.roads.iter().filter(|r| r.action == RoadAction::Create).count() as f64;
        let cats: f64 = self.servers.iter().map(|s| s.budget.road_categories as f64).sum();
        let renames = self.discord_objects_to_rename() as f64;
        (10.0 + places * SECS_PER_PLACE + (roads + cats) * SECS_PER_CHANNEL + (self.discord_objects_to_delete() as f64 + renames) * SECS_PER_DELETION).ceil() as u32
    }

    /// Objets Discord à renommer (mode `Edit`) : rôle et catégorie de chaque lieu renommé. Les
    /// salons de ses routes s'y ajoutent à l'exécution.
    pub fn discord_objects_to_rename(&self) -> u32 {
        2 * self.places.iter().filter(|p| p.renamed_from.is_some()).count() as u32
    }
}

/// Route existante dont la distance ou le secret change.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct RoadChange {
    pub name: String,
    pub distance_from: u64,
    pub distance_to: u64,
    pub secret_from: bool,
    pub secret_to: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Renamed {
    pub from: String,
    pub to: String,
}

/// Différence lisible d'une édition de la carte (aperçu, MAP_EDIT_SPEC.md) : noms des lieux et
/// des routes créés, renommés, modifiés ou supprimés. Listes triées.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize)]
pub struct EditSummary {
    pub created_places: Vec<String>,
    pub renamed_places: Vec<Renamed>,
    /// Lieux dont le bourg a disparu de la carte.
    pub removed_places: Vec<String>,
    /// Lieux dont le bourg est toujours sur la carte, mais hors de la zone (lasso) : supprimés
    /// eux aussi, montrés à part.
    pub out_of_zone_places: Vec<String>,
    pub created_roads: Vec<String>,
    pub updated_roads: Vec<RoadChange>,
    pub removed_roads: Vec<String>,
}

impl EditSummary {
    pub fn is_empty(&self) -> bool {
        self.created_places.is_empty() && self.renamed_places.is_empty() && self.removed_places.is_empty() && self.out_of_zone_places.is_empty() && self.created_roads.is_empty() && self.updated_roads.is_empty() && self.removed_roads.is_empty()
    }
}

/// Nom affiché d'une route.
fn road_label(a: &str, b: &str) -> String {
    format!("{a} – {b}")
}

/// `map_burgs` : bourgs (non supprimés) de la carte modifiée, pour distinguer un lieu sorti de
/// la zone d'un lieu dont le bourg a disparu.
pub fn edit_summary(plan: &ImportPlan, existing_places: &[ExistingPlace], existing_roads: &[ExistingRoad], map_burgs: &HashSet<u64>) -> EditSummary {
    // Noms après l'édition (lieux gardés renommés compris), puis noms actuels.
    let mut name_of_cat: HashMap<u64, String> = existing_places.iter().map(|p| (p.category_id, p.name.clone())).collect();
    let current = name_of_cat.clone();
    for p in &plan.places {
        if let PlaceAction::Keep { category_id } | PlaceAction::Attach { category_id } = p.action {
            name_of_cat.insert(category_id, p.name.clone());
        }
    }
    let name_of_burg: HashMap<u64, &str> = plan.places.iter().map(|p| (p.burg_id, p.name.as_str())).collect();
    let roads_by_channel: HashMap<u64, &ExistingRoad> = existing_roads.iter().map(|r| (r.channel_id, r)).collect();
    let out_of_zone: HashSet<u64> = existing_places.iter().filter(|p| p.burg_id.is_some_and(|b| map_burgs.contains(&b))).map(|p| p.category_id).collect();
    let label = |names: &HashMap<u64, String>, r: &ExistingRoad| road_label(names.get(&r.place_a).map_or("?", |s| s.as_str()), names.get(&r.place_b).map_or("?", |s| s.as_str()));
    let mut out = EditSummary {
        created_places: plan.places.iter().filter(|p| p.action == PlaceAction::Create).map(|p| p.name.clone()).collect(),
        renamed_places: plan.places.iter().filter_map(|p| Some(Renamed { from: p.renamed_from.clone()?, to: p.name.clone() })).collect(),
        removed_places: plan.remove_places.iter().filter(|c| !out_of_zone.contains(c)).filter_map(|c| current.get(c).cloned()).collect(),
        out_of_zone_places: plan.remove_places.iter().filter(|c| out_of_zone.contains(c)).filter_map(|c| current.get(c).cloned()).collect(),
        created_roads: plan
            .roads
            .iter()
            .filter(|r| r.action == RoadAction::Create)
            .map(|r| road_label(name_of_burg.get(&r.burg_a).copied().unwrap_or("?"), name_of_burg.get(&r.burg_b).copied().unwrap_or("?")))
            .collect(),
        updated_roads: plan
            .roads
            .iter()
            .filter_map(|r| match r.action {
                RoadAction::Update { channel_id } => {
                    let old = roads_by_channel.get(&channel_id)?;
                    Some(RoadChange { name: label(&name_of_cat, old), distance_from: old.distance, distance_to: r.distance, secret_from: old.secret, secret_to: r.secret })
                }
                _ => None,
            })
            .collect(),
        removed_roads: plan.remove_roads.iter().filter_map(|c| roads_by_channel.get(c).map(|r| label(&current, r))).collect(),
    };
    out.created_places.sort();
    out.renamed_places.sort_by(|a, b| a.to.cmp(&b.to));
    out.removed_places.sort();
    out.out_of_zone_places.sort();
    out.created_roads.sort();
    out.updated_roads.sort_by(|a, b| a.name.cmp(&b.name));
    out.removed_roads.sort();
    out
}

/// Temps mesurés par opération Discord (attentes de Discord comprises).
pub const SECS_PER_PLACE: f64 = 1.8;
pub const SECS_PER_CHANNEL: f64 = 0.45;
pub const SECS_PER_DELETION: f64 = 0.5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
    /// Un lieu existant est sur un serveur que l'admin n'a pas choisi.
    ServerNotSelected(u64),
    /// Le rattachement désigne un lieu qui n'existe pas.
    UnknownPlace(u64),
    /// Deux bourgs rattachés au même lieu.
    PlaceAttachedTwice(u64),
    /// Trop de lieux existants sur un serveur pour la limite de lieux.
    ServerOverflow(u64),
    NoBurg,
    /// Plus de [`MAX_PLAN_BURGS`] bourgs retenus.
    TooManyBurgs(usize),
}

impl PlanError {
    pub fn key(&self) -> &'static str {
        match self {
            PlanError::ServerNotSelected(_) => "activity__import_server_not_selected",
            PlanError::UnknownPlace(_) => "activity__import_unknown_place",
            PlanError::PlaceAttachedTwice(_) => "activity__import_place_attached_twice",
            PlanError::ServerOverflow(_) => "activity__import_server_overflow",
            PlanError::NoBurg => "activity__import_no_burg",
            PlanError::TooManyBurgs(_) => "activity__import_too_many_burgs",
        }
    }
}

/// Distance enregistrée pour une route : km arrondis, 1 au moins.
pub fn road_distance(km: f64) -> u64 {
    if km.is_finite() { km.round().max(1.0) as u64 } else { 1 }
}

fn pair(a: u64, b: u64) -> (u64, u64) {
    (a.min(b), a.max(b))
}

/// Construit le plan. Voir le module.
pub fn build_plan(map: &AzgaarMap, options: &ImportOptions, existing_places: &[ExistingPlace], existing_roads: &[ExistingRoad]) -> Result<ImportPlan, PlanError> {
    // Bourgs retenus, dans la zone, dans l'ordre de la carte.
    let wanted: Option<HashSet<u64>> = options.burgs.as_ref().map(|v| v.iter().copied().collect());
    let burgs: Vec<_> = map
        .burgs
        .iter()
        .filter(|b| wanted.as_ref().is_none_or(|w| w.contains(&b.id)) && options.zone.contains(b.x, b.y))
        .collect();
    if burgs.is_empty() {
        return Err(PlanError::NoBurg);
    }
    if burgs.len() > MAX_PLAN_BURGS {
        return Err(PlanError::TooManyBurgs(burgs.len()));
    }
    let burg_ids: Vec<u64> = burgs.iter().map(|b| b.id).collect();
    let retained: HashSet<u64> = burg_ids.iter().copied().collect();

    // Lieu existant associé à chaque bourg.
    let by_cat: HashMap<u64, &ExistingPlace> = existing_places.iter().map(|p| (p.category_id, p)).collect();
    let mut linked: HashMap<u64, (u64, bool)> = HashMap::new(); // bourg → (catégorie, import précédent)
    match options.mode {
        ImportMode::Replace => {}
        ImportMode::Reimport | ImportMode::Edit => {
            for p in existing_places {
                if let Some(b) = p.burg_id.filter(|b| retained.contains(b)) {
                    linked.insert(b, (p.category_id, true));
                }
            }
        }
        ImportMode::Merge => {
            let mut used = HashSet::new();
            for (&burg, &cat) in &options.attach {
                if !retained.contains(&burg) {
                    continue;
                }
                if !by_cat.contains_key(&cat) {
                    return Err(PlanError::UnknownPlace(cat));
                }
                if !used.insert(cat) {
                    return Err(PlanError::PlaceAttachedTwice(cat));
                }
                linked.insert(burg, (cat, false));
            }
        }
    }

    let server_index: HashMap<u64, usize> = options.servers.iter().enumerate().map(|(i, s)| (s.guild_id, i)).collect();
    let server_of_place = |cat: u64| -> Result<usize, PlanError> {
        let guild = by_cat[&cat].server_id;
        server_index.get(&guild).copied().ok_or(PlanError::ServerNotSelected(guild))
    };

    // Routes candidates.
    let burg_of_cat: HashMap<u64, u64> = linked.iter().map(|(b, (c, _))| (*c, *b)).collect();
    let candidates = match &options.explicit_roads {
        Some(roads) => roads.iter().filter(|r| retained.contains(&r.burg_a) && retained.contains(&r.burg_b)).cloned().collect(),
        None if options.mode == ImportMode::Edit => {
            // Paires de bourgs des routes de l'univers (lieux rattachés à un bourg).
            let existing: HashSet<(u64, u64)> = existing_roads
                .iter()
                .filter_map(|r| Some(pair(*burg_of_cat.get(&r.place_a)?, *burg_of_cat.get(&r.place_b)?)))
                .collect();
            edit_candidates(map, &burg_ids, &options.zone, options.include_sea, &existing)
        }
        None => road_candidates(map, &burg_ids, &options.zone, options.include_sea, SNAP_PX),
    };
    let index: HashMap<u64, usize> = burg_ids.iter().enumerate().map(|(i, b)| (*b, i)).collect();
    let road_by_places: HashMap<(u64, u64), &ExistingRoad> = existing_roads.iter().map(|r| (pair(r.place_a, r.place_b), r)).collect();

    let mut nodes = Vec::with_capacity(burgs.len());
    for b in &burgs {
        let (pinned, existing) = match linked.get(&b.id) {
            Some(&(cat, _)) => (Some(server_of_place(cat)?), true),
            None => (None, false),
        };
        nodes.push(Node { x: b.x, y: b.y, pinned, existing });
    }
    let mut edges = Vec::with_capacity(candidates.len());
    let mut existing_of_candidate = Vec::with_capacity(candidates.len());
    for c in &candidates {
        let existing = match (linked.get(&c.burg_a), linked.get(&c.burg_b)) {
            (Some(&(ca, _)), Some(&(cb, _))) => road_by_places.get(&pair(ca, cb)).copied(),
            _ => None,
        };
        let existing_host = match existing {
            Some(r) => Some(server_index.get(&r.server_id).copied().ok_or(PlanError::ServerNotSelected(r.server_id))?),
            None => None,
        };
        edges.push(Edge { a: index[&c.burg_a], b: index[&c.burg_b], length: c.distance_km, existing_host, sea: c.uses_sea });
        existing_of_candidate.push(existing);
    }

    let input = PartitionInput {
        nodes,
        edges,
        servers: options.servers.iter().map(|s| s.load).collect(),
        new_server_load: options.new_server_load,
        max_places: options.max_places,
    };
    let part = partition(&input).map_err(|e| match e {
        PartitionError::PinnedOverflow(s) => PlanError::ServerOverflow(options.servers[s].guild_id),
        PartitionError::BadPin | PartitionError::NoSolution => PlanError::ServerOverflow(0),
    })?;

    let previous = options.previous.as_deref();
    // Mode `Edit` : renommage d'un lieu gardé dont le bourg a changé de nom dans Azgaar.
    let rename = |b: &crate::activity::map::azgaar::Burg| -> Option<String> {
        let &(cat, _) = linked.get(&b.id)?;
        if options.mode != ImportMode::Edit {
            return None;
        }
        edit_rename(&by_cat[&cat].name, &b.name)
    };
    let places = burgs
        .iter()
        .enumerate()
        .map(|(i, b)| PlannedPlace {
            burg_id: b.id,
            renamed_from: rename(b).map(|_| by_cat[&linked[&b.id].0].name.clone()),
            name: match (linked.get(&b.id), rename(b)) {
                (Some(_), Some(new_name)) => new_name,
                (Some(&(cat, _)), None) => by_cat[&cat].name.clone(),
                (None, _) => b.name.clone(),
            },
            x: b.x,
            y: b.y,
            capital: b.capital,
            action: match linked.get(&b.id) {
                Some(&(cat, true)) => PlaceAction::Keep { category_id: cat },
                Some(&(cat, false)) => PlaceAction::Attach { category_id: cat },
                None => PlaceAction::Create,
            },
            server: part.server_of[i],
        })
        .collect();

    // Mode `Edit` : une route terrestre déjà sur la carte d'origine, inchangée, entre deux lieux
    // de l'univers, mais absente de l'univers, a été supprimée à la main : elle n'est pas recréée.
    let hand_removed = |c: &crate::activity::map::network::RoadCandidate, existing: Option<&ExistingRoad>| -> bool {
        options.mode == ImportMode::Edit
            && existing.is_none()
            && !c.uses_sea
            && linked.contains_key(&c.burg_a)
            && linked.contains_key(&c.burg_b)
            && previous.and_then(|p| p.roads.get(&pair(c.burg_a, c.burg_b))) == Some(&road_distance(c.distance_km))
    };
    let mut kept_roads = HashSet::new();
    let roads = candidates
        .iter()
        .zip(&existing_of_candidate)
        .enumerate()
        .filter(|(_, (c, existing))| !hand_removed(c, existing.as_deref()))
        .map(|(i, (c, existing))| {
            let mut distance = road_distance(c.distance_km);
            let secret = options.secret.contains(&pair(c.burg_a, c.burg_b));
            // Mode `Edit` : une route existante garde la distance de l'univers (peut-être
            // retouchée à la main, ou donnée par la commande pour une route ajoutée à la main) ;
            // seule une route de la carte d'origine redessinée prend la nouvelle.
            if let (ImportMode::Edit, Some(r)) = (options.mode, existing) {
                let redrawn = previous.and_then(|p| p.roads.get(&pair(c.burg_a, c.burg_b))).is_some_and(|d| *d != distance);
                if !redrawn {
                    distance = r.distance;
                }
            }
            let action = match existing {
                None => RoadAction::Create,
                Some(r) => {
                    kept_roads.insert(r.channel_id);
                    if r.distance == distance && r.secret == secret { RoadAction::Keep { channel_id: r.channel_id } } else { RoadAction::Update { channel_id: r.channel_id } }
                }
            };
            PlannedRoad { burg_a: c.burg_a, burg_b: c.burg_b, distance, uses_sea: c.uses_sea, secret, path: c.path.clone(), action, host: part.host_of[i] }
        })
        .collect();

    // Ce qui disparaît.
    let kept_places: HashSet<u64> = linked.values().map(|(c, _)| *c).collect();
    let (remove_places, remove_roads) = match options.mode {
        ImportMode::Replace => (existing_places.iter().map(|p| p.category_id).collect(), existing_roads.iter().map(|r| r.channel_id).collect()),
        ImportMode::Merge => (vec![], vec![]),
        ImportMode::Reimport => {
            let imported: HashSet<u64> = existing_places.iter().filter(|p| p.burg_id.is_some()).map(|p| p.category_id).collect();
            let gone: Vec<u64> = existing_places.iter().filter(|p| p.burg_id.is_some() && !kept_places.contains(&p.category_id)).map(|p| p.category_id).collect();
            let gone_set: HashSet<u64> = gone.iter().copied().collect();
            // Routes d'import : entre deux lieux importés. Retirées si elles ne sont plus dans
            // la carte, ou si l'un de leurs lieux disparaît.
            let roads = existing_roads
                .iter()
                .filter(|r| {
                    let touches_gone = gone_set.contains(&r.place_a) || gone_set.contains(&r.place_b);
                    let import_road = imported.contains(&r.place_a) && imported.contains(&r.place_b);
                    touches_gone || (import_road && !kept_roads.contains(&r.channel_id))
                })
                .map(|r| r.channel_id)
                .collect();
            (gone, roads)
        }
        ImportMode::Edit => {
            let gone: Vec<u64> = existing_places.iter().filter(|p| p.burg_id.is_some() && !kept_places.contains(&p.category_id)).map(|p| p.category_id).collect();
            let gone_set: HashSet<u64> = gone.iter().copied().collect();
            let burg_of: HashMap<u64, u64> = existing_places.iter().filter_map(|p| Some((p.category_id, p.burg_id?))).collect();
            // Retirées : celles d'un lieu supprimé, et celles **de la carte d'origine** qui n'y
            // sont plus. Une route ajoutée à la main (absente de la carte d'origine) reste.
            let roads = existing_roads
                .iter()
                .filter(|r| {
                    let touches_gone = gone_set.contains(&r.place_a) || gone_set.contains(&r.place_b);
                    let was_on_map = match (burg_of.get(&r.place_a), burg_of.get(&r.place_b), previous) {
                        (Some(&a), Some(&b), Some(p)) => p.roads.contains_key(&pair(a, b)),
                        _ => false,
                    };
                    touches_gone || (was_on_map && !kept_roads.contains(&r.channel_id))
                })
                .map(|r| r.channel_id)
                .collect();
            (gone, roads)
        }
    };

    let servers = part
        .budgets
        .iter()
        .enumerate()
        .map(|(i, b)| PlannedServer { guild_id: options.servers.get(i).map(|s| s.guild_id), budget: *b, shape: part.shapes.get(i).copied().unwrap_or_default() })
        .collect();
    let linked_burgs: HashSet<u64> = candidates.iter().flat_map(|c| [c.burg_a, c.burg_b]).collect();
    let isolated = burg_ids.iter().copied().filter(|b| !linked_burgs.contains(b)).collect();

    Ok(ImportPlan { places, roads, remove_places, remove_roads, servers, cut_roads: part.cut, isolated })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::activity::map::azgaar::parse;

    /// A(0,0) — B(20,0) — D(30,0) sur une route ; C(10,10) par une bifurcation ; E isolé ;
    /// une route maritime A–D.
    const MAP: &str = r#"{
      "info": {"width": 100, "height": 100},
      "settings": {"distanceScale": 2, "distanceUnit": "km"},
      "pack": {
        "burgs": [{},
          {"i":1,"name":"A","x":0,"y":0,"cell":1,"capital":1},
          {"i":2,"name":"B","x":20,"y":0,"cell":3},
          {"i":3,"name":"C","x":10,"y":10,"cell":4},
          {"i":4,"name":"D","x":30,"y":0,"cell":5},
          {"i":5,"name":"E","x":90,"y":90,"cell":9}
        ],
        "routes": [
          {"i":0,"group":"roads","points":[[0,0,1],[10,0,2],[20,0,3],[30,0,5]]},
          {"i":1,"group":"trails","points":[[10,0,2],[10,10,4]]},
          {"i":2,"group":"searoutes","points":[[0,0,1],[0,40,7],[30,0,5]]}
        ]
      }
    }"#;

    fn server(guild_id: u64) -> KnownServer {
        KnownServer { guild_id, load: ServerLoad { channels: 11, roles: 4 } }
    }

    fn opts() -> ImportOptions {
        ImportOptions { servers: vec![server(100)], ..Default::default() }
    }

    /// Audit n°3 (carte M2) : plan d'une carte en étoile (avant : 48 s pour 500 bourgs, sans fin
    /// pour 1 500) ; au-delà de [`MAX_PLAN_BURGS`], refusé tout de suite.
    #[test]
    fn a_star_map_plan_is_bounded() {
        use crate::activity::heavy::with_budget;
        use std::time::{Duration, Instant};
        // Sous le budget de l'import : fini ou abandonné, mais vite.
        let m = crate::activity::map::network::tests::star(1500);
        let start = Instant::now();
        let r = with_budget(Duration::from_secs(5), || build_plan(&m, &opts(), &[], &[]));
        assert!(start.elapsed() < Duration::from_secs(15), "{:?}", start.elapsed());
        if let Ok(p) = r {
            assert_eq!(p.unwrap().places.len(), 1500);
        }
        // Témoin : 1 500 bourgs en grille, comme une carte ordinaire, passent dans le budget.
        let mut grid = crate::activity::map::network::tests::star(1500);
        let at = |i: usize| (10.0 + ((i - 1) % 40) as f64 * 20.0, 10.0 + ((i - 1) / 40) as f64 * 20.0);
        for b in &mut grid.burgs {
            (b.x, b.y) = at(b.id as usize);
        }
        grid.routes = (1..=1500usize)
            .flat_map(|i| [(i % 40 != 0 && i < 1500).then_some(i + 1), (i + 40 <= 1500).then_some(i + 40)].into_iter().flatten().map(move |j| (i, j)))
            .map(|(i, j)| crate::activity::map::azgaar::Route {
                id: None,
                group: None,
                length: None,
                points: vec![crate::activity::map::azgaar::RoutePoint { x: at(i).0, y: at(i).1, cell: Some(i) }, crate::activity::map::azgaar::RoutePoint { x: at(j).0, y: at(j).1, cell: Some(j) }],
            })
            .collect();
        let p = with_budget(crate::activity::heavy::PLAN_BUDGET, || build_plan(&grid, &opts(), &[], &[])).expect("within budget").unwrap();
        assert_eq!(p.places.len(), 1500);
        let big = crate::activity::map::network::tests::star(MAX_PLAN_BURGS + 1);
        assert_eq!(build_plan(&big, &opts(), &[], &[]), Err(PlanError::TooManyBurgs(MAX_PLAN_BURGS + 1)));
    }

    fn road<'a>(p: &'a ImportPlan, a: u64, b: u64) -> Option<&'a PlannedRoad> {
        p.roads.iter().find(|r| (r.burg_a, r.burg_b) == pair(a, b))
    }

    #[test]
    fn a_new_map_creates_every_place_and_road() {
        let m = parse(MAP).unwrap();
        let p = build_plan(&m, &opts(), &[], &[]).unwrap();
        assert_eq!(p.places.len(), 5);
        assert!(p.places.iter().all(|x| x.action == PlaceAction::Create && x.server == 0));
        assert!(p.places[0].capital);
        // A–B, A–C, B–C, B–D (sans maritime) ; A–B passe par la bifurcation.
        assert_eq!(road(&p, 1, 2).unwrap().distance, 40);
        assert_eq!(road(&p, 2, 4).unwrap().distance, 20);
        assert!(road(&p, 1, 4).is_none(), "no sea road by default");
        assert_eq!(p.isolated, vec![5]);
        assert_eq!(p.servers_to_create(), 0);
        assert_eq!(p.discord_objects_to_create(), 3 * 5 + p.roads.len() as u32 + 1);
        // 5 lieux, routes et 1 catégorie, rien à supprimer : 10 s + 5 × 1,8 s + (routes + 1) × 0,45 s.
        let expected = (10.0 + 5.0 * SECS_PER_PLACE + (p.roads.len() as f64 + 1.0) * SECS_PER_CHANNEL).ceil() as u32;
        assert_eq!((p.discord_objects_to_delete(), p.estimated_secs()), (0, expected));
    }

    #[test]
    fn sea_roads_and_secrets_follow_the_options() {
        let m = parse(MAP).unwrap();
        let mut o = opts();
        o.include_sea = true;
        o.secret.insert((2, 4));
        let p = build_plan(&m, &o, &[], &[]).unwrap();
        assert!(road(&p, 2, 4).unwrap().secret);
        assert!(!road(&p, 1, 2).unwrap().secret);
        // La route maritime A–D (2 × (40 + 50) = 180 km) est bien plus longue que A–B–D (60 km) :
        // elle est retirée comme détour inutile, même incluse.
        assert!(road(&p, 1, 4).is_none());
    }

    #[test]
    fn a_selection_and_a_zone_restrict_the_burgs() {
        let m = parse(MAP).unwrap();
        let mut o = opts();
        o.burgs = Some(vec![1, 2, 4]);
        let p = build_plan(&m, &o, &[], &[]).unwrap();
        assert_eq!(p.places.iter().map(|x| x.burg_id).collect::<Vec<_>>(), vec![1, 2, 4]);
        o.burgs = None;
        o.zone = Zone { polygon: vec![(-5.0, -5.0), (25.0, -5.0), (25.0, 15.0), (-5.0, 15.0)] };
        let p = build_plan(&m, &o, &[], &[]).unwrap();
        assert_eq!(p.places.iter().map(|x| x.burg_id).collect::<Vec<_>>(), vec![1, 2, 3]);
        o.burgs = Some(vec![5]);
        assert_eq!(build_plan(&m, &o, &[], &[]), Err(PlanError::NoBurg));
    }

    #[test]
    fn discord_ids_are_serialized_as_strings() {
        let a = serde_json::to_value(PlaceAction::Keep { category_id: u64::MAX }).unwrap();
        assert_eq!(a, serde_json::json!({"kind": "keep", "category_id": u64::MAX.to_string()}));
        let s = serde_json::to_value(PlannedServer { guild_id: Some(1080809463201677332), budget: crate::activity::map::partition::budget(ServerLoad::default(), 0, 0), shape: Default::default() }).unwrap();
        assert_eq!(s["guild_id"], "1080809463201677332");
    }

    #[test]
    fn short_roads_are_at_least_one_km() {
        assert_eq!(road_distance(0.2), 1);
        assert_eq!(road_distance(12.5), 13);
        assert_eq!(road_distance(f64::NAN), 1);
    }

    fn existing(cat: u64, name: &str, burg: Option<u64>) -> ExistingPlace {
        ExistingPlace { category_id: cat, name: name.into(), server_id: 100, burg_id: burg }
    }

    #[test]
    fn replace_removes_everything_that_exists() {
        let m = parse(MAP).unwrap();
        let places = [existing(10, "Vieux", None)];
        let roads = [ExistingRoad { channel_id: 50, place_a: 10, place_b: 11, distance: 3, secret: false, server_id: 100 }];
        let p = build_plan(&m, &opts(), &places, &roads).unwrap();
        assert_eq!(p.remove_places, vec![10]);
        assert_eq!(p.remove_roads, vec![50]);
        assert!(p.places.iter().all(|x| x.action == PlaceAction::Create));
    }

    #[test]
    fn merge_attaches_chosen_places_and_keeps_their_roads() {
        let m = parse(MAP).unwrap();
        let places = [existing(10, "Ancien A", None), existing(11, "Ancien B", None), existing(12, "Autre", None)];
        let roads = [ExistingRoad { channel_id: 50, place_a: 11, place_b: 10, distance: 40, secret: false, server_id: 100 }];
        let mut o = opts();
        o.mode = ImportMode::Merge;
        o.attach = [(1, 10), (2, 11)].into_iter().collect();
        let p = build_plan(&m, &o, &places, &roads).unwrap();
        let a = p.places.iter().find(|x| x.burg_id == 1).unwrap();
        assert_eq!(a.action, PlaceAction::Attach { category_id: 10 });
        assert_eq!(a.name, "Ancien A", "an attached place keeps its name");
        assert_eq!(road(&p, 1, 2).unwrap().action, RoadAction::Keep { channel_id: 50 });
        assert!(p.remove_places.is_empty() && p.remove_roads.is_empty(), "merge never deletes");
        // Un lieu ne peut pas servir deux fois.
        o.attach = [(1, 10), (2, 10)].into_iter().collect();
        assert_eq!(build_plan(&m, &o, &places, &roads), Err(PlanError::PlaceAttachedTwice(10)));
        o.attach = [(1, 99)].into_iter().collect();
        assert_eq!(build_plan(&m, &o, &places, &roads), Err(PlanError::UnknownPlace(99)));
    }

    #[test]
    fn reimport_keeps_known_burgs_updates_changed_roads_and_removes_what_disappeared() {
        let m = parse(MAP).unwrap();
        // Import précédent : A, B, et un bourg 77 qui n'existe plus ; un lieu manuel.
        let places = [existing(10, "Mon A", Some(1)), existing(11, "B", Some(2)), existing(12, "Disparu", Some(77)), existing(13, "Manuel", None)];
        let roads = [
            // A–B a changé de distance.
            ExistingRoad { channel_id: 50, place_a: 10, place_b: 11, distance: 35, secret: false, server_id: 100 },
            // Vers le bourg disparu.
            ExistingRoad { channel_id: 51, place_a: 11, place_b: 12, distance: 5, secret: false, server_id: 100 },
            // Route manuelle vers un lieu manuel : gardée.
            ExistingRoad { channel_id: 52, place_a: 10, place_b: 13, distance: 5, secret: false, server_id: 100 },
        ];
        let mut o = opts();
        o.mode = ImportMode::Reimport;
        let p = build_plan(&m, &o, &places, &roads).unwrap();
        let a = p.places.iter().find(|x| x.burg_id == 1).unwrap();
        assert_eq!(a.action, PlaceAction::Keep { category_id: 10 });
        assert_eq!(a.name, "Mon A", "a place keeps its name");
        assert_eq!(p.places.iter().find(|x| x.burg_id == 3).unwrap().action, PlaceAction::Create);
        assert_eq!(road(&p, 1, 2).unwrap().action, RoadAction::Update { channel_id: 50 });
        assert_eq!(p.remove_places, vec![12]);
        assert_eq!(p.remove_roads, vec![51]);
    }

    #[test]
    fn a_place_on_a_server_not_selected_is_reported() {
        let m = parse(MAP).unwrap();
        let places = [ExistingPlace { category_id: 10, name: "A".into(), server_id: 999, burg_id: Some(1) }];
        let mut o = opts();
        o.mode = ImportMode::Reimport;
        assert_eq!(build_plan(&m, &o, &places, &[]), Err(PlanError::ServerNotSelected(999)));
    }

    #[test]
    fn too_many_places_ask_for_more_servers() {
        let m = parse(MAP).unwrap();
        let mut o = opts();
        o.max_places = 2;
        let p = build_plan(&m, &o, &[], &[]).unwrap();
        assert_eq!(p.servers.len(), 3);
        assert_eq!(p.servers_to_create(), 2);
        assert_eq!(p.servers[0].guild_id, Some(100));
        assert!(p.cut_roads >= 1);
    }

    /// Carte `MAP` modifiée dans Azgaar : B renommé, C supprimé, D déplacé (B–D passe de 20 à
    /// 40 km), un bourg F ajouté au bout de la route.
    const EDITED: &str = r#"{
      "info": {"width": 100, "height": 100},
      "settings": {"distanceScale": 2, "distanceUnit": "km"},
      "pack": {
        "burgs": [{},
          {"i":1,"name":"A","x":0,"y":0,"cell":1,"capital":1},
          {"i":2,"name":"Bourg-B","x":20,"y":0,"cell":3},
          {"i":3,"name":"C","x":10,"y":10,"cell":4,"removed":true},
          {"i":4,"name":"D","x":40,"y":0,"cell":5},
          {"i":5,"name":"E","x":90,"y":90,"cell":9},
          {"i":6,"name":"F","x":50,"y":0,"cell":10}
        ],
        "routes": [
          {"i":0,"group":"roads","points":[[0,0,1],[10,0,2],[20,0,3],[40,0,5],[50,0,10]]},
          {"i":1,"group":"trails","points":[[10,0,2],[10,10,4]]},
          {"i":2,"group":"searoutes","points":[[0,0,1],[0,40,7],[40,0,5]]}
        ]
      }
    }"#;

    fn road_of(channel_id: u64, a: u64, b: u64, distance: u64, secret: bool) -> ExistingRoad {
        ExistingRoad { channel_id, place_a: a, place_b: b, distance, secret, server_id: 100 }
    }

    #[test]
    fn the_previous_map_lists_names_and_road_distances() {
        let prev = previous_map(&parse(MAP).unwrap(), &Zone::default());
        assert_eq!(prev.roads.get(&(1, 2)), Some(&40));
        assert_eq!(prev.roads.get(&(2, 4)), Some(&20));
        assert!(!prev.roads.contains_key(&(1, 5)));
    }

    #[test]
    fn a_place_takes_the_name_of_its_burg() {
        assert_eq!(edit_rename("B", "Bourg-B"), Some("Bourg-B".into()));
        assert_eq!(edit_rename("Ma ville", "B"), Some("B".into()), "the map is the source of truth at edit time");
        assert_eq!(edit_rename("Bourg-B", "Bourg-B"), None, "already the place name");
        assert_eq!(edit_rename("Bourg-B", "  Bourg-B "), None, "spaces around do not count");
        assert_eq!(edit_rename("B", "   "), None, "empty name");
        assert_eq!(edit_rename("B", &"x".repeat(150)).unwrap().chars().count(), 100);
    }

    #[test]
    fn an_edit_is_a_diff_against_the_stored_map() {
        let previous = std::sync::Arc::new(previous_map(&parse(MAP).unwrap(), &Zone::default()));
        let m = parse(EDITED).unwrap();
        let places = [
            existing(10, "A", Some(1)),
            existing(11, "B", Some(2)),
            existing(12, "C", Some(3)),
            existing(13, "D", Some(4)),
            existing(15, "E", Some(5)),
            existing(14, "Manuel", None),
        ];
        let roads = [
            road_of(50, 10, 11, 45, true),  // A–B : inchangée sur la carte, distance retouchée à la main
            road_of(51, 11, 13, 20, false), // B–D : redessinée (D déplacé)
            road_of(52, 10, 12, 30, false), // A–C : C supprimé
            road_of(53, 11, 12, 30, false), // B–C : C supprimé
            road_of(54, 10, 14, 7, false),  // vers un lieu manuel
            road_of(55, 10, 13, 99, false), // A–D ajoutée à la main entre deux lieux de la carte
        ];
        let mut o = opts();
        o.mode = ImportMode::Edit;
        o.previous = Some(previous);
        o.secret.insert((1, 2));
        let p = build_plan(&m, &o, &places, &roads).unwrap();

        let b = p.places.iter().find(|x| x.burg_id == 2).unwrap();
        assert_eq!((b.name.as_str(), b.renamed_from.as_deref(), &b.action), ("Bourg-B", Some("B"), &PlaceAction::Keep { category_id: 11 }));
        let a = p.places.iter().find(|x| x.burg_id == 1).unwrap();
        assert_eq!((a.name.as_str(), a.renamed_from.as_deref()), ("A", None), "same name as its burg: unchanged");
        assert_eq!(p.places.iter().find(|x| x.burg_id == 6).unwrap().action, PlaceAction::Create);

        let ab = road(&p, 1, 2).unwrap();
        assert_eq!((ab.distance, &ab.action), (45, &RoadAction::Keep { channel_id: 50 }), "unchanged on the map: the universe distance is kept");
        let bd = road(&p, 2, 4).unwrap();
        assert_eq!((bd.distance, &bd.action), (40, &RoadAction::Update { channel_id: 51 }));
        assert_eq!(road(&p, 4, 6).unwrap().action, RoadAction::Create);

        assert_eq!(p.remove_places, vec![12]);
        let mut removed = p.remove_roads.clone();
        removed.sort();
        assert_eq!(removed, vec![52, 53], "hand-made roads stay");

        let s = edit_summary(&p, &places, &roads, &burgs_of(&m));
        assert_eq!(s.renamed_places, vec![Renamed { from: "B".into(), to: "Bourg-B".into() }]);
        assert_eq!(s.created_places, vec!["F".to_string()]);
        assert_eq!(s.removed_places, vec!["C".to_string()]);
        assert_eq!(s.created_roads, vec!["D – F".to_string()]);
        assert_eq!(s.updated_roads, vec![RoadChange { name: "Bourg-B – D".into(), distance_from: 20, distance_to: 40, secret_from: false, secret_to: false }]);
        assert_eq!(s.removed_roads, vec!["A – C".to_string(), "B – C".to_string()]);
        assert!(s.out_of_zone_places.is_empty());
        assert!(!s.is_empty());
        assert_eq!(p.discord_objects_to_rename(), 2);
    }

    fn burgs_of(m: &AzgaarMap) -> HashSet<u64> {
        m.burgs.iter().map(|b| b.id).collect()
    }

    #[test]
    fn a_new_lasso_removes_the_places_outside_and_keeps_every_existing_place_on_its_server() {
        let previous = std::sync::Arc::new(previous_map(&parse(MAP).unwrap(), &Zone::default()));
        let m = parse(EDITED).unwrap();
        // A et B sur le serveur 100, D sur le serveur 200 ; C supprimé dans Azgaar.
        let mut d = existing(13, "D", Some(4));
        d.server_id = 200;
        let places = [existing(10, "A", Some(1)), existing(11, "Bourg-B", Some(2)), existing(12, "C", Some(3)), d, existing(15, "E", Some(5))];
        let mut o = opts();
        o.mode = ImportMode::Edit;
        o.previous = Some(previous);
        o.servers.push(server(200));
        // Zone : la bande y < 20 (A, B, D, F) ; E (90, 90) en sort.
        o.zone = Zone { polygon: vec![(-5.0, -5.0), (95.0, -5.0), (95.0, 20.0), (-5.0, 20.0)] };
        o.max_places = 2;
        let p = build_plan(&m, &o, &places, &[]).unwrap();
        let server_of = |burg: u64| p.places.iter().find(|x| x.burg_id == burg).unwrap().server;
        assert_eq!((server_of(1), server_of(2), server_of(4)), (0, 0, 1), "existing places stay on their server");
        assert_eq!(p.places.iter().find(|x| x.burg_id == 6).unwrap().action, PlaceAction::Create);
        let mut removed = p.remove_places.clone();
        removed.sort();
        assert_eq!(removed, vec![12, 15]);
        let s = edit_summary(&p, &places, &[], &burgs_of(&m));
        assert_eq!((s.removed_places.clone(), s.out_of_zone_places.clone()), (vec!["C".to_string()], vec!["E".to_string()]));
    }

    #[test]
    fn an_edit_without_change_changes_nothing_and_keeps_sea_roads_already_there() {
        let previous = std::sync::Arc::new(previous_map(&parse(MAP).unwrap(), &Zone::default()));
        let m = parse(MAP).unwrap();
        let places = [existing(10, "A", Some(1)), existing(11, "B", Some(2)), existing(12, "C", Some(3)), existing(13, "D", Some(4)), existing(15, "E", Some(5))];
        let plan = |roads: &[ExistingRoad]| {
            let mut o = opts();
            o.mode = ImportMode::Edit;
            o.previous = Some(previous.clone());
            build_plan(&m, &o, &places, roads).unwrap()
        };
        // Routes telles qu'un import les a créées (lieu = 9 + bourg).
        let roads: Vec<ExistingRoad> = road_candidates(&m, &[1, 2, 3, 4, 5], &Zone::default(), false, SNAP_PX)
            .iter()
            .enumerate()
            .map(|(i, c)| road_of(60 + i as u64, 9 + c.burg_a, 9 + c.burg_b, road_distance(c.distance_km), false))
            .collect();
        let p = plan(&roads);
        assert_eq!(p.roads.len(), roads.len());
        assert!(p.roads.iter().all(|r| matches!(r.action, RoadAction::Keep { .. })));
        assert!(p.remove_places.is_empty() && p.remove_roads.is_empty());
        assert!(edit_summary(&p, &places, &roads, &burgs_of(&m)).is_empty());
        // Une route de la carte supprimée à la main n'est pas recréée tant que la carte ne change
        // pas à cet endroit.
        let without_bd: Vec<ExistingRoad> = roads.iter().filter(|r| pair(r.place_a, r.place_b) != (11, 13)).cloned().collect();
        let p = plan(&without_bd);
        assert!(road(&p, 2, 4).is_none(), "deleted by hand: not created again");
        assert!(p.remove_roads.is_empty());
        // Une route maritime présente dans l'univers (import avec « routes maritimes ») reste,
        // même case décochée.
        let mut with_sea = roads.clone();
        with_sea.push(road_of(99, 10, 13, 180, false));
        let candidates_with_sea = road_candidates(&m, &[1, 2, 3, 4, 5], &Zone::default(), true, SNAP_PX);
        if candidates_with_sea.iter().any(|c| c.uses_sea && pair(c.burg_a, c.burg_b) == (1, 4)) {
            let p = plan(&with_sea);
            assert!(road(&p, 1, 4).is_some(), "an existing sea road is not removed");
        } else {
            // La route maritime A–D est un détour retiré : elle n'est pas candidate, et la route
            // de l'univers, absente de la carte d'origine, n'est pas touchée.
            let p = plan(&with_sea);
            assert!(!p.remove_roads.contains(&99));
        }
    }

    /// Plan de la vraie carte Moria entière (fichier fourni par `AZGAAR_MAP_FILE`).
    #[test]
    #[ignore = "integration test: needs AZGAAR_MAP_FILE (a real Azgaar .map save)"]
    fn a_real_map_is_planned_over_several_servers() {
        let path = std::env::var("AZGAAR_MAP_FILE").expect("set AZGAAR_MAP_FILE");
        let f = crate::activity::map::azgaar_file::parse_map_file(&std::fs::read(&path).unwrap()).unwrap();
        let o = ImportOptions::default();
        let start = std::time::Instant::now();
        let p = build_plan(&f.map, &o, &[], &[]).unwrap();
        let elapsed = start.elapsed();
        assert_eq!(p.places.len(), f.map.burgs.len());
        assert_eq!(p.servers.len(), f.map.burgs.len().div_ceil(60), "the minimum number of servers");
        assert!(p.servers.iter().all(|s| s.budget.fits(60)), "{:?}", p.servers);
        assert_eq!(p, build_plan(&f.map, &o, &[], &[]).unwrap(), "deterministic");
        eprintln!(
            "Moria : {} lieux, {} routes, {} serveurs, {} routes entre serveurs ({:.1} %), {} bourgs isolés, {} objets Discord, calcul {:?}",
            p.places.len(), p.roads.len(), p.servers.len(), p.cut_roads, 100.0 * p.cut_roads as f64 / p.roads.len() as f64,
            p.isolated.len(), p.discord_objects_to_create(), elapsed
        );
        for (i, s) in p.servers.iter().enumerate() {
            eprintln!("  serveur {i} : {:?}", s.budget);
        }
    }
}

#[cfg(test)]
mod partition_report {
    use super::*;

    /// Diagnostic : morcellement de la répartition sur une vraie carte (`AZGAAR_MAP_FILE`).
    #[test]
    #[ignore]
    fn partition_report() {
        // Outil lancé à la main : sans `AZGAAR_MAP_FILE` (CI), il ne fait rien.
        let Ok(path) = std::env::var("AZGAAR_MAP_FILE") else { return eprintln!("AZGAAR_MAP_FILE absent : outil ignoré") };
        let f = crate::activity::map::azgaar_file::parse_map_file(&std::fs::read(&path).unwrap()).unwrap();
        for sea in [false, true] {
            let options = ImportOptions { include_sea: sea, ..Default::default() };
            let started = std::time::Instant::now();
            let plan = build_plan(&f.map, &options, &[], &[]).unwrap();
            println!(
                "== routes maritimes : {sea} — {} lieux, {} routes, {} coupées, {} isolés, {} ms",
                plan.places.len(),
                plan.roads.len(),
                plan.cut_roads,
                plan.isolated.len(),
                started.elapsed().as_millis()
            );
            let idx: HashMap<u64, usize> = plan.places.iter().enumerate().map(|(i, p)| (p.burg_id, i)).collect();
            let mut parent: Vec<usize> = (0..plan.places.len()).collect();
            fn find(p: &mut [usize], mut x: usize) -> usize {
                while p[x] != x {
                    p[x] = p[p[x]];
                    x = p[x];
                }
                x
            }
            for r in &plan.roads {
                let (a, b) = (find(&mut parent, idx[&r.burg_a]), find(&mut parent, idx[&r.burg_b]));
                parent[a] = b;
            }
            let mut sizes: HashMap<usize, usize> = HashMap::new();
            for i in 0..plan.places.len() {
                *sizes.entry(find(&mut parent, i)).or_default() += 1;
            }
            let mut sizes: Vec<usize> = sizes.into_values().collect();
            sizes.sort_unstable_by(|a, b| b.cmp(a));
            println!("parties de la carte : {sizes:?}");
            for (i, s) in plan.servers.iter().enumerate() {
                let sh = s.shape;
                println!("serveur {i}: {} lieux, {} morceaux ({} en trop), {} routes vers d'autres serveurs", sh.places, sh.pieces, sh.extra_pieces, sh.cut_roads);
            }
        }
    }

    /// Diagnostic : vérifie les règles de répartition sur toutes les cartes d'un dossier
    /// (`AZGAAR_MAP_DIR`), avec et sans routes maritimes. Une ligne par carte et par mode ;
    /// `!` signale une règle non tenue : morceau évitable, serveur au-delà de 54 lieux, ou plus de
    /// serveurs que le minimum.
    #[test]
    #[ignore]
    fn partition_survey() {
        // Outil lancé à la main : sans `AZGAAR_MAP_DIR` (CI), il ne fait rien.
        let Ok(dir) = std::env::var("AZGAAR_MAP_DIR") else { return eprintln!("AZGAAR_MAP_DIR absent : outil ignoré") };
        let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "map")).collect();
        files.sort();
        let useful = crate::activity::map::partition::useful_places(crate::activity::map::partition::DEFAULT_MAX_PLACES_PER_SERVER);
        let mut problems = 0;
        for path in files {
            let name = path.file_stem().unwrap().to_string_lossy().to_string();
            let Ok(f) = crate::activity::map::azgaar_file::parse_map_file(&std::fs::read(&path).unwrap()) else {
                println!("{name}: illisible");
                continue;
            };
            for sea in [false, true] {
                let options = ImportOptions { include_sea: sea, ..Default::default() };
                let started = std::time::Instant::now();
                let Ok(plan) = build_plan(&f.map, &options, &[], &[]) else {
                    println!("{name} mer={sea}: pas de plan");
                    continue;
                };
                let ms = started.elapsed().as_millis();
                let n = plan.places.len();
                let k = plan.servers.len();
                let minimal = n.div_ceil(useful).max(1);
                let extra: u32 = plan.servers.iter().map(|s| s.shape.extra_pieces).sum();
                let sizes: Vec<u32> = plan.servers.iter().map(|s| s.shape.places).collect();
                let pieces: Vec<u32> = plan.servers.iter().map(|s| s.shape.pieces).collect();
                let over = sizes.iter().any(|&s| s as usize > useful);
                let bad = extra > 0 || over || k > minimal;
                problems += bad as usize;
                println!(
                    "{}{name} mer={}: {n} lieux, {} routes, {} coupées, {k} serveurs (min {minimal}), tailles {sizes:?}, morceaux {pieces:?}, en trop {extra}, {ms} ms",
                    if bad { "! " } else { "  " },
                    sea as u8,
                    plan.roads.len(),
                    plan.cut_roads,
                );
            }
        }
        println!("cartes en défaut : {problems}");
    }
}
