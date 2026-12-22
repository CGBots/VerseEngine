//! Répartition des lieux d'une carte entre plusieurs serveurs Discord
//! (`docs/activity/PARTITION_SPEC.md`, qui remplace `IMPORT_SPEC.md` § 7.4).
//!
//! Contraintes par serveur : au plus `max_places` lieux (60, Q9), et un budget de salons et de
//! rôles (limites de Discord : 500 salons, 250 rôles).
//!
//! Objectifs, dans l'ordre : **aucun morceau évitable** (chaque partie d'un continent posée sur un
//! serveur est reliée par ses routes ; plusieurs continents peuvent partager un serveur) ; peu de
//! routes coupées, de préférence aux frontières naturelles (routes longues ou maritimes) ; des
//! régions compactes ; le moins de serveurs possible, remplis à 90 % pour garder de la marge.
//!
//! Algorithme (déterministe, sans aléa) :
//! 1. composantes du réseau de routes : une composante qui tient dans la place libre d'un serveur
//!    n'est jamais coupée ; une composante qui contient des lieux fixés grandit à partir de ceux-ci ;
//! 2. rangement, de la plus grande à la plus petite : chacune va où elle laisse le moins de place
//!    perdue (une petite île : au serveur le plus proche) ; une composante trop grande est découpée
//!    à la taille de la place libre, par croissance de région depuis son lieu le plus excentré (un
//!    lieu rejoint la région quand il est le plus proche par la route), et le reste est rangé à son
//!    tour ;
//! 3. raffinement : un lieu de bordure change de serveur si cela réduit le coût des routes coupées
//!    (ou rend la région plus compacte) **sans couper son ancienne région en deux**.
//!
//! Les lieux déjà rattachés à un serveur (ré-import, lieux existants) y sont **fixés**.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BinaryHeap};

/// Limites de Discord pour un serveur.
pub const DISCORD_MAX_CHANNELS: u32 = 500;
pub const DISCORD_MAX_ROLES: u32 = 250;
/// Salons par catégorie (les routes sont rangées dans des catégories de 50 au plus).
pub const DISCORD_MAX_CHANNELS_PER_CATEGORY: u32 = 50;
/// Lieux par serveur (Q9).
pub const DEFAULT_MAX_PLACES_PER_SERVER: usize = 60;
/// Une région peut descendre à 85 % de sa taille cible pendant le raffinement.
const MIN_SHARE: f64 = 0.85;
/// Une route maritime coûte deux fois moins à couper qu'une route terrestre (Q3).
const SEA_CUT_FACTOR: f64 = 0.5;

/// Lieux par serveur en pratique : 90 % de la limite (Q1), pour pouvoir en ajouter plus tard.
/// Sous 10 lieux (tests), la limite entière.
pub fn useful_places(max_places: usize) -> usize {
    if max_places >= 10 { max_places * 9 / 10 } else { max_places.max(1) }
}

/// Ce qu'un serveur contient déjà ou contiendra en plus des lieux et routes répartis ici.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ServerLoad {
    pub channels: u32,
    pub roles: u32,
}

/// Lieu à répartir.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub x: f64,
    pub y: f64,
    /// Serveur imposé (index dans `servers`).
    pub pinned: Option<usize>,
    /// Lieu déjà créé : compte dans la limite de lieux, pas dans le budget de salons et de rôles
    /// (déjà inclus dans la charge du serveur).
    pub existing: bool,
}

/// Route entre deux lieux (index dans `nodes`), avec sa longueur.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Edge {
    pub a: usize,
    pub b: usize,
    pub length: f64,
    /// Route déjà créée : son salon reste sur ce serveur, et compte déjà dans sa charge.
    pub existing_host: Option<usize>,
    /// Route maritime : frontière naturelle, moins coûteuse à couper.
    pub sea: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PartitionInput {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    /// Serveurs connus (choisis par l'admin), avec leur charge actuelle (installation,
    /// lieux qui ne font pas partie de la carte…). Des serveurs vides sont ajoutés si besoin.
    pub servers: Vec<ServerLoad>,
    /// Charge d'un serveur ajouté (son installation).
    pub new_server_load: ServerLoad,
    pub max_places: usize,
}

/// Budget d'un serveur après répartition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct ServerBudget {
    /// Lieux **à créer** sur ce serveur.
    pub places: u32,
    pub roads_hosted: u32,
    pub road_categories: u32,
    pub channels: u32,
    pub roles: u32,
}

impl ServerBudget {
    pub fn fits(&self, max_places: usize) -> bool {
        self.places as usize <= max_places && self.channels <= DISCORD_MAX_CHANNELS && self.roles <= DISCORD_MAX_ROLES
    }
}

