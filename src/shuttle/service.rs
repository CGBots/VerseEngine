//! Service des navettes (`docs/activity/SHUTTLE_SPEC.md`), partagé par les commandes `/shuttle`,
//! `/adminshuttle` et l'activité (`activity::shuttle_api`). Les droits (admin ou joueur) sont
//! vérifiés par l'appelant ; tout le reste (lieux, routes, horaire, places, prix) l'est ici.

use std::collections::HashMap;
use std::time::Duration;

use futures::TryStreamExt;
use mongodb::bson::oid::ObjectId;
use serde::Serialize;

use crate::audit::{Audit, Dir};
use crate::database::characters::get_character_by_user_id;
use crate::database::inventory::{HolderType, Inventory};
use crate::database::road::Road;
use crate::database::shuttles::{self, LineMode, ShuttleKind, ShuttleLine, ShuttleRide, MAX_LINES_PER_UNIVERSE};
use crate::database::travel::{get_group_of_user, SpaceType};
use crate::database::universe::get_universe_by_id;
use crate::discord::poise_structs::Error;
use crate::shuttle::logic::{self, Clock, Edge, Position, Settings, Timetable};
use crate::shuttle::runner::{self, Effects, Places, Spot};
use crate::trade::service::{commit, now_secs, TRANSACTION_ATTEMPTS};

// ---------------------------------------------------------------------------
// Univers : horloge, routes, lieux
// ---------------------------------------------------------------------------

/// Horloge de l'univers ; `None` si son temps est à l'arrêt (les navettes aussi).
pub async fn clock_of(universe_id: ObjectId) -> Result<Option<Clock>, Error> {
    let universe = get_universe_by_id(universe_id).await?.ok_or("shuttle__universe_not_found")?;
    Ok(crate::universe::time::universe_time_params(&universe).map(|(origin, phase)| Clock::from_params(origin, phase)))
}

pub async fn roads_of(universe_id: ObjectId) -> Result<Vec<Road>, Error> {
    Ok(crate::database::road::get_roads_by_universe(universe_id).await?.try_collect().await?)
}

pub fn edge_of(r: &Road) -> Edge {
    Edge { road_id: r.channel_id, a: r.place_one_id, b: r.place_two_id, km: r.distance as f64 }
}

/// Routes par `channel_id`.
pub fn edges_of(roads: &[Road]) -> HashMap<u64, Edge> {
    roads.iter().map(|r| (r.channel_id, edge_of(r))).collect()
}

async fn place_names(universe_id: ObjectId) -> Result<HashMap<u64, String>, Error> {
    Ok(crate::teleport::service::all_places(universe_id).await?.into_iter().map(|p| (p.category_id, p.name)).collect())
}

fn name_of(names: &HashMap<u64, String>, id: u64) -> String {
    names.get(&id).cloned().unwrap_or_else(|| "?".into())
}

// ---------------------------------------------------------------------------
// Lignes (admin)
// ---------------------------------------------------------------------------

/// Réglages d'une ligne, tels que l'admin les saisit.
#[derive(Debug, Clone, PartialEq)]
pub struct LineInput {
    pub name: String,
    pub kind: ShuttleKind,
    pub mode: LineMode,
    /// Catégories des lieux, dans l'ordre de l'aller.
    pub stops: Vec<u64>,
    /// Minutes de la journée de l'univers.
    pub departures: Vec<u32>,
    pub dwell_minutes: u32,
    pub speed_kmh: f64,
    pub capacity: u32,
    pub fare: u64,
    /// Routes secrètes ignorées dans le calcul du trajet.
    pub avoid_secret: bool,
    pub enabled: bool,
}

impl LineInput {
    pub fn of(line: &ShuttleLine) -> Self {
        LineInput {
            name: line.name.clone(),
            kind: line.kind,
            mode: line.mode,
            stops: line.stops.clone(),
            departures: line.departures.clone(),
            dwell_minutes: line.dwell_minutes,
            speed_kmh: line.speed_kmh,
            capacity: line.capacity,
            fare: line.fare,
            avoid_secret: line.avoid_secret,
            enabled: line.enabled,
        }
    }
}

/// Vérifie la saisie et calcule les routes. `base` : la ligne modifiée (ses routes sont gardées si
/// les arrêts n'ont pas changé et qu'elles existent encore).
async fn build(universe_id: ObjectId, input: &LineInput, base: Option<&ShuttleLine>, by: u64) -> Result<ShuttleLine, Error> {
    let name = input.name.trim();
    if !logic::valid_name(name) {
        return Err("shuttle__invalid_name".into());
    }
    let departures = logic::normalize_departures(input.departures.clone())?;
    logic::check_settings(&Settings {
        mode: input.mode,
        stops: &input.stops,
        departures: &departures,
        dwell_minutes: input.dwell_minutes,
        speed_kmh: input.speed_kmh,
        capacity: input.capacity,
        fare: input.fare,
    })?;
    let names = place_names(universe_id).await?;
    if input.stops.iter().any(|s| !names.contains_key(s)) {
        return Err("shuttle__place_not_found".into());
    }
    if input.fare > 0 && crate::shop::service::currency_of(universe_id).await?.is_none() {
        return Err("shuttle__no_currency".into());
    }
    let roads = roads_of(universe_id).await?;
    let edges = edges_of(&roads);
    let now = now_secs();
    let mut line = ShuttleLine {
        id: base.map(|b| b.id).unwrap_or_else(ObjectId::new),
        universe_id,
        name: name.to_string(),
        name_key: shuttles::name_key(name),
        kind: input.kind,
        mode: input.mode,
        stops: input.stops.clone(),
        paths: vec![],
        departures,
        dwell_minutes: input.dwell_minutes,
        speed_kmh: input.speed_kmh,
        capacity: input.capacity,
        fare: input.fare,
        avoid_secret: input.avoid_secret,
        enabled: input.enabled,
        created_by: base.map(|b| b.created_by).unwrap_or(by),
        created_at: base.map(|b| b.created_at).unwrap_or(now),
        updated_at: now,
    };
    let allowed = |r: &&Road| !(line.avoid_secret && r.secret);
    let usable: std::collections::HashSet<u64> = roads.iter().filter(allowed).map(|r| r.channel_id).collect();
    let keep = base.filter(|b| {
        b.stops == line.stops
            && b.mode == line.mode
            && b.avoid_secret == line.avoid_secret
            && b.paths.iter().flatten().all(|r| usable.contains(r))
            && logic::timetable(b, &edges).is_ok()
    });
    line.paths = match keep {
        Some(b) => b.paths.clone(),
        None => logic::plan_paths(&roads.iter().filter(allowed).map(edge_of).collect::<Vec<_>>(), &line.stops, line.mode)
            .map_err(|_| if line.avoid_secret { "shuttle__no_public_path" } else { "shuttle__no_path" })?,
    };
    let tt = logic::timetable(&line, &edges)?;
    if tt.duration > logic::MAX_RUN_RP_SECS {
        return Err("shuttle__too_long".into());
    }
    Ok(line)
}

