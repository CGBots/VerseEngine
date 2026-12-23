//! Marche des navettes : un seul minuteur (`utility::timer`) réveillé au prochain évènement de
//! toutes les lignes (arrivée, départ, changement de route), qui déplace les groupes à bord et
//! annonce les arrêts dans les salons des lieux où un joueur est présent (sinon rien : moins de bruit).
//!
//! Rien n'est stocké d'un réveil à l'autre : la position de chaque navette se recalcule à partir
//! de l'horaire (`logic`). Au démarrage du bot ([`setup`]), chaque groupe à bord est replacé là où
//! sa navette se trouve maintenant (ou déposé au terminus si la course est finie), sans annoncer
//! les arrêts manqués.

use std::collections::{HashMap, HashSet};

use mongodb::bson::oid::ObjectId;
use once_cell::sync::Lazy;

use crate::audit::Audit;
use crate::database::places::{get_place_by_category_id, Place};
use crate::database::shuttles::{self, ShuttleLine, ShuttleRide};
use crate::database::travel::{SpaceType, TravelGroup};
use crate::shuttle::logic::{self, Clock, EventKind, Position, RunEvent, Timetable};
use crate::translation::get_by_locale;
use crate::utility::keyed::Locks;

/// Minuteur des navettes.
pub static TIMER: Lazy<crate::utility::timer::Timer> = Lazy::new(|| crate::utility::timer::Timer::new("shuttle"));
/// Ce qui est su des univers entre deux réveils (instants en secondes UNIX).
#[derive(Default)]
struct Cursors {
    /// Démarrage : curseur d'un univers pas encore traité.
    start: Option<i64>,
    /// Prochaine lecture de la liste des univers.
    list_at: i64,
    universes: HashMap<ObjectId, Cursor>,
}

struct Cursor {
    /// Dernier instant traité : le passage suivant traite `]at, maintenant]`.
    at: i64,
    /// Prochain évènement connu.
    due: i64,
    /// Changé pendant un traitement : à relire dès qu'il finit.
    changed: bool,
}
static CURSORS: Lazy<std::sync::Mutex<Cursors>> = Lazy::new(Default::default);
/// Univers traités en même temps.
static PLACES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);
/// Univers en cours de traitement, chacun dans sa tâche : un univers lent ne retarde pas les
/// navettes des autres (audit n°7, V8).
static AT_WORK: crate::utility::keyed::Busy<ObjectId> = crate::utility::keyed::Busy::new();
/// Sérialise, dans chaque univers, les changements de passagers (montée, descente, évènements,
/// suppression de ligne).
pub static RIDES: Locks<ObjectId> = Locks::new();

/// Au plus tant de secondes entre deux réveils (prise en compte d'un changement de l'horloge de
/// l'univers, d'une route supprimée…).
const MAX_SLEEP_SECS: u64 = 600;
/// Un réveil en retard ne rattrape pas plus que ceci.
const MAX_CATCH_UP_SECS: i64 = 3600;
/// Un arrêt passé depuis plus longtemps n'est plus annoncé (réveil en retard).
const ANNOUNCE_GRACE_SECS: i64 = 120;
/// Langue des annonces automatiques (comme les arrivées de voyage).
const LOCALE: &str = "fr";

fn now() -> i64 {
    crate::trade::service::now_secs() as i64
}

fn job() -> crate::utility::timer::Job {
    crate::utility::timer::job(process)
}

/// Une ligne, une route ou l'horloge de l'univers a changé : réveil immédiat pour recalculer son prochain évènement.
pub fn reload(universe_id: ObjectId) {
    {
        let mut c = cursors();
        let now = now();
        let start = c.start.unwrap_or(now);
        let cursor = c.universes.entry(universe_id).or_insert(Cursor { at: start, due: now, changed: true });
        (cursor.due, cursor.changed) = (now, true);
    }
    TIMER.schedule(0, job());
}

// ---------------------------------------------------------------------------
// Effets à appliquer hors du verrou (Discord)
// ---------------------------------------------------------------------------

