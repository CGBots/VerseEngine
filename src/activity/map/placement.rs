//! Placement d'un bourg pour un lieu créé à la main (sans bourg) avant une édition de la carte
//! (`docs/activity/MAP_EDIT_SPEC.md`, M16). Logique pure : le serveur propose des points, Azgaar
//! crée le bourg (`Burgs.add`) dans l'activité.
//!
//! - Candidats : les cellules de **terre** de la grille d'Azgaar (hauteur ≥ 20), dans la zone,
//!   à l'écart des bourgs existants (au moins un pas de grille).
//! - Objectif : la distance (sur la carte) jusqu'à chaque lieu voisin, relié par une route,
//!   doit valoir la distance de la route (convertie dans l'échelle de la carte, comme à
//!   l'import). Coût : somme des écarts au carré (moindres carrés ; trois routes ou plus
//!   donnent une trilatération). Écarts comptés en pas de grille.
//! - Ex aequo (une seule route : tout un cercle convient) : le point le plus **dégagé** (le plus
//!   loin des bourgs existants), là où il y a des terres libres. Seuls les ex aequo sont
//!   départagés ainsi : le lieu ne s'éloigne pas de la distance voulue.
//! - Aucune route vers un lieu placé : le point de terre libre le plus proche du **centre des
//!   lieux** de l'univers (la région explorée).
//! - Plusieurs lieux sans bourg : celui qui a le plus de voisins déjà placés d'abord ; un lieu
//!   placé sert de voisin aux suivants.

use std::collections::HashMap;

/// Écart toléré pour être « ex aequo » avec le meilleur point : somme des écarts au carré, en pas
/// de grille (environ 0,7 pas pour une route).
const TIE: f64 = 0.5;
/// Points proposés par lieu, du meilleur au moins bon (Azgaar essaie le suivant si une cellule
/// est prise ou dans l'eau).
pub const PROPOSED: usize = 5;