fn line_audit(kind: &str, by: u64, line: &ShuttleLine) -> Audit {
    Audit::new(line.universe_id, kind).by(by).target("shuttle", line.id.to_hex(), line.name.clone())
}

fn changed(state_universe: ObjectId) {
    runner::reload(state_universe);
    crate::activity::events::notify_users(crate::activity::events::EventKind::ShuttleUpdated, state_universe, vec![]);
}

pub async fn create_line(universe_id: ObjectId, by: u64, input: LineInput) -> Result<ShuttleLine, Error> {
    if shuttles::count_lines(universe_id).await? >= MAX_LINES_PER_UNIVERSE {
        return Err("shuttle__too_many_lines".into());
    }
    let line = build(universe_id, &input, None, by).await?;
    if let Err(e) = shuttles::insert_line(&line).await {
        return Err(if crate::database::trades::is_duplicate_key(&e) { "shuttle__name_taken".into() } else { e.into() });
    }
    let names = place_names(universe_id).await?;
    line_audit("shuttle.create", by, &line)
        .detail("stops", line.stops.iter().map(|s| name_of(&names, *s)).collect::<Vec<_>>())
        .detail("mode", line.mode.as_str())
        .detail("departures", line.departures.iter().map(|m| logic::format_time(*m)).collect::<Vec<_>>())
        .detail("speed_kmh", line.speed_kmh)
        .detail_n("capacity", line.capacity as u64)
        .detail_n("fare", line.fare)
        .detail("avoid_secret", line.avoid_secret)
        .record();
    changed(universe_id);
    Ok(line)
}

pub async fn get_line(universe_id: ObjectId, line_id: ObjectId) -> Result<ShuttleLine, Error> {
    Ok(shuttles::get_line(universe_id, line_id).await?.ok_or("shuttle__line_not_found")?)
}

pub async fn update_line(universe_id: ObjectId, by: u64, line_id: ObjectId, input: LineInput) -> Result<ShuttleLine, Error> {
    let _rides = runner::RIDES.lock(universe_id).await;
    let old = get_line(universe_id, line_id).await?;
    let line = build(universe_id, &input, Some(&old), by).await?;
    if logic::schedule_changed(&old, &line) && !shuttles::rides_of_line(universe_id, line_id).await?.is_empty() {
        return Err("shuttle__line_has_riders".into());
    }
    match shuttles::replace_line(&line).await {
        Ok(true) => {}
        Ok(false) => return Err("shuttle__line_not_found".into()),
        Err(e) if crate::database::trades::is_duplicate_key(&e) => return Err("shuttle__name_taken".into()),
        Err(e) => return Err(e.into()),
    }
    let names = place_names(universe_id).await?;
    let stops = |l: &ShuttleLine| l.stops.iter().map(|s| name_of(&names, *s)).collect::<Vec<_>>().join(" → ");
    let times = |l: &ShuttleLine| l.departures.iter().map(|m| logic::format_time(*m)).collect::<Vec<_>>().join(", ");
    line_audit("shuttle.update", by, &line)
        .change("name", old.name.clone(), line.name.clone())
        .change("kind", old.kind.as_str(), line.kind.as_str())
        .change("mode", old.mode.as_str(), line.mode.as_str())
        .change("stops", stops(&old), stops(&line))
        .change("departures", times(&old), times(&line))
        .change("dwell_minutes", old.dwell_minutes as i64, line.dwell_minutes as i64)
        .change("speed_kmh", old.speed_kmh, line.speed_kmh)
        .change("capacity", old.capacity as i64, line.capacity as i64)
        .change("fare", old.fare as i64, line.fare as i64)
        .change("avoid_secret", old.avoid_secret, line.avoid_secret)
        .change("enabled", old.enabled, line.enabled)
        .record();
    changed(universe_id);
    Ok(line)
}

/// Supprime une ligne. Les groupes à bord descendent là où ils sont (sur une route, ils s'y
/// arrêtent). Renvoie la ligne et le nombre de groupes déposés.
pub async fn delete_line(universe_id: ObjectId, by: u64, line_id: ObjectId) -> Result<(ShuttleLine, usize), Error> {
    let _rides = runner::RIDES.lock(universe_id).await;
    let line = get_line(universe_id, line_id).await?;
    let riders = shuttles::rides_of_line(universe_id, line_id).await?;
    let mut effects = Effects::default();
    let now = now_secs() as i64;
    for ride in &riders {
        runner::evict(ride, now, "line_deleted", &mut effects).await?;
    }
    if !shuttles::delete_line(universe_id, line_id).await? {
        return Err("shuttle__line_not_found".into());
    }
    effects.apply();
    line_audit("shuttle.delete", by, &line).detail_n("evicted", riders.len() as u64).record();
    changed(universe_id);
    Ok((line, riders.len()))
}

// ---------------------------------------------------------------------------
// À bord (joueur)
// ---------------------------------------------------------------------------

/// Le joueur est-il à bord d'une navette ? (`occupation::busy`)
pub async fn is_riding(universe_id: ObjectId, user_id: u64) -> mongodb::error::Result<bool> {
    Ok(shuttles::ride_of_user(universe_id, user_id).await?.is_some())
}

/// Refuse une action (voyage, groupe) à un joueur à bord : il descend d'abord.
pub async fn ensure_not_riding(universe_id: ObjectId, user_id: u64) -> Result<(), Error> {
    if is_riding(universe_id, user_id).await? {
        return Err("shuttle__riding".into());
    }
    Ok(())
}