/// Ce qu'un traitement doit faire sur Discord une fois les écritures en base terminées.
#[derive(Default)]
pub(crate) struct Effects {
    /// (serveur, joueur, rôle à donner, rôle à retirer).
    roles: Vec<(u64, u64, Option<u64>, Option<u64>)>,
    /// (lieu, message).
    announces: Vec<(Place, String)>,
    /// (univers, membres, route) : routes découvertes.
    remember: Vec<(ObjectId, Vec<u64>, u64)>,
    /// Univers dont les navettes ont bougé (évènement temps réel).
    universes: HashSet<ObjectId>,
}

impl Effects {
    pub(crate) fn announce(&mut self, place: Place, message: String) {
        self.announces.push((place, message));
    }

    pub(crate) fn touched(&mut self, universe_id: ObjectId) {
        self.universes.insert(universe_id);
    }

    /// Exécute les effets (sans attendre) : rôles, routes découvertes, annonces, temps réel.
    pub(crate) fn apply(self) {
        for u in &self.universes {
            crate::activity::events::notify_users(crate::activity::events::EventKind::ShuttleUpdated, *u, vec![]);
        }
        if self.roles.is_empty() && self.announces.is_empty() && self.remember.is_empty() {
            return;
        }
        tokio::spawn(async move {
            let http = crate::travel::logic::HTTP_CLIENT.lock().await.clone();
            for (universe_id, members, road_id) in self.remember {
                match &http {
                    Some(h) => crate::travel::service::remember(h, universe_id, &members, road_id, LOCALE).await,
                    None => {
                        let _ = crate::database::known_roads::remember_road(universe_id, &members, road_id).await;
                    }
                }
            }
            let Some(http) = http else { return };
            for (guild, user, add, remove) in self.roles {
                crate::travel::logic::manage_roles(http.clone(), guild, user, add, remove).await;
            }
            for (place, message) in self.announces {
                // Personne dans le lieu : l'annonce ne servirait à personne (moins de bruit pour
                // les spectateurs).
                if !someone_at(&place).await {
                    continue;
                }
                let channel = crate::travel::service::place_channel(&http, &place).await;
                crate::travel::service::announce(&http, channel, message).await;
            }
        });
    }
}

/// Au moins un joueur arrêté dans le lieu (erreur de lecture : on annonce quand même).
async fn someone_at(place: &Place) -> bool {
    crate::theft::service::present_players(place.universe_id, place.category_id).await.map(|p| !p.is_empty()).unwrap_or(true)
}

// ---------------------------------------------------------------------------
// Déplacement des groupes à bord
// ---------------------------------------------------------------------------

/// Cache des lieux d'un traitement.
#[derive(Default)]
pub(crate) struct Places(HashMap<(ObjectId, u64), Option<Place>>);

impl Places {
    pub(crate) async fn get(&mut self, universe_id: ObjectId, id: u64) -> Option<Place> {
        if let Some(p) = self.0.get(&(universe_id, id)) {
            return p.clone();
        }
        let p = get_place_by_category_id(universe_id, id).await.ok().flatten();
        self.0.insert((universe_id, id), p.clone());
        p
    }
}

/// Où poser un groupe à bord.
pub(crate) enum Spot<'a> {
    Place(u64),
    Road { segment: &'a logic::Segment, entered: i64, exits: i64, real_speed: f64 },
}

/// Rôles des lieux : le lieu quitté retire son rôle, le lieu atteint donne le sien.
async fn role_changes(group: &TravelGroup, new_place: Option<u64>, places: &mut Places, effects: &mut Effects) {
    let old_place = (group.actual_space_type == SpaceType::Place).then_some(group.actual_space_id);
    if old_place == new_place {
        return;
    }
    for &user in &group.members {
        if let Some(old) = old_place {
            if let Some(p) = places.get(group.universe_id, old).await {
                effects.roles.push((p.server_id, user, None, Some(p.role)));
            }
        }
        if let Some(new) = new_place {
            if let Some(p) = places.get(group.universe_id, new).await {
                effects.roles.push((p.server_id, user, Some(p.role), None));
            }
        }
    }
}