/// Cohérence d'un serveur, montrée dans l'aperçu.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct ServerShape {
    /// Lieux du serveur (existants compris).
    pub places: u32,
    /// Morceaux : groupes de lieux reliés par des routes du serveur.
    pub pieces: u32,
    /// Morceaux en trop : ceux qu'une route existante aurait permis de relier (hors îles et
    /// lieux sans route). Un avertissement les signale.
    pub extra_pieces: u32,
    /// Routes vers d'autres serveurs.
    pub cut_roads: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Partition {
    /// Serveur de chaque lieu.
    pub server_of: Vec<usize>,
    /// Serveur qui héberge le salon de chaque route.
    pub host_of: Vec<usize>,
    pub budgets: Vec<ServerBudget>,
    pub shapes: Vec<ServerShape>,
    /// Routes entre deux serveurs.
    pub cut: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PartitionError {
    /// Un lieu fixé désigne un serveur inconnu.
    BadPin,
    /// Les lieux fixés dépassent à eux seuls la capacité d'un serveur.
    PinnedOverflow(usize),
    /// Aucune répartition trouvée (ne devrait pas arriver : on ajoute des serveurs).
    NoSolution,
}

/// Nombre de catégories de routes pour `roads` salons.
pub fn road_categories(roads: u32) -> u32 {
    roads.div_ceil(DISCORD_MAX_CHANNELS_PER_CATEGORY)
}

/// Budget d'un serveur : un lieu = 1 rôle + 1 catégorie + 1 salon ; une route = 1 salon, dans des
/// catégories de 50.
pub fn budget(load: ServerLoad, places: u32, roads_hosted: u32) -> ServerBudget {
    let cats = road_categories(roads_hosted);
    ServerBudget {
        places,
        roads_hosted,
        road_categories: cats,
        channels: load.channels + 2 * places + roads_hosted + cats,
        roles: load.roles + places,
    }
}

// ---------------------------------------------------------------------------
// Graphe
// ---------------------------------------------------------------------------

const UNSET: usize = usize::MAX;
/// Étiquettes des régions sans serveur fixé, pendant la croissance (au-delà des index de serveur).
const NEW_LABEL: usize = usize::MAX / 2;

#[derive(Copy, Clone, PartialEq)]
struct Item(f64, usize, usize); // (distance, nœud, étiquette)
impl Eq for Item {}
impl Ord for Item {
    fn cmp(&self, o: &Self) -> Ordering {
        o.0.partial_cmp(&self.0).unwrap_or(Ordering::Equal).then_with(|| o.1.cmp(&self.1)).then_with(|| o.2.cmp(&self.2))
    }
}
impl PartialOrd for Item {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

fn d2(a: &Node, b: &Node) -> f64 {
    (a.x - b.x).powi(2) + (a.y - b.y).powi(2)
}

struct Graph {
    /// (voisin, longueur, coût de la coupure), triés par longueur puis index.
    adj: Vec<Vec<(usize, f64, f64)>>,
    /// Composantes du réseau, chacune triée, dans l'ordre de leur plus petit index.
    comps: Vec<Vec<usize>>,
    comp_of: Vec<usize>,
}

impl Graph {
    fn new(input: &PartitionInput) -> Self {
        let n = input.nodes.len();
        let valid = |e: &&Edge| e.a != e.b && e.a < n && e.b < n;
        let mut lengths: Vec<f64> = input.edges.iter().filter(valid).map(|e| e.length).filter(|l| l.is_finite() && *l > 0.0).collect();
        lengths.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
        let median = lengths.get(lengths.len() / 2).copied().filter(|m| *m > 0.0).unwrap_or(1.0);
        let mut adj = vec![vec![]; n];
        for e in input.edges.iter().filter(valid) {
            let len = if e.length.is_finite() { e.length.max(0.0) } else { 0.0 };
            let cost = 1.0 / (1.0 + len / median) * if e.sea { SEA_CUT_FACTOR } else { 1.0 };
            adj[e.a].push((e.b, len, cost));
            adj[e.b].push((e.a, len, cost));
        }
        for a in &mut adj {
            a.sort_by(|x, y| x.1.partial_cmp(&y.1).unwrap_or(Ordering::Equal).then(x.0.cmp(&y.0)));
        }
        let mut comp_of = vec![UNSET; n];
        let mut comps = vec![];
        for start in 0..n {
            if comp_of[start] != UNSET {
                continue;
            }
            let id = comps.len();
            let mut members = vec![start];
            comp_of[start] = id;
            let mut i = 0;
            while i < members.len() {
                let u = members[i];
                i += 1;
                for &(v, _, _) in &adj[u] {
                    if comp_of[v] == UNSET {
                        comp_of[v] = id;
                        members.push(v);
                    }
                }
            }
            members.sort_unstable();
            comps.push(members);
        }
        Graph { adj, comps, comp_of }
    }

    /// Ordre de Dijkstra depuis `sources`, limité à `mask` : (nœud, distance), du plus proche au
    /// plus loin.
    fn order(&self, mask: &[bool], sources: &[usize]) -> Vec<(usize, f64)> {
        let mut dist = vec![f64::INFINITY; mask.len()];
        let mut heap = BinaryHeap::new();
        for &s in sources {
            dist[s] = 0.0;
            heap.push(Item(0.0, s, 0));
        }
        let mut out = vec![];
        let mut done = vec![false; mask.len()];
        while let Some(Item(d, u, _)) = heap.pop() {
            if done[u] {
                continue;
            }
            done[u] = true;
            out.push((u, d));
            for &(v, len, _) in &self.adj[u] {
                if mask[v] && !done[v] && d + len < dist[v] {
                    dist[v] = d + len;
                    heap.push(Item(d + len, v, 0));
                }
            }
        }
        out
    }

    /// Morceau de `u` : lieux de même étiquette reliés à `u`, sans passer par `skip`.
    fn piece(&self, labels: &[usize], u: usize, skip: usize) -> Vec<usize> {
        let label = labels[u];
        let mut seen = vec![u];
        let mut mark = BTreeMap::from([(u, ())]);
        let mut i = 0;
        while i < seen.len() {
            let x = seen[i];
            i += 1;
            for &(v, _, _) in &self.adj[x] {
                if v != skip && labels[v] == label && !mark.contains_key(&v) {
                    mark.insert(v, ());
                    seen.push(v);
                }
            }
        }
        seen
    }

    /// Retirer `u` de sa région la laisse-t-il d'un seul tenant (pour le morceau de `u`) ?
    fn stays_connected_without(&self, labels: &[usize], u: usize) -> bool {
        let whole = self.piece(labels, u, UNSET);
        if whole.len() <= 2 {
            return true;
        }
        let Some(&start) = whole.iter().find(|&&v| v != u) else { return true };
        self.piece(labels, start, u).len() == whole.len() - 1
    }
}

fn mask_of(n: usize, scope: &[usize]) -> Vec<bool> {
    let mut m = vec![false; n];
    for &i in scope {
        m[i] = true;
    }
    m
}

/// Raffinement des frontières entre les régions de `scope` : voir le module (étape 3).
#[allow(clippy::too_many_arguments)]
fn refine(
    g: &Graph,
    nodes: &[Node],
    scope: &[usize],
    labels: &mut [usize],
    fixed: &dyn Fn(usize) -> bool,
    sizes: &mut BTreeMap<usize, usize>,
    lo: &dyn Fn(usize) -> usize,
    hi: &dyn Fn(usize) -> usize,
    ideal: &dyn Fn(usize) -> f64,
) {
    for _pass in 0..50 {
        if crate::activity::heavy::over_budget() {
            return;
        }
        let mut centroid: BTreeMap<usize, (f64, f64, f64)> = BTreeMap::new();
        for &u in scope {
            let c = centroid.entry(labels[u]).or_insert((0.0, 0.0, 0.0));
            *c = (c.0 + nodes[u].x, c.1 + nodes[u].y, c.2 + 1.0);
        }
        let dist_to = |u: usize, l: usize| {
            centroid.get(&l).map_or(f64::INFINITY, |c| (nodes[u].x - c.0 / c.2).powi(2) + (nodes[u].y - c.1 / c.2).powi(2))
        };
        let mut moved = false;
        for &u in scope {
            if fixed(u) {
                continue;
            }
            let from = labels[u];
            if sizes.get(&from).copied().unwrap_or(0) <= lo(from) {
                continue;
            }
            let mut links: BTreeMap<usize, f64> = BTreeMap::new();
            for &(v, _, cost) in &g.adj[u] {
                if labels[v] != UNSET {
                    *links.entry(labels[v]).or_default() += cost;
                }
            }
            let own = links.get(&from).copied().unwrap_or(0.0);
            let mut best: Option<(usize, f64)> = None;
            for (&to, &w) in &links {
                if to == from || sizes.get(&to).copied().unwrap_or(0) >= hi(to) {
                    continue;
                }
                let gain = w - own;
                // À coût égal, un lieu rejoint la région dont il est nettement plus proche, si
                // cela n'aggrave pas l'équilibre entre les deux régions.
                let fill = |l: usize, extra: f64| (sizes.get(&l).copied().unwrap_or(0) as f64 + extra) / ideal(l).max(1.0);
                let compact = gain.abs() <= 1e-9 && dist_to(u, to) < 0.81 * dist_to(u, from) && fill(from, 0.0) > fill(to, 1.0);
                if (gain > 1e-9 || compact) && best.is_none_or(|(_, b)| gain > b + 1e-12) {
                    best = Some((to, gain));
                }
            }
            if let Some((to, _)) = best {
                if g.stays_connected_without(labels, u) {
                    labels[u] = to;
                    *sizes.entry(from).or_default() -= 1;
                    *sizes.entry(to).or_default() += 1;
                    moved = true;
                }
            }
        }
        if !moved {
            break;
        }
    }
}

/// Une région découpée doit atteindre au moins 75 % de la place libre visée.
const CARVE_SHARE: f64 = 0.75;

/// Détache de la composante `scope` (d'un seul tenant) une région d'un seul tenant de `lo` à `hi`
/// lieux, en coupant les routes les moins coûteuses, puis la plus proche de `target`. Le reste
/// reste lui aussi d'un seul tenant. Renvoie `(région, reste)`.
///
/// Deux familles de régions candidates :
/// - croissance depuis le lieu le plus excentré, toujours vers le lieu le plus proche par la route
///   (la coupure tombe là où le réseau est étroit : isthme, détroit, col, route maritime) ; les
///   bouts du reste détachés du plus grand rejoignent la région ;
/// - branches de l'arbre des plus courts chemins issu du lieu opposé : une branche est d'un seul
///   tenant et le reste aussi, même sur un réseau en étoile où la croissance détache des bouts.
///
/// Avec `sources`, la région grandit depuis ces lieux (ceux qui touchent la partie du continent
/// déjà sur le serveur), pour rester reliée à elle ; seule la première famille s'applique.
///
/// `largest` : repli quand aucune région n'atteint `lo` ; on prend alors la plus grande, puis la
/// moins coûteuse à couper.
fn carve(g: &Graph, scope: &[usize], sources: &[usize], lo: usize, hi: usize, target: usize, largest: bool) -> Option<(Vec<usize>, Vec<usize>)> {
    let n = g.adj.len();
    let lo = lo.max(1);
    if scope.len() < 2 || lo > hi || hi >= scope.len() {
        return None;
    }
    let mask = mask_of(n, scope);
    let start = g.order(&mask, &[scope[0]]).last().map_or(scope[0], |x| x.0);
    let mut inside = vec![false; n];
    // Coût des routes entre la région et le reste.
    let cut_of = |region: &[usize], inside: &[bool]| -> i64 {
        let c: f64 = region.iter().flat_map(|&u| g.adj[u].iter()).filter(|&&(v, _, _)| mask[v] && !inside[v]).map(|&(_, _, c)| c).sum();
        (c * 1e9).round() as i64
    };
    let mut best: Option<((i64, usize, usize), Vec<usize>)> = None;
    let mut consider = |region: Vec<usize>, inside: &mut Vec<bool>| {
        if !(lo..=hi).contains(&region.len()) {
            return;
        }
        for &u in &region {
            inside[u] = true;
        }
        let cut = cut_of(&region, inside);
        let key = if largest { ((hi - region.len()) as i64, cut as usize, 0) } else { (cut, region.len().abs_diff(target), hi - region.len()) };
        for &u in &region {
            inside[u] = false;
        }
        if best.as_ref().is_none_or(|(k, _)| key < *k) {
            best = Some((key, region));
        }
    };

    // 1. Croissance depuis le lieu le plus excentré (ou depuis `sources`).
    let order = if sources.is_empty() { g.order(&mask, &[start]) } else { g.order(&mask, sources) };
    for m in lo..=hi {
        // Budget de l'import dépassé (audit n°3, M2) : abandon, le résultat sera jeté.
        if crate::activity::heavy::over_budget() {
            return None;
        }
        let mut labels = vec![UNSET; n];
        for &u in scope {
            labels[u] = 1;
        }
        for &(u, _) in order.iter().take(m) {
            labels[u] = 0;
        }
        let mut seen = vec![false; n];
        let mut pieces: Vec<Vec<usize>> = vec![];
        for &u in scope {
            if labels[u] == 1 && !seen[u] {
                let p = g.piece(&labels, u, UNSET);
                for &v in &p {
                    seen[v] = true;
                }
                pieces.push(p);
            }
        }
        let Some(keep) = (0..pieces.len()).max_by(|&a, &b| pieces[a].len().cmp(&pieces[b].len()).then(b.cmp(&a))) else { continue };
        for (i, p) in pieces.iter().enumerate() {
            if i != keep {
                for &v in p {
                    labels[v] = 0;
                }
            }
        }
        consider(scope.iter().copied().filter(|&u| labels[u] == 0).collect(), &mut inside);
    }

    // 2. Branches de l'arbre des plus courts chemins issu du lieu le plus loin de `start`.
    if sources.is_empty() {
        let root = g.order(&mask, &[start]).last().map_or(start, |x| x.0);
        let mut dist = vec![f64::INFINITY; n];
        let mut parent = vec![UNSET; n];
        let mut done = vec![false; n];
        let mut tree_order = vec![];
        let mut heap = BinaryHeap::new();
        dist[root] = 0.0;
        heap.push(Item(0.0, root, 0));
        while let Some(Item(d, u, _)) = heap.pop() {
            if done[u] {
                continue;
            }
            done[u] = true;
            tree_order.push(u);
            for &(v, len, _) in &g.adj[u] {
                if mask[v] && !done[v] && d + len < dist[v] {
                    dist[v] = d + len;
                    parent[v] = u;
                    heap.push(Item(d + len, v, 0));
                }
            }
        }
        let mut size = vec![1usize; n];
        let mut children: Vec<Vec<usize>> = vec![vec![]; n];
        for &u in tree_order.iter().rev() {
            if parent[u] != UNSET {
                size[parent[u]] += size[u];
                children[parent[u]].push(u);
            }
        }
        for &v in &tree_order {
            if v != root && (lo..=hi).contains(&size[v]) {
                let mut branch = vec![v];
                let mut i = 0;
                while i < branch.len() {
                    let u = branch[i];
                    i += 1;
                    branch.extend(children[u].iter().copied());
                }
                branch.sort_unstable();
                consider(branch, &mut inside);
            }
        }
    }

    let (_, region) = best?;
    let in_region = mask_of(n, &region);
    let rest = scope.iter().copied().filter(|&u| !in_region[u]).collect();
    Some((region, rest))
}

/// Région d'une composante, avec son serveur s'il est imposé par des lieux fixés.
struct Group {
    server: Option<usize>,
    nodes: Vec<usize>,
}

/// Composante qui contient des lieux fixés : les régions grandissent depuis ces lieux, plus
/// `extra` régions nouvelles semées loin d'eux.
fn grow_pinned(g: &Graph, input: &PartitionInput, scope: &[usize], extra: usize, region_cap: usize, caps: &[usize]) -> Option<Vec<Group>> {
    let n = input.nodes.len();
    let mask = mask_of(n, scope);
    let mut labels = vec![UNSET; n];
    let mut sizes: BTreeMap<usize, usize> = BTreeMap::new();
    for &u in scope {
        if let Some(p) = input.nodes[u].pinned {
            labels[u] = p;
            *sizes.entry(p).or_default() += 1;
        }
    }
    for j in 0..extra {
        let seeds: Vec<usize> = scope.iter().copied().filter(|&u| labels[u] != UNSET).collect();
        let far = g.order(&mask, &seeds).into_iter().rev().find(|&(u, _)| labels[u] == UNSET)?.0;
        labels[far] = NEW_LABEL + j;
        sizes.insert(NEW_LABEL + j, 1);
    }
    let regions = sizes.len().max(1);
    let target = scope.len().div_ceil(regions);
    let hard = |l: usize| if l >= NEW_LABEL { region_cap } else { caps[l] };
    // Croissance en deux temps : jusqu'à la taille cible, puis jusqu'à la limite pour les restes.
    for pass in 0..2 {
        let limit = |l: usize| if pass == 0 { target.max(sizes_at(&sizes, l)).min(hard(l)) } else { hard(l) };
        let limits: BTreeMap<usize, usize> = sizes.keys().map(|&l| (l, limit(l))).collect();
        let mut heap = BinaryHeap::new();
        for &u in scope {
            if labels[u] != UNSET {
                heap.push(Item(0.0, u, labels[u]));
            }
        }
        let mut done = vec![false; n];
        while let Some(Item(d, u, l)) = heap.pop() {
            if done[u] {
                continue;
            }
            if labels[u] == UNSET {
                if sizes[&l] >= limits[&l] {
                    continue;
                }
                labels[u] = l;
                *sizes.get_mut(&l)? += 1;
            } else if labels[u] != l {
                continue;
            }
            done[u] = true;
            for &(v, len, _) in &g.adj[u] {
                if mask[v] && labels[v] == UNSET {
                    heap.push(Item(d + len, v, l));
                }
            }
        }
    }
    if scope.iter().any(|&u| labels[u] == UNSET) {
        return None;
    }
    let lo = |_l: usize| (target as f64 * MIN_SHARE).floor() as usize;
    refine(g, &input.nodes, scope, &mut labels, &|u| input.nodes[u].pinned.is_some(), &mut sizes, &lo, &hard, &|_| target as f64);
    Some(
        sizes
            .keys()
            .map(|&l| Group { server: (l < NEW_LABEL).then_some(l), nodes: scope.iter().copied().filter(|&u| labels[u] == l).collect() })
            .filter(|gr| !gr.nodes.is_empty())
            .collect(),
    )
}

fn sizes_at(sizes: &BTreeMap<usize, usize>, l: usize) -> usize {
    sizes.get(&l).copied().unwrap_or(0)
}

/// Répartition pour une taille de région et des capacités de serveurs données.
///
/// On remplit le **moins de serveurs possible**. Plusieurs régions (de continents différents)
/// peuvent partager un serveur : seule compte que chacune soit d'un seul tenant. Une composante
/// trop grande pour la place libre est découpée à la taille de cette place.
fn assign(input: &PartitionInput, g: &Graph, region_cap: usize, caps: &[usize]) -> Option<Vec<usize>> {
    // Plusieurs façons de partager la marge entre les découpes (voir `pack`) : on garde celle
    // qui utilise le moins de serveurs, puis qui coupe le moins de routes.
    let cut = |server_of: &[usize]| input.edges.iter().filter(|e| e.a < server_of.len() && e.b < server_of.len() && server_of[e.a] != server_of[e.b]).count();
    let servers = |server_of: &[usize]| server_of.iter().copied().max().map_or(0, |m| m + 1);
    [1, 2, 4, 0].into_iter().filter_map(|share| pack(input, g, region_cap, caps, share)).min_by_key(|so| (servers(so), cut(so)))
}

/// Rangement avec une marge de place perdue partagée entre les serveurs encore à remplir :
/// `share / serveurs à remplir` de la marge par découpe (`0` : toute la marge à chaque découpe).
fn pack(input: &PartitionInput, g: &Graph, region_cap: usize, caps: &[usize], share: usize) -> Option<Vec<usize>> {
    let n = input.nodes.len();
    let known = caps.len();
    let mut members: Vec<Vec<usize>> = vec![vec![]; known];
    let mut items: Vec<Vec<usize>> = vec![];
    for comp in &g.comps {
        let mut pins: Vec<usize> = comp.iter().filter_map(|&u| input.nodes[u].pinned).collect();
        pins.sort_unstable();
        pins.dedup();
        if pins.is_empty() {
            items.push(comp.clone());
            continue;
        }
        // Composante avec des lieux fixés : les régions grandissent depuis ces lieux.
        let mut r = comp.len().div_ceil(region_cap).max(pins.len());
        loop {
            if r > comp.len() || crate::activity::heavy::over_budget() {
                return None;
            }
            if let Some(parts) = grow_pinned(g, input, comp, r - pins.len(), region_cap, caps) {
                for gr in parts {
                    match gr.server {
                        Some(s) => members[s].extend(gr.nodes),
                        None => items.push(gr.nodes),
                    }
                }
                break;
            }
            r += 1;
        }
    }

    // Serveurs : les serveurs connus, puis autant de nouveaux qu'il faut pour tout contenir.
    let mut cap_of: Vec<usize> = caps.to_vec();
    while cap_of.iter().sum::<usize>() < n {
        cap_of.push(region_cap);
    }
    members.resize(cap_of.len(), vec![]);
    let used_slots = cap_of.iter().filter(|&&c| c > 0).count().max(1);
    // Taille visée par serveur : on remplit de façon égale, sans dépasser la limite.
    let target = n.div_ceil(used_slots);
    let free_soft = |s: usize, m: &[Vec<usize>], c: &[usize]| c[s].min(target.max(m[s].len())).saturating_sub(m[s].len());
    let free_hard = |s: usize, m: &[Vec<usize>], c: &[usize]| c[s].saturating_sub(m[s].len());
    let centroid = |ids: &[usize]| {
        let k = ids.len().max(1) as f64;
        Node { x: ids.iter().map(|&i| input.nodes[i].x).sum::<f64>() / k, y: ids.iter().map(|&i| input.nodes[i].y).sum::<f64>() / k, pinned: None, existing: false }
    };
    let quarter = (region_cap / 4).max(1);
    let mut slot_of = vec![UNSET; n];
    for (s, m) in members.iter().enumerate() {
        for &u in m {
            slot_of[u] = s;
        }
    }

    while !items.is_empty() {
        if crate::activity::heavy::over_budget() {
            return None;
        }
        // La plus grande d'abord.
        let i = (0..items.len()).max_by(|&a, &b| items[a].len().cmp(&items[b].len()).then(items[b][0].cmp(&items[a][0])))?;
        let item = items.swap_remove(i);
        let len = item.len();
        let slots = members.len();
        let c = centroid(&item);
        let dist = |s: usize, m: &[Vec<usize>]| if m[s].is_empty() { f64::INFINITY } else { d2(&c, &centroid(&m[s])) };
        let best_fit = |free: &dyn Fn(usize) -> usize| {
            (0..slots).filter(|&s| free(s) >= len).min_by(|&a, &b| (free(a) - len).cmp(&(free(b) - len)).then(a.cmp(&b)))
        };
        let nearest = |m: &[Vec<usize>], free: &dyn Fn(usize) -> usize| {
            (0..slots)
                .filter(|&s| free(s) >= len && !m[s].is_empty())
                .min_by(|&a, &b| dist(a, m).partial_cmp(&dist(b, m)).unwrap_or(Ordering::Equal).then(a.cmp(&b)))
        };
        // Lieux de l'élément qui touchent une partie du même continent déjà sur le serveur `s`.
        let comp = g.comp_of[item[0]];
        let shares = |s: usize| members[s].iter().any(|&u| g.comp_of[u] == comp);
        let touching = |s: usize| -> Vec<usize> { item.iter().copied().filter(|&u| g.adj[u].iter().any(|&(v, _, _)| slot_of[v] == s)).collect() };
        // Un serveur qui a déjà une partie du continent n'accepte qu'un morceau relié à elle.
        let ok: Vec<bool> = (0..slots).map(|s| !shares(s) || !touching(s).is_empty()).collect();
        let soft_free = |s: usize| if ok[s] { free_soft(s, &members, &cap_of) } else { 0 };
        let hard_free = |s: usize| if ok[s] { free_hard(s, &members, &cap_of) } else { 0 };
        // Une petite île rejoint le serveur le plus proche ; une grande région, celui où elle
        // laisse le moins de place perdue.
        let whole = if len <= quarter {
            nearest(&members, &soft_free).or_else(|| nearest(&members, &hard_free)).or_else(|| best_fit(&hard_free))
        } else {
            best_fit(&soft_free).or_else(|| best_fit(&hard_free))
        };
        if let Some(s) = whole {
            for &u in &item {
                slot_of[u] = s;
            }
            members[s].extend(item);
            continue;
        }
        // Trop grande pour la place libre : on en découpe une partie à la taille de cette place.
        let by_free = |free: &dyn Fn(usize) -> usize| (0..slots).filter(|&s| free(s) > 0).max_by(|&a, &b| free(a).cmp(&free(b)).then(b.cmp(&a)));
        let mut choices: Vec<(usize, usize)> = vec![];
        if let Some(s) = by_free(&soft_free).filter(|&s| soft_free(s) >= quarter) {
            choices.push((s, soft_free(s)));
        }
        if let Some(s) = by_free(&hard_free) {
            choices.push((s, hard_free(s)));
        }
        // Place perdue tolérée : ce qui resterait de libre une fois tout rangé. On ne compte que
        // les serveurs vides et celui qu'on remplit : la place laissée dans un serveur entamé sert
        // rarement à un autre continent. Au-delà, il faudrait un serveur de plus.
        let remaining = len + items.iter().map(Vec::len).sum::<usize>();
        let empty_free: usize = (0..slots).filter(|&s| members[s].is_empty()).map(|s| free_hard(s, &members, &cap_of)).sum();
        let mut placed = false;
        for (s, want) in choices {
            let open = empty_free + if members[s].is_empty() { 0 } else { hard_free(s) };
            // La marge est partagée entre les serveurs encore à remplir, pour ne pas tout perdre
            // dès les premières découpes.
            let to_fill = (0..slots).filter(|&t| members[t].is_empty() || t == s).count().max(1);
            let slack = match share {
                0 => open.saturating_sub(remaining),
                f => (open.saturating_sub(remaining) * f / to_fill).min(open.saturating_sub(remaining)),
            };
            let lo = ((want as f64 * CARVE_SHARE).ceil() as usize).max(hard_free(s).saturating_sub(slack));
            let hi = hard_free(s).min(len - 1);
            let sources = if shares(s) { touching(s) } else { vec![] };
            // Si aucune région de la bonne taille n'existe (réseau en étoile), la plus grande qui tient.
            if let Some((region, rest)) = carve(g, &item, &sources, lo, hi, want, false).or_else(|| carve(g, &item, &sources, 1, hi, want, true)) {
                for &u in &region {
                    slot_of[u] = s;
                }
                members[s].extend(region);
                items.push(rest);
                placed = true;
                break;
            }
        }
        if !placed {
            // Aucune place libre utilisable : un serveur de plus (jamais plus d'un par lieu).
            if members.len() > n + known {
                return None;
            }
            cap_of.push(region_cap);
            members.push(vec![]);
            items.push(item);
        }
    }

    // Un petit serveur ajouté (souvent le dernier, avec des restes) se vide dans ses voisins quand
    // chacune de ses parties peut rejoindre un serveur voisin qui a la place : une partie de
    // continent rejoint un serveur relié à elle par une route (elle s'y accole, sans morceau en
    // plus) ; une île, le serveur le plus proche.
    let mut order: Vec<usize> = (known..members.len()).filter(|&s| !members[s].is_empty()).collect();
    order.sort_by_key(|&s| (members[s].len(), s));
    for s in order {
        if members[s].len() > region_cap / 2 {
            break;
        }
        let mut parts: Vec<Vec<usize>> = vec![];
        let mut seen = vec![false; n];
        for &u in &members[s] {
            if !seen[u] {
                let p = g.piece(&slot_of, u, UNSET);
                for &v in &p {
                    seen[v] = true;
                }
                parts.push(p);
            }
        }
        let mut room: Vec<usize> = (0..members.len()).map(|t| free_hard(t, &members, &cap_of)).collect();
        room[s] = 0;
        let mut moves: Vec<(usize, usize)> = vec![];
        for (i, part) in parts.iter().enumerate() {
            let mut neighbours: Vec<usize> = part.iter().flat_map(|&u| g.adj[u].iter().map(|&(v, _, _)| slot_of[v])).filter(|&t| t != s).collect();
            neighbours.sort_unstable();
            neighbours.dedup();
            let target = if neighbours.is_empty() && !g.comps[g.comp_of[part[0]]].iter().any(|&u| slot_of[u] != s) {
                // Île entière : le serveur le plus proche qui a la place.
                let c = centroid(part);
                (0..members.len())
                    .filter(|&t| t != s && !members[t].is_empty() && room[t] >= part.len())
                    .min_by(|&a, &b| d2(&c, &centroid(&members[a])).partial_cmp(&d2(&c, &centroid(&members[b]))).unwrap_or(Ordering::Equal).then(a.cmp(&b)))
            } else {
                // Le voisin relié le plus libre : la partie s'accole à la sienne.
                neighbours.iter().copied().filter(|&t| room[t] >= part.len()).max_by_key(|&t| (room[t], std::cmp::Reverse(t)))
            };
            match target {
                Some(t) => {
                    room[t] -= part.len();
                    moves.push((i, t));
                }
                None => break,
            }
        }
        if moves.len() == parts.len() {
            for (i, t) in moves {
                for &u in &parts[i] {
                    slot_of[u] = t;
                }
                members[t].extend(parts[i].iter().copied());
            }
            members[s].clear();
        }
    }
    // Les serveurs ajoutés restés vides disparaissent.
    let mut renum = vec![UNSET; members.len()];
    let mut next = known;
    for s in 0..members.len() {
        if s < known {
            renum[s] = s;
        } else if !members[s].is_empty() {
            renum[s] = next;
            next += 1;
        }
    }
    let cap_of: Vec<usize> = (0..members.len()).filter(|&s| renum[s] != UNSET).map(|s| cap_of[s]).collect();

    let mut server_of = vec![0; n];
    for (s, m) in members.iter().enumerate() {
        for &u in m {
            server_of[u] = renum[s];
        }
    }
    // Raffinement des frontières d'une composante partagée entre plusieurs serveurs.
    let mut sizes: BTreeMap<usize, usize> = BTreeMap::new();
    for &s in &server_of {
        *sizes.entry(s).or_default() += 1;
    }
    let floor = (target as f64 * MIN_SHARE).floor() as usize;
    let start_sizes = sizes.clone();
    let lo = |s: usize| floor.min(sizes_at(&start_sizes, s));
    let hi = |s: usize| cap_of.get(s).copied().unwrap_or(region_cap);
    for comp in &g.comps {
        if comp.iter().any(|&u| server_of[u] != server_of[comp[0]]) {
            refine(g, &input.nodes, comp, &mut server_of, &|u| input.nodes[u].pinned.is_some(), &mut sizes, &lo, &hi, &|_| target as f64);
        }
    }
    Some(server_of)
}

/// Hébergement des routes et budgets pour une répartition.
fn host_and_budgets(input: &PartitionInput, server_of: &[usize], k: usize) -> (Vec<usize>, Vec<ServerBudget>) {
    let loads: Vec<ServerLoad> = (0..k).map(|s| input.servers.get(s).copied().unwrap_or(input.new_server_load)).collect();
    let mut new_places = vec![0u32; k];
    for (i, node) in input.nodes.iter().enumerate() {
        if !node.existing {
            new_places[server_of[i]] += 1;
        }
    }
    let mut hosted = vec![0u32; k];
    let mut host_of = Vec::with_capacity(input.edges.len());
    for e in &input.edges {
        if let Some(h) = e.existing_host.filter(|&h| h < k) {
            host_of.push(h);
            continue;
        }
        let (sa, sb) = (server_of.get(e.a).copied().unwrap_or(0), server_of.get(e.b).copied().unwrap_or(0));
        let host = if sa == sb {
            sa
        } else {
            // Le serveur qui a le plus de salons libres.
            let free = |s: usize| DISCORD_MAX_CHANNELS as i64 - budget(loads[s], new_places[s], hosted[s]).channels as i64;
            if free(sb) > free(sa) { sb } else { sa }
        };
        hosted[host] += 1;
        host_of.push(host);
    }
    let budgets = (0..k).map(|s| budget(loads[s], new_places[s], hosted[s])).collect();
    (host_of, budgets)
}

/// Morceaux et routes coupées de chaque serveur.
fn shapes(input: &PartitionInput, g: &Graph, server_of: &[usize], k: usize) -> Vec<ServerShape> {
    let n = input.nodes.len();
    let mut out = vec![ServerShape::default(); k];
    let mut seen = vec![false; n];
    let mut comps_per_server: Vec<Vec<usize>> = vec![vec![]; k];
    for u in 0..n {
        let s = server_of[u];
        out[s].places += 1;
        if !seen[u] {
            for v in g.piece(server_of, u, UNSET) {
                seen[v] = true;
            }
            out[s].pieces += 1;
            comps_per_server[s].push(g.comp_of[u]);
        }
    }
    for (s, comps) in comps_per_server.iter_mut().enumerate() {
        comps.sort_unstable();
        comps.dedup();
        out[s].extra_pieces = out[s].pieces - comps.len() as u32;
    }
    for e in &input.edges {
        if e.a < n && e.b < n && server_of[e.a] != server_of[e.b] {
            out[server_of[e.a]].cut_roads += 1;
            out[server_of[e.b]].cut_roads += 1;
        }
    }
    out
}

/// Répartit les lieux. Voir le module.
pub fn partition(input: &PartitionInput) -> Result<Partition, PartitionError> {
    let n = input.nodes.len();
    let known = input.servers.len();
    for node in &input.nodes {
        if node.pinned.is_some_and(|s| s >= known) {
            return Err(PartitionError::BadPin);
        }
    }
    let mut pinned_count = vec![0usize; known];
    for s in input.nodes.iter().filter_map(|x| x.pinned) {
        pinned_count[s] += 1;
    }
    let max = input.max_places.max(1);
    if let Some(s) = pinned_count.iter().position(|&c| c > max) {
        return Err(PartitionError::PinnedOverflow(s));
    }
    if n == 0 {
        let budgets = input.servers.iter().map(|&l| budget(l, 0, 0)).collect();
        return Ok(Partition { server_of: vec![], host_of: vec![], budgets, shapes: vec![ServerShape::default(); known], cut: 0 });
    }
    let g = Graph::new(input);
    let mut region_cap = useful_places(max);
    let mut caps: Vec<usize> = pinned_count.iter().map(|&c| region_cap.max(c).min(max)).collect();
    // Un serveur dont les salons ou les rôles débordent reçoit moins de lieux, et on recommence.
    for _attempt in 0..(4 * max + 16) {
        if crate::activity::heavy::over_budget() {
            break;
        }
        let Some(server_of) = assign(input, &g, region_cap, &caps) else {
            if region_cap == 1 {
                break;
            }
            region_cap -= 1;
            continue;
        };
        let k = server_of.iter().copied().max().map_or(0, |m| m + 1).max(known);
        let (host_of, budgets) = host_and_budgets(input, &server_of, k);
        let over: Vec<usize> = (0..k).filter(|&s| !budgets[s].fits(max)).collect();
        if over.is_empty() {
            let cut = input.edges.iter().filter(|e| e.a < n && e.b < n && server_of[e.a] != server_of[e.b]).count();
            let shapes = shapes(input, &g, &server_of, k);
            return Ok(Partition { server_of, host_of, budgets, shapes, cut });
        }
        for s in over {
            let b = budgets[s];
            let excess = (b.channels.saturating_sub(DISCORD_MAX_CHANNELS) as usize).div_ceil(3).max(b.roles.saturating_sub(DISCORD_MAX_ROLES) as usize).max(1);
            if s < known {
                let places = server_of.iter().filter(|&&x| x == s).count();
                let next = places.min(caps[s]).saturating_sub(excess);
                // Un serveur sans lieu fixé peut ne plus rien recevoir ; s'il déborde déjà à
                // vide, ou s'il ne peut plus garder ses lieux fixés, c'est une erreur.
                if next < pinned_count[s] || places == 0 {
                    return Err(PartitionError::PinnedOverflow(s));
                }
                caps[s] = next;
            } else {
                region_cap = region_cap.saturating_sub(excess).max(1);
            }
        }
    }
    Err(PartitionError::NoSolution)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edge(a: usize, b: usize, length: f64) -> Edge {
        Edge { a, b, length, existing_host: None, sea: false }
    }

    fn line(n: usize) -> (Vec<Node>, Vec<Edge>) {
        let nodes = (0..n).map(|i| Node { x: i as f64, y: 0.0, pinned: None, existing: false }).collect();
        let edges = (1..n).map(|i| edge(i - 1, i, 1.0)).collect();
        (nodes, edges)
    }

    /// Grille `w × h`, routes entre voisins (longueur 1).
    fn grid(w: usize, h: usize, dx: f64) -> (Vec<Node>, Vec<Edge>) {
        let nodes = (0..w * h).map(|i| Node { x: dx + (i % w) as f64, y: (i / w) as f64, pinned: None, existing: false }).collect();
        let mut edges = vec![];
        for i in 0..w * h {
            if i % w + 1 < w {
                edges.push(edge(i, i + 1, 1.0));
            }
            if i + w < w * h {
                edges.push(edge(i, i + w, 1.0));
            }
        }
        (nodes, edges)
    }

    fn input(nodes: Vec<Node>, edges: Vec<Edge>, max_places: usize) -> PartitionInput {
        PartitionInput { nodes, edges, servers: vec![], new_server_load: ServerLoad { channels: 11, roles: 4 }, max_places }
    }

    /// Aucun serveur n'a de morceau qu'une route aurait pu éviter.
    fn assert_one_piece(p: &Partition) {
        for (s, shape) in p.shapes.iter().enumerate() {
            assert_eq!(shape.extra_pieces, 0, "server {s}: {shape:?}");
        }
    }

    #[test]
    fn a_small_map_fits_on_one_server() {
        let (n, e) = line(10);
        let p = partition(&input(n, e, 60)).unwrap();
        assert_eq!(p.budgets.len(), 1);
        assert_eq!(p.cut, 0);
        assert_eq!(p.budgets[0], ServerBudget { places: 10, roads_hosted: 9, road_categories: 1, channels: 11 + 20 + 9 + 1, roles: 14 });
        assert_eq!(p.shapes[0], ServerShape { places: 10, pieces: 1, extra_pieces: 0, cut_roads: 0 });
    }

    #[test]
    fn servers_keep_a_margin_and_stay_balanced() {
        // 120 lieux en ligne : 54 au plus par serveur (90 % de 60), donc 3 serveurs de 40.
        let (n, e) = line(120);
        let p = partition(&input(n, e, 60)).unwrap();
        assert_eq!(p.budgets.len(), 3);
        assert_eq!(p.cut, 2, "one road between neighbours");
        assert!(p.budgets.iter().all(|b| b.places == 40), "{:?}", p.budgets);
        assert_one_piece(&p);
    }

    #[test]
    fn two_clusters_joined_by_one_road_are_split_on_that_road() {
        // Deux grappes de 50 lieux très reliées, réunies par une seule route.
        let (mut nodes, mut edges) = grid(7, 8, 0.0);
        nodes.truncate(50);
        edges.retain(|e| e.a < 50 && e.b < 50);
        let (n2, e2) = grid(7, 8, 1000.0);
        nodes.extend(n2.into_iter().take(50));
        edges.extend(e2.into_iter().filter(|e| e.a < 50 && e.b < 50).map(|e| edge(e.a + 50, e.b + 50, 1.0)));
        edges.push(edge(49, 50, 500.0));
        let p = partition(&input(nodes, edges, 60)).unwrap();
        assert_eq!(p.budgets.len(), 2);
        assert_eq!(p.cut, 1);
        assert!(p.server_of[..50].iter().all(|&s| s == p.server_of[0]));
        assert!(p.server_of[50..].iter().all(|&s| s == p.server_of[50]));
    }

    #[test]
    fn a_sea_route_is_cut_before_a_land_road() {
        // Deux îles de 40 lieux, reliées par une route maritime courte ; chaque île est une
        // ligne. La coupure doit tomber sur la mer, pas au milieu d'une île.
        let (mut nodes, mut edges) = line(40);
        let (n2, e2) = line(40);
        nodes.extend(n2.into_iter().map(|mut x| {
            x.y = 5.0;
            x
        }));
        edges.extend(e2.into_iter().map(|e| edge(e.a + 40, e.b + 40, 1.0)));
        edges.push(Edge { a: 39, b: 79, length: 1.0, existing_host: None, sea: true });
        let p = partition(&input(nodes, edges, 60)).unwrap();
        assert_eq!(p.budgets.len(), 2);
        assert_eq!(p.cut, 1);
        assert_ne!(p.server_of[39], p.server_of[79], "the sea route is the one cut");
        assert_one_piece(&p);
    }

    #[test]
    fn a_long_road_is_cut_before_a_short_one() {
        // Ligne de 100 lieux : routes de 1, sauf une route de 40 entre 47 et 48.
        let (n, mut e) = line(100);
        e[47].length = 40.0;
        let p = partition(&input(n, e, 60)).unwrap();
        assert_eq!(p.budgets.len(), 2);
        assert_ne!(p.server_of[47], p.server_of[48], "the long road is the border");
        assert_one_piece(&p);
    }

    #[test]
    fn a_large_grid_is_split_into_compact_connected_regions() {
        // 264 lieux en grille : 5 serveurs d'au moins 85 % de la taille cible, d'un seul tenant.
        let (n, e) = grid(22, 12, 0.0);
        let p = partition(&input(n, e, 60)).unwrap();
        assert_eq!(p.budgets.len(), 5);
        let target = 264usize.div_ceil(5);
        for b in &p.budgets {
            assert!(b.places as usize <= 54 && b.places as f64 >= target as f64 * MIN_SHARE, "{:?}", p.budgets);
        }
        assert_one_piece(&p);
    }

    #[test]
    fn continents_are_carved_to_use_as_few_servers_as_possible() {
        // Quatre continents (73, 72, 54, 54 lieux, 253 en tout) : 5 serveurs suffisent si les
        // restes des deux grands partagent un serveur, chacun d'un seul tenant.
        let (mut nodes, mut edges) = (vec![], vec![]);
        for (k, len) in [73usize, 72, 54, 54].into_iter().enumerate() {
            let base = nodes.len();
            let (n, e) = line(len);
            nodes.extend(n.into_iter().map(|mut x| {
                x.y = k as f64 * 100.0;
                x
            }));
            edges.extend(e.into_iter().map(|e| edge(e.a + base, e.b + base, 1.0)));
        }
        let p = partition(&input(nodes, edges, 60)).unwrap();
        assert_eq!(p.budgets.len(), 5, "{:?}", p.shapes);
        assert_eq!(p.cut, 2, "one cut per large continent");
        assert!(p.budgets.iter().all(|b| b.places <= 54));
        assert_one_piece(&p);
    }

    #[test]
    fn a_star_shaped_network_is_split_without_looping() {
        // Une ville carrefour et 7 branches de 37 lieux (260 lieux) : aucune région de 41 à 54
        // lieux ne se détache d'un bout sans laisser de bouts isolés. La répartition doit finir,
        // sans morceau évitable. Le serveur du carrefour ne contient qu'une branche entière, et
        // deux bouts de branches différentes ne peuvent pas partager un serveur (ils y feraient
        // deux morceaux) : 7 serveurs au minimum, et pas 5.
        let mut nodes = vec![Node { x: 0.0, y: 0.0, pinned: None, existing: false }];
        let mut edges = vec![];
        for b in 0..7 {
            let angle = b as f64;
            for i in 0..37 {
                let id = nodes.len();
                let r = (i + 1) as f64;
                nodes.push(Node { x: r * angle.cos(), y: r * angle.sin(), pinned: None, existing: false });
                edges.push(edge(if i == 0 { 0 } else { id - 1 }, id, 1.0));
            }
        }
        let p = partition(&input(nodes, edges, 60)).unwrap();
        assert_eq!(p.budgets.len(), 7, "{:?}", p.shapes);
        assert!(p.budgets.iter().all(|b| b.places <= 54));
        assert_one_piece(&p);
    }

    #[test]
    fn pinned_places_stay_on_their_server() {
        let (mut n, e) = line(30);
        n[29].pinned = Some(0);
        let mut i = input(n, e, 60);
        i.servers = vec![ServerLoad { channels: 11, roles: 4 }];
        let p = partition(&i).unwrap();
        assert_eq!(p.server_of[29], 0);
    }

    #[test]
    fn new_places_join_the_neighbouring_pinned_server() {
        // Deux bouts fixés sur deux serveurs ; le milieu se répartit sans couper de région.
        let (mut n, e) = line(80);
        n[0].pinned = Some(0);
        n[79].pinned = Some(1);
        let mut i = input(n, e, 60);
        i.servers = vec![ServerLoad { channels: 11, roles: 4 }; 2];
        let p = partition(&i).unwrap();
        assert_eq!((p.server_of[0], p.server_of[79]), (0, 1));
        assert_eq!(p.cut, 1);
        assert_one_piece(&p);
    }

    #[test]
    fn existing_places_and_roads_are_not_counted_twice() {
        let (mut n, mut e) = line(3);
        for x in &mut n[..2] {
            x.pinned = Some(0);
            x.existing = true;
        }
        e[0].existing_host = Some(0);
        let mut i = input(n, e, 60);
        i.servers = vec![ServerLoad { channels: 20, roles: 6 }];
        let p = partition(&i).unwrap();
        assert_eq!(p.budgets.len(), 1);
        // Un seul lieu et une seule route à créer.
        assert_eq!(p.budgets[0], ServerBudget { places: 1, roads_hosted: 1, road_categories: 1, channels: 20 + 2 + 1 + 1, roles: 7 });
    }

    #[test]
    fn too_many_pinned_places_are_refused() {
        let (mut n, e) = line(5);
        for x in &mut n {
            x.pinned = Some(0);
        }
        let mut i = input(n, e, 3);
        i.servers = vec![ServerLoad::default()];
        assert_eq!(partition(&i), Err(PartitionError::PinnedOverflow(0)));
        let (mut n, e) = line(2);
        n[0].pinned = Some(4);
        assert_eq!(partition(&input(n, e, 3)), Err(PartitionError::BadPin));
    }

    #[test]
    fn a_full_server_gets_a_new_one() {
        // Serveur connu déjà presque plein en salons : la carte part sur un nouveau serveur.
        let (n, e) = line(10);
        let mut i = input(n, e, 60);
        i.servers = vec![ServerLoad { channels: 495, roles: 10 }];
        let p = partition(&i).unwrap();
        assert!(p.budgets.len() >= 2);
        assert!(p.budgets.iter().all(|b| b.fits(60)));
    }

    #[test]
    fn islands_without_roads_are_placed() {
        let nodes = (0..5).map(|i| Node { x: i as f64 * 100.0, y: 0.0, pinned: None, existing: false }).collect();
        let p = partition(&input(nodes, vec![], 2)).unwrap();
        assert_eq!(p.budgets.len(), 3);
        assert_eq!(p.budgets.iter().map(|b| b.places).sum::<u32>(), 5);
        // Des îles réunies sur un serveur ne sont pas des morceaux « en trop ».
        assert_one_piece(&p);
    }

    #[test]
    fn the_result_is_deterministic() {
        let (n, e) = grid(20, 15, 0.0);
        let i = input(n, e, 60);
        assert_eq!(partition(&i), partition(&i));
    }

    #[test]
    fn road_categories_hold_50_channels() {
        assert_eq!(road_categories(0), 0);
        assert_eq!(road_categories(50), 1);
        assert_eq!(road_categories(51), 2);
    }

    #[test]
    fn useful_places_keep_ten_percent() {
        assert_eq!(useful_places(60), 54);
        assert_eq!(useful_places(3), 3);
    }
}
