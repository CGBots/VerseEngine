//! Carte façon Azgaar en vecteurs : contours des terres, lacs, biomes et États, calculés comme
//! Azgaar (`getIsolines`) à partir des cellules du pack gardées à l'import (`MapStyle.pack`).
//!
//! La géométrie (cellules de Voronoï) est calculée une fois par carte et gardée en mémoire ; les
//! contours sont recalculés à chaque requête avec le masque du joueur (brouillard) : une cellule
//! cachée n'entre dans aucun contour, rien de ce qu'elle contient n'est envoyé.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use mongodb::bson::oid::ObjectId;
use serde::Serialize;

use crate::activity::map::delaunay::{triangulate, voronoi_cells, VoronoiCells};
use crate::activity::map::isolines::{border_lines, chaikin_closed, chaikin_open, region_loops, svg_path};
use crate::activity::map::azgaar_style::relief::{self, ReliefIcon};
use crate::database::universe_maps::{PackCells, PACK_HIDDEN, PACK_LAKE, PACK_LAND};

/// Cartes gardées en mémoire au plus (une par univers actif).
const MAX_CACHED: usize = 32;
/// Passes de lissage de la côte et des lacs (Azgaar : courbe B-spline).
const COAST_SMOOTHING: usize = 2;

/// Cellules d'une carte et leurs données, prêtes pour les contours.
pub struct VectorSource {
    pub cells: VoronoiCells,
    pub points: Vec<(f64, f64)>,
    pub pack: PackCells,
    pub relief: Vec<ReliefIcon>,
    /// Contours de toute la carte, tracés une fois par version (audit n°3, M4).
    full: OnceLock<VectorDto>,
}

impl VectorSource {
    /// Contours de toutes les cellules : tracés au premier appel, puis repris de la mémoire.
    pub fn full_dto(&self) -> VectorDto {
        self.full.get_or_init(|| vector_dto(self, |_| true)).clone()
    }
}

impl std::fmt::Debug for VectorSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "VectorSource({} cellules)", self.pack.real)
    }
}

struct Cached {
    /// `None` : contours trop longs à calculer, la carte s'affiche sans eux.
    source: Option<Arc<VectorSource>>,
    /// Créateur de l'univers (0 : inconnu).
    owner: u64,
    used: std::time::Instant,
}

/// Cartes calculées, par carte et version.
type Cache = Mutex<HashMap<(ObjectId, u64), Cached>>;

/// Cartes d'un même créateur au-delà desquelles il ne chasse que les siennes.
const OWN_SHARE: usize = 4;

/// Carte à sortir quand la mémoire est pleine : la moins récemment utilisée. Qui en garde plus que
/// sa part ([`OWN_SHARE`]) perd d'abord les siennes (audits n°7, P1 et n°8, F6).
fn to_evict(all: &HashMap<(ObjectId, u64), Cached>) -> Option<(ObjectId, u64)> {
    let mut kept: HashMap<u64, usize> = HashMap::new();
    for c in all.values() {
        *kept.entry(c.owner).or_default() += 1;
    }
    all.iter().max_by_key(|(_, c)| (kept[&c.owner].max(OWN_SHARE), std::cmp::Reverse(c.used))).map(|(k, _)| *k)
}

/// Temps accordé aux contours d'une carte (une carte honnête en demande une fraction de seconde).
pub const SOURCE_BUDGET: std::time::Duration = std::time::Duration::from_secs(5);

/// Les contours de cette version de la carte sont-ils déjà calculés (ou abandonnés) ?
pub fn is_ready(map_id: ObjectId, updated_at: u64) -> bool {
    cache().lock().unwrap_or_else(|p| p.into_inner()).contains_key(&(map_id, updated_at))
}

fn cache() -> &'static Cache {
    static C: OnceLock<Cache> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// Cellules de la carte `map_id` (version `updated_at`), calculées au premier appel.