/// Pose le groupe `group_id` à `spot`. `None` si le groupe n'existe plus.
pub(crate) async fn move_group(universe_id: ObjectId, group_id: ObjectId, spot: Spot<'_>, places: &mut Places, effects: &mut Effects) -> mongodb::error::Result<Option<TravelGroup>> {
    let Some(mut group) = get_group(universe_id, group_id).await? else { return Ok(None) };
    match spot {
        Spot::Place(place) => {
            role_changes(&group, Some(place), places, effects).await;
            group.actual_space_type = SpaceType::Place;
            group.actual_space_id = place;
            group.is_in_move = false;
            group.is_end = false;
            group.step_start_timestamp = None;
            group.step_end_timestamp = None;
            group.modified_speed = 0.0;
            group.distance_traveled = 0.0;
            group.road_id = None;
            group.road_role_id = None;
            group.destination_id = None;
            group.destination_role_id = None;
        }
        Spot::Road { segment, entered, exits, real_speed } => {
            role_changes(&group, None, places, effects).await;
            let from = places.get(universe_id, segment.from).await;
            let to = places.get(universe_id, segment.to).await;
            group.actual_space_type = SpaceType::Road;
            group.actual_space_id = segment.road_id;
            group.is_in_move = false;
            group.is_end = false;
            // Position calculée comme un voyage (`calculate_distance_at`) : la carte et la fiche
            // de voyage la suivent sans autre écriture.
            group.step_start_timestamp = Some(entered.max(0) as u64);
            group.step_end_timestamp = Some(exits.max(0) as u64);
            group.modified_speed = real_speed;
            group.distance_traveled = 0.0;
            group.road_id = Some(segment.road_id);
            group.road_role_id = None;
            group.source_id = Some(segment.from);
            group.source_role_id = from.as_ref().map(|p| p.role);
            group.source_server_id = from.as_ref().map(|p| p.server_id);
            group.destination_id = Some(segment.to);
            group.destination_role_id = to.as_ref().map(|p| p.role);
            group.destination_server_id = to.as_ref().map(|p| p.server_id);
            effects.remember.push((universe_id, group.members.clone(), segment.road_id));
        }
    }
    group.upsert().await?;
    Ok(Some(group))
}

pub(crate) async fn get_group(universe_id: ObjectId, group_id: ObjectId) -> mongodb::error::Result<Option<TravelGroup>> {
    use crate::database::db_namespace::{TRAVELS_COLLECTION_NAME, VERSEENGINE_DB_NAME};
    crate::database::db_client::get_db_client()
        .await
        .database(VERSEENGINE_DB_NAME)
        .collection::<TravelGroup>(TRAVELS_COLLECTION_NAME)
        .find_one(mongodb::bson::doc! {"_id": group_id, "universe_id": universe_id})
        .await
}

/// Fait descendre un groupe là où il est, sans arrêt : dans un lieu, il y reste ; sur une route,
/// il s'y arrête (il pourra repartir à pied vers l'un des deux bouts, comme après `/travel_stop`).
/// Sert quand la ligne disparaît (suppression, route supprimée).
pub(crate) async fn evict(ride: &ShuttleRide, now: i64, reason: &str, effects: &mut Effects) -> mongodb::error::Result<()> {
    if let Some(mut group) = get_group(ride.universe_id, ride.group_id).await? {
        if group.actual_space_type == SpaceType::Road {
            let road_alive = match group.road_id {
                Some(r) => crate::database::road::get_road_by_channel_id(ride.universe_id, r).await?.is_some(),
                None => false,
            };
            if road_alive {
                group.distance_traveled = crate::travel::logic::calculate_distance_at(&group, now.max(0) as u64);
                group.step_start_timestamp = None;
                group.step_end_timestamp = None;
                group.modified_speed = 0.0;
                group.is_in_move = false;
                group.upsert().await?;
            } else if let Some(place) = group.source_id.or(group.destination_id) {
                // La route a disparu : le groupe revient au dernier lieu traversé.
                move_group(ride.universe_id, ride.group_id, Spot::Place(place), &mut Places::default(), effects).await?;
            }
        }
    }
    shuttles::delete_ride(ride.universe_id, ride.id).await?;
    Audit::new(ride.universe_id, "shuttle.alight")
        .by(ride.members.first().copied().unwrap_or(0))
        .target("shuttle", ride.line_id.to_hex(), String::new())
        .detail("members", ride.members.iter().map(|m| m.to_string()).collect::<Vec<_>>())
        .detail("how", reason.to_string())
        .record();
    effects.touched(ride.universe_id);
    Ok(())
}