/// Lieu sans bourg : ses routes (lieu voisin, distance de la route en km).
#[derive(Debug, Clone, PartialEq)]
pub struct Unplaced {
    pub place_id: u64,
    pub neighbors: Vec<(u64, f64)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Placement {
    pub place_id: u64,
    /// Points proposés, du meilleur au moins bon.
    pub points: Vec<(f64, f64)>,
}

fn dist(a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

/// Meilleurs points pour un lieu. `targets` : (position d'un voisin, distance voulue en unités de
/// la carte) ; `occupied` : bourgs déjà là ; `gap` : écart minimal à un bourg (pas de grille).
pub fn best_points(candidates: &[(f64, f64)], occupied: &[(f64, f64)], targets: &[((f64, f64), f64)], center: (f64, f64), gap: f64, count: usize) -> Vec<(f64, f64)> {
    let clearance = |p: (f64, f64)| occupied.iter().map(|o| dist(p, *o)).fold(f64::INFINITY, f64::min);
    let free: Vec<(f64, f64)> = candidates.iter().copied().filter(|p| clearance(*p) >= gap).collect();
    let mut scored: Vec<((f64, f64), f64, f64)> = free
        .iter()
        .map(|&p| {
            let err = if targets.is_empty() {
                dist(p, center)
            } else {
                targets.iter().map(|(t, d)| ((dist(p, *t) - d) / gap).powi(2)).sum()
            };
            (p, err, clearance(p))
        })
        .collect();
    let best = scored.iter().map(|s| s.1).fold(f64::INFINITY, f64::min);
    let tie = if targets.is_empty() { 0.0 } else { TIE };
    // Ex aequo d'abord, du plus dégagé au moins dégagé ; puis les autres par coût croissant.
    scored.sort_by(|a, b| {
        let (ta, tb) = (a.1 <= best + tie, b.1 <= best + tie);
        tb.cmp(&ta)
            .then_with(|| if ta && tb { b.2.total_cmp(&a.2) } else { std::cmp::Ordering::Equal })
            .then_with(|| a.1.total_cmp(&b.1))
            .then_with(|| a.0 .0.total_cmp(&b.0 .0))
            .then_with(|| a.0 .1.total_cmp(&b.0 .1))
    });
    scored.into_iter().take(count).map(|s| s.0).collect()
}

/// Place tous les lieux sans bourg. `known` : position des lieux qui ont un bourg ;
/// `units_per_km` : conversion d'une distance de route (km) en unités de la carte.
pub fn place_all(unplaced: &[Unplaced], known: &HashMap<u64, (f64, f64)>, candidates: &[(f64, f64)], occupied: &[(f64, f64)], units_per_km: f64, gap: f64, map_center: (f64, f64)) -> Vec<Placement> {
    let mut known = known.clone();
    let mut occupied = occupied.to_vec();
    let mut todo: Vec<&Unplaced> = unplaced.iter().collect();
    let mut out = vec![];
    while !todo.is_empty() {
        // Le lieu qui a le plus de voisins placés ; à égalité, le plus petit identifiant.
        todo.sort_by_key(|u| (std::cmp::Reverse(u.neighbors.iter().filter(|(n, _)| known.contains_key(n)).count()), u.place_id));
        let u = todo.remove(0);
        let targets: Vec<((f64, f64), f64)> = u.neighbors.iter().filter_map(|(n, km)| Some((*known.get(n)?, km * units_per_km))).collect();
        let center = if known.is_empty() {
            map_center
        } else {
            let n = known.len() as f64;
            (known.values().map(|p| p.0).sum::<f64>() / n, known.values().map(|p| p.1).sum::<f64>() / n)
        };
        let points = best_points(candidates, &occupied, &targets, center, gap, PROPOSED);
        if let Some(&first) = points.first() {
            known.insert(u.place_id, first);
            occupied.push(first);
        }
        out.push(Placement { place_id: u.place_id, points });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Grille de terre 0..=20 × 0..=20, pas de 1.
    fn grid() -> Vec<(f64, f64)> {
        (0..=20).flat_map(|x| (0..=20).map(move |y| (x as f64, y as f64))).collect()
    }

    #[test]
    fn three_roads_trilaterate_the_place() {
        // Lieu attendu en (12, 7).
        let p = (12.0, 7.0);
        let neighbors = [(0.0, 0.0), (20.0, 0.0), (10.0, 20.0)];
        let targets: Vec<_> = neighbors.iter().map(|n| (*n, dist(p, *n))).collect();
        let best = best_points(&grid(), &neighbors, &targets, (10.0, 10.0), 1.0, 3);
        assert_eq!(best[0], p);
        assert_eq!(best.len(), 3);
    }

    #[test]
    fn one_road_puts_the_place_at_the_right_distance_towards_free_land() {
        // Voisin en (5, 10), route de 5 ; d'autres bourgs à l'ouest : le lieu part vers l'est.
        let occupied = [(5.0, 10.0), (0.0, 10.0), (1.0, 9.0), (1.0, 11.0)];
        let best = best_points(&grid(), &occupied, &[((5.0, 10.0), 5.0)], (10.0, 10.0), 1.0, 1);
        let d = dist(best[0], (5.0, 10.0));
        assert!((d - 5.0).abs() < 0.75, "{best:?}");
        assert!(best[0].0 > 5.0, "towards the free land: {best:?}");
    }

    #[test]
    fn without_road_the_place_goes_near_the_universe_and_never_on_a_burg() {
        let best = best_points(&grid(), &[(10.0, 10.0)], &[], (10.0, 10.0), 1.0, 2);
        assert!(best.iter().all(|p| *p != (10.0, 10.0)));
        assert!((dist(best[0], (10.0, 10.0)) - 1.0).abs() < 1e-9);
        // Pas de terre libre : rien.
        assert!(best_points(&[(1.0, 1.0)], &[(1.0, 1.0)], &[], (0.0, 0.0), 1.0, 3).is_empty());
    }

    #[test]
    fn places_are_placed_in_order_and_help_each_other() {
        // 1 est relié à un lieu connu (A en (0, 0), 10 km) ; 2 n'est relié qu'à 1 (4 km).
        let known: HashMap<u64, (f64, f64)> = [(100, (0.0, 0.0))].into_iter().collect();
        let unplaced = [Unplaced { place_id: 2, neighbors: vec![(1, 4.0)] }, Unplaced { place_id: 1, neighbors: vec![(100, 10.0)] }];
        let out = place_all(&unplaced, &known, &grid(), &[(0.0, 0.0)], 1.0, 1.0, (10.0, 10.0));
        assert_eq!(out.iter().map(|p| p.place_id).collect::<Vec<_>>(), vec![1, 2], "the one with a placed neighbor first");
        let (p1, p2) = (out[0].points[0], out[1].points[0]);
        assert!((dist(p1, (0.0, 0.0)) - 10.0).abs() < 0.75);
        assert!((dist(p2, p1) - 4.0).abs() < 0.75, "the second one uses the first as neighbor");
        // Conversion d'échelle : 2 unités par km.
        let out = place_all(&unplaced[1..], &known, &grid(), &[(0.0, 0.0)], 2.0, 1.0, (10.0, 10.0));
        assert!((dist(out[0].points[0], (0.0, 0.0)) - 20.0).abs() < 0.75);
    }
}
