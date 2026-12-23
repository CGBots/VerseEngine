//! Brouillard (étape E8, décisions I17 et Q4 de `docs/activity/IMPORT_SPEC.md`).
//!
//! Option propre à chaque univers (`Universe.fog_enabled`, au choix du créateur). La carte n'est
//! **lisible que dans les zones découvertes**, pour tout le monde hors du mode admin : un
//! modérateur ou un administrateur voit comme un joueur, et toute la carte en mode admin
//! (`fog_applies`). Le front dessine une vraie brume animée et opaque ; mais c'est le serveur
//! qui garantit qu'aucune donnée hors des zones découvertes ne part vers le client :
//! - lieux envoyés : les lieux découverts et les destinations possibles depuis la position
//!   (leur nom est déjà dans la liste des destinations) ;
//! - routes envoyées : celles déjà empruntées, la route en cours et celles qui partent d'ici ;
//! - relief : hauteurs effacées hors des zones découvertes ;
//! - image de fond (export Azgaar) : jamais envoyée sous brouillard (impossible à découper).
//!
//! Zones découvertes : la position actuelle, les extrémités des routes déjà empruntées
//! (`known_roads`) et le départ ou l'arrivée du trajet en cours ; plus un couloir le long des
//! routes empruntées, et un couloir étroit le long des routes aperçues (celles qui partent d'ici
//! et celles qui relient deux lieux découverts).
//!
//! Tous les lieux reliés par une route découverts : plus de brouillard, la carte entière est envoyée.
//!
//! Coût borné quelle que soit la carte (audit n°3, M1) : zones calculées en grilles, forme par
//! forme (`Mask`), tracés échantillonnés (`MAX_FOG_PATH_POINTS`, `MAX_FOG_SEGMENTS`), poches
//! plafonnées, résultat gardé en cache ; l'appelant le calcule hors de l'exécuteur (`http::map_work`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{BuildHasher, Hash};
use std::sync::{Arc, Mutex, OnceLock};

use mongodb::bson::oid::ObjectId;
use serde::Serialize;

use crate::activity::map_view::MapDto;
use crate::activity::permissions::AccessLevel;

/// Le brouillard s'applique-t-il ? Oui si l'univers l'a activé, sauf en mode admin (`admin_view`,
/// demandé par le client) pour une session qui a droit au mode admin. Le client ne peut donc que
/// *demander* la vue entière : les droits viennent de la session, calculés par le bot.
///
/// Avant, seuls les joueurs avaient le brouillard : un administrateur ou un créateur d'univers
/// avec les droits d'administrateur ne le voyait jamais, même hors du mode admin.
pub fn fog_applies(enabled: bool, access: AccessLevel, admin_view: bool) -> bool {
    enabled && !(admin_view && access.can_use_admin_mode())
}

/// Ce que le joueur a découvert (identifiants Discord, comme dans `MapDto`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Discovery {
    /// Lieu où se trouve le joueur.
    pub here: Option<u64>,
    /// Départ et arrivée du trajet en cours.
    pub trip: Vec<u64>,
    /// Route en cours.
    pub current_road: Option<u64>,
    /// Routes déjà empruntées.
    pub known_roads: HashSet<u64>,
}

/// Ce que le front doit dégager de la brume.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FogDto {
    /// Rayon d'une zone découverte autour d'un lieu (unités de carte).
    pub radius: f64,
    /// Lieux découverts : zone dégagée de rayon `radius`.
    pub discovered: Vec<String>,
    /// Destinations possibles non découvertes : entrevues (zone plus petite).
    pub glimpsed: Vec<String>,
    /// Routes découvertes : couloir dégagé.
    pub roads: Vec<String>,
    /// Routes aperçues (qui partent d'ici, ou entre deux lieux découverts) : couloir étroit.
    pub seen_roads: Vec<String>,
    /// Poches dégagées : triangles entre trois lieux découverts proches, pour lever la brume
    /// prise entre eux (un « U » de lieux ne laisse plus d'îlot de brume au milieu).
    pub pockets: Vec<[[f64; 2]; 3]>,
}

/// Côté maximal d'une poche, relatif au rayon : au-delà, les lieux sont trop loin les uns des
/// autres pour que la brume entre eux paraisse « prise au piège ».
pub const POCKET_EDGE: f64 = 2.5;

type Pt = (f64, f64);

fn inside_triangle(p: Pt, t: &[Pt; 3]) -> bool {
    let cross = |a: Pt, b: Pt| (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0);
    let (d1, d2, d3) = (cross(t[0], t[1]), cross(t[1], t[2]), cross(t[2], t[0]));
    let neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(neg && pos)
}

/// Poches gardées au plus (le client les dessine toutes).
pub const MAX_POCKETS: usize = 2000;
/// Comparaisons faites au plus pour trouver les poches : des lieux très groupés ne coûtent pas plus
/// (au-delà, des poches manquent : un peu plus de brume, rien ne fuit).
const POCKET_BUDGET: usize = 500_000;

/// Triangles entre trois lieux découverts dont les côtés font au plus `POCKET_EDGE` rayons, sans
/// lieu non découvert à l'intérieur (la brume reste sur ce qu'on n'a pas vu).
///
/// Coût borné : seuls les voisins proches sont comparés (lieux triés par abscisse), les lieux
/// cachés aussi, et le tout s'arrête à `POCKET_BUDGET` comparaisons ou `MAX_POCKETS` poches.
pub fn pockets(discovered: &[Pt], hidden: &[Pt], radius: f64) -> Vec<[Pt; 3]> {
    let max = POCKET_EDGE * radius;
    if !(max.is_finite() && max > 0.0) {
        return vec![];
    }
    let finite = |p: &Pt| p.0.is_finite() && p.1.is_finite();
    let close = |a: Pt, b: Pt| ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt() <= max;
    let mut budget = POCKET_BUDGET;
    let mut spend = || {
        budget = budget.saturating_sub(1);
        budget > 0
    };
    // Voisins proches de chaque lieu (indices plus grands seulement).
    let n = discovered.len();
    let mut by_x: Vec<usize> = (0..n).filter(|&i| finite(&discovered[i])).collect();
    by_x.sort_by(|&a, &b| discovered[a].0.total_cmp(&discovered[b].0));
    let mut neighbours: Vec<Vec<usize>> = vec![vec![]; n];
    'pairs: for (k, &i) in by_x.iter().enumerate() {
        for &j in &by_x[k + 1..] {
            if discovered[j].0 - discovered[i].0 > max {
                break;
            }
            if !spend() {
                break 'pairs;
            }
            if close(discovered[i], discovered[j]) {
                neighbours[i.min(j)].push(i.max(j));
            }
        }
    }
    let mut hidden: Vec<Pt> = hidden.iter().copied().filter(finite).collect();
    hidden.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out = vec![];
    for i in 0..n {
        neighbours[i].sort_unstable();
        let near = &neighbours[i];
        for (a, &j) in near.iter().enumerate() {
            for &k in &near[a + 1..] {
                if !spend() || out.len() >= MAX_POCKETS {
                    return out;
                }
                let t = [discovered[i], discovered[j], discovered[k]];
                if !close(t[1], t[2]) {
                    continue;
                }
                // Lieux cachés dans la boîte du triangle seulement.
                let (x0, x1) = (t[0].0.min(t[1].0).min(t[2].0), t[0].0.max(t[1].0).max(t[2].0));
                let start = hidden.partition_point(|h| h.0 < x0);
                let mut empty = true;
                for &h in hidden[start..].iter().take_while(|h| h.0 <= x1) {
                    if !spend() {
                        return out;
                    }
                    if inside_triangle(h, &t) {
                        empty = false;
                        break;
                    }
                }
                if empty {
                    out.push(t);
                }
            }
        }
    }
    out
}