pub fn source(map_id: ObjectId, updated_at: u64, pack: &PackCells) -> Option<Arc<VectorSource>> {
    source_within(map_id, updated_at, pack, 0, SOURCE_BUDGET).flatten()
}

/// Calcule et garde les contours en `budget` au plus. Faux : pas fini, à reprendre avec plus de
/// temps ; au bout de [`SOURCE_BUDGET`], la carte est gardée sans contours et la réponse est vraie.
pub fn prepare(map_id: ObjectId, updated_at: u64, pack: &PackCells, owner: u64, budget: std::time::Duration) -> bool {
    source_within(map_id, updated_at, pack, owner, budget).is_some()
}

/// `None` : `budget` dépassé, plus court que [`SOURCE_BUDGET`] ; rien n'est gardé.
fn source_within(map_id: ObjectId, updated_at: u64, pack: &PackCells, owner: u64, budget: std::time::Duration) -> Option<Option<Arc<VectorSource>>> {
    if !pack.is_consistent() || pack.real == 0 {
        return Some(None);
    }
    let key = (map_id, updated_at);
    if let Some(s) = cache().lock().unwrap_or_else(|p| p.into_inner()).get_mut(&key) {
        s.used = std::time::Instant::now();
        return Some(s.source.clone());
    }
    let points = pack.points();
    let cells = crate::activity::heavy::with_budget(budget, || voronoi_cells(&points, &triangulate(&points), pack.real as usize));
    if cells.is_err() && budget < SOURCE_BUDGET {
        return None;
    }
    if cells.is_err() {
        tracing::warn!(%map_id, cells = pack.real, "carte : contours trop longs à calculer, affichée sans eux");
    }
    let src = cells.ok().map(|cells| Arc::new(VectorSource { cells, points, relief: relief::decode(&pack.relief), pack: pack.clone(), full: OnceLock::new() }));
    let mut map = cache().lock().unwrap_or_else(|p| p.into_inner());
    // Une autre version de la même carte ne sert plus.
    map.retain(|k, _| k.0 != map_id);
    if map.len() >= MAX_CACHED {
        if let Some(k) = to_evict(&map) {
            map.remove(&k);
        }
    }
    map.insert(key, Cached { source: src.clone(), owner, used: std::time::Instant::now() });
    Some(src)
}

/// Contours envoyés au client (chemins SVG, coordonnées de la carte).
#[derive(Debug, Serialize, Clone, PartialEq)]
pub struct VectorDto {
    /// Terres émergées, côte lissée.
    pub land: String,
    /// Lacs, bords lissés.
    pub lakes: String,
    /// (biome, chemin) : polygones bruts, à découper par les terres.
    pub biomes: Vec<(u8, String)>,
    /// (État, chemin), sans l'État 0 (terres neutres).
    pub states: Vec<(u8, String)>,
    /// Frontières entre États (lignes).
    pub borders: String,
    /// Partie cachée (brouillard, hors de la zone importée), bords lissés : le client la peint
    /// d'une teinte unie, sans les cases en escalier de l'image de surface.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub hidden: String,
    /// Icônes de relief des terres visibles, dans l'ordre de dessin : par icône, type × 8 +
    /// variante, puis x, y (coin haut-gauche) et côté en dixièmes d'unité de carte.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub relief: Vec<i32>,
}