/// Replace le groupe à bord là où sa navette se trouve à `now`. Vrai si le groupe est toujours à bord.
async fn sync_ride(ride: &ShuttleRide, line: &ShuttleLine, tt: &Timetable, clock: &Clock, now: i64, places: &mut Places, effects: &mut Effects) -> mongodb::error::Result<bool> {
    let pos = logic::position(clock, tt, ride.run_start, now);
    // Routes déjà parcourues depuis la montée (découverte, même pendant un arrêt du bot).
    for s in tt.segments.iter().filter(|s| s.leg >= ride.boarded_index as usize && clock.at(ride.run_start, s.start) <= now) {
        effects.remember.push((ride.universe_id, ride.members.clone(), s.road_id));
    }
    let moved = match pos {
        Position::After => {
            terminus(ride, line, tt, places, effects).await?;
            return Ok(false);
        }
        Position::Before => move_group(ride.universe_id, ride.group_id, Spot::Place(tt.stops[0].place), places, effects).await?,
        Position::AtStop { index, .. } => move_group(ride.universe_id, ride.group_id, Spot::Place(tt.stops[index].place), places, effects).await?,
        Position::OnRoad { segment, entered, exits } => {
            let spot = Spot::Road { segment: &tt.segments[segment], entered, exits, real_speed: clock.real_speed(line.speed_kmh) };
            move_group(ride.universe_id, ride.group_id, spot, places, effects).await?
        }
    };
    if moved.is_none() {
        // Groupe disparu (téléporté, dissous) : plus personne à bord.
        shuttles::delete_ride(ride.universe_id, ride.id).await?;
        return Ok(false);
    }
    effects.touched(ride.universe_id);
    Ok(true)
}

/// Terminus : tout le monde descend.
async fn terminus(ride: &ShuttleRide, line: &ShuttleLine, tt: &Timetable, places: &mut Places, effects: &mut Effects) -> mongodb::error::Result<()> {
    let place = tt.stops[tt.last()].place;
    move_group(ride.universe_id, ride.group_id, Spot::Place(place), places, effects).await?;
    shuttles::delete_ride(ride.universe_id, ride.id).await?;
    Audit::new(ride.universe_id, "shuttle.alight")
        .by(ride.members.first().copied().unwrap_or(0))
        .at_place(place)
        .target("shuttle", line.id.to_hex(), line.name.clone())
        .detail("members", ride.members.iter().map(|m| m.to_string()).collect::<Vec<_>>())
        .detail("how", "terminus")
        .record();
    effects.touched(ride.universe_id);
    Ok(())
}

// ---------------------------------------------------------------------------
// Annonces
// ---------------------------------------------------------------------------

/// Durée de l'univers lisible (« 15 min », « 1 h 30 »).
pub fn rp_duration(minutes: u64) -> String {
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m:02}"),
    }
}

/// Message d'un arrêt : mise à quai, arrêt intermédiaire ou terminus.
fn stop_message(line: &ShuttleLine, tt: &Timetable, index: usize, names: &HashMap<u64, String>) -> String {
    let name = |id: u64| names.get(&id).cloned().unwrap_or_default();
    let mut args = fluent::FluentArgs::new();
    args.set("icon", line.kind.emoji());
    args.set("line", line.name.clone());
    args.set("place", name(tt.stops[index].place));
    args.set("terminus", name(tt.stops[tt.last()].place));
    if index < tt.last() {
        args.set("next", name(tt.stops[index + 1].place));
        args.set("dwell", rp_duration(line.dwell_minutes as u64));
    }
    let attr = if index == 0 {
        "boarding"
    } else if index == tt.last() {
        "terminus"
    } else {
        "arrival"
    };
    get_by_locale(LOCALE, "shuttle__announce", Some(attr), Some(&args))
}

// ---------------------------------------------------------------------------
// Traitement des évènements
// ---------------------------------------------------------------------------

/// Données d'un univers pour un traitement.
struct UniverseData {
    clock: Clock,
    edges: HashMap<u64, logic::Edge>,
    names: HashMap<u64, String>,
}

async fn universe_data(universe_id: ObjectId) -> Result<Option<UniverseData>, crate::discord::poise_structs::Error> {
    let Some(clock) = crate::shuttle::service::clock_of(universe_id).await? else { return Ok(None) };
    let roads = crate::shuttle::service::roads_of(universe_id).await?;
    let names = crate::teleport::service::all_places(universe_id).await?.into_iter().map(|p| (p.category_id, p.name)).collect();
    Ok(Some(UniverseData { clock, edges: crate::shuttle::service::edges_of(&roads), names }))
}

