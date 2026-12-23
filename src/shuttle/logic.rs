//! Règles pures des navettes (`docs/activity/SHUTTLE_SPEC.md`) : validation d'une ligne, plus
//! court chemin sur les routes, horaire d'une course, position d'une navette à un instant donné,
//! évènements (arrivée, départ, changement de route) et visibilité sous brouillard.
//!
//! Tout se calcule à partir de l'horaire : aucune position n'est stockée. Deux unités de temps :
//! - **secondes de l'univers** (RP) : l'horaire d'une course (`Timetable`), indépendant de la
//!   vitesse du temps ;
//! - **secondes réelles** (UNIX) : obtenues par [`Clock`] (origine et durée d'une journée de
//!   l'univers, `universe::time::universe_time_params`).

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};

use crate::database::shuttles::{LineMode, ShuttleLine};

/// Secondes dans une journée de l'univers.
pub const DAY_SECS: f64 = 86_400.0;
pub const MAX_NAME_CHARS: usize = 50;
pub const MAX_STOPS: usize = 30;
pub const MAX_DEPARTURES: usize = 48;
pub const MAX_DWELL_MINUTES: u32 = 24 * 60;
pub const MAX_CAPACITY: u32 = 1000;
pub const MAX_SPEED_KMH: f64 = 100_000.0;
pub const MAX_FARE: u64 = 1_000_000_000;
/// Une course dure au plus 7 jours de l'univers (sinon trop de navettes se superposent).
pub const MAX_RUN_RP_SECS: f64 = 7.0 * DAY_SECS;
/// Routes parcourues par une course, aller et retour compris, au plus (audit n°5, N1).
pub const MAX_RUN_ROADS: usize = 1_000;

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

/// Nom d'une ligne : 1 à 50 caractères, sans caractère de contrôle.
pub fn valid_name(name: &str) -> bool {
    let n = name.trim();
    !n.is_empty() && n.chars().count() <= MAX_NAME_CHARS && !n.chars().any(char::is_control)
}

/// Heure de l'univers `HH:MM`, `HHhMM`, `HHh` ou `HH` → minutes de la journée.
pub fn parse_time(raw: &str) -> Option<u32> {
    let s = raw.trim().to_lowercase();
    let (h, m) = match s.split_once([':', 'h']) {
        Some((h, m)) => (h.trim(), m.trim()),
        None => (s.as_str(), ""),
    };
    if h.is_empty() || h.len() > 2 || m.len() > 2 || !h.chars().all(|c| c.is_ascii_digit()) || !m.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let h: u32 = h.parse().ok()?;
    let m: u32 = if m.is_empty() { 0 } else { m.parse().ok()? };
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// Minutes de la journée → `HH:MM`.
pub fn format_time(minutes: u32) -> String {
    format!("{:02}:{:02}", (minutes / 60) % 24, minutes % 60)
}

/// Liste d'heures séparées par des virgules, points-virgules ou espaces : triées, sans doublon.
pub fn parse_departures(raw: &str) -> Result<Vec<u32>, &'static str> {
    let mut out = Vec::new();
    for part in raw.split([',', ';', ' ']).map(str::trim).filter(|p| !p.is_empty()) {
        out.push(parse_time(part).ok_or("shuttle__invalid_time")?);
    }
    normalize_departures(out)
}

/// Trie et dédoublonne des heures de départ ; au moins une, au plus 48.
pub fn normalize_departures(mut d: Vec<u32>) -> Result<Vec<u32>, &'static str> {
    if d.iter().any(|m| *m >= 24 * 60) {
        return Err("shuttle__invalid_time");
    }
    d.sort_unstable();
    d.dedup();
    if d.is_empty() || d.len() > MAX_DEPARTURES {
        return Err("shuttle__invalid_departures");
    }
    Ok(d)
}

/// Réglages d'une ligne à vérifier (hors lieux et routes, vérifiés par le service).
#[derive(Debug, Clone, PartialEq)]
pub struct Settings<'a> {
    pub mode: LineMode,
    pub stops: &'a [u64],
    pub departures: &'a [u32],
    pub dwell_minutes: u32,
    pub speed_kmh: f64,
    pub capacity: u32,
    pub fare: u64,
}

/// Bornes d'une ligne. Deux arrêts consécutifs sont différents ; une boucle ne répète pas son
/// premier arrêt à la fin (le retour est automatique).
pub fn check_settings(s: &Settings) -> Result<(), &'static str> {
    if s.stops.len() < 2 || s.stops.len() > MAX_STOPS {
        return Err("shuttle__invalid_stops");
    }
    if s.stops.windows(2).any(|w| w[0] == w[1]) || (s.mode == LineMode::Loop && s.stops.first() == s.stops.last()) {
        return Err("shuttle__repeated_stop");
    }
    if s.departures.is_empty() || s.departures.len() > MAX_DEPARTURES || s.departures.iter().any(|m| *m >= 24 * 60) {
        return Err("shuttle__invalid_departures");
    }
    if s.dwell_minutes == 0 || s.dwell_minutes > MAX_DWELL_MINUTES {
        return Err("shuttle__invalid_dwell");
    }
    if !s.speed_kmh.is_finite() || s.speed_kmh <= 0.0 || s.speed_kmh > MAX_SPEED_KMH {
        return Err("shuttle__invalid_speed");
    }
    if s.capacity == 0 || s.capacity > MAX_CAPACITY {
        return Err("shuttle__invalid_capacity");
    }
    if s.fare > MAX_FARE {
        return Err("shuttle__invalid_fare");
    }
    Ok(())
}