/// Demi-largeur dégagée le long d'une route empruntée, relative au rayon (le client trace un
/// couloir de 0,9 rayon de large, adouci : la marge couvre le flou).
const ROAD_REACH: f64 = 0.6;
/// Demi-largeur dégagée le long d'une route aperçue (couloir client : 0,45 rayon).
const SEEN_ROAD_REACH: f64 = 0.35;

/// Rayon d'une zone découverte : 60 % de la longueur médiane des routes (à vol d'oiseau), ou
/// 5 % du côté de la carte sans route.
pub fn fog_radius(dto: &MapDto) -> f64 {
    let at: HashMap<&str, Pt> = dto.places.iter().map(|p| (p.id.as_str(), (p.x, p.y))).collect();
    let mut lengths: Vec<f64> = dto
        .roads
        .iter()
        .filter_map(|r| Some((*at.get(r.from.as_str())?, *at.get(r.to.as_str())?)))
        .map(|(a, b)| ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt())
        .filter(|l| *l > 0.0)
        .collect();
    if lengths.is_empty() {
        return 0.05 * dto.width.max(dto.height);
    }
    lengths.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    0.6 * lengths[lengths.len() / 2]
}

// ---------------------------------------------------------------------------
// Zones découvertes, en grilles
//
// Avant (audit n°3, M1) : chaque case cachée était comparée à chaque segment de chaque route ; un
// tracé de 10 000 points gelait un fil de l'exécuteur pendant des secondes à chaque `GET /map`.
// Désormais chaque forme (disque autour d'un lieu, couloir d'un segment, poche) ne visite que les
// lignes de la grille qu'elle touche, et marque en une fois l'intervalle de cases couvert.
// ---------------------------------------------------------------------------

/// Points d'un tracé gardés au plus pour le brouillard (les tracés plus longs sont échantillonnés).
pub const MAX_FOG_PATH_POINTS: usize = 1024;
/// Segments de routes au plus pour tout le brouillard (au-delà, tous les tracés sont échantillonnés).
pub const MAX_FOG_SEGMENTS: usize = 8192;
/// Côté de la grille fine (rivières, contours vectoriels, grilles trop grandes).
const FINE_SIDE: usize = 1024;
/// Au-delà, une grille du rendu est lue dans la grille fine plutôt que calculée case par case.
const EXACT_SIDE: u32 = 2048;

#[derive(Debug, Clone, Copy)]
enum Shape {
    /// Centre, rayon.
    Disk(Pt, f64),
    /// Segment, demi-largeur (points à une distance du segment au plus égale).
    Corridor(Pt, Pt, f64),
    Triangle([Pt; 3]),
}

fn join(a: Option<(f64, f64)>, b: Option<(f64, f64)>) -> Option<(f64, f64)> {
    match (a, b) {
        (Some(a), Some(b)) => Some((a.0.min(b.0), a.1.max(b.1))),
        (a, b) => a.or(b),
    }
}

fn disk_span(c: Pt, r: f64, y: f64) -> Option<(f64, f64)> {
    let h = r * r - (y - c.1) * (y - c.1);
    (h >= 0.0).then(|| (c.0 - h.sqrt(), c.0 + h.sqrt()))
}

/// Abscisses d'un polygone convexe sur la droite horizontale `y` (bords compris).
fn polygon_span(pts: &[Pt], y: f64) -> Option<(f64, f64)> {
    let mut span = None;
    for (i, &p) in pts.iter().enumerate() {
        let q = pts[(i + 1) % pts.len()];
        if p.1 == q.1 {
            if p.1 == y {
                span = join(span, Some((p.0.min(q.0), p.0.max(q.0))));
            }
        } else if (p.1 - y) * (q.1 - y) <= 0.0 {
            let x = p.0 + (y - p.1) * (q.0 - p.0) / (q.1 - p.1);
            span = join(span, Some((x, x)));
        }
    }
    span
}

impl Shape {
    fn finite(&self) -> bool {
        let ok = |p: &Pt| p.0.is_finite() && p.1.is_finite();
        match self {
            Shape::Disk(c, r) => ok(c) && r.is_finite(),
            Shape::Corridor(a, b, w) => ok(a) && ok(b) && w.is_finite(),
            Shape::Triangle(t) => t.iter().all(ok),
        }
    }

    fn y_span(&self) -> (f64, f64) {
        match *self {
            Shape::Disk(c, r) => (c.1 - r, c.1 + r),
            Shape::Corridor(a, b, w) => (a.1.min(b.1) - w, a.1.max(b.1) + w),
            Shape::Triangle(t) => (t[0].1.min(t[1].1).min(t[2].1), t[0].1.max(t[1].1).max(t[2].1)),
        }
    }