/// Applique un évènement aux groupes à bord de sa course (et l'annonce s'il est récent).
#[allow(clippy::too_many_arguments)]
async fn handle(ev: &RunEvent, line: &ShuttleLine, tt: &Timetable, data: &UniverseData, riders: &[ShuttleRide], now: i64, places: &mut Places, effects: &mut Effects) -> mongodb::error::Result<()> {
    let aboard: Vec<&ShuttleRide> = riders.iter().filter(|r| r.run_start == ev.run).collect();
    match ev.kind {
        EventKind::Arrive(index) => {
            for ride in &aboard {
                if index == tt.last() {
                    terminus(ride, line, tt, places, effects).await?;
                } else if move_group(line.universe_id, ride.group_id, Spot::Place(tt.stops[index].place), places, effects).await?.is_none() {
                    shuttles::delete_ride(line.universe_id, ride.id).await?;
                }
            }
            if now - ev.at <= ANNOUNCE_GRACE_SECS {
                if let Some(place) = places.get(line.universe_id, tt.stops[index].place).await {
                    effects.announce(place, stop_message(line, tt, index, &data.names));
                }
            }
        }
        EventKind::Depart(index) => {
            // Première route du tronçon qui part de cet arrêt.
            if let Some(si) = tt.segments.iter().position(|s| s.leg == index) {
                enter(si, ev, line, tt, data, &aboard, places, effects).await?;
            }
        }
        EventKind::Enter(si) => enter(si, ev, line, tt, data, &aboard, places, effects).await?,
    }
    effects.touched(line.universe_id);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn enter(si: usize, ev: &RunEvent, line: &ShuttleLine, tt: &Timetable, data: &UniverseData, aboard: &[&ShuttleRide], places: &mut Places, effects: &mut Effects) -> mongodb::error::Result<()> {
    let segment = &tt.segments[si];
    for ride in aboard {
        let spot = Spot::Road { segment, entered: ev.at, exits: data.clock.at(ev.run, segment.end), real_speed: data.clock.real_speed(line.speed_kmh) };
        if move_group(line.universe_id, ride.group_id, spot, places, effects).await?.is_none() {
            shuttles::delete_ride(line.universe_id, ride.id).await?;
        }
    }
    Ok(())
}

/// Traite `]after, upto]` pour toutes les lignes d'un univers. Renvoie l'instant du prochain évènement.
async fn tick_universe(universe_id: ObjectId, after: i64, upto: i64) -> Result<Option<i64>, crate::discord::poise_structs::Error> {
    let _rides = RIDES.lock(universe_id).await;
    let lines = shuttles::lines_of_universe(universe_id).await?;
    let rides = shuttles::rides_of_universe(universe_id).await?;
    // Temps de l'univers à l'arrêt : les navettes aussi.
    let Some(data) = universe_data(universe_id).await? else { return Ok(None) };
    let mut effects = Effects::default();
    let mut places = Places::default();
    let mut next: Option<i64> = None;
    let mut served: HashSet<ObjectId> = HashSet::new();
    for line in lines.iter().filter(|l| l.enabled) {
        let Ok(tt) = logic::timetable(line, &data.edges) else { continue };
        served.insert(line.id);
        let riders: Vec<ShuttleRide> = rides.iter().filter(|r| r.line_id == line.id).cloned().collect();
        let extra: Vec<i64> = riders.iter().map(|r| r.run_start).collect();
        for ev in logic::events_between(&data.clock, &line.departures, &tt, &extra, after, upto) {
            if let Err(e) = handle(&ev, line, &tt, &data, &riders, upto, &mut places, &mut effects).await {
                tracing::warn!(error = %e, line = %line.id, "navettes : évènement non appliqué");
            }
        }
        if let Some(t) = logic::next_event_after(&data.clock, &line.departures, &tt, &extra, upto) {
            next = Some(next.map_or(t, |n: i64| n.min(t)));
        }
        // Un univers plein de longues lignes laisse passer le reste du bot entre deux.
        tokio::task::yield_now().await;
    }
    // Passagers d'une ligne supprimée, désactivée ou coupée (route supprimée) : ils descendent.
    for ride in rides.iter().filter(|r| !served.contains(&r.line_id)) {
        if let Err(e) = evict(ride, upto, "line_unavailable", &mut effects).await {
            tracing::warn!(error = %e, "navettes : passager non déposé");
        }
    }
    effects.apply();
    Ok(next)
}

/// Le joueur, banni, descend de sa navette : seul, il est déposé là où elle est ; dans un groupe,
/// les autres continuent sans lui (son groupe se sépare ensuite, voir `characters::ban`).
pub(crate) async fn put_off(universe_id: ObjectId, user_id: u64) -> mongodb::error::Result<()> {
    let _rides = RIDES.lock(universe_id).await;
    let Some(ride) = shuttles::ride_of_user(universe_id, user_id).await? else { return Ok(()) };
    if ride.members.len() > 1 {
        return shuttles::remove_rider(universe_id, ride.id, user_id).await;
    }
    let mut effects = Effects::default();
    evict(&ride, now(), "banned", &mut effects).await?;
    effects.apply();
    Ok(())
}

fn cursors() -> std::sync::MutexGuard<'static, Cursors> {
    CURSORS.lock().unwrap_or_else(|p| p.into_inner())
}