/// Les changements qui déplacent les navettes (arrêts, routes, horaire, vitesse, activation) sont
/// refusés tant qu'un groupe est à bord ; nom, type, capacité et prix se changent à tout moment.
pub fn schedule_changed(a: &ShuttleLine, b: &ShuttleLine) -> bool {
    a.mode != b.mode || a.stops != b.stops || a.paths != b.paths || a.departures != b.departures || a.dwell_minutes != b.dwell_minutes || a.speed_kmh != b.speed_kmh || a.enabled != b.enabled
}

/// Arrêts d'une course, dans l'ordre : aller-retour `A B C B A`, boucle `A B C A`.
pub fn sequence(stops: &[u64], mode: LineMode) -> Vec<u64> {
    let mut seq = stops.to_vec();
    match mode {
        LineMode::RoundTrip => seq.extend(stops.iter().rev().skip(1)),
        LineMode::Loop => seq.extend(stops.first()),
    }
    seq
}

// ---------------------------------------------------------------------------
// Plus court chemin
// ---------------------------------------------------------------------------

/// Route du graphe (`channel_id`, extrémités, longueur).
#[derive(Debug, Clone, PartialEq)]
pub struct Edge {
    pub road_id: u64,
    pub a: u64,
    pub b: u64,
    pub km: f64,
}

#[derive(PartialEq)]
struct Visit(f64, u64);
impl Eq for Visit {}
impl Ord for Visit {
    fn cmp(&self, other: &Self) -> Ordering {
        // Tas min : la plus petite distance d'abord, puis le plus petit lieu (ordre stable).
        other.0.total_cmp(&self.0).then_with(|| other.1.cmp(&self.1))
    }
}
impl PartialOrd for Visit {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Plus court chemin (somme des distances) de `from` à `to`, routes secrètes comprises : la liste
/// des routes empruntées. `None` sans chemin. À distance égale, le résultat est stable.
pub fn shortest_path(edges: &[Edge], from: u64, to: u64) -> Option<Vec<u64>> {
    if from == to {
        return Some(vec![]);
    }
    let mut adjacent: HashMap<u64, Vec<&Edge>> = HashMap::new();
    for e in edges {
        adjacent.entry(e.a).or_default().push(e);
        adjacent.entry(e.b).or_default().push(e);
    }
    for list in adjacent.values_mut() {
        list.sort_by_key(|e| e.road_id);
    }
    let mut best: HashMap<u64, f64> = HashMap::from([(from, 0.0)]);
    let mut came: HashMap<u64, (u64, u64)> = HashMap::new();
    let mut heap = BinaryHeap::from([Visit(0.0, from)]);
    while let Some(Visit(d, place)) = heap.pop() {
        if place == to {
            break;
        }
        if best.get(&place).is_some_and(|b| d > *b) {
            continue;
        }
        for e in adjacent.get(&place).map(Vec::as_slice).unwrap_or_default() {
            let next = if e.a == place { e.b } else { e.a };
            let nd = d + e.km.max(0.0);
            if best.get(&next).is_none_or(|b| nd < *b) {
                best.insert(next, nd);
                came.insert(next, (place, e.road_id));
                heap.push(Visit(nd, next));
            }
        }
    }
    let mut path = Vec::new();
    let mut at = to;
    while at != from {
        let (prev, road) = *came.get(&at)?;
        path.push(road);
        at = prev;
    }
    path.reverse();
    Some(path)
}

/// Routes de chaque tronçon de l'aller (`stops[i]` → `stops[i+1]`), plus le retour au premier arrêt
/// pour une boucle. `Err(i)` : pas de chemin entre `stops[i]` et l'arrêt suivant.
pub fn plan_paths(edges: &[Edge], stops: &[u64], mode: LineMode) -> Result<Vec<Vec<u64>>, usize> {
    let mut pairs: Vec<(u64, u64)> = stops.windows(2).map(|w| (w[0], w[1])).collect();
    if mode == LineMode::Loop {
        if let (Some(&last), Some(&first)) = (stops.last(), stops.first()) {
            pairs.push((last, first));
        }
    }
    pairs.iter().enumerate().map(|(i, (a, b))| shortest_path(edges, *a, *b).ok_or(i)).collect()
}

// ---------------------------------------------------------------------------
// Horaire d'une course (secondes de l'univers, depuis le départ du premier arrêt)
// ---------------------------------------------------------------------------

/// Arrêt d'une course.
#[derive(Debug, Clone, PartialEq)]
pub struct StopTime {
    pub place: u64,
    pub arrive: f64,
    /// `None` au terminus.
    pub depart: Option<f64>,
}

/// Une route parcourue pendant une course.
#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    /// Tronçon entre l'arrêt `leg` et l'arrêt `leg + 1` de la séquence.
    pub leg: usize,
    pub road_id: u64,
    pub from: u64,
    pub to: u64,
    pub km: f64,
    pub start: f64,
    pub end: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Timetable {
    pub stops: Vec<StopTime>,
    pub segments: Vec<Segment>,
    /// Arrivée au terminus.
    pub duration: f64,
}

impl Timetable {
    pub fn last(&self) -> usize {
        self.stops.len().saturating_sub(1)
    }