/// Contours des cellules visibles (`visible(c)`) : une cellule cachée n'apparaît dans aucun.
pub fn vector_dto(src: &VectorSource, visible: impl Fn(usize) -> bool) -> VectorDto {
    let p = &src.pack;
    let land = |c: usize| visible(c) && p.water.get(c) == Some(&PACK_LAND);
    // Biomes et États : une passe (coins des cellules arrondis ; le trait de même couleur côté
    // client masque les petits écarts entre régions voisines).
    let soften = |loops: Vec<Vec<(f64, f64)>>| -> Vec<Vec<(f64, f64)>> { loops.iter().map(|l| chaikin_closed(l, 1)).collect() };
    let smooth = |loops: Vec<Vec<(f64, f64)>>| -> Vec<Vec<(f64, f64)>> { loops.iter().map(|l| chaikin_closed(l, COAST_SMOOTHING)).collect() };

    let land_loops = region_loops(&src.cells, |c| land(c).then_some(()));
    let hidden_loops = region_loops(&src.cells, |c| (!visible(c) || p.water.get(c) == Some(&PACK_HIDDEN)).then_some(()));
    let lake_loops = region_loops(&src.cells, |c| (visible(c) && p.water.get(c) == Some(&PACK_LAKE)).then_some(()));
    let biomes = region_loops(&src.cells, |c| if land(c) { p.biome.get(c).copied() } else { None });
    let states = region_loops(&src.cells, |c| if land(c) { p.state.get(c).copied().filter(|s| *s > 0) } else { None });
    let borders = border_lines(&src.cells, |c| if land(c) { p.state.get(c).copied() } else { None });
    let borders: Vec<Vec<(f64, f64)>> = borders.iter().map(|l| chaikin_open(l, 1)).collect();

    VectorDto {
        land: land_loops.into_values().map(|l| svg_path(&smooth(l), true)).collect(),
        lakes: lake_loops.into_values().map(|l| svg_path(&smooth(l), true)).collect(),
        biomes: biomes.into_iter().map(|(b, l)| (b, svg_path(&soften(l), true))).collect(),
        states: states.into_iter().map(|(s, l)| (s, svg_path(&soften(l), true))).collect(),
        borders: svg_path(&borders, false),
        hidden: hidden_loops.into_values().map(|l| svg_path(&smooth(l), true)).collect(),
        relief: src
            .relief
            .iter()
            .filter(|i| land(i.cell as usize))
            .flat_map(|i| [i.kind as i32 * 8 + i.variant as i32, (i.x * 10.0).round() as i32, (i.y * 10.0).round() as i32, (i.s * 10.0).round() as i32])
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::universe_maps::PACK_OCEAN;

    /// Grille 10 × 10 de cellules (pas 10) entourée d'un anneau de bordure : terre au centre
    /// (biome selon la colonne, État 1 à gauche, 2 à droite), mer autour, un lac.
    fn pack() -> PackCells {
        let mut pts = vec![];
        let (mut biome, mut state, mut water) = (vec![], vec![], vec![]);
        for r in 0..10 {
            for c in 0..10 {
                let jitter = ((r * 7 + c * 3) % 5) as f64 * 0.3;
                pts.push((c as f64 * 10.0 + 5.0 + jitter, r as f64 * 10.0 + 5.0 - jitter));
                let is_land = (2..8).contains(&r) && (2..8).contains(&c);
                let lake = r == 4 && c == 4;
                water.push(if lake { PACK_LAKE } else if is_land { PACK_LAND } else { PACK_OCEAN });
                biome.push(if is_land && !lake { if c < 5 { 3 } else { 6 } } else { 0 });
                state.push(if is_land && !lake { if c < 5 { 1 } else { 2 } } else { 0 });
            }
        }
        let real = pts.len() as u32;
        for i in 0..40 {
            let a = i as f64 / 40.0 * std::f64::consts::TAU;
            pts.push((50.0 + 80.0 * a.cos(), 50.0 + 80.0 * a.sin()));
        }
        PackCells { real, points: PackCells::encode_points(&pts), biome, state, water, relief: vec![] }
    }

    #[test]
    fn layers_follow_the_cells() {
        let src = source(ObjectId::new(), 1, &pack()).unwrap();
        let v = vector_dto(&src, |_| true);
        assert!(v.land.starts_with('M') && v.land.contains('Z'));
        assert!(!v.lakes.is_empty(), "the lake");
        assert_eq!(v.biomes.iter().map(|b| b.0).collect::<Vec<_>>(), vec![3, 6]);
        assert_eq!(v.states.iter().map(|s| s.0).collect::<Vec<_>>(), vec![1, 2]);
        assert!(!v.borders.is_empty(), "border between states 1 and 2");
    }

    #[test]
    fn hidden_cells_send_nothing() {
        let src = source(ObjectId::new(), 1, &pack()).unwrap();
        // Seule la moitié gauche est visible : ni le biome 6 ni l'État 2 ne doivent apparaître,
        // et aucune frontière (il n'y a plus deux États visibles côte à côte).
        let left = |c: usize| (c % 10) < 5;
        let v = vector_dto(&src, left);
        assert_eq!(v.biomes.iter().map(|b| b.0).collect::<Vec<_>>(), vec![3]);
        assert_eq!(v.states.iter().map(|s| s.0).collect::<Vec<_>>(), vec![1]);
        assert!(v.borders.is_empty());
        // Rien de visible : rien du tout.
        assert!(!v.hidden.is_empty(), "the right half is hidden");
        assert!(vector_dto(&src, |_| true).hidden.is_empty(), "nothing hidden");
        let none = vector_dto(&src, |_| false);
        assert!(!none.hidden.is_empty(), "everything hidden");
        assert!(none.land.is_empty() && none.lakes.is_empty() && none.biomes.is_empty() && none.states.is_empty() && none.borders.is_empty());
        // Cellules hors zone (lasso) : comme cachées.
        let mut p = pack();
        p.water.iter_mut().for_each(|w| *w = PACK_HIDDEN);
        let v = vector_dto(&source(ObjectId::new(), 1, &p).unwrap(), |_| true);
        assert!(v.land.is_empty() && v.biomes.is_empty());
    }

    #[test]
    fn relief_icons_follow_the_visible_land() {
        let icon = |cell: u32, x: f32| ReliefIcon { cell, kind: 3, variant: 2, x, y: 40.0, s: 8.25 };
        let mut p = pack();
        // Terre à gauche (22), terre à droite (27), mer (0).
        p.relief = relief::encode(&[icon(22, 20.0), icon(27, 70.0), icon(0, 1.0)]);
        let src = source(ObjectId::new(), 1, &p).unwrap();
        assert_eq!(vector_dto(&src, |_| true).relief, vec![3 * 8 + 2, 200, 400, 83, 3 * 8 + 2, 700, 400, 83]);
        assert_eq!(vector_dto(&src, |c| (c % 10) < 5).relief, vec![3 * 8 + 2, 200, 400, 83]);
        // Une icône sur une cellule qui n'existe pas : données refusées.
        p.relief = relief::encode(&[icon(5000, 1.0)]);
        assert!(source(ObjectId::new(), 1, &p).is_none());
    }

    /// Audits n°7, P1 et n°8, F6 : celui qui dépasse sa part ne chasse que ses cartes ; sinon, la moins
    /// récemment consultée sort, à qui qu'elle soit.
    #[test]
    fn a_full_memory_drops_the_least_recent_map() {
        let start = std::time::Instant::now();
        let evicted = |maps: &[(u64, u64)]| {
            let key = |i: usize| (ObjectId::from_bytes([i as u8; 12]), 1);
            let at = |secs| start + std::time::Duration::from_secs(secs);
            let all = maps.iter().enumerate().map(|(i, (owner, used))| (key(i), Cached { source: None, owner: *owner, used: at(*used) })).collect();
            let out = to_evict(&all).unwrap();
            (0..maps.len()).find(|i| key(*i) == out).unwrap()
        };
        assert_eq!(evicted(&[(1, 0), (2, 5), (2, 3), (2, 9), (2, 4), (2, 8)]), 2, "five maps: the oldest of theirs");
        assert_eq!(evicted(&[(1, 7), (1, 8), (1, 9), (2, 1), (3, 2)]), 3, "newcomers with one map each");
    }

    #[test]
    fn inconsistent_data_gives_no_source() {
        let mut p = pack();
        p.biome.pop();
        assert!(source(ObjectId::new(), 1, &p).is_none());
    }
}