/// Le groupe a été déplacé d'autorité (téléportation) : il n'est plus à bord.
pub async fn forget_group(universe_id: ObjectId, group_id: ObjectId) {
    match shuttles::delete_ride_of_group(universe_id, group_id).await {
        Ok(n) if n > 0 => crate::activity::events::notify_users(crate::activity::events::EventKind::ShuttleUpdated, universe_id, vec![]),
        Ok(_) => {}
        Err(e) => tracing::warn!(error = %e, "navettes : passager téléporté non retiré"),
    }
}

/// `user_id` a été téléporté sans son groupe : il n'est plus à bord, ses compagnons y restent (audit
/// n°7, V5).
pub async fn forget_passenger(universe_id: ObjectId, user_id: u64) {
    let done = async {
        let Some(ride) = shuttles::ride_of_user(universe_id, user_id).await? else { return Ok(false) };
        if ride.members.len() > 1 {
            shuttles::remove_rider(universe_id, ride.id, user_id).await?;
            return Ok(true);
        }
        shuttles::delete_ride(universe_id, ride.id).await
    };
    match done.await {
        Ok(true) => crate::activity::events::notify_users(crate::activity::events::EventKind::ShuttleUpdated, universe_id, vec![]),
        Ok(false) => {}
        Err::<_, mongodb::error::Error>(e) => tracing::warn!(error = %e, "navettes : passager téléporté non retiré"),
    }
}

/// Résultat d'une montée.
#[derive(Debug, Clone)]
pub struct Boarded {
    pub line: ShuttleLine,
    pub next_stop: String,
    pub departs_at: i64,
    /// Prix total, avec le nom de la monnaie.
    pub total: u64,
    pub currency: Option<String>,
}