    /// Routes de la course, dans l'ordre (sans doublon).
    pub fn road_ids(&self) -> Vec<u64> {
        let mut seen = HashSet::new();
        self.segments.iter().map(|s| s.road_id).filter(|r| seen.insert(*r)).collect()
    }
}

/// Parcourt les routes `roads` depuis `start` : les tronçons orientés, ou une erreur si une route a
/// disparu ou ne part pas du bon lieu.
fn walk(roads: &[u64], start: u64, end: u64, edges: &HashMap<u64, Edge>) -> Result<Vec<(u64, u64, u64, f64)>, &'static str> {
    let mut at = start;
    let mut out = Vec::with_capacity(roads.len());
    for id in roads {
        let e = edges.get(id).ok_or("shuttle__road_missing")?;
        let next = if e.a == at {
            e.b
        } else if e.b == at {
            e.a
        } else {
            return Err("shuttle__road_missing");
        };
        out.push((*id, at, next, e.km.max(0.0)));
        at = next;
    }
    if at != end {
        return Err("shuttle__road_missing");
    }
    Ok(out)
}

/// Horaire d'une course de la ligne. `edges` : routes de l'univers par `channel_id`.
/// Erreur `shuttle__road_missing` si une route de la ligne a été supprimée ou déplacée.
pub fn timetable(line: &ShuttleLine, edges: &HashMap<u64, Edge>) -> Result<Timetable, &'static str> {
    let n = line.stops.len();
    if n < 2 || line.speed_kmh <= 0.0 || !line.speed_kmh.is_finite() {
        return Err("shuttle__invalid_stops");
    }
    let expected = if line.mode == LineMode::Loop { n } else { n - 1 };
    if line.paths.len() != expected {
        return Err("shuttle__road_missing");
    }
    let roads: usize = line.paths.iter().map(Vec::len).sum();
    if roads * if line.mode == LineMode::Loop { 1 } else { 2 } > MAX_RUN_ROADS {
        return Err("shuttle__too_long");
    }
    // Tronçons de la course : l'aller, puis le retour (inverse de l'aller) ou la fermeture de la boucle.
    let mut legs: Vec<Vec<(u64, u64, u64, f64)>> = Vec::new();
    for i in 0..n - 1 {
        legs.push(walk(&line.paths[i], line.stops[i], line.stops[i + 1], edges)?);
    }
    match line.mode {
        LineMode::Loop => legs.push(walk(&line.paths[n - 1], line.stops[n - 1], line.stops[0], edges)?),
        LineMode::RoundTrip => {
            for i in (0..n - 1).rev() {
                let back: Vec<u64> = line.paths[i].iter().rev().copied().collect();
                legs.push(walk(&back, line.stops[i + 1], line.stops[i], edges)?);
            }
        }
    }
    let seq = sequence(&line.stops, line.mode);
    let dwell = line.dwell_minutes as f64 * 60.0;
    let mut stops = vec![StopTime { place: seq[0], arrive: -dwell, depart: Some(0.0) }];
    let mut segments = Vec::new();
    let mut t = 0.0;
    for (leg, roads) in legs.iter().enumerate() {
        for &(road_id, from, to, km) in roads {
            let dur = km / line.speed_kmh * 3600.0;
            segments.push(Segment { leg, road_id, from, to, km, start: t, end: t + dur });
            t += dur;
        }
        let last = leg + 1 == legs.len();
        stops.push(StopTime { place: seq[leg + 1], arrive: t, depart: (!last).then_some(t + dwell) });
        if !last {
            t += dwell;
        }
    }
    Ok(Timetable { stops, segments, duration: t })
}

// ---------------------------------------------------------------------------
// Horloge de l'univers
// ---------------------------------------------------------------------------

/// Temps de l'univers : origine (secondes UNIX) et durée réelle d'une journée de l'univers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clock {
    pub origin: i64,
    /// Secondes réelles par journée de l'univers (4 phases).
    pub day: i64,
}

impl Clock {
    /// `(origine, durée d'une phase)` de `universe::time::universe_time_params`.
    pub fn from_params(origin: u64, phase_secs: u64) -> Self {
        Clock { origin: origin as i64, day: (phase_secs.max(1) * 4) as i64 }
    }

    /// Secondes réelles par seconde de l'univers.
    pub fn factor(&self) -> f64 {
        self.day as f64 / DAY_SECS
    }

    /// Instant réel d'un moment de la course `run` (`offset` en secondes de l'univers).
    pub fn at(&self, run: i64, offset: f64) -> i64 {
        run + (offset * self.factor()).round() as i64
    }