    /// Abscisses couvertes sur la droite `y` : la forme est convexe, c'est un intervalle.
    fn x_span(&self, y: f64) -> Option<(f64, f64)> {
        match *self {
            Shape::Disk(c, r) => disk_span(c, r, y),
            Shape::Corridor(a, b, w) => {
                // Deux disques aux extrémités, et le rectangle autour du segment.
                let ends = join(disk_span(a, w, y), disk_span(b, w, y));
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let len = (dx * dx + dy * dy).sqrt();
                if len == 0.0 {
                    return ends;
                }
                let (nx, ny) = (-dy / len * w, dx / len * w);
                join(ends, polygon_span(&[(a.0 + nx, a.1 + ny), (b.0 + nx, b.1 + ny), (b.0 - nx, b.1 - ny), (a.0 - nx, a.1 - ny)], y))
            }
            Shape::Triangle(t) => polygon_span(&t, y),
        }
    }
}

/// Grille de visibilité : la case (centre) est-elle dans une zone découverte ?
#[derive(Debug, Clone, PartialEq)]
struct Mask {
    cols: usize,
    rows: usize,
    bits: Vec<u64>,
}

impl Mask {
    /// Grille `cols × rows` posée sur la carte `width × height`. Coût : pour chaque forme, les
    /// lignes qu'elle touche (O(1) chacune), puis une passe sur les cases.
    fn build(shapes: &[Shape], cols: usize, rows: usize, width: f64, height: f64) -> Mask {
        let (cols, rows) = (cols.max(1), rows.max(1));
        let mut mask = Mask { cols, rows, bits: vec![0; (cols * rows).div_ceil(64)] };
        let (cw, ch) = (width / cols as f64, height / rows as f64);
        if !(cw.is_finite() && ch.is_finite() && cw > 0.0 && ch > 0.0) {
            return mask;
        }
        // Différences par ligne : +1 au début d'un intervalle, -1 après sa fin.
        let stride = cols + 1;
        let mut diff = vec![0i32; rows * stride];
        for shape in shapes.iter().filter(|s| s.finite()) {
            let (y0, y1) = shape.y_span();
            let r0 = (y0 / ch - 0.5).ceil().max(0.0);
            let r1 = (y1 / ch - 0.5).floor().min((rows - 1) as f64);
            if r0 > r1 {
                continue;
            }
            for r in r0 as usize..=r1 as usize {
                let Some((x0, x1)) = shape.x_span((r as f64 + 0.5) * ch) else { continue };
                let c0 = (x0 / cw - 0.5).ceil().max(0.0);
                let c1 = (x1 / cw - 0.5).floor().min((cols - 1) as f64);
                if c0 <= c1 {
                    diff[r * stride + c0 as usize] += 1;
                    diff[r * stride + c1 as usize + 1] -= 1;
                }
            }
        }
        for r in 0..rows {
            let mut depth = 0;
            for c in 0..cols {
                depth += diff[r * stride + c];
                if depth > 0 {
                    let i = r * cols + c;
                    mask.bits[i / 64] |= 1 << (i % 64);
                }
            }
        }
        mask
    }

    fn get(&self, c: usize, r: usize) -> bool {
        let i = r * self.cols + c;
        c < self.cols && r < self.rows && self.bits[i / 64] & (1 << (i % 64)) != 0
    }

    /// Case de la grille qui contient `p` (hors de la carte : caché).
    fn at(&self, p: Pt, width: f64, height: f64) -> bool {
        let (x, y) = (p.0 / width, p.1 / height);
        if !((0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)) {
            return false;
        }
        let c = ((x * self.cols as f64) as usize).min(self.cols - 1);
        let r = ((y * self.rows as f64) as usize).min(self.rows - 1);
        self.get(c, r)
    }
}

/// Côtés de la grille fine : `FINE_SIDE` sur le grand côté de la carte.
fn fine_dims(width: f64, height: f64) -> (usize, usize) {
    let side = FINE_SIDE as f64;
    if !(width > 0.0 && height > 0.0 && width.is_finite() && height.is_finite()) {
        return (1, 1);
    }
    let ratio = (height / width).clamp(1.0 / side, side);
    if ratio <= 1.0 {
        (FINE_SIDE, ((side * ratio).round() as usize).max(1))
    } else {
        (((side / ratio).round() as usize).max(1), FINE_SIDE)
    }
}

/// Garde au plus un point sur `step` (le premier et le dernier toujours).
fn sample(points: Vec<Pt>, step: usize) -> Vec<Pt> {
    if step <= 1 || points.len() <= 2 {
        return points;
    }
    let last = points[points.len() - 1];
    let mut out: Vec<Pt> = points.into_iter().step_by(step).collect();
    if out.last() != Some(&last) {
        out.push(last);
    }
    out
}

/// Ce que voit un joueur sous brouillard : calculé une fois, puis appliqué à sa carte (et gardé en
/// cache tant que ni la carte ni ses découvertes ne changent, voir [`apply_fog_cached`]).
#[derive(Debug)]
pub struct FogPlan {
    fog: FogDto,
    places: HashSet<String>,
    roads: HashSet<String>,
    width: f64,
    height: f64,
    /// Grille fine : rivières, contours vectoriels, grilles trop grandes.
    fine: Mask,
    /// Grilles du relief et du rendu, calculées à leur taille (centre de chaque case).
    terrain: Option<Mask>,
    style: Option<Mask>,
    /// Contours des zones découvertes : tracés au premier affichage, puis repris tant que ce
    /// brouillard est en cache (audit n°3, M4).
    vector: std::sync::OnceLock<Option<crate::activity::map::vector::VectorDto>>,
}