enum PayError {
    Refused(&'static str),
    Db(mongodb::error::Error),
}

impl From<mongodb::error::Error> for PayError {
    fn from(e: mongodb::error::Error) -> Self {
        PayError::Db(e)
    }
}

/// Une tentative : chaque membre paie, puis le groupe monte, ensemble ou pas du tout.
async fn pay_and_board(payers: &[(u64, ObjectId)], actor: u64, currency: Option<ObjectId>, fare: u64, ride: &ShuttleRide) -> Result<(), PayError> {
    let client = crate::database::db_client::get_db_client().await;
    let mut session = client.start_session().await?;
    session.start_transaction().await?;
    let result: Result<(), PayError> = async {
        if let (Some(currency), true) = (currency, fare > 0) {
            for (user, character) in payers {
                if !Inventory::remove_item_from_holder_with_session(&mut session, ride.universe_id, *character, HolderType::Character, currency, fare).await? {
                    return Err(PayError::Refused(if *user == actor { "shuttle__not_enough_money" } else { "shuttle__member_cannot_pay" }));
                }
            }
        }
        match shuttles::insert_ride_with_session(&mut session, ride).await {
            Err(e) if crate::database::trades::is_duplicate_key(&e) => Err(PayError::Refused("shuttle__already_aboard")),
            other => Ok(other?),
        }
    }
    .await;
    match result {
        Ok(()) => Ok(commit(&mut session).await?),
        Err(e) => {
            let _ = session.abort_transaction().await;
            Err(e)
        }
    }
}

/// Fait monter le groupe de `user_id` dans la navette de `line_id` à l'arrêt où il se trouve.
/// `run` : la course voulue (sinon, celle qui part le plus tôt). Chaque membre paie le prix.
///
/// # Errors
/// `shuttle__line_not_found`, `shuttle__line_disabled`, `shuttle__time_stopped`,
/// `shuttle__not_at_place`, `shuttle__already_aboard`, refus d'occupation, `shuttle__member_busy`,
/// `shuttle__not_at_stop`, `shuttle__full`, `shuttle__no_currency`, `shuttle__not_enough_money`,
/// `shuttle__member_cannot_pay`.
pub async fn board(universe_id: ObjectId, user_id: u64, line_id: ObjectId, run: Option<i64>) -> Result<Boarded, Error> {
    let line = get_line(universe_id, line_id).await?;
    if !line.enabled {
        return Err("shuttle__line_disabled".into());
    }
    let clock = clock_of(universe_id).await?.ok_or("shuttle__time_stopped")?;
    let roads = roads_of(universe_id).await?;
    let tt = logic::timetable(&line, &edges_of(&roads)).map_err(|_| "shuttle__line_broken")?;

    let _lock = crate::occupation::lock(universe_id, user_id).await;
    let _rides = runner::RIDES.lock(universe_id).await;
    let group = get_group_of_user(universe_id, user_id).await?.ok_or("shuttle__not_at_place")?;
    if group.actual_space_type != SpaceType::Place || group.is_in_move {
        return Err("shuttle__not_at_place".into());
    }
    if shuttles::ride_of_group(universe_id, group._id).await?.is_some() {
        return Err("shuttle__already_aboard".into());
    }
    // Craft, farm, échange, vol : l'erreur précise pour le joueur, « occupé » pour un autre membre.
    crate::occupation::busy(universe_id, user_id).await?.check(crate::occupation::Occupation::Travel)?;
    for member in group.members.iter().filter(|m| **m != user_id) {
        if crate::occupation::busy(universe_id, *member).await?.is_working() {
            return Err("shuttle__member_busy".into());
        }
    }

    let now = now_secs() as i64;
    let place = group.actual_space_id;
    let mut candidates: Vec<(i64, usize, i64)> = logic::runs_between(&clock, &line.departures, &tt, now, now)
        .into_iter()
        .filter(|r| run.is_none_or(|w| w == *r))
        .filter_map(|r| logic::boardable(&tt, &logic::position(&clock, &tt, r, now), place).map(|(i, d)| (r, i, d)))
        .collect();
    candidates.sort_by_key(|c| c.2);
    let (run_start, index, departs_at) = *candidates.first().ok_or("shuttle__not_at_stop")?;

    let aboard: usize = shuttles::rides_of_line(universe_id, line.id).await?.iter().filter(|r| r.run_start == run_start).map(|r| r.members.len()).sum();
    if aboard + group.members.len() > line.capacity as usize {
        return Err("shuttle__full".into());
    }
    let currency = if line.fare > 0 { Some(crate::shop::service::currency_of(universe_id).await?.ok_or("shuttle__no_currency")?) } else { None };
    let mut payers = Vec::new();
    if line.fare > 0 {
        for &member in &group.members {
            let c = get_character_by_user_id(universe_id, member).await?.ok_or(if member == user_id { "shuttle__not_enough_money" } else { "shuttle__member_cannot_pay" })?;
            payers.push((member, c._id));
        }
    }
    let ride = ShuttleRide {
        id: ObjectId::new(),
        universe_id,
        line_id: line.id,
        run_start,
        group_id: group._id,
        members: group.members.clone(),
        boarded_index: index as u32,
        boarded_at: now as u64,
        fare: line.fare,
    };
    let mut done = false;
    for attempt in 1..=TRANSACTION_ATTEMPTS {
        match pay_and_board(&payers, user_id, currency.as_ref().map(|c| c._id), line.fare, &ride).await {
            Ok(()) => {
                done = true;
                break;
            }
            Err(PayError::Refused(key)) => return Err(key.into()),
            Err(PayError::Db(e)) if e.contains_label(mongodb::error::TRANSIENT_TRANSACTION_ERROR) && attempt < TRANSACTION_ATTEMPTS => {
                tokio::time::sleep(Duration::from_millis(20 * attempt as u64)).await;
            }
            Err(PayError::Db(e)) => return Err(e.into()),
        }
    }
    if !done {
        return Err("shuttle__busy".into());
    }

    let names = place_names(universe_id).await?;
    let total = line.fare * group.members.len() as u64;
    let mut entry = line_audit("shuttle.board", user_id, &line)
        .at_place(place)
        .detail("members", group.members.iter().map(|m| m.to_string()).collect::<Vec<_>>())
        .detail("run", run_start)
        .detail_n("fare", line.fare);
    if let Some(c) = &currency {
        entry = entry.item(c._id, total, Some(Dir::Out));
    }
    entry.record();

    let mut effects = Effects::default();
    if let Some(p) = crate::database::places::get_place_by_category_id(universe_id, place).await? {
        let mut args = fluent::FluentArgs::new();
        args.set("icon", line.kind.emoji());
        args.set("line", line.name.clone());
        args.set("user", crate::travel::service::display_name(universe_id, user_id, "?").await);
        args.set("count", group.members.len());
        effects.announce(p, crate::translation::get_by_locale("fr", "shuttle__announce", Some("boarded"), Some(&args)));
    }
    effects.touched(universe_id);
    effects.apply();
    crate::activity::events::notify_users(crate::activity::events::EventKind::TravelUpdated, universe_id, group.members.clone());
    Ok(Boarded {
        next_stop: tt.stops.get(index + 1).map(|s| name_of(&names, s.place)).unwrap_or_default(),
        departs_at,
        total,
        currency: currency.map(|c| c.item_name),
        line,
    })
}

/// Résultat d'une descente.
#[derive(Debug, Clone)]
pub struct Alighted {
    pub line: ShuttleLine,
    pub place: String,
}

/// Fait descendre le groupe de `user_id` à l'arrêt où se trouve sa navette.
///
/// # Errors
/// `shuttle__not_aboard`, `shuttle__not_at_stop_now` (la navette roule : attendre le prochain arrêt).
pub async fn alight(universe_id: ObjectId, user_id: u64) -> Result<Alighted, Error> {
    let _lock = crate::occupation::lock(universe_id, user_id).await;
    let _rides = runner::RIDES.lock(universe_id).await;
    let ride = shuttles::ride_of_user(universe_id, user_id).await?.ok_or("shuttle__not_aboard")?;
    let now = now_secs() as i64;
    let line = shuttles::get_line(universe_id, ride.line_id).await?;
    let clock = clock_of(universe_id).await?;
    let roads = roads_of(universe_id).await?;
    let mut effects = Effects::default();
    let (Some(line), Some(clock)) = (line, clock) else {
        // Ligne disparue ou temps arrêté : on descend là où l'on est.
        runner::evict(&ride, now, "alight", &mut effects).await?;
        effects.apply();
        return Err("shuttle__line_not_found".into());
    };
    let tt = logic::timetable(&line, &edges_of(&roads)).map_err(|_| "shuttle__line_broken")?;
    let index = match logic::position(&clock, &tt, ride.run_start, now) {
        Position::AtStop { index, .. } => index,
        _ => return Err("shuttle__not_at_stop_now".into()),
    };
    let place = tt.stops[index].place;
    runner::move_group(universe_id, ride.group_id, Spot::Place(place), &mut Places::default(), &mut effects).await?;
    shuttles::delete_ride(universe_id, ride.id).await?;
    line_audit("shuttle.alight", user_id, &line)
        .at_place(place)
        .detail("members", ride.members.iter().map(|m| m.to_string()).collect::<Vec<_>>())
        .detail("how", "player")
        .record();
    let names = place_names(universe_id).await?;
    if let Some(p) = crate::database::places::get_place_by_category_id(universe_id, place).await? {
        let mut args = fluent::FluentArgs::new();
        args.set("icon", line.kind.emoji());
        args.set("line", line.name.clone());
        args.set("user", crate::travel::service::display_name(universe_id, user_id, "?").await);
        args.set("count", ride.members.len());
        effects.announce(p, crate::translation::get_by_locale("fr", "shuttle__announce", Some("alighted"), Some(&args)));
    }
    effects.touched(universe_id);
    effects.apply();
    crate::activity::events::notify_users(crate::activity::events::EventKind::TravelUpdated, universe_id, ride.members.clone());
    Ok(Alighted { place: name_of(&names, place), line })
}

// ---------------------------------------------------------------------------
// Vues (activité et commandes)
// ---------------------------------------------------------------------------

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct NamedDto {
    pub id: String,
    pub name: String,
}

/// Une navette en circulation.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct VehicleView {
    pub line_id: String,
    pub line_name: String,
    pub kind: &'static str,
    /// Course (départ du premier arrêt, secondes UNIX).
    pub run: i64,
    /// `stop` ou `road`.
    pub state: &'static str,
    pub place_id: Option<String>,
    pub place_name: Option<String>,
    pub arrived_at: Option<i64>,
    pub departs_at: Option<i64>,
    pub next_stop_id: Option<String>,
    pub next_stop_name: Option<String>,
    /// Arrivée au prochain arrêt : toutes les routes qui restent, lieux traversés sans arrêt compris.
    pub next_stop_at: Option<i64>,
    pub terminus_name: String,
    pub road_id: Option<String>,
    pub from_id: Option<String>,
    pub to_id: Option<String>,
    pub entered_at: Option<i64>,
    pub exits_at: Option<i64>,
    pub road_km: Option<f64>,
    /// Vitesse en km par heure réelle (animation de la carte).
    pub real_speed_kmh: f64,
    pub riders: u32,
    pub capacity: u32,
}