    /// Départ du premier arrêt à `minute` (heure de l'univers) le jour `day` (depuis l'origine).
    pub fn run_start(&self, day: i64, minute: u32) -> i64 {
        self.origin + day * self.day + (minute as f64 * 60.0 * self.factor()).round() as i64
    }

    /// Vitesse en km par heure réelle (`TravelGroup::modified_speed`).
    pub fn real_speed(&self, rp_kmh: f64) -> f64 {
        rp_kmh / self.factor()
    }

    /// Heure de l'univers (minutes de la journée) à l'instant `t`.
    pub fn minute_of_day(&self, t: i64) -> u32 {
        let pos = (t - self.origin).rem_euclid(self.day.max(1));
        ((pos as f64 / self.day.max(1) as f64) * 1440.0) as u32 % 1440
    }

    /// Durée réelle (secondes) de `rp_secs` secondes de l'univers.
    pub fn real_secs(&self, rp_secs: f64) -> i64 {
        (rp_secs * self.factor()).round() as i64
    }
}

/// Courses dont la vie (du quai au terminus) touche `[from, to]` (secondes réelles), triées.
pub fn runs_between(clock: &Clock, departures: &[u32], tt: &Timetable, from: i64, to: i64) -> Vec<i64> {
    let before = -clock.real_secs(tt.stops[0].arrive); // quai avant le départ
    let after = clock.real_secs(tt.duration);
    let (lo, hi) = (from - after - 1, to + before + 1);
    let day = clock.day.max(1);
    let (d0, d1) = ((lo - clock.origin).div_euclid(day) - 1, (hi - clock.origin).div_euclid(day) + 1);
    let mut out = Vec::new();
    for d in d0..=d1 {
        for &m in departures {
            let run = clock.run_start(d, m);
            let (start, end) = (clock.at(run, tt.stops[0].arrive), clock.at(run, tt.duration));
            if start <= to && end >= from {
                out.push(run);
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Où est la navette de la course `run` à l'instant `now` (secondes réelles).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Position {
    /// Pas encore à quai au premier arrêt.
    Before,
    /// À l'arrêt `index` (terminus exclu) : arrivée, départ.
    AtStop { index: usize, arrived: i64, departs: i64 },
    /// Sur le tronçon `segment` : entrée et sortie de la route.
    OnRoad { segment: usize, entered: i64, exits: i64 },
    /// Arrivée au terminus : la course est finie.
    After,
}

pub fn position(clock: &Clock, tt: &Timetable, run: i64, now: i64) -> Position {
    if now < clock.at(run, tt.stops[0].arrive) {
        return Position::Before;
    }
    if now >= clock.at(run, tt.duration) {
        return Position::After;
    }
    for (index, s) in tt.stops.iter().enumerate() {
        if let Some(d) = s.depart {
            let (a, d) = (clock.at(run, s.arrive), clock.at(run, d));
            if a <= now && now < d {
                return Position::AtStop { index, arrived: a, departs: d };
            }
        }
    }
    for (segment, s) in tt.segments.iter().enumerate() {
        let (a, b) = (clock.at(run, s.start), clock.at(run, s.end));
        if a <= now && now < b {
            return Position::OnRoad { segment, entered: a, exits: b };
        }
    }
    Position::After
}

/// Fraction (0–1) parcourue sur la route du tronçon à l'instant `now`.
#[cfg(test)] // seulement utilisé par les tests
pub fn fraction(entered: i64, exits: i64, now: i64) -> f64 {
    if exits <= entered {
        return 1.0;
    }
    ((now - entered) as f64 / (exits - entered) as f64).clamp(0.0, 1.0)
}

/// Ce qui arrive à une navette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    /// Arrivée à l'arrêt `index` (0 : mise à quai au premier arrêt ; dernier : terminus).
    Arrive(usize),
    /// Départ de l'arrêt `index`.
    Depart(usize),
    /// Passage sur la route `segment` (lieu traversé sans arrêt).
    Enter(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunEvent {
    pub at: i64,
    pub run: i64,
    pub kind: EventKind,
}

/// Évènements d'une course, dans l'ordre.
pub fn events_of_run(clock: &Clock, tt: &Timetable, run: i64) -> Vec<RunEvent> {
    let mut out = vec![RunEvent { at: clock.at(run, tt.stops[0].arrive), run, kind: EventKind::Arrive(0) }];
    out.push(RunEvent { at: clock.at(run, 0.0), run, kind: EventKind::Depart(0) });
    let mut previous_leg = None;
    for (i, s) in tt.segments.iter().enumerate() {
        if previous_leg == Some(s.leg) {
            out.push(RunEvent { at: clock.at(run, s.start), run, kind: EventKind::Enter(i) });
        }
        let leg_ends = tt.segments.get(i + 1).is_none_or(|n| n.leg != s.leg);
        previous_leg = Some(s.leg);
        if leg_ends {
            let index = s.leg + 1;
            out.push(RunEvent { at: clock.at(run, tt.stops[index].arrive), run, kind: EventKind::Arrive(index) });
            if let Some(d) = tt.stops[index].depart {
                out.push(RunEvent { at: clock.at(run, d), run, kind: EventKind::Depart(index) });
            }
        }
    }
    out
}

/// Évènements dans `]after, upto]` des courses de l'horaire et des courses `extra` (courses dont un
/// groupe est à bord, même si l'horaire a changé depuis), triés par instant.
pub fn events_between(clock: &Clock, departures: &[u32], tt: &Timetable, extra: &[i64], after: i64, upto: i64) -> Vec<RunEvent> {
    let mut runs = runs_between(clock, departures, tt, after, upto);
    runs.extend(extra);
    runs.sort_unstable();
    runs.dedup();
    // Les évènements d'une course ne sont listés que si l'un d'eux tombe dans l'intervalle.
    runs.retain(|r| next_of_run(clock, tt, *r, after).is_some_and(|at| at <= upto));
    let mut out: Vec<RunEvent> = runs.into_iter().flat_map(|r| events_of_run(clock, tt, r)).filter(|e| e.at > after && e.at <= upto).collect();
    // Tri stable : à instant égal, l'ordre de la course est gardé.
    out.sort_by_key(|e| e.at);
    out
}

/// Prochain évènement après `t` (dans la journée de l'univers qui suit).
pub fn next_event_after(clock: &Clock, departures: &[u32], tt: &Timetable, extra: &[i64], t: i64) -> Option<i64> {
    let upto = t + clock.day.max(1) + 1;
    let runs = runs_between(clock, departures, tt, t, upto);
    runs.iter().chain(extra).filter_map(|r| next_of_run(clock, tt, *r, t)).min().filter(|at| *at <= upto)
}

/// Premier évènement de la course `run` après `t`, sans les lister tous : les instants d'une
/// course sont croissants.
fn next_of_run(clock: &Clock, tt: &Timetable, run: i64, t: i64) -> Option<i64> {
    let stop = tt.stops.partition_point(|s| clock.at(run, s.arrive) <= t);
    let arrive = tt.stops.get(stop).map(|s| clock.at(run, s.arrive));
    let left = tt.stops.partition_point(|s| s.depart.is_some_and(|d| clock.at(run, d) <= t));
    let depart = tt.stops.get(left).and_then(|s| s.depart).map(|d| clock.at(run, d));
    let road = tt.segments.partition_point(|s| clock.at(run, s.start) <= t);
    let enter = tt.segments.get(road).map(|s| clock.at(run, s.start));
    [arrive, depart, enter].into_iter().flatten().min()
}

/// Prochains départs depuis `place` après `now` : `(course, indice de l'arrêt, départ)`.
pub fn next_departures(clock: &Clock, departures: &[u32], tt: &Timetable, place: u64, now: i64, limit: usize) -> Vec<(i64, usize, i64)> {
    let upto = now + clock.day.max(1);
    let stops: Vec<(usize, f64)> = tt.stops.iter().enumerate().filter(|(_, s)| s.place == place).filter_map(|(i, s)| Some((i, s.depart?))).collect();
    let mut out: Vec<(i64, usize, i64)> = runs_between(clock, departures, tt, now, upto)
        .into_iter()
        .flat_map(|run| stops.iter().map(move |&(i, d)| (run, i, clock.at(run, d))))
        .filter(|(_, _, at)| *at > now && *at <= upto)
        .collect();
    out.sort_by_key(|(_, _, at)| *at);
    out.truncate(limit);
    out
}

/// Navette à l'arrêt à `place` pour qu'on y monte : `(arrêt, départ)`.
pub fn boardable(tt: &Timetable, pos: &Position, place: u64) -> Option<(usize, i64)> {
    match *pos {
        Position::AtStop { index, departs, .. } if tt.stops[index].place == place => Some((index, departs)),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Visibilité (brouillard, routes secrètes)
// ---------------------------------------------------------------------------

/// Ce qu'un joueur peut voir : les routes et les lieux montrés par sa carte.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sight {
    pub roads: HashSet<u64>,
    pub places: HashSet<u64>,
}

/// Routes et lieux d'un joueur. Sous brouillard : seulement les routes empruntées (et celle où il
/// est) et leurs extrémités. Sans brouillard : les routes publiques et les secrètes déjà prises.
pub fn sight(edges: &[(Edge, bool)], known: &HashSet<u64>, fog: bool, here: Option<u64>, current_road: Option<u64>) -> Sight {
    let mut s = Sight::default();
    for (e, secret) in edges {
        let seen = known.contains(&e.road_id) || current_road == Some(e.road_id) || (!fog && !secret);
        if seen {
            s.roads.insert(e.road_id);
            s.places.insert(e.a);
            s.places.insert(e.b);
        }
    }
    s.places.extend(here);
    s
}

/// La navette se voit-elle ? À un arrêt : si le lieu est visible ; sur une route : si la route l'est.
pub fn visible(tt: &Timetable, pos: &Position, sight: &Sight) -> bool {
    match *pos {
        Position::AtStop { index, .. } => sight.places.contains(&tt.stops[index].place),
        Position::OnRoad { segment, .. } => sight.roads.contains(&tt.segments[segment].road_id),
        Position::Before | Position::After => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::shuttles::{name_key, ShuttleKind};
    use mongodb::bson::oid::ObjectId;

    fn edge(road_id: u64, a: u64, b: u64, km: f64) -> Edge {
        Edge { road_id, a, b, km }
    }

    fn line(stops: Vec<u64>, paths: Vec<Vec<u64>>, mode: LineMode) -> ShuttleLine {
        ShuttleLine {
            id: ObjectId::new(),
            universe_id: ObjectId::new(),
            name: "L".into(),
            name_key: name_key("L"),
            kind: ShuttleKind::Land,
            mode,
            stops,
            paths,
            departures: vec![8 * 60],
            dwell_minutes: 10,
            speed_kmh: 60.0,
            capacity: 4,
            fare: 0,
            avoid_secret: false,
            enabled: true,
            created_by: 1,
            created_at: 0,
            updated_at: 0,
        }
    }

    /// A(1) –10 km– B(2) –20 km– C(3) ; raccourci secret A–C de 25 km ; D(4) isolé.
    fn graph() -> Vec<Edge> {
        vec![edge(12, 1, 2, 10.0), edge(23, 2, 3, 20.0), edge(13, 1, 3, 25.0)]
    }

    fn by_id(edges: &[Edge]) -> HashMap<u64, Edge> {
        edges.iter().map(|e| (e.road_id, e.clone())).collect()
    }

    #[test]
    fn times_are_read_in_several_forms() {
        assert_eq!(parse_time("08:05"), Some(485));
        assert_eq!(parse_time("8h05"), Some(485));
        assert_eq!(parse_time("8h"), Some(480));
        assert_eq!(parse_time("23"), Some(23 * 60));
        assert_eq!(parse_time("24:00"), None);
        assert_eq!(parse_time("7:60"), None);
        assert_eq!(parse_time("abc"), None);
        assert_eq!(format_time(485), "08:05");
        assert_eq!(parse_departures("14:00, 8h;8:00 20").unwrap(), vec![480, 840, 1200]);
        assert_eq!(parse_departures(" , ").unwrap_err(), "shuttle__invalid_departures");
        assert_eq!(parse_departures("8:00, 25h").unwrap_err(), "shuttle__invalid_time");
    }

    #[test]
    fn settings_are_bounded() {
        let ok = Settings { mode: LineMode::RoundTrip, stops: &[1, 2], departures: &[480], dwell_minutes: 5, speed_kmh: 30.0, capacity: 10, fare: 0 };
        assert_eq!(check_settings(&ok), Ok(()));
        assert_eq!(check_settings(&Settings { stops: &[1], ..ok.clone() }), Err("shuttle__invalid_stops"));
        assert_eq!(check_settings(&Settings { stops: &[1, 1, 2], ..ok.clone() }), Err("shuttle__repeated_stop"));
        assert_eq!(check_settings(&Settings { mode: LineMode::Loop, stops: &[1, 2, 1], ..ok.clone() }), Err("shuttle__repeated_stop"));
        assert_eq!(check_settings(&Settings { stops: &[1, 2, 1], ..ok.clone() }), Ok(()), "a round trip may come back through a stop");
        assert_eq!(check_settings(&Settings { departures: &[], ..ok.clone() }), Err("shuttle__invalid_departures"));
        assert_eq!(check_settings(&Settings { dwell_minutes: 0, ..ok.clone() }), Err("shuttle__invalid_dwell"));
        assert_eq!(check_settings(&Settings { speed_kmh: 0.0, ..ok.clone() }), Err("shuttle__invalid_speed"));
        assert_eq!(check_settings(&Settings { speed_kmh: f64::NAN, ..ok.clone() }), Err("shuttle__invalid_speed"));
        assert_eq!(check_settings(&Settings { capacity: 0, ..ok.clone() }), Err("shuttle__invalid_capacity"));
        assert_eq!(check_settings(&Settings { fare: MAX_FARE + 1, ..ok.clone() }), Err("shuttle__invalid_fare"));
        assert!(valid_name(" Ligne 1 ") && !valid_name("  ") && !valid_name(&"x".repeat(51)));
    }

    #[test]
    fn sequences_go_back_or_loop() {
        assert_eq!(sequence(&[1, 2, 3], LineMode::RoundTrip), vec![1, 2, 3, 2, 1]);
        assert_eq!(sequence(&[1, 2, 3], LineMode::Loop), vec![1, 2, 3, 1]);
        assert_eq!(sequence(&[1, 2], LineMode::RoundTrip), vec![1, 2, 1]);
    }

    #[test]
    fn the_shortest_path_may_cross_places_and_take_secret_roads() {
        let g = graph();
        assert_eq!(shortest_path(&g, 1, 3), Some(vec![13]), "25 km beats 10 + 20");
        assert_eq!(shortest_path(&g, 2, 1), Some(vec![12]));
        let long = vec![edge(12, 1, 2, 10.0), edge(23, 2, 3, 20.0), edge(13, 1, 3, 40.0)];
        assert_eq!(shortest_path(&long, 1, 3), Some(vec![12, 23]), "through B");
        assert_eq!(shortest_path(&g, 1, 4), None);
        assert_eq!(shortest_path(&g, 2, 2), Some(vec![]));
        assert_eq!(plan_paths(&long, &[1, 3], LineMode::Loop), Ok(vec![vec![12, 23], vec![23, 12]]));
        assert_eq!(plan_paths(&g, &[1, 2, 4], LineMode::RoundTrip), Err(1));
    }

    #[test]
    fn a_round_trip_timetable_dwells_at_each_stop_and_returns() {
        let g = by_id(&graph());
        // 60 km/h : 10 km = 600 s, 20 km = 1200 s ; 10 min d'arrêt.
        let tt = timetable(&line(vec![1, 2, 3], vec![vec![12], vec![23]], LineMode::RoundTrip), &g).unwrap();
        let places: Vec<u64> = tt.stops.iter().map(|s| s.place).collect();
        assert_eq!(places, vec![1, 2, 3, 2, 1]);
        assert_eq!(tt.stops[0], StopTime { place: 1, arrive: -600.0, depart: Some(0.0) });
        assert_eq!(tt.stops[1], StopTime { place: 2, arrive: 600.0, depart: Some(1200.0) });
        assert_eq!(tt.stops[2], StopTime { place: 3, arrive: 2400.0, depart: Some(3000.0) });
        assert_eq!(tt.stops[4], StopTime { place: 1, arrive: 5400.0, depart: None });
        assert_eq!(tt.duration, 5400.0);
        assert_eq!((tt.segments[2].from, tt.segments[2].to), (3, 2), "the way back is reversed");
        assert_eq!(tt.road_ids(), vec![12, 23]);
    }

    #[test]
    fn a_deleted_road_breaks_the_timetable() {
        let mut g = by_id(&graph());
        g.remove(&23);
        assert_eq!(timetable(&line(vec![1, 2, 3], vec![vec![12], vec![23]], LineMode::RoundTrip), &g), Err("shuttle__road_missing"));
        // Une route qui ne part plus du bon lieu.
        let g = by_id(&[edge(12, 1, 2, 10.0), edge(23, 5, 3, 20.0)]);
        assert_eq!(timetable(&line(vec![1, 2, 3], vec![vec![12], vec![23]], LineMode::RoundTrip), &g), Err("shuttle__road_missing"));
    }

    /// Temps réel : un jour de l'univers dure 24 h réelles (facteur 1), origine 0.
    const REAL: Clock = Clock { origin: 0, day: 86_400 };

    #[test]
    fn the_clock_converts_universe_time() {
        let fast = Clock::from_params(1000, 3600); // une journée en 4 h réelles : facteur 1/6
        assert_eq!(fast.day, 14_400);
        assert_eq!(fast.run_start(0, 12 * 60), 1000 + 7200);
        assert_eq!(fast.run_start(2, 0), 1000 + 2 * 14_400);
        assert!((fast.real_speed(10.0) - 60.0).abs() < 1e-9, "10 km/h of the universe = 60 km per real hour");
        assert_eq!(fast.minute_of_day(1000 + 7200), 720);
        assert_eq!(fast.minute_of_day(1000 - 1), 1439);
    }

    #[test]
    fn positions_follow_the_timetable() {
        let g = by_id(&[edge(12, 1, 2, 10.0), edge(23, 2, 3, 20.0)]);
        let tt = timetable(&line(vec![1, 3], vec![vec![12, 23]], LineMode::RoundTrip), &g).unwrap();
        let run = 10_000;
        assert_eq!(position(&REAL, &tt, run, run - 601), Position::Before);
        assert_eq!(position(&REAL, &tt, run, run - 600), Position::AtStop { index: 0, arrived: run - 600, departs: run });
        assert_eq!(position(&REAL, &tt, run, run), Position::OnRoad { segment: 0, entered: run, exits: run + 600 });
        // Lieu B traversé sans arrêt : on passe directement sur la route suivante.
        assert_eq!(position(&REAL, &tt, run, run + 600), Position::OnRoad { segment: 1, entered: run + 600, exits: run + 1800 });
        assert_eq!(position(&REAL, &tt, run, run + 1800), Position::AtStop { index: 1, arrived: run + 1800, departs: run + 2400 });
        assert_eq!(position(&REAL, &tt, run, run + 4200 - 1), Position::OnRoad { segment: 3, entered: run + 3600, exits: run + 4200 });
        assert_eq!(position(&REAL, &tt, run, run + 4200), Position::After, "terminus: the run is over");
        assert_eq!(fraction(run, run + 600, run + 150), 0.25);
        assert_eq!(boardable(&tt, &position(&REAL, &tt, run, run - 10), 1), Some((0, run)));
        assert_eq!(boardable(&tt, &position(&REAL, &tt, run, run - 10), 3), None);
    }

    #[test]
    fn events_list_arrivals_departures_and_crossings() {
        let g = by_id(&[edge(12, 1, 2, 10.0), edge(23, 2, 3, 20.0)]);
        let tt = timetable(&line(vec![1, 3], vec![vec![12, 23]], LineMode::RoundTrip), &g).unwrap();
        let run = 0;
        let kinds: Vec<(i64, EventKind)> = events_of_run(&REAL, &tt, run).into_iter().map(|e| (e.at, e.kind)).collect();
        assert_eq!(
            kinds,
            vec![
                (-600, EventKind::Arrive(0)),
                (0, EventKind::Depart(0)),
                (600, EventKind::Enter(1)),
                (1800, EventKind::Arrive(1)),
                (2400, EventKind::Depart(1)),
                (3600, EventKind::Enter(3)),
                (4200, EventKind::Arrive(2)),
            ]
        );
    }

    /// Audit n°5, N1 : une course trop longue est refusée, et le prochain évènement se trouve sans
    /// lister toute la course.
    #[test]
    fn long_runs_are_refused_and_the_next_event_is_found_directly() {
        let g = by_id(&[edge(12, 1, 2, 10.0), edge(23, 2, 3, 20.0)]);
        let endless = line(vec![1, 2], vec![vec![12; MAX_RUN_ROADS / 2 + 1]], LineMode::RoundTrip);
        assert_eq!(timetable(&endless, &g).unwrap_err(), "shuttle__too_long");
        for mode in [LineMode::RoundTrip, LineMode::Loop] {
            let paths = if mode == LineMode::Loop { vec![vec![12, 23], vec![23, 12]] } else { vec![vec![12, 23]] };
            let tt = timetable(&line(vec![1, 3], paths, mode), &g).unwrap();
            for t in (-700..5_000).step_by(50).chain([-601, -600, -599, 599, 600, 601]) {
                let listed = events_of_run(&REAL, &tt, 0).iter().map(|e| e.at).filter(|at| *at > t).min();
                assert_eq!(next_of_run(&REAL, &tt, 0, t), listed, "{mode:?} at {t}");
            }
        }
    }

    #[test]
    fn runs_repeat_every_day_and_overlap_midnight() {
        let g = by_id(&graph());
        let mut l = line(vec![1, 2], vec![vec![12]], LineMode::RoundTrip);
        l.departures = vec![23 * 60 + 55];
        let tt = timetable(&l, &g).unwrap();
        let day = REAL.day;
        // La course de la veille au soir roule encore après minuit.
        let runs = runs_between(&REAL, &l.departures, &tt, day + 60, day + 120);
        assert_eq!(runs, vec![day - 300]);
        let window = runs_between(&REAL, &l.departures, &tt, 0, 3 * day);
        assert_eq!(window.len(), 4, "the run of the eve plus three days: {window:?}");
        // Évènements dans une fenêtre ]a, b] et prochain évènement.
        let ev = events_between(&REAL, &l.departures, &tt, &[], day - 300 - 1, day - 300);
        assert_eq!(ev.iter().map(|e| e.kind).collect::<Vec<_>>(), vec![EventKind::Depart(0)]);
        assert_eq!(next_event_after(&REAL, &l.departures, &tt, &[], day - 300), Some(day - 300 + 600));
        // Une course hors horaire (gardée par un groupe à bord) a encore ses évènements.
        let ghost = events_between(&REAL, &[], &tt, &[5_000], 4_000, 4_500);
        assert_eq!(ghost.iter().map(|e| e.kind).collect::<Vec<_>>(), vec![EventKind::Arrive(0)]);
        assert_eq!(next_departures(&REAL, &l.departures, &tt, 2, 0, 3).len(), 1);
        assert_eq!(next_departures(&REAL, &l.departures, &tt, 1, 0, 3)[0].2, day - 300);
    }

    #[test]
    fn players_only_see_shuttles_on_roads_they_know() {
        let g = by_id(&graph());
        let tt = timetable(&line(vec![1, 3], vec![vec![13]], LineMode::RoundTrip), &g).unwrap();
        let edges = vec![(edge(12, 1, 2, 10.0), false), (edge(23, 2, 3, 20.0), false), (edge(13, 1, 3, 25.0), true)];
        let on_secret = position(&REAL, &tt, 0, 10);
        let at_a = position(&REAL, &tt, 0, -10);
        // Sans brouillard : routes publiques, pas la secrète inconnue.
        let open = sight(&edges, &HashSet::new(), false, Some(2), None);
        assert!(!visible(&tt, &on_secret, &open));
        assert!(visible(&tt, &at_a, &open));
        // Route secrète empruntée : visible.
        assert!(visible(&tt, &on_secret, &sight(&edges, &HashSet::from([13]), false, Some(2), None)));
        // Sous brouillard, rien d'autre que ce qui a été parcouru (et le lieu où l'on est).
        let fog = sight(&edges, &HashSet::new(), true, Some(2), None);
        assert!(!visible(&tt, &at_a, &fog));
        assert!(visible(&tt, &at_a, &sight(&edges, &HashSet::new(), true, Some(1), None)));
        assert!(visible(&tt, &at_a, &sight(&edges, &HashSet::from([12]), true, Some(2), None)));
        assert!(!visible(&tt, &Position::After, &open));
    }

    #[test]
    fn schedule_changes_are_told_apart_from_cosmetic_ones() {
        let a = line(vec![1, 2], vec![vec![12]], LineMode::RoundTrip);
        let mut b = a.clone();
        b.name = "Autre".into();
        b.capacity = 99;
        b.fare = 5;
        assert!(!schedule_changed(&a, &b));
        b.departures = vec![600];
        assert!(schedule_changed(&a, &b));
    }
}