/// Confie chaque univers dont l'échéance est venue à une tâche, qui programme elle-même son prochain
/// réveil. Les autres ne sont pas relus (audit n°8, F1) ; la liste des univers l'est de temps en temps.
async fn process() -> Option<u64> {
    let now = now();
    if cursors().list_at <= now {
        let universes = match shuttles::universes().await {
            Ok(u) => u,
            Err(e) => {
                tracing::warn!(error = %e, "navettes : traitement en échec");
                return Some(30);
            }
        };
        let mut c = cursors();
        let start = c.start.replace(now).unwrap_or(now);
        c.universes.retain(|u, _| universes.contains(u));
        for u in universes {
            c.universes.entry(u).or_insert(Cursor { at: start, due: now, changed: false }).due = now;
        }
        c.list_at = now + MAX_SLEEP_SECS as i64;
    }
    let due: Vec<ObjectId> = cursors().universes.iter().filter(|(_, c)| c.due <= now).map(|(u, _)| *u).collect();
    for universe_id in due {
        // Encore au travail : cette tâche programme la suite quand elle finit.
        let Some(turn) = AT_WORK.take(universe_id) else { continue };
        tokio::spawn(async move {
            {
                let _place = crate::utility::keyed::place_soon(&PLACES).await;
                work(universe_id).await;
            }
            // Univers rendu avant de lire son échéance : un changement arrivé entre-temps n'est pas perdu.
            drop(turn);
            let due = cursors().universes.get(&universe_id).map(|c| c.due);
            if let Some(due) = due {
                TIMER.schedule((due - self::now()).max(0) as u64, job());
            }
        });
    }
    let c = cursors();
    let next = c.universes.values().map(|u| u.due).filter(|d| *d > now).fold(c.list_at, i64::min);
    Some((next - now).max(1) as u64)
}

/// Traite un univers jusqu'à maintenant, encore une fois s'il a changé pendant ce temps.
async fn work(universe_id: ObjectId) {
    loop {
        let now = now();
        let after = {
            let mut c = cursors();
            let Some(cursor) = c.universes.get_mut(&universe_id) else { return };
            cursor.changed = false;
            cursor.at.max(now - MAX_CATCH_UP_SECS)
        };
        let done = tick_universe(universe_id, after, now).await;
        let mut c = cursors();
        let Some(cursor) = c.universes.get_mut(&universe_id) else { return };
        cursor.due = match done {
            Ok(next) => {
                cursor.at = now;
                next.unwrap_or(i64::MAX).min(now + MAX_SLEEP_SECS as i64)
            }
            // Rien n'a été traité : repris du même instant.
            Err(e) => {
                tracing::warn!(error = %e, universe = %universe_id, "navettes : univers illisible");
                now + 30
            }
        };
        if !cursor.changed {
            return;
        }
    }
}

/// Démarrage (et reconnexion) du bot : replace chaque groupe à bord, puis arme le minuteur.
pub async fn setup() -> bool {
    TIMER.stop();
    let _exclusive = TIMER.exclusive().await;
    let now = now();
    let counts = resync(now).await.inspect_err(|e| eprintln!("Shuttle setup failed: {e:?}")).ok();
    let (lines, synced) = counts.unwrap_or_default();
    *cursors() = Cursors { start: Some(now), ..Default::default() };
    TIMER.restart(Some(0), job());
    println!("Shuttle system initialized: {lines} lines, {synced} groups aboard");
    counts.is_some()
}