#[allow(clippy::too_many_arguments)]
fn vehicle_view(line: &ShuttleLine, tt: &Timetable, clock: &Clock, run: i64, pos: &Position, names: &HashMap<u64, String>, riders: u32) -> Option<VehicleView> {
    let mut v = VehicleView {
        line_id: line.id.to_hex(),
        line_name: line.name.clone(),
        kind: line.kind.as_str(),
        run,
        state: "stop",
        place_id: None,
        place_name: None,
        arrived_at: None,
        departs_at: None,
        next_stop_id: None,
        next_stop_name: None,
        next_stop_at: None,
        terminus_name: name_of(names, tt.stops[tt.last()].place),
        road_id: None,
        from_id: None,
        to_id: None,
        entered_at: None,
        exits_at: None,
        road_km: None,
        real_speed_kmh: clock.real_speed(line.speed_kmh),
        riders,
        capacity: line.capacity,
    };
    match *pos {
        Position::AtStop { index, arrived, departs } => {
            let p = tt.stops[index].place;
            v.place_id = Some(p.to_string());
            v.place_name = Some(name_of(names, p));
            v.arrived_at = Some(arrived);
            v.departs_at = Some(departs);
            let next = &tt.stops[index + 1];
            v.next_stop_id = Some(next.place.to_string());
            v.next_stop_name = Some(name_of(names, next.place));
            v.next_stop_at = Some(clock.at(run, next.arrive));
        }
        Position::OnRoad { segment, entered, exits } => {
            let s = &tt.segments[segment];
            let next = &tt.stops[s.leg + 1];
            v.state = "road";
            v.road_id = Some(s.road_id.to_string());
            v.from_id = Some(s.from.to_string());
            v.to_id = Some(s.to.to_string());
            v.entered_at = Some(entered);
            v.exits_at = Some(exits);
            v.road_km = Some(s.km);
            v.next_stop_id = Some(next.place.to_string());
            v.next_stop_name = Some(name_of(names, next.place));
            v.next_stop_at = Some(clock.at(run, next.arrive));
        }
        Position::Before | Position::After => return None,
    }
    Some(v)
}

/// Prochain départ d'une ligne depuis un arrêt.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct DepartureView {
    pub run: i64,
    pub departs_at: i64,
    /// Heure de l'univers `HH:MM`.
    pub time: String,
    pub next_stop_name: String,
}