/// Brouillard d'un joueur pour cette carte. `None` : tout est découvert, plus de brouillard.
pub fn plan_fog(dto: &MapDto, discovery: &Discovery) -> Option<FogPlan> {
    let radius = fog_radius(dto);
    let id = |v: u64| v.to_string();

    // Routes découvertes, et routes qui partent de la position.
    let mut roads: HashSet<String> = discovery.known_roads.iter().map(|&r| id(r)).collect();
    if let Some(r) = discovery.current_road {
        roads.insert(id(r));
    }
    let here = discovery.here.map(id);
    let leaving: HashSet<String> = dto.roads.iter().filter(|r| Some(&r.from) == here.as_ref() || Some(&r.to) == here.as_ref()).map(|r| r.id.clone()).collect();

    // Lieux découverts : position, trajet, extrémités des routes découvertes.
    let mut discovered: HashSet<String> = discovery.trip.iter().map(|&p| id(p)).collect();
    discovered.extend(here.clone());
    for r in dto.roads.iter().filter(|r| roads.contains(&r.id)) {
        discovered.insert(r.from.clone());
        discovered.insert(r.to.clone());
    }
    // Tous les lieux découverts : la carte entière, sans brouillard. Comptés : les lieux reliés
    // par une route que le joueur peut connaître (un lieu sans route ne s'atteint pas en voyage ;
    // ceux des seules routes secrètes inconnues ne sont pas dans la carte).
    let reachable: HashSet<&str> = dto.roads.iter().flat_map(|r| [r.from.as_str(), r.to.as_str()]).collect();
    if !reachable.is_empty() && reachable.iter().all(|p| discovered.contains(*p)) {
        return None;
    }
    // Routes aperçues : celles qui partent d'ici et celles qui relient deux lieux découverts.
    let seen: HashSet<String> = dto
        .roads
        .iter()
        .filter(|r| !roads.contains(&r.id) && (leaving.contains(&r.id) || (discovered.contains(&r.from) && discovered.contains(&r.to))))
        .map(|r| r.id.clone())
        .collect();
    // Entrevues : destinations depuis la position.
    let glimpsed: HashSet<String> = dto
        .roads
        .iter()
        .filter(|r| leaving.contains(&r.id))
        .flat_map(|r| [r.from.clone(), r.to.clone()])
        .filter(|p| !discovered.contains(p))
        .collect();

    let centers: Vec<Pt> = dto.places.iter().filter(|p| discovered.contains(&p.id)).map(|p| (p.x, p.y)).collect();
    let hidden: Vec<Pt> = dto.places.iter().filter(|p| !discovered.contains(&p.id)).map(|p| (p.x, p.y)).collect();
    let pockets = pockets(&centers, &hidden, radius);

    // Zones dégagées : autour des lieux découverts, le long des routes découvertes ou aperçues,
    // et dans les poches. Tracé d'une route : son chemin s'il est connu, sinon la ligne droite
    // entre ses extrémités (comme le client, `roadPath`) ; échantillonné s'il est trop long.
    let at: HashMap<&str, Pt> = dto.places.iter().map(|p| (p.id.as_str(), (p.x, p.y))).collect();
    let paths: Vec<(Vec<Pt>, f64)> = dto
        .roads
        .iter()
        .filter_map(|r| {
            let reach = if roads.contains(&r.id) { ROAD_REACH } else if seen.contains(&r.id) { SEEN_ROAD_REACH } else { return None };
            let inner = r.path.as_deref().unwrap_or(&[]);
            let step = inner.len().div_ceil(MAX_FOG_PATH_POINTS).max(1);
            let mut pts: Vec<Pt> = at.get(r.from.as_str()).copied().into_iter().collect();
            pts.extend(sample(inner.iter().map(|q| (q[0], q[1])).collect(), step));
            pts.extend(at.get(r.to.as_str()).copied());
            Some((pts, radius * reach))
        })
        .collect();
    let total: usize = paths.iter().map(|(p, _)| p.len().saturating_sub(1)).sum();
    let step = total.div_ceil(MAX_FOG_SEGMENTS).max(1);
    let mut shapes: Vec<Shape> = centers.iter().map(|&c| Shape::Disk(c, radius * 1.3)).collect();
    for (pts, w) in paths {
        let pts = sample(pts, step);
        shapes.extend(pts.windows(2).map(|s| Shape::Corridor(s[0], s[1], w)));
    }
    shapes.extend(pockets.iter().map(|&t| Shape::Triangle(t)));

    let (width, height) = (dto.width, dto.height);
    let (fc, fr) = fine_dims(width, height);
    let grid = |cols: u32, rows: u32| (cols <= EXACT_SIDE && rows <= EXACT_SIDE).then(|| Mask::build(&shapes, cols as usize, rows as usize, width, height));
    let terrain = dto.terrain.as_ref().and_then(|t| grid(t.cols, t.rows));
    let style = dto.style.as_ref().and_then(|s| grid(s.cols, s.rows));
    let fine = Mask::build(&shapes, fc, fr, width, height);

    let sorted = |set: &HashSet<String>| {
        let mut v: Vec<String> = set.iter().cloned().collect();
        v.sort();
        v
    };
    let roads_kept: HashSet<String> = dto.roads.iter().filter(|r| roads.contains(&r.id)).map(|r| r.id.clone()).collect();
    let fog = FogDto {
        radius,
        discovered: sorted(&discovered),
        glimpsed: sorted(&glimpsed),
        roads: sorted(&roads_kept),
        seen_roads: sorted(&seen),
        pockets: pockets.iter().map(|t| t.map(|q| [q.0, q.1])).collect(),
    };
    Some(FogPlan { fog, places: discovered.union(&glimpsed).cloned().collect(), roads: roads.union(&seen).cloned().collect(), width, height, fine, terrain, style, vector: std::sync::OnceLock::new() })
}

/// Applique un brouillard déjà calculé : ne garde que ce que le joueur peut voir.
pub fn apply_plan(mut dto: MapDto, plan: &FogPlan) -> MapDto {
    dto.places.retain(|p| plan.places.contains(&p.id));
    dto.roads.retain(|r| plan.roads.contains(&r.id));
    let (width, height) = (plan.width, plan.height);
    let near = |p: Pt| plan.fine.at(p, width, height);
    // Relief et rendu façon Azgaar : effacés hors des zones découvertes.
    let hide_cells = |cols: u32, rows: u32, values: &mut [u8], hidden: u8, mask: Option<&Mask>| {
        let (cols, rows) = (cols.max(1) as usize, rows.max(1) as usize);
        for r in 0..rows {
            for c in 0..cols {
                let seen = match mask {
                    Some(m) => m.get(c, r),
                    None => near(((c as f64 + 0.5) / cols as f64 * width, (r as f64 + 0.5) / rows as f64 * height)),
                };
                match values.get_mut(r * cols + c) {
                    Some(v) if !seen => *v = hidden,
                    _ => {}
                }
            }
        }
    };
    if let Some(t) = dto.terrain.as_mut() {
        hide_cells(t.cols, t.rows, &mut t.heights, 0, plan.terrain.as_ref());
    }
    if let Some(s) = dto.style.as_mut() {
        hide_cells(s.cols, s.rows, &mut s.surface, crate::database::universe_maps::SURFACE_HIDDEN, plan.style.as_ref());
        hide_cells(s.cols, s.rows, &mut s.states, 0, plan.style.as_ref());
        // Couleurs des seuls États encore visibles (le nombre d'États ne fuit pas non plus).
        let seen: HashSet<u8> = s.states.iter().copied().collect();
        for (i, c) in s.state_colors.iter_mut().enumerate() {
            if !seen.contains(&(i as u8)) {
                c.clear();
            }
        }
        // Contours vectoriels : seulement les cellules des zones découvertes (rien d'une cellule
        // cachée n'est envoyé ; sans cellules, aucun contour).
        s.vector = plan
            .vector
            .get_or_init(|| {
                s.vector_source.as_ref().map(|src| {
                    let pts = &src.0.points;
                    crate::activity::map::vector::vector_dto(&src.0, |c| pts.get(c).is_some_and(|&p| near(p)))
                })
            })
            .clone();
        // Rivières : seuls leurs tronçons dans les zones découvertes.
        let rivers = std::mem::take(&mut s.rivers);
        for river in rivers {
            let mut run: Vec<[f64; 2]> = vec![];
            for p in river.points.iter().copied().chain(std::iter::once([f64::NAN, f64::NAN])) {
                if p[0].is_finite() && near((p[0], p[1])) {
                    run.push(p);
                } else if !run.is_empty() {
                    if run.len() >= 2 {
                        s.rivers.push(crate::database::universe_maps::StyleRiver { points: std::mem::take(&mut run), width: river.width });
                    }
                    run.clear();
                }
            }
        }
    }
    dto.background = None;
    dto.zone = None;
    dto.fog = Some(plan.fog.clone());
    dto
}