async fn resync(now: i64) -> Result<(usize, usize), crate::discord::poise_structs::Error> {
    let (mut lines, mut aboard) = (0, 0);
    for universe_id in shuttles::universes().await? {
        match resync_universe(universe_id, now).await {
            Ok((l, a)) => (lines, aboard) = (lines + l, aboard + a),
            Err(e) => tracing::warn!(error = %e, universe = %universe_id, "navettes : univers illisible"),
        }
    }
    Ok((lines, aboard))
}

async fn resync_universe(universe_id: ObjectId, now: i64) -> Result<(usize, usize), crate::discord::poise_structs::Error> {
    let _rides = RIDES.lock(universe_id).await;
    let lines = shuttles::lines_of_universe(universe_id).await?;
    let rides = shuttles::rides_of_universe(universe_id).await?;
    let mut aboard = 0;
    if !rides.is_empty() {
        if let Some(data) = universe_data(universe_id).await? {
            let mut effects = Effects::default();
            let mut places = Places::default();
            for ride in &rides {
                let line = lines.iter().find(|l| l.id == ride.line_id && l.enabled);
                let tt = line.and_then(|l| logic::timetable(l, &data.edges).ok());
                match (line, tt) {
                    (Some(line), Some(tt)) => {
                        if sync_ride(ride, line, &tt, &data.clock, now, &mut places, &mut effects).await? {
                            aboard += 1;
                        }
                    }
                    _ => evict(ride, now, "line_unavailable", &mut effects).await?,
                }
            }
            effects.apply();
        }
    }
    Ok((lines.len(), aboard))
}

#[cfg(test)]
mod audit5 {
    use super::*;
    use crate::database::characters::Character;
    use crate::database::db_client::get_db_client;
    use crate::database::db_namespace::*;
    use crate::database::universe::Universe;
    use crate::shuttle::service::{board, create_line, edges_of, roads_of, LineInput};
    use crate::test_support::{block_on, random_id};
    use mongodb::bson::{doc, Document};