/// Ligne qui dessert le lieu du joueur.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct LineHereView {
    pub id: String,
    pub name: String,
    pub kind: &'static str,
    pub mode: &'static str,
    pub fare: u64,
    pub capacity: u32,
    pub stops: Vec<NamedDto>,
    pub next: Vec<DepartureView>,
    /// Navettes à quai maintenant (on peut y monter).
    pub at_stop: Vec<VehicleView>,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct RideView {
    pub line_id: String,
    pub line_name: String,
    pub kind: &'static str,
    pub fare: u64,
    pub boarded_at_name: String,
    pub vehicle: Option<VehicleView>,
    /// La navette est à un arrêt : on peut descendre.
    pub can_alight: bool,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct PlayerView {
    /// Lieu où le joueur est arrêté.
    pub place_id: Option<String>,
    pub currency: Option<String>,
    pub ride: Option<RideView>,
    pub here: Vec<LineHereView>,
    /// Navettes visibles sur la carte (routes connues, brouillard).
    pub vehicles: Vec<VehicleView>,
    /// Prochain changement (arrivée, départ) : à relire à cet instant.
    pub refresh_at: Option<i64>,
    pub time_running: bool,
    pub server_time: i64,
}

/// Données communes aux vues.
struct Snapshot {
    clock: Option<Clock>,
    roads: Vec<Road>,
    edges: HashMap<u64, Edge>,
    names: HashMap<u64, String>,
    lines: Vec<ShuttleLine>,
    rides: Vec<ShuttleRide>,
}

async fn snapshot(universe_id: ObjectId) -> Result<Snapshot, Error> {
    let roads = roads_of(universe_id).await?;
    Ok(Snapshot {
        clock: clock_of(universe_id).await?,
        edges: edges_of(&roads),
        roads,
        names: place_names(universe_id).await?,
        lines: shuttles::lines_of_universe(universe_id).await?,
        rides: shuttles::rides_of_universe(universe_id).await?,
    })
}

impl Snapshot {
    fn riders(&self, line: ObjectId, run: i64) -> u32 {
        self.rides.iter().filter(|r| r.line_id == line && r.run_start == run).map(|r| r.members.len() as u32).sum()
    }

    /// Navettes de la ligne en circulation à `now` (et courses gardées par un groupe à bord).
    fn vehicles(&self, line: &ShuttleLine, tt: &Timetable, clock: &Clock, now: i64) -> Vec<(i64, Position)> {
        let mut runs = logic::runs_between(clock, &line.departures, tt, now, now);
        runs.extend(self.rides.iter().filter(|r| r.line_id == line.id).map(|r| r.run_start));
        runs.sort_unstable();
        runs.dedup();
        runs.into_iter().map(|r| (r, logic::position(clock, tt, r, now))).filter(|(_, p)| !matches!(p, Position::Before | Position::After)).collect()
    }

    fn refresh_at(&self, now: i64) -> Option<i64> {
        let clock = self.clock?;
        self.lines
            .iter()
            .filter(|l| l.enabled)
            .filter_map(|l| {
                let tt = logic::timetable(l, &self.edges).ok()?;
                let extra: Vec<i64> = self.rides.iter().filter(|r| r.line_id == l.id).map(|r| r.run_start).collect();
                logic::next_event_after(&clock, &l.departures, &tt, &extra, now)
            })
            .min()
    }
}

/// Vue d'un joueur : sa navette, les lignes de son lieu, les navettes qu'il voit.
pub async fn player_view(universe_id: ObjectId, user_id: u64) -> Result<PlayerView, Error> {
    let now = now_secs() as i64;
    let universe = get_universe_by_id(universe_id).await?.ok_or("shuttle__universe_not_found")?;
    let snap = snapshot(universe_id).await?;
    let group = get_group_of_user(universe_id, user_id).await?;
    let here = group.as_ref().filter(|g| g.actual_space_type == SpaceType::Place && !g.is_in_move).map(|g| g.actual_space_id);
    let current_road = group.as_ref().filter(|g| g.actual_space_type == SpaceType::Road).map(|g| g.actual_space_id);
    let my_ride = snap.rides.iter().find(|r| r.members.contains(&user_id)).cloned();
    let known = crate::database::known_roads::known_road_ids(universe_id, user_id).await?;
    let edges: Vec<(Edge, bool)> = snap.roads.iter().map(|r| (edge_of(r), r.secret)).collect();
    let sight = logic::sight(&edges, &known, universe.fog_enabled, here, current_road);
    let currency = crate::shop::service::currency_of(universe_id).await?.map(|c| c.item_name);

    let mut view = PlayerView {
        place_id: here.map(|h| h.to_string()),
        currency,
        ride: None,
        here: vec![],
        vehicles: vec![],
        refresh_at: snap.refresh_at(now),
        time_running: snap.clock.is_some(),
        server_time: now,
    };
    let Some(clock) = snap.clock else { return Ok(view) };
    for line in snap.lines.iter().filter(|l| l.enabled) {
        let Ok(tt) = logic::timetable(line, &snap.edges) else { continue };
        let mut at_stop = vec![];
        for (run, pos) in snap.vehicles(line, &tt, &clock, now) {
            let mine = my_ride.as_ref().is_some_and(|r| r.line_id == line.id && r.run_start == run);
            let Some(v) = vehicle_view(line, &tt, &clock, run, &pos, &snap.names, snap.riders(line.id, run)) else { continue };
            if mine {
                view.ride = Some(RideView {
                    line_id: line.id.to_hex(),
                    line_name: line.name.clone(),
                    kind: line.kind.as_str(),
                    fare: line.fare,
                    boarded_at_name: my_ride.as_ref().and_then(|r| tt.stops.get(r.boarded_index as usize)).map(|s| name_of(&snap.names, s.place)).unwrap_or_default(),
                    can_alight: matches!(pos, Position::AtStop { .. }),
                    vehicle: Some(v.clone()),
                });
            }
            if let Some(h) = here {
                if logic::boardable(&tt, &pos, h).is_some() {
                    at_stop.push(v.clone());
                }
            }
            if mine || logic::visible(&tt, &pos, &sight) {
                view.vehicles.push(v);
            }
        }
        if let Some(h) = here.filter(|h| line.stops.contains(h)) {
            let next = logic::next_departures(&clock, &line.departures, &tt, h, now, 3)
                .into_iter()
                .map(|(run, i, at)| DepartureView { run, departs_at: at, time: logic::format_time(clock.minute_of_day(at)), next_stop_name: name_of(&snap.names, tt.stops[i + 1].place) })
                .collect();
            view.here.push(LineHereView {
                id: line.id.to_hex(),
                name: line.name.clone(),
                kind: line.kind.as_str(),
                mode: line.mode.as_str(),
                fare: line.fare,
                capacity: line.capacity,
                stops: line.stops.iter().map(|s| NamedDto { id: s.to_string(), name: name_of(&snap.names, *s) }).collect(),
                next,
                at_stop,
            });
        }
    }
    // À bord d'une course introuvable (ligne supprimée entre-temps) : la descente reste possible.
    if view.ride.is_none() {
        if let Some(r) = &my_ride {
            let line = snap.lines.iter().find(|l| l.id == r.line_id);
            view.ride = Some(RideView {
                line_id: r.line_id.to_hex(),
                line_name: line.map(|l| l.name.clone()).unwrap_or_default(),
                kind: line.map(|l| l.kind.as_str()).unwrap_or("land"),
                fare: r.fare,
                boarded_at_name: String::new(),
                vehicle: None,
                can_alight: false,
            });
        }
    }
    Ok(view)
}

/// Ligne vue par l'admin.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct LineView {
    pub id: String,
    pub name: String,
    pub kind: &'static str,
    pub mode: &'static str,
    pub stops: Vec<NamedDto>,
    /// Routes parcourues par une course (dans l'ordre), pour tracer la ligne.
    pub roads: Vec<String>,
    pub departures: Vec<u32>,
    pub departure_times: Vec<String>,
    pub dwell_minutes: u32,
    pub speed_kmh: f64,
    pub capacity: u32,
    pub fare: u64,
    pub avoid_secret: bool,
    pub enabled: bool,
    /// Ligne coupée (route supprimée) : clé Fluent de l'erreur.
    pub broken: Option<&'static str>,
    /// Durée d'une course (minutes de l'univers, du départ au terminus).
    pub duration_minutes: Option<u64>,
    pub riders: u32,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct AdminView {
    pub lines: Vec<LineView>,
    pub places: Vec<NamedDto>,
    pub currency: Option<String>,
    pub vehicles: Vec<VehicleView>,
    pub refresh_at: Option<i64>,
    pub time_running: bool,
    pub server_time: i64,
}

pub async fn admin_view(universe_id: ObjectId) -> Result<AdminView, Error> {
    let now = now_secs() as i64;
    let snap = snapshot(universe_id).await?;
    let mut places: Vec<NamedDto> = snap.names.iter().map(|(id, n)| NamedDto { id: id.to_string(), name: n.clone() }).collect();
    places.sort_by_key(|p| p.name.to_lowercase());
    let mut lines = vec![];
    let mut vehicles = vec![];
    for line in &snap.lines {
        let tt = logic::timetable(line, &snap.edges);
        let riders: u32 = snap.rides.iter().filter(|r| r.line_id == line.id).map(|r| r.members.len() as u32).sum();
        if let (Ok(tt), Some(clock), true) = (&tt, snap.clock, line.enabled) {
            for (run, pos) in snap.vehicles(line, tt, &clock, now) {
                vehicles.extend(vehicle_view(line, tt, &clock, run, &pos, &snap.names, snap.riders(line.id, run)));
            }
        }
        lines.push(LineView {
            id: line.id.to_hex(),
            name: line.name.clone(),
            kind: line.kind.as_str(),
            mode: line.mode.as_str(),
            stops: line.stops.iter().map(|s| NamedDto { id: s.to_string(), name: name_of(&snap.names, *s) }).collect(),
            roads: tt.as_ref().map(|t| t.road_ids().into_iter().map(|r| r.to_string()).collect()).unwrap_or_default(),
            departures: line.departures.clone(),
            departure_times: line.departures.iter().map(|m| logic::format_time(*m)).collect(),
            dwell_minutes: line.dwell_minutes,
            speed_kmh: line.speed_kmh,
            capacity: line.capacity,
            fare: line.fare,
            avoid_secret: line.avoid_secret,
            enabled: line.enabled,
            broken: tt.as_ref().err().copied(),
            duration_minutes: tt.as_ref().ok().map(|t| (t.duration / 60.0).ceil() as u64),
            riders,
        });
    }
    Ok(AdminView {
        lines,
        places,
        currency: crate::shop::service::currency_of(universe_id).await?.map(|c| c.item_name),
        vehicles,
        refresh_at: snap.refresh_at(now),
        time_running: snap.clock.is_some(),
        server_time: now,
    })
}

/// Lieux d'une saisie « A, B, C » (noms ou identifiants), dans l'ordre.
pub async fn resolve_stops(universe_id: ObjectId, raw: &str) -> Result<Vec<u64>, Error> {
    let places = crate::teleport::service::all_places(universe_id).await?;
    let mut out = vec![];
    for part in raw.split([',', ';', '>', '\n']).map(str::trim).filter(|p| !p.is_empty()) {
        let p = crate::teleport::service::resolve_place(&places, part).map_err(|_| "shuttle__place_not_found")?;
        out.push(p.category_id);
    }
    Ok(out)
}

/// Ligne désignée par une saisie (identifiant ou nom, sans casse).
pub fn resolve_line<'a>(lines: &'a [ShuttleLine], input: &str) -> Option<&'a ShuttleLine> {
    let input = input.trim();
    ObjectId::parse_str(input).ok().and_then(|id| lines.iter().find(|l| l.id == id)).or_else(|| lines.iter().find(|l| l.name_key == shuttles::name_key(input)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(name: &str) -> ShuttleLine {
        ShuttleLine {
            id: ObjectId::new(),
            universe_id: ObjectId::new(),
            name: name.into(),
            name_key: shuttles::name_key(name),
            kind: ShuttleKind::Land,
            mode: LineMode::RoundTrip,
            stops: vec![1, 2],
            paths: vec![vec![3]],
            departures: vec![480],
            dwell_minutes: 5,
            speed_kmh: 30.0,
            capacity: 4,
            fare: 0,
            avoid_secret: false,
            enabled: true,
            created_by: 1,
            created_at: 0,
            updated_at: 0,
        }
    }

    #[test]
    fn the_next_stop_time_adds_up_the_remaining_roads() {
        // A(1) –10 km– B(2) –20 km– C(3), sans arrêt à B, à 30 km/h : 20 min puis 40 min.
        let edges = HashMap::from([(12, Edge { road_id: 12, a: 1, b: 2, km: 10.0 }), (23, Edge { road_id: 23, a: 2, b: 3, km: 20.0 })]);
        let l = ShuttleLine { stops: vec![1, 3], paths: vec![vec![12, 23]], ..line("L") };
        let tt = logic::timetable(&l, &edges).unwrap();
        let clock = Clock { origin: 0, day: 86_400 };
        let next = |now: i64| vehicle_view(&l, &tt, &clock, 0, &logic::position(&clock, &tt, 0, now), &HashMap::new(), 0).unwrap().next_stop_at;
        assert_eq!(next(-60), Some(3600), "at the stop");
        assert_eq!(next(600), Some(3600), "first road");
        assert_eq!(next(1800), Some(3600), "second road");
        assert_eq!(next(3700), Some(3600 + 300 + 3600), "stop at C, then back to A");
    }

    #[test]
    fn lines_are_found_by_id_or_name() {
        let lines = vec![line("Ligne 1"), line("Bac du port")];
        assert_eq!(resolve_line(&lines, &lines[1].id.to_hex()).unwrap().name, "Bac du port");
        assert_eq!(resolve_line(&lines, " ligne 1 ").unwrap().name, "Ligne 1");
        assert!(resolve_line(&lines, "Ligne 2").is_none());
    }

    #[test]
    fn an_input_reproduces_its_line() {
        let l = line("L");
        let i = LineInput::of(&l);
        assert_eq!((i.stops.clone(), i.departures.clone(), i.capacity), (l.stops.clone(), l.departures.clone(), l.capacity));
    }
}

/// Tests d'intégration MongoDB du service (sans Discord) : montée payante d'un groupe, refus si
/// un membre ne peut pas payer, places, descente et suppression de la ligne.
#[cfg(test)]
mod integration {
    use super::*;
    use crate::database::characters::Character;
    use crate::database::db_client::get_db_client;
    use crate::database::db_namespace::*;
    use crate::database::places::Place;
    use crate::database::travel::TravelGroup;
    use crate::database::universe::Universe;
    use crate::test_support::{block_on, random_id};
    use mongodb::bson::{doc, Document};

    async fn cleanup(universe_id: ObjectId) {
        let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
        for name in [
            CHARACTERS_COLLECTION_NAME, TRAVELS_COLLECTION_NAME, ITEM_COLLECTION_NAME, INVENTORY_COLLECTION_NAME, PLACES_COLLECTION_NAME, ROADS_COLLECTION_NAME,
            SHUTTLE_LINES_COLLECTION_NAME, SHUTTLE_RIDES_COLLECTION_NAME, AUDIT_LOG_COLLECTION_NAME, KNOWN_ROADS_COLLECTION_NAME,
        ] {
            db.collection::<Document>(name).delete_many(doc! {"universe_id": universe_id}).await.unwrap();
        }
        db.collection::<Document>(UNIVERSES_COLLECTION_NAME).delete_one(doc! {"_id": universe_id}).await.unwrap();
    }

    #[test]
    #[ignore = "integration test: needs a running MongoDB replica set (MONGODB_* env vars); run with --ignored"]
    fn a_group_pays_boards_and_gets_off() {
        block_on(async {
            shuttles::ensure_indexes().await;
            let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
            let universe_id = ObjectId::new();
            let now = now_secs();
            let coin = ObjectId::new();
            // Temps réel ; il est 07:58 dans l'univers : la course de 08:00 est à quai (arrêt 5 min).
            let origin_ms = ((now - (7 * 3600 + 58 * 60)) * 1000) as u128;
            Universe { weather_climate: None, year_days: None,
                universe_id, name: "Shuttle test".into(), creator_id: 1, global_time_modifier: 100, time_origin_timestamp: origin_ms, creation_timestamp: 0, fog_enabled: false,
                theft_delay_secs: 0, theft_ping_victim: false, currency_item_id: Some(coin), travel_attempt_cooldown_secs: 0,
            }
            .insert_universe()
            .await
            .unwrap();
            let result = async {
                db.collection::<Document>(ITEM_COLLECTION_NAME)
                    .insert_one(doc! {"_id": coin, "universe_id": universe_id, "item_name": "Ecu", "item_usage": "None", "effects": [], "description": null,
                        "secret_informations": null, "image": null, "wiki_post_id": null, "inventory_id": null, "inventory_size": 0_i64, "value": 1_i64})
                    .await
                    .unwrap();
                let (a, b) = (random_id(), random_id());
                for (id, name) in [(a, "A"), (b, "B")] {
                    Place { _id: ObjectId::new(), universe_id, server_id: 1, category_id: id, role: random_id(), name: name.into(), modifiers: vec![], central_channel_id: None, wiki: Default::default() }
                        .insert()
                        .await
                        .unwrap();
                }
                crate::travel::service::tests_support_road(universe_id, random_id(), a, b, true).insert().await.unwrap();
                let (alice, bob, carol) = (random_id(), random_id(), random_id());
                let mut chars = vec![];
                for (user, name) in [(alice, "Alice"), (bob, "Bob"), (carol, "Carol")] {
                    let c = Character { _id: ObjectId::new(), user_id: user, universe_id, name: name.into(), stats: vec![], description: None, image: None };
                    db.collection::<Character>(CHARACTERS_COLLECTION_NAME).insert_one(&c).await.unwrap();
                    chars.push(c._id);
                }
                Inventory::add_item_to_inventory(universe_id, chars[0], HolderType::Character, coin, 5).await.unwrap();
                Inventory::add_item_to_inventory(universe_id, chars[1], HolderType::Character, coin, 2).await.unwrap();
                Inventory::add_item_to_inventory(universe_id, chars[2], HolderType::Character, coin, 5).await.unwrap();
                TravelGroup { _id: ObjectId::new(), universe_id, actual_space_id: a, members: vec![alice, bob], ..Default::default() }.insert().await.unwrap();
                TravelGroup { _id: ObjectId::new(), universe_id, actual_space_id: a, members: vec![carol], ..Default::default() }.insert().await.unwrap();

                let input = LineInput { name: "Bac".into(), kind: ShuttleKind::Sea, mode: LineMode::RoundTrip, stops: vec![a, b], departures: vec![480], dwell_minutes: 5, speed_kmh: 30.0, capacity: 2, fare: 3, avoid_secret: false, enabled: true };
                let line = create_line(universe_id, 1, input.clone()).await.unwrap();
                assert_eq!(line.paths.len(), 1, "the secret road is used");
                assert_eq!(create_line(universe_id, 1, input.clone()).await.unwrap_err().to_string(), "shuttle__name_taken");
                // Routes secrètes évitées : pas de chemin, à la création comme à la modification.
                let public = LineInput { name: "Ferry".into(), avoid_secret: true, ..input.clone() };
                assert_eq!(create_line(universe_id, 1, public.clone()).await.unwrap_err().to_string(), "shuttle__no_public_path");
                assert_eq!(update_line(universe_id, 1, line.id, LineInput { name: "Bac".into(), ..public.clone() }).await.unwrap_err().to_string(), "shuttle__no_public_path");
                // Un détour public existe : il est pris, et la ligne repasse par la route secrète si on le permet.
                let c = random_id();
                Place { _id: ObjectId::new(), universe_id, server_id: 1, category_id: c, role: random_id(), name: "C".into(), modifiers: vec![], central_channel_id: None, wiki: Default::default() }
                    .insert()
                    .await
                    .unwrap();
                let detour = [random_id(), random_id()];
                crate::travel::service::tests_support_road(universe_id, detour[0], a, c, false).insert().await.unwrap();
                crate::travel::service::tests_support_road(universe_id, detour[1], c, b, false).insert().await.unwrap();
                let ferry = create_line(universe_id, 1, public.clone()).await.unwrap();
                assert_eq!(ferry.paths, vec![detour.to_vec()]);
                assert!(get_line(universe_id, ferry.id).await.unwrap().avoid_secret);
                let direct = update_line(universe_id, 1, ferry.id, LineInput { avoid_secret: false, ..public.clone() }).await.unwrap();
                assert_eq!(direct.paths, line.paths, "shortest path, secret road included");
                assert_eq!(update_line(universe_id, 1, ferry.id, public).await.unwrap().paths, vec![detour.to_vec()]);
                delete_line(universe_id, 1, ferry.id).await.unwrap();

                // Bob n'a que 2 écus : personne ne monte, personne ne paie.
                assert_eq!(board(universe_id, alice, line.id, None).await.unwrap_err().to_string(), "shuttle__member_cannot_pay");
                let money = |i: usize| crate::shop::service::held(universe_id, chars[i], coin);
                assert_eq!(money(0).await.unwrap(), 5);
                Inventory::add_item_to_inventory(universe_id, chars[1], HolderType::Character, coin, 1).await.unwrap();
                let boarded = board(universe_id, alice, line.id, None).await.unwrap();
                assert_eq!((boarded.total, boarded.next_stop.as_str()), (6, "B"));
                assert_eq!((money(0).await.unwrap(), money(1).await.unwrap()), (2, 0));
                assert!(is_riding(universe_id, bob).await.unwrap());
                assert_eq!(ensure_not_riding(universe_id, bob).await.unwrap_err().to_string(), "shuttle__riding");
                // Deux places : Carol ne monte pas.
                assert_eq!(board(universe_id, carol, line.id, None).await.unwrap_err().to_string(), "shuttle__full");
                let view = player_view(universe_id, alice).await.unwrap();
                assert!(view.ride.as_ref().is_some_and(|r| r.can_alight));

                let off = alight(universe_id, bob).await.unwrap();
                assert_eq!(off.place, "A");
                assert!(!is_riding(universe_id, alice).await.unwrap());
                board(universe_id, carol, line.id, None).await.unwrap();
                let (_, evicted) = delete_line(universe_id, 1, line.id).await.unwrap();
                assert_eq!(evicted, 1);
                assert!(!is_riding(universe_id, carol).await.unwrap());
                assert_eq!(crate::audit::wait_for(universe_id, "shuttle.board").await.len(), 2);
            }
            .await;
            cleanup(universe_id).await;
            result
        });
    }
}