/// Applique le brouillard à la carte d'un joueur : ne garde que ce qu'il peut voir (sans cache).
#[cfg(test)]
pub fn apply_fog(dto: MapDto, discovery: &Discovery) -> MapDto {
    match plan_fog(&dto, discovery) {
        Some(plan) => apply_plan(dto, &plan),
        None => dto,
    }
}

/// Brouillards gardés en cache (quelques centaines de Kio chacun au plus).
const CACHE_SIZE: usize = 64;

type Cached = (u64, ObjectId, Arc<Option<FogPlan>>);

fn cache() -> &'static Mutex<VecDeque<Cached>> {
    static C: OnceLock<Mutex<VecDeque<Cached>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// Empreinte de tout ce dont dépend un brouillard (carte, routes visibles, découvertes) : clé du
/// cache. Clés de hachage tirées au démarrage : une collision ne se fabrique pas.
pub fn cache_key(parts: impl Hash) -> u64 {
    static STATE: OnceLock<std::collections::hash_map::RandomState> = OnceLock::new();
    STATE.get_or_init(Default::default).hash_one(parts)
}

/// [`apply_fog`], le calcul gardé en cache sous `key` (voir [`cache_key`]) : tant que ni la carte
/// de l'univers ni les découvertes du joueur ne changent, il n'est pas refait.
pub fn apply_fog_cached(universe_id: ObjectId, key: u64, dto: MapDto, discovery: &Discovery) -> MapDto {
    let hit = cache().lock().unwrap_or_else(|p| p.into_inner()).iter().find(|(k, u, _)| *k == key && *u == universe_id).map(|(_, _, p)| p.clone());
    let plan = match hit {
        Some(p) => p,
        None => {
            let plan = Arc::new(plan_fog(&dto, discovery));
            let mut c = cache().lock().unwrap_or_else(|p| p.into_inner());
            if c.len() >= CACHE_SIZE {
                c.pop_front();
            }
            c.push_back((key, universe_id, plan.clone()));
            plan
        }
    };
    match plan.as_ref() {
        Some(plan) => apply_plan(dto, plan),
        None => dto,
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::activity::map_view::{MapPlaceDto, MapRoadDto, MapTerrainDto};
    use crate::database::universe_maps::MapSource;

    /// Ligne A(1)–B(2)–C(3)–D(4), un lieu isolé E(5) ; routes 12, 23, 34.
    fn map() -> MapDto {
        let place = |id: u64, x: f64| MapPlaceDto { id: id.to_string(), name: format!("P{id}"), x, y: 50.0, z: 0.0, burg: None };
        let road = |id: u64, a: u64, b: u64| MapRoadDto { id: id.to_string(), name: String::new(), from: a.to_string(), to: b.to_string(), distance_km: 10.0, secret: false, path: None };
        MapDto {
            source: MapSource::Azgaar,
            width: 100.0,
            height: 100.0,
            places: vec![place(1, 10.0), place(2, 30.0), place(3, 50.0), place(4, 70.0), place(5, 95.0)],
            roads: vec![road(12, 1, 2), road(23, 2, 3), road(34, 3, 4)],
            terrain: Some(MapTerrainDto { cols: 10, rows: 1, heights: vec![200; 10] }),
            zone: None,
            background: Some(crate::activity::map_view::MapBackgroundDto { url: "/api/map/background".into(), width: 100, height: 100 }),
            style: None,
            server_time: 0,
            fog: None,
        }
    }

    fn ids(v: &[String]) -> Vec<&str> {
        v.iter().map(String::as_str).collect()
    }

    #[test]
    fn a_newcomer_sees_only_where_he_is_and_the_next_places() {
        let d = Discovery { here: Some(2), ..Default::default() };
        let out = apply_fog(map(), &d);
        let fog = out.fog.clone().unwrap();
        assert_eq!(ids(&fog.discovered), vec!["2"]);
        assert_eq!(ids(&fog.glimpsed), vec!["1", "3"], "destinations from here");
        assert_eq!(out.places.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), vec!["1", "2", "3"], "D and E are never sent");
        assert_eq!(out.roads.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), vec!["12", "23"]);
        assert!(fog.roads.is_empty(), "no road travelled yet");
        assert_eq!(ids(&fog.seen_roads), vec!["12", "23"], "the roads leaving here");
        assert!(out.background.is_none(), "the Azgaar image is never sent under fog");
    }

    #[test]
    fn travelled_roads_and_their_ends_are_discovered() {
        let d = Discovery { here: Some(4), known_roads: [23, 34].into_iter().collect(), ..Default::default() };
        let out = apply_fog(map(), &d);
        let fog = out.fog.unwrap();
        assert_eq!(ids(&fog.discovered), vec!["2", "3", "4"]);
        assert_eq!(ids(&fog.roads), vec!["23", "34"]);
        assert!(!out.places.iter().any(|p| p.id == "5"));
    }

    #[test]
    fn roads_between_discovered_places_are_seen_and_cleared_a_little() {
        // A et C découverts (trajet), B nulle part : la route 12 n'est pas aperçue, 23 non plus.
        // Ici en D, venu par 34 : C et D découverts, la route 34 est empruntée.
        let mut m = map();
        m.roads.push(MapRoadDto { id: "13".into(), name: String::new(), from: "1".into(), to: "3".into(), distance_km: 10.0, secret: false, path: None });
        let d = Discovery { here: Some(4), trip: vec![1], known_roads: [34].into_iter().collect(), ..Default::default() };
        let out = apply_fog(m, &d);
        let fog = out.fog.clone().unwrap();
        assert_eq!(ids(&fog.discovered), vec!["1", "3", "4"]);
        assert_eq!(ids(&fog.seen_roads), vec!["13"], "both ends discovered");
        // Couloir de la route 13 (sans tracé : ligne droite de x = 10 à x = 50, y = 50) : le
        // relief entre A et C reste visible (rayon 12, portée des lieux 15,6, couloir 4,2).
        let h = out.terrain.unwrap().heights;
        assert_eq!(h[3], 200, "x = 35, between A and C, only covered by the road corridor");
    }

    #[test]
    fn discovering_every_place_lifts_the_fog() {
        let with_45 = || {
            let mut m = map();
            m.roads.push(MapRoadDto { id: "45".into(), name: String::new(), from: "4".into(), to: "5".into(), distance_km: 10.0, secret: false, path: None });
            m
        };
        let d = Discovery { here: Some(5), known_roads: [12, 23, 34, 45].into_iter().collect(), ..Default::default() };
        let out = apply_fog(with_45(), &d);
        assert!(out.fog.is_none(), "no fog left");
        assert_eq!((out.places.len(), out.roads.len()), (5, 4), "the whole map");
        assert_eq!(out.terrain.unwrap().heights, vec![200; 10]);
        assert!(out.background.is_some(), "even the Azgaar image");
        // Un lieu de moins : le brouillard reste.
        let d = Discovery { here: Some(4), known_roads: [12, 23, 34].into_iter().collect(), ..Default::default() };
        assert!(apply_fog(with_45(), &d).fog.is_some());
        // Sans la route 45, E est isolé (aucune route) : il n'empêche pas la levée du brouillard.
        assert!(apply_fog(map(), &d).fog.is_none());
    }

    #[test]
    fn relief_is_erased_far_from_discovered_places() {
        let d = Discovery { here: Some(1), ..Default::default() };
        let out = apply_fog(map(), &d);
        let h = out.terrain.unwrap().heights;
        // Rayon : 60 % de 20 = 12, portée 15,6 autour de A (x = 10) : cellules x = 5, 15 et 25.
        assert_eq!(h, vec![200, 200, 200, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn vector_contours_only_cover_discovered_cells() {
        use crate::activity::map_view::{MapStyleDto, VectorSourceRef};
        use crate::database::universe_maps::{PackCells, PACK_LAND};
        // Cellules 10 × 10 sur la carte de 100 × 100, biome = colonne + 1 (chaque colonne visible
        // se reconnaît), entourées d'un anneau de bordure.
        let mut pts = vec![];
        for r in 0..10 {
            for c in 0..10 {
                pts.push((c as f64 * 10.0 + 5.0 + (r % 3) as f64 * 0.2, r as f64 * 10.0 + 5.0));
            }
        }
        let biome: Vec<u8> = (0..100).map(|i| (i % 10) as u8 + 1).collect();
        for i in 0..40 {
            let a = i as f64 / 40.0 * std::f64::consts::TAU;
            pts.push((50.0 + 90.0 * a.cos(), 50.0 + 90.0 * a.sin()));
        }
        let pack = PackCells { real: 100, points: PackCells::encode_points(&pts), biome, state: vec![0; 100], water: vec![PACK_LAND; 100], relief: vec![] };
        let src = crate::activity::map::vector::source(mongodb::bson::oid::ObjectId::new(), 1, &pack).unwrap();
        let mut m = map();
        m.style = Some(MapStyleDto {
            cols: 1, rows: 1, surface: vec![4], states: vec![], biome_colors: vec![], state_colors: vec![], rivers: vec![], exact: true,
            vector: Some(crate::activity::map::vector::vector_dto(&src, |_| true)),
            vector_source: Some(VectorSourceRef(src)),
        });
        assert_eq!(m.style.as_ref().unwrap().vector.as_ref().unwrap().biomes.len(), 10, "every column without fog");
        let out = apply_fog(m, &Discovery { here: Some(1), ..Default::default() });
        let v = out.style.unwrap().vector.unwrap();
        let seen: Vec<u8> = v.biomes.iter().map(|b| b.0).collect();
        // Autour de A (x = 10) : seulement les premières colonnes, rien au-delà de la portée.
        assert!(!seen.is_empty() && seen.iter().all(|b| *b <= 3), "nothing from hidden cells: {seen:?}");
    }

    /// Audit n°3, M4 : les contours ne sont tracés qu'une fois, pour la carte entière comme pour
    /// un brouillard gardé en cache ; les affichages suivants reprennent le même résultat.
    #[test]
    fn contours_are_traced_once_then_reused() {
        use crate::activity::map_view::{MapStyleDto, VectorSourceRef};
        use crate::database::universe_maps::{PackCells, PACK_LAND};
        let mut pts = vec![];
        for r in 0..10 {
            for c in 0..10 {
                pts.push((c as f64 * 10.0 + 5.0 + (r % 3) as f64 * 0.2, r as f64 * 10.0 + 5.0));
            }
        }
        for i in 0..40 {
            let a = i as f64 / 40.0 * std::f64::consts::TAU;
            pts.push((50.0 + 90.0 * a.cos(), 50.0 + 90.0 * a.sin()));
        }
        let pack = PackCells { real: 100, points: PackCells::encode_points(&pts), biome: (0..100).map(|i| (i % 10) as u8 + 1).collect(), state: vec![0; 100], water: vec![PACK_LAND; 100], relief: vec![] };
        let src = crate::activity::map::vector::source(mongodb::bson::oid::ObjectId::new(), 1, &pack).unwrap();
        assert_eq!(src.full_dto(), crate::activity::map::vector::vector_dto(&src, |_| true), "same contours as a fresh trace");
        let with_style = || {
            let mut m = map();
            m.style = Some(MapStyleDto { cols: 1, rows: 1, surface: vec![4], states: vec![], biome_colors: vec![], state_colors: vec![], rivers: vec![], exact: true, vector: Some(src.full_dto()), vector_source: Some(VectorSourceRef(src.clone())) });
            m
        };
        let d = Discovery { here: Some(1), ..Default::default() };
        let plan = plan_fog(&with_style(), &d).unwrap();
        assert!(plan.vector.get().is_none());
        let first = apply_plan(with_style(), &plan).style.unwrap().vector;
        assert!(plan.vector.get().is_some(), "traced on the first display");
        assert_eq!(apply_plan(with_style(), &plan).style.unwrap().vector, first, "reused afterwards");
    }

    #[test]
    fn the_azgaar_style_is_erased_and_rivers_cut_far_from_discovered_places() {
        use crate::activity::map_view::MapStyleDto;
        use crate::database::universe_maps::{StyleRiver, SURFACE_HIDDEN};
        let mut m = map();
        m.style = Some(MapStyleDto {
            cols: 10, rows: 1, surface: vec![4; 10], states: vec![1, 1, 1, 1, 1, 2, 2, 2, 2, 2],
            biome_colors: vec![], state_colors: vec![String::new(), "#ff0000".into(), "#00ff00".into()],
            rivers: vec![StyleRiver { points: vec![[5.0, 50.0], [15.0, 50.0], [60.0, 50.0], [85.0, 50.0], [95.0, 50.0]], width: [0.3, 1.0] }],
            exact: true,
            vector: None,
            vector_source: None,
        });
        let out = apply_fog(m, &Discovery { here: Some(1), ..Default::default() });
        let s = out.style.unwrap();
        let h = SURFACE_HIDDEN;
        assert_eq!(s.surface, vec![4, 4, 4, h, h, h, h, h, h, h], "same cells as the relief");
        assert_eq!(s.states, vec![1, 1, 1, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(s.state_colors, vec!["", "#ff0000", ""], "the eastern state is not revealed");
        assert_eq!(s.rivers, vec![StyleRiver { points: vec![[5.0, 50.0], [15.0, 50.0]], width: [0.3, 1.0] }], "only the discovered stretch");
    }

    #[test]
    fn a_trip_in_progress_reveals_both_ends() {
        let d = Discovery { here: None, trip: vec![2, 3], current_road: Some(23), ..Default::default() };
        let out = apply_fog(map(), &d);
        let fog = out.fog.unwrap();
        assert_eq!(ids(&fog.discovered), vec!["2", "3"]);
        assert_eq!(ids(&fog.roads), vec!["23"]);
    }

    #[test]
    fn the_fog_is_lifted_only_in_admin_mode_for_those_allowed() {
        use AccessLevel::*;
        for access in [Player, Moderator, Admin] {
            assert!(fog_applies(true, access, false), "{access:?} outside admin mode sees the fog");
            assert!(!fog_applies(false, access, true) && !fog_applies(false, access, false), "no fog when disabled");
        }
        assert!(fog_applies(true, Player, true), "a player cannot lift the fog by asking");
        assert!(!fog_applies(true, Moderator, true));
        assert!(!fog_applies(true, Admin, true));
    }

    #[test]
    fn fog_caught_between_close_discovered_places_is_lifted() {
        // Un « U » : 1 (0,0), 2 (0,10), 3 (10,10), 4 (10,0), rayon 6 → côtés ≤ 15 (diagonale 14,1).
        let u = [(0.0, 0.0), (0.0, 10.0), (10.0, 10.0), (10.0, 0.0)];
        let t = pockets(&u, &[], 6.0);
        assert!(!t.is_empty());
        assert!(t.iter().any(|t| inside_triangle((5.0, 5.0), t)), "the middle of the U is cleared");
        // Trop écartés (côtés > 2,5 rayons) : rien.
        assert!(pockets(&u, &[], 3.0).is_empty());
        // Un lieu non découvert au milieu garde sa brume.
        assert!(pockets(&u, &[(5.0, 5.0)], 6.0).iter().all(|t| !inside_triangle((5.0, 5.0), t)));
    }

    #[test]
    fn pockets_are_sent_to_the_client() {
        // Triangle 1 (10,50), 2 (30,50), 6 (20,40) découvert ; rayon 12 (médiane des routes 20 × 0,6).
        let mut m = map();
        m.places.push(MapPlaceDto { id: "6".into(), name: "P6".into(), x: 20.0, y: 40.0, z: 0.0, burg: None });
        m.roads.push(MapRoadDto { id: "16".into(), name: String::new(), from: "1".into(), to: "6".into(), distance_km: 10.0, secret: false, path: None });
        m.roads.push(MapRoadDto { id: "26".into(), name: String::new(), from: "2".into(), to: "6".into(), distance_km: 10.0, secret: false, path: None });
        let d = Discovery { here: Some(2), known_roads: [12, 16].into_iter().collect(), ..Default::default() };
        let fog = apply_fog(m, &d).fog.unwrap();
        assert_eq!(fog.pockets.len(), 1);
    }

    /// Ancien calcul (une case contre chaque forme), gardé ici comme référence.
    fn near_brute(p: Pt, centers: &[Pt], reach: f64, segments: &[(Pt, Pt, f64)], pockets: &[[Pt; 3]]) -> bool {
        let dist_to_segment = |p: Pt, a: Pt, b: Pt| {
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let len2 = dx * dx + dy * dy;
            let t = if len2 == 0.0 { 0.0 } else { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0) };
            ((p.0 - a.0 - t * dx).powi(2) + (p.1 - a.1 - t * dy).powi(2)).sqrt()
        };
        centers.iter().any(|&q| ((p.0 - q.0).powi(2) + (p.1 - q.1).powi(2)).sqrt() <= reach)
            || segments.iter().any(|&(a, b, w)| dist_to_segment(p, a, b) <= w)
            || pockets.iter().any(|t| inside_triangle(p, t))
    }

    /// Témoin : la grille calculée forme par forme donne exactement les cases de l'ancien calcul
    /// (disques, couloirs obliques et dégénérés, triangles, formes hors de la carte).
    #[test]
    fn the_mask_matches_the_cell_by_cell_computation() {
        let centers = [(10.0, 50.0), (63.3, 12.1), (-5.0, 95.0)];
        let segments = [((10.0, 50.0), (40.0, 80.0), 4.2), ((40.0, 80.0), (97.0, 3.0), 2.5), ((55.0, 55.0), (55.0, 55.0), 3.0), ((0.0, 20.0), (100.0, 20.0), 1.0)];
        let pockets = [[(20.0, 10.0), (35.0, 30.0), (5.0, 33.0)]];
        let reach = 7.7;
        let mut shapes: Vec<Shape> = centers.iter().map(|&c| Shape::Disk(c, reach)).collect();
        shapes.extend(segments.iter().map(|&(a, b, w)| Shape::Corridor(a, b, w)));
        shapes.extend(pockets.iter().map(|&t| Shape::Triangle(t)));
        for (cols, rows, w, h) in [(37, 23, 100.0, 100.0), (100, 100, 100.0, 100.0), (64, 5, 120.0, 90.0)] {
            let mask = Mask::build(&shapes, cols, rows, w, h);
            let mut lit = 0;
            for r in 0..rows {
                for c in 0..cols {
                    let p = ((c as f64 + 0.5) / cols as f64 * w, (r as f64 + 0.5) / rows as f64 * h);
                    assert_eq!(mask.get(c, r), near_brute(p, &centers, reach, &segments, &pockets), "cell {c},{r} of {cols}x{rows}");
                    lit += usize::from(mask.get(c, r));
                }
            }
            assert!(lit > 0 && lit < cols * rows);
        }
    }

    /// Une carte comme celle d'un import piégé : relief 384 × 384, rendu 480 × 480, une route au
    /// tracé de `n` points qui part de la position du joueur.
    fn trapped(n: usize) -> MapDto {
        use crate::activity::map_view::MapStyleDto;
        let snake: Vec<[f64; 2]> = (0..n).map(|i| {
            let (r, c) = (i / 500, i % 500);
            [100.0 + if r % 2 == 0 { c } else { 499 - c } as f64 * 0.1, 100.0 + (r % 800) as f64 * 0.1]
        }).collect();
        let place = |id: u64, x: f64, y: f64| MapPlaceDto { id: id.to_string(), name: format!("P{id}"), x, y, z: 0.0, burg: None };
        let road = |id: u64, a: u64, b: u64, path: Option<Vec<[f64; 2]>>| MapRoadDto { id: id.to_string(), name: String::new(), from: a.to_string(), to: b.to_string(), distance_km: 10.0, secret: false, path };
        MapDto {
            source: MapSource::Azgaar,
            width: 1000.0,
            height: 1000.0,
            places: vec![place(1, 100.0, 100.0), place(2, 150.0, 180.0), place(3, 300.0, 300.0)],
            roads: vec![road(12, 1, 2, Some(snake)), road(23, 2, 3, None)],
            terrain: Some(MapTerrainDto { cols: 384, rows: 384, heights: vec![90; 384 * 384] }),
            zone: None,
            background: None,
            style: Some(MapStyleDto { cols: 480, rows: 480, surface: vec![4; 480 * 480], states: vec![], biome_colors: vec![], state_colors: vec![], rivers: vec![], exact: false, vector: None, vector_source: None }),
            server_time: 0,
            fog: None,
        }
    }

    /// Audit n°3, M1 : un tracé de 200 000 points (enregistrable avant le plafond) ne coûte plus
    /// des minutes à chaque `GET /map`. Témoin : un tracé de 10 points, même résultat de forme.
    #[test]
    fn a_huge_road_path_costs_no_more_than_a_short_one() {
        let d = Discovery { here: Some(1), ..Default::default() };
        let t = std::time::Instant::now();
        let short = apply_fog(trapped(10), &d);
        let witness = t.elapsed();
        let t = std::time::Instant::now();
        let long = apply_fog(trapped(200_000), &d);
        let trap = t.elapsed();
        assert!(short.fog.is_some() && long.fog.is_some());
        let visible = |m: &MapDto| m.terrain.as_ref().unwrap().heights.iter().filter(|h| **h > 0).count();
        assert!(visible(&short) > 0 && visible(&long) >= visible(&short), "the long path clears its corridor");
        // Avant : plus de 90 s. En mode test (non optimisé), large marge.
        assert!(trap < std::time::Duration::from_secs(5), "trap {trap:?}, witness {witness:?}");
    }

    /// Audit n°3, M4 : des lieux groupés et découverts (poches) restent bornés.
    #[test]
    fn many_grouped_discovered_places_cost_little() {
        let mut m = map();
        m.places.clear();
        m.roads.clear();
        let n = 400u64;
        for i in 0..n {
            m.places.push(MapPlaceDto { id: (i + 1).to_string(), name: String::new(), x: 10.0 + (i % 20) as f64 * 0.2, y: 10.0 + (i / 20) as f64 * 0.2, z: 0.0, burg: None });
            m.roads.push(MapRoadDto { id: (1000 + i).to_string(), name: String::new(), from: (i + 1).to_string(), to: "9999".into(), distance_km: 1.0, secret: false, path: None });
        }
        m.places.push(MapPlaceDto { id: "9999".into(), name: String::new(), x: 95.0, y: 95.0, z: 0.0, burg: None });
        let d = Discovery { here: Some(1), trip: (1..=n).collect(), ..Default::default() };
        let t = std::time::Instant::now();
        let out = apply_fog(m, &d);
        let fog = out.fog.unwrap();
        assert!(!fog.pockets.is_empty() && fog.pockets.len() <= MAX_POCKETS);
        assert!(t.elapsed() < std::time::Duration::from_secs(5), "{:?}", t.elapsed());
    }

    #[test]
    fn the_fog_cache_gives_the_same_map() {
        let d = Discovery { here: Some(2), ..Default::default() };
        let u = mongodb::bson::oid::ObjectId::new();
        let key = cache_key(("test", 1u8));
        let first = apply_fog_cached(u, key, map(), &d);
        let second = apply_fog_cached(u, key, map(), &d);
        assert_eq!(first.fog, second.fog);
        assert_eq!(first.terrain.unwrap().heights, apply_fog(map(), &d).terrain.unwrap().heights);
    }

    #[test]
    fn the_radius_follows_the_road_lengths() {
        assert!((fog_radius(&map()) - 12.0).abs() < 1e-9);
        let mut m = map();
        m.roads.clear();
        assert!((fog_radius(&m) - 5.0).abs() < 1e-9);
    }
}