    /// Audit n°5, D7 : un joueur banni descend ; dans un groupe, les autres restent à bord. Au
    /// terminus, tout le monde descend.
    #[test]
    #[ignore = "needs MongoDB"]
    fn a_banned_rider_is_put_off() {
        block_on(async {
            shuttles::ensure_indexes().await;
            let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
            let universe_id = ObjectId::new();
            let origin_ms = ((now() as u64 - (7 * 3600 + 58 * 60)) * 1000) as u128;
            Universe { weather_climate: None, year_days: None, universe_id, name: "Terminus".into(), creator_id: 1, global_time_modifier: 100, time_origin_timestamp: origin_ms,
                creation_timestamp: 0, fog_enabled: false, theft_delay_secs: 0, theft_ping_victim: false, currency_item_id: None, travel_attempt_cooldown_secs: 0 }
                .insert_universe()
                .await
                .unwrap();
            let (a, b, road, alice) = (random_id(), random_id(), random_id(), random_id());
            for (id, name) in [(a, "A"), (b, "B")] {
                Place { _id: ObjectId::new(), universe_id, server_id: 1, category_id: id, role: random_id(), name: name.into(), modifiers: vec![], central_channel_id: None, wiki: Default::default() }.insert().await.unwrap();
            }
            crate::travel::service::tests_support_road(universe_id, road, a, b, false).insert().await.unwrap();
            let c = Character { _id: ObjectId::new(), user_id: alice, universe_id, name: "Alice".into(), stats: vec![], description: None, image: None };
            db.collection::<Character>(CHARACTERS_COLLECTION_NAME).insert_one(&c).await.unwrap();
            let group = TravelGroup { _id: ObjectId::new(), universe_id, actual_space_id: a, members: vec![alice], ..Default::default() };
            group.clone().insert().await.unwrap();
            let input = LineInput { name: "Bac".into(), kind: crate::database::shuttles::ShuttleKind::Sea, mode: crate::database::shuttles::LineMode::RoundTrip, stops: vec![a, b], departures: vec![480], dwell_minutes: 5, speed_kmh: 30.0, capacity: 4, fare: 0, avoid_secret: false, enabled: true };
            let line = create_line(universe_id, 1, input).await.unwrap();
            board(universe_id, alice, line.id, None).await.unwrap();

            put_off(universe_id, alice).await.unwrap();
            assert!(shuttles::ride_of_user(universe_id, alice).await.unwrap().is_none());
            board(universe_id, alice, line.id, None).await.unwrap();
            let ride = shuttles::ride_of_user(universe_id, alice).await.unwrap().unwrap();
            shuttles::rides_for_tests().await.update_one(doc! {"_id": ride.id}, doc! {"$push": {"members": "42"}}).await.unwrap();
            put_off(universe_id, 42).await.unwrap();
            assert_eq!(shuttles::ride_of_user(universe_id, alice).await.unwrap().unwrap().members, vec![alice]);

            let ride = shuttles::ride_of_user(universe_id, alice).await.unwrap().unwrap();
            let tt = logic::timetable(&line, &edges_of(&roads_of(universe_id).await.unwrap())).unwrap();
            terminus(&ride, &line, &tt, &mut Places::default(), &mut Effects::default()).await.unwrap();
            assert!(shuttles::ride_of_user(universe_id, alice).await.unwrap().is_none(), "off the shuttle");
            let g = get_group(universe_id, group._id).await.unwrap().unwrap();
            assert_eq!((g.actual_space_type, g.actual_space_id), (SpaceType::Place, tt.stops[tt.last()].place), "in the terminus");

            for name in [CHARACTERS_COLLECTION_NAME, TRAVELS_COLLECTION_NAME, PLACES_COLLECTION_NAME, ROADS_COLLECTION_NAME, SHUTTLE_LINES_COLLECTION_NAME, SHUTTLE_RIDES_COLLECTION_NAME, AUDIT_LOG_COLLECTION_NAME, KNOWN_ROADS_COLLECTION_NAME] {
                db.collection::<Document>(name).delete_many(doc! {"universe_id": universe_id}).await.unwrap();
            }
            db.collection::<Document>(UNIVERSES_COLLECTION_NAME).delete_one(doc! {"_id": universe_id}).await.unwrap();
        });
    }
}

#[cfg(test)]
mod audit8_tests {
    use super::*;
    use crate::test_support::block_on;

    /// Audit n°8, F1 : un réveil ne prend que les univers dont l'échéance est venue ; une ligne changée
    /// rend le sien dû aussitôt.
    #[test]
    #[ignore = "needs MongoDB"]
    fn only_the_due_universe_wakes() {
        block_on(async {
            let ((due, _), (later, _)) = (crate::item::eco_test_support::universe().await, crate::item::eco_test_support::universe().await);
            let t = now();
            {
                let mut c = cursors();
                c.list_at = t + 500;
                c.universes.insert(due, Cursor { at: t - 5, due: t, changed: false });
                c.universes.insert(later, Cursor { at: t - 5, due: t + 100, changed: false });
            }
            let seen = |u: &ObjectId| cursors().universes.get(u).map(|c| (c.at, c.due));
            let next = process().await.unwrap();
            assert!((1..=100).contains(&next), "{next}");
            for _ in 0..100 {
                if seen(&due).is_some_and(|(at, _)| at >= t) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            // Sans horloge ni ligne : revu à la prochaine lecture générale.
            assert!(seen(&due).is_some_and(|(at, due)| at >= t && due > t + 100));
            assert_eq!(seen(&later), Some((t - 5, t + 100)), "not read");
            reload(later);
            for _ in 0..200 {
                if seen(&later).is_some_and(|(at, _)| at >= t) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            assert!(seen(&later).is_some_and(|(at, due)| at >= t && due > t + 100));
            // Audit n°9, G2 : changer la vitesse du temps relit les horaires aussitôt.
            cursors().universes.insert(later, Cursor { at: t - 5, due: t + 500, changed: false });
            crate::universe::time::after_time_change(later, false);
            for _ in 0..200 {
                if seen(&later).is_some_and(|(at, _)| at >= t) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            assert!(seen(&later).is_some_and(|(at, _)| at >= t));
            for u in [due, later] {
                cursors().universes.remove(&u);
                crate::erasure::erase_universe(u).await.unwrap();
            }
        });
    }
}
