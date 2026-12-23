//! # Service de voyage partagé
//!
//! Toute la logique de `/travel_start`, `/travel_stop`, `/travel_join` et `/travel_leave`, sans
//! `poise::Context` : les commandes slash et l'API de l'activité appellent ces mêmes fonctions,
//! donc une action donne exactement le même résultat quelle que soit son origine.
//!
//! Reste propre aux commandes slash : la vérification du salon (`validate_channel`), qui n'a pas
//! de sens dans l'activité, et la mise en forme de la réponse à l'interaction.
//!
//! Les erreurs sont des clés Fluent (`travel__…`), affichées telles quelles par le bot et
//! renvoyées par l'API.
//!
//! Un départ est refusé si un membre du groupe crafte, farme ou échange ([`crate::occupation`]) ;
//! rejoindre ou quitter un groupe est refusé pendant un échange ouvert (`trade__busy`).

use std::collections::HashSet;
use std::sync::Arc;

use futures::TryStreamExt;
use serenity::all::{ChannelId, ChannelType, CreateMessage, Http};

use crate::database::characters::get_character_by_user_id;
use crate::database::known_roads::{known_road_ids, remember_road};
use crate::database::places::{get_place_by_category_id, Place};
use crate::database::road::{get_road, get_road_by_channel_id, get_roads_of_place, Road};
use crate::database::server::{get_server_by_id, Server};
use crate::database::travel::{SpaceType, TravelGroup};
use crate::database::universe::get_universe_by_id;
use crate::discord::poise_structs::Error;
use crate::translation::get_by_locale;
use crate::travel::logic::{add_travel, calculate_current_distance, get_travel_threshold, stop_travel};

/// Joueur à l'origine de l'action.
#[derive(Debug, Clone, Copy)]
pub struct Actor<'a> {
    pub user_id: u64,
    /// Nom affiché si le joueur n'a pas de personnage (nom Discord).
    pub fallback_name: &'a str,
    /// Langue des messages publics produits par l'action.
    pub locale: &'a str,
}

/// Salon du message public annonçant l'action.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Announce {
    /// Salon de la commande slash (déjà validé par `validate_channel`).
    In(ChannelId),
    /// Salon de la position du groupe : la route, ou le premier salon textuel de la catégorie du
    /// lieu. Utilisé par l'activité, qui n'est pas dans un salon textuel.
    AtPosition,
}

/// Destination proposée depuis la position actuelle.
#[derive(Debug, Clone)]
pub struct Destination {
    pub place: Place,
    /// Distance restante en km.
    pub distance_km: f64,
}

/// Une route est visible par un joueur si elle n'est pas secrète, s'il l'a déjà empruntée
/// (`known_roads`, D10) ou s'il est dessus.
pub fn road_is_visible(road: &Road, known: &HashSet<u64>, current_road: Option<u64>) -> bool {
    !road.secret || known.contains(&road.channel_id) || current_road == Some(road.channel_id)
}

/// Décision d'un départ depuis un lieu vers `destination` : on peut viser n'importe quel lieu de
/// l'univers, pour découvrir les routes secrètes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attempt {
    /// Route visible du joueur : voyage normal (le délai ne s'applique pas).
    Known,
    /// Route secrète encore inconnue : le groupe la découvre et part.
    Discovered,
    /// Délai après un essai infructueux pas encore écoulé (fin, secondes UNIX).
    Cooldown(u64),
    /// Aucune route, même secrète : échec, le délai commence.
    NoPath,
    /// Route connue mais infranchissable seul (mer, gouffre…) : il faut une navette. Pas de délai.
    Impassable,
}

/// Règle d'une tentative de voyage (pure). `road` : la route entre le lieu actuel et la
/// destination, s'il y en a une ; `known` : routes déjà empruntées par le joueur ; `can_cross` :
/// tout le groupe remplit la condition de franchissement de la route (`travel::crossing`).
pub fn attempt(road: Option<&Road>, known: &HashSet<u64>, cooldown_until: Option<u64>, now: u64, can_cross: bool) -> Attempt {
    let blocked = |r: &Road| r.impassable && !can_cross;
    if road.is_some_and(|r| road_is_visible(r, known, None)) {
        return if road.is_some_and(blocked) { Attempt::Impassable } else { Attempt::Known };
    }
    // Une route secrète infranchissable ne se découvre pas à pied : comme s'il n'y avait rien.
    let road = road.filter(|r| !blocked(r));
    if let Some(until) = cooldown_until.filter(|u| *u > now) {
        return Attempt::Cooldown(until);
    }
    if road.is_some() { Attempt::Discovered } else { Attempt::NoPath }
}

/// Fin du délai de tentative du joueur, s'il court encore.
pub async fn attempt_cooldown(universe_id: mongodb::bson::oid::ObjectId, user_id: u64, now: u64) -> Result<Option<u64>, Error> {
    Ok(crate::database::travel_attempts::cooldown_until(universe_id, user_id).await?.filter(|u| *u > now))
}

/// Salon d'annonce d'un lieu : le premier salon textuel (par position) de sa catégorie.
/// `channels` : `(id, catégorie parente, type, position)`.
pub fn pick_place_channel(channels: &[(u64, Option<u64>, ChannelType, u16)], category_id: u64) -> Option<u64> {
    channels
        .iter()
        .filter(|(_, parent, kind, _)| *parent == Some(category_id) && matches!(kind, ChannelType::Text | ChannelType::News))
        .min_by_key(|(id, _, _, position)| (*position, *id))
        .map(|(id, ..)| *id)
}

async fn server_and_group(guild_id: u64, user_id: u64) -> Result<(Server, TravelGroup), Error> {
    let server = get_server_by_id(guild_id).await?.ok_or("travel__server_not_found")?;
    let group = server.clone().get_player_move(user_id).await?.ok_or("travel__character_not_found")?;
    Ok((server, group))
}

pub(crate) async fn display_name(universe_id: mongodb::bson::oid::ObjectId, user_id: u64, fallback: &str) -> String {
    match get_character_by_user_id(universe_id, user_id).await {
        Ok(Some(c)) => c.name,
        _ => fallback.to_string(),
    }
}

/// Salon textuel d'annonce d'un lieu (sur le serveur Discord du lieu).
pub(crate) async fn place_channel(http: &Http, place: &Place) -> Option<ChannelId> {
    // Salon générique connu : aucune lecture de la liste des salons.
    if let Some(c) = place.central_channel_id {
        return Some(ChannelId::new(c));
    }
    let channels = crate::discord::channels::guild_channels(http, place.server_id).await.ok()?;
    let list: Vec<_> = channels.iter().map(|c| (c.id.get(), c.parent_id.map(|p| p.get()), c.kind, c.position)).collect();
    pick_place_channel(&list, place.category_id).map(ChannelId::new)
}

/// Envoie un message public. Un échec est journalisé : l'action de jeu a déjà eu lieu.
pub(crate) async fn announce(http: &Http, channel: Option<ChannelId>, content: String) {
    match channel {
        Some(channel) => {
            if let Err(e) = channel.send_message(http, CreateMessage::new().allowed_mentions(crate::utility::people_only()).content(content)).await {
                eprintln!("[travel] cannot send the public message in {channel}: {e:?}");
            }
        }
        None => eprintln!("[travel] no channel for the public message: {content}"),
    }
}

/// Salon de la position actuelle d'un groupe.
async fn position_channel(http: &Http, universe_id: mongodb::bson::oid::ObjectId, group: &TravelGroup) -> Option<ChannelId> {
    match group.actual_space_type {
        SpaceType::Road => Some(ChannelId::new(group.actual_space_id)),
        SpaceType::Place => {
            let place = get_place_by_category_id(universe_id, group.actual_space_id).await.ok().flatten()?;
            place_channel(http, &place).await
        }
    }
}

/// Entrée du journal `travel.*` : acteur, position du groupe (lieu ou route), membres.
fn audit(universe_id: mongodb::bson::oid::ObjectId, kind: &str, actor: u64, group: &TravelGroup) -> crate::audit::Audit {
    let a = crate::audit::Audit::new(universe_id, kind).by(actor);
    let a = match group.actual_space_type {
        SpaceType::Place => a.at_place(group.actual_space_id),
        SpaceType::Road => a.on_road(group.actual_space_id),
    };
    a.detail("members", group.members.iter().map(|m| m.to_string()).collect::<Vec<_>>())
}

pub(crate) async fn remember(http: &Arc<Http>, universe_id: mongodb::bson::oid::ObjectId, members: &[u64], road_id: u64, locale: &str) {
    if let Err(e) = remember_road(universe_id, members, road_id).await {
        eprintln!("[travel] cannot remember road {road_id} for {members:?}: {e:?}");
        return;
    }
    // Une route de plus peut achever la découverte de la carte : félicitations (une fois).
    let (http, members, locale) = (http.clone(), members.to_vec(), locale.to_string());
    tokio::spawn(async move {
        if let Err(e) = congratulate_explorers(&http, universe_id, &members, &locale).await {
            tracing::warn!(error = %e, "voyage : découverte de la carte non vérifiée");
        }
    });
}

/// Toute la carte disponible est découverte : chaque lieu relié par une route que le joueur
/// voit (publique, ou secrète déjà empruntée) est l'extrémité d'une route qu'il a empruntée.
/// Même règle que la levée du brouillard (`activity::fog::apply_fog`). Un lieu relié seulement
/// par des routes secrètes inconnues n'est pas compté : il reste à trouver.
pub fn whole_map_discovered(roads: &[Road], known: &HashSet<u64>) -> bool {
    let visible: Vec<&Road> = roads.iter().filter(|r| road_is_visible(r, known, None)).collect();
    let discovered: HashSet<u64> = roads.iter().filter(|r| known.contains(&r.channel_id)).flat_map(|r| [r.place_one_id, r.place_two_id]).collect();
    !visible.is_empty() && visible.iter().all(|r| discovered.contains(&r.place_one_id) && discovered.contains(&r.place_two_id))
}

/// Félicite (message privé Discord et activité) les membres qui viennent de découvrir toute la
/// carte. Seulement sous brouillard : sans lui, la carte est déjà entièrement visible.
async fn congratulate_explorers(http: &Arc<Http>, universe_id: mongodb::bson::oid::ObjectId, members: &[u64], locale: &str) -> Result<(), Error> {
    let Some(universe) = get_universe_by_id(universe_id).await? else { return Ok(()) };
    if !universe.fog_enabled {
        return Ok(());
    }
    let roads: Vec<Road> = crate::database::road::get_roads_by_universe(universe_id).await?.try_collect().await?;
    for &user_id in members {
        let known = known_road_ids(universe_id, user_id).await?;
        if !whole_map_discovered(&roads, &known) {
            continue;
        }
        if !crate::database::known_roads::mark_map_completed(universe_id, user_id, crate::trade::service::now_secs()).await? {
            continue;
        }
        crate::audit::Audit::new(universe_id, "travel.map_complete").by(user_id).record();
        crate::activity::events::notify_player(crate::activity::events::EventKind::TravelUpdated, universe_id, user_id);
        if crate::activity::online::is_online(universe_id, user_id) {
            continue;
        }
        let mut args = fluent::FluentArgs::new();
        args.set("universe", universe.name.clone());
        let embed = serenity::all::CreateEmbed::new()
            .title(get_by_locale(locale, "travel__map_complete", Some("title"), Some(&args)))
            .description(get_by_locale(locale, "travel__map_complete", Some("message"), Some(&args)))
            .color(serenity::all::Colour::from_rgb(0xd0, 0x63, 0x24));
        if let Ok(dm) = serenity::all::UserId::new(user_id).create_dm_channel(http).await {
            let _ = dm.send_message(http, CreateMessage::new().allowed_mentions(crate::utility::people_only()).embed(embed)).await;
        }
    }
    Ok(())
}

/// Destinations possibles depuis la position du joueur (menu de `/travel_start`, carte).
pub async fn destinations(guild_id: u64, user_id: u64) -> Result<Vec<Destination>, Error> {
    let (server, group) = server_and_group(guild_id, user_id).await?;
    let universe_id = server.universe_id;
    let mut out = Vec::new();
    match group.actual_space_type {
        SpaceType::Road => {
            let road = get_road_by_channel_id(universe_id, group.actual_space_id).await?.ok_or("travel__road_not_found")?;
            for place_id in [road.place_one_id, road.place_two_id] {
                if let Some(place) = get_place_by_category_id(universe_id, place_id).await? {
                    let distance_km = if Some(place_id) == group.destination_id {
                        road.distance as f64 - group.distance_traveled
                    } else {
                        group.distance_traveled
                    };
                    out.push(Destination { place, distance_km: distance_km.max(0.0) });
                }
            }
        }
        SpaceType::Place => {
            let known = known_road_ids(universe_id, user_id).await?;
            let roads: Vec<Road> = get_roads_of_place(universe_id, group.actual_space_id).await?.try_collect().await?;
            // Routes infranchissables : seulement si tout le groupe peut les franchir (sinon une
            // navette les emprunte).
            let mut open = HashSet::new();
            for r in roads.iter().filter(|r| r.impassable && r.crossing.is_some() && road_is_visible(r, &known, None)) {
                if crate::travel::crossing::unable_to_cross(universe_id, group.actual_space_id, &group.members, r.crossing.as_deref()).await?.is_empty() {
                    open.insert(r.channel_id);
                }
            }
            for road in roads.into_iter().filter(|r| road_is_visible(r, &known, None) && (!r.impassable || open.contains(&r.channel_id))) {
                let other = if road.place_one_id == group.actual_space_id { road.place_two_id } else { road.place_one_id };
                if let Some(place) = get_place_by_category_id(universe_id, other).await? {
                    out.push(Destination { place, distance_km: road.distance as f64 });
                }
            }
        }
    }
    Ok(out)
}

/// Part vers `destination_id` (catégorie du lieu). Équivaut à `/travel_start destination`.
///
/// Retourne la clé du message de confirmation (`travel__started`, …).
pub async fn start(http: &Arc<Http>, guild_id: u64, actor: Actor<'_>, destination_id: u64, announce_in: Announce) -> Result<&'static str, Error> {
    let (server, mut group) = server_and_group(guild_id, actor.user_id).await?;

    // Voyage, craft et farm s'excluent, pour tout le groupe : le départ emmène chaque membre.
    let _lock = crate::occupation::lock(server.universe_id, actor.user_id).await;
    // À bord d'une navette, on en descend d'abord (`docs/activity/SHUTTLE_SPEC.md`).
    crate::shuttle::service::ensure_not_riding(server.universe_id, actor.user_id).await?;
    crate::occupation::ensure_group_can_travel(server.universe_id, actor.user_id, &group.members).await?;
    let destination = get_place_by_category_id(server.universe_id, destination_id).await?.ok_or("travel__place_not_found")?;

    if group.is_in_move && group.actual_space_type == SpaceType::Road {
        if group.members.first().is_some_and(|leader| *leader != actor.user_id) {
            return Err("travel__only_leader_can_stop".into());
        }
        let checked = std::mem::take(&mut group.members);
        group = stop_travel(server.universe_id, actor.user_id).await?;
        // Un joueur arrivé entre-temps n'a pas été contrôlé (audit n°7, V1).
        if group.members != checked {
            return Err("travel__group_changed".into());
        }
    }

    match group.actual_space_type {
        SpaceType::Road => {
            let entry = audit(server.universe_id, "travel.start", actor.user_id, &group).target("place", destination_id, destination.name.clone());
            let key = move_from_road(http, destination_id, &server, actor.user_id, group).await?;
            // Reprise vers la même destination, ou demi-tour.
            let how = if key == "travel__already_moving_to_destination" { "resume" } else { "u_turn" };
            entry.detail("how", how).record();
            Ok(key)
        }
        SpaceType::Place => {
            let source_place_id = group.actual_space_id;
            if destination_id == source_place_id {
                return Err("travel__already_here".into());
            }
            // N'importe quel lieu peut être visé : une route secrète inconnue se découvre en
            // partant ; sans aucun chemin, l'essai échoue et un délai commence.
            let now = crate::trade::service::now_secs();
            let road = crate::database::road::get_road(server.universe_id, source_place_id, destination_id).await?;
            let known = crate::database::known_roads::known_road_ids(server.universe_id, actor.user_id).await?;
            let cooldown = crate::database::travel_attempts::cooldown_until(server.universe_id, actor.user_id).await?;
            let unable = match &road {
                Some(r) if r.impassable => crate::travel::crossing::unable_to_cross(server.universe_id, source_place_id, &group.members, r.crossing.as_deref()).await?,
                _ => vec![],
            };
            let decision = attempt(road.as_ref(), &known, cooldown, now, unable.is_empty());
            match decision {
                Attempt::Known | Attempt::Discovered => {}
                Attempt::Cooldown(_) => return Err("travel__attempt_cooldown".into()),
                // L'acteur pourrait passer, pas tout son groupe.
                Attempt::Impassable if !unable.contains(&actor.user_id) => return Err("travel__road_impassable_group".into()),
                Attempt::Impassable => return Err("travel__road_impassable".into()),
                Attempt::NoPath => {
                    let secs = get_universe_by_id(server.universe_id).await?.map(|u| u.travel_attempt_cooldown_secs).unwrap_or(crate::database::universe::DEFAULT_TRAVEL_ATTEMPT_COOLDOWN_SECS);
                    if secs > 0 {
                        crate::database::travel_attempts::set_cooldown(server.universe_id, actor.user_id, now + secs).await?;
                    }
                    audit(server.universe_id, "travel.attempt", actor.user_id, &group).target("place", destination_id, destination.name.clone()).detail("result", "no_path").record();
                    return Err("travel__no_path_found".into());
                }
            }
            let members = group.members.clone();
            let entry = audit(server.universe_id, "travel.start", actor.user_id, &group).target("place", destination_id, destination.name.clone());
            let (key, road) = move_from_place(http, destination_id, &server, actor.user_id, group).await?;
            let key = if decision == Attempt::Discovered { "travel__secret_road_found" } else { key };
            let entry = if decision == Attempt::Discovered { entry.detail("how", "secret_road_found") } else { entry };
            entry.detail_id("road_id", road.channel_id).detail("road", road.road_name.clone()).record();
            remember(http, server.universe_id, &members, road.channel_id, actor.locale).await;

            let name = display_name(server.universe_id, actor.user_id, actor.fallback_name).await;
            let mut args = fluent::FluentArgs::new();
            args.set("user", name);
            args.set("destination", destination.name.clone());
            let content = get_by_locale(actor.locale, "travel__moving_to_place", None, Some(&args));
            // Depuis l'activité : annoncé au lieu quitté seulement s'il y reste quelqu'un.
            let nobody_left = matches!(announce_in, Announce::AtPosition) && !crate::theft::service::present_players(server.universe_id, source_place_id).await.map(|p| !p.is_empty()).unwrap_or(true);
            let channel = match announce_in {
                Announce::In(c) => Some(c),
                Announce::AtPosition => match get_place_by_category_id(server.universe_id, source_place_id).await? {
                    Some(source) => place_channel(http, &source).await,
                    None => None,
                },
            };
            if !nobody_left {
                announce(http, channel, content).await;
            }
            Ok(key)
        }
    }
}

/// Groupe déjà sur une route : continuer vers la même destination, ou faire demi-tour.
async fn move_from_road(http: &Arc<Http>, destination_id: u64, server: &Server, actor: u64, mut group: TravelGroup) -> Result<&'static str, Error> {
    if Some(destination_id) == group.destination_id {
        add_travel(http.clone(), server.server_id, actor, group).await?;
        return Ok("travel__already_moving_to_destination");
    }
    if Some(destination_id) != group.source_id {
        return Err("travel__invalid_road_destination".into());
    }

    std::mem::swap(&mut group.destination_id, &mut group.source_id);
    std::mem::swap(&mut group.destination_role_id, &mut group.source_role_id);
    std::mem::swap(&mut group.destination_server_id, &mut group.source_server_id);

    if let Some(road_id) = group.road_id {
        if let Ok(Some(road)) = get_road_by_channel_id(server.universe_id, road_id).await {
            group.distance_traveled = (road.distance as f64 - group.distance_traveled).max(0.0);
        }
    }
    let now = chrono::Utc::now().timestamp() as u64;
    group.step_start_timestamp = Some(now);
    group.step_end_timestamp = Some(now);
    group.modified_speed = 0.0;

    add_travel(http.clone(), server.server_id, actor, group).await?;
    Ok("travel__started")
}

/// Groupe dans un lieu : il s'engage sur la route qui mène à `destination_id`.
async fn move_from_place(http: &Arc<Http>, destination_id: u64, server: &Server, actor: u64, mut group: TravelGroup) -> Result<(&'static str, Road), Error> {
    let road = get_road(server.universe_id, group.actual_space_id, destination_id).await?.ok_or("travel__no_road_found")?;
    let source_place_id = if road.place_one_id == destination_id { road.place_two_id } else { road.place_one_id };
    let source = get_place_by_category_id(server.universe_id, source_place_id).await?.ok_or("travel__source_place_not_found")?;
    let destination = get_place_by_category_id(server.universe_id, destination_id).await?.ok_or("travel__place_not_found")?;

    group.actual_space_id = road.channel_id;
    group.actual_space_type = SpaceType::Road;
    group.is_in_move = true;
    group.road_id = Some(road.channel_id);
    group.road_role_id = None;
    group.road_server_id = Some(road.server_id);
    group.source_id = Some(source_place_id);
    group.source_role_id = Some(source.role);
    group.source_server_id = Some(source.server_id);
    group.destination_id = Some(destination_id);
    group.destination_role_id = Some(destination.role);
    group.destination_server_id = Some(destination.server_id);
    group.distance_traveled = 0.0;

    let now = chrono::Utc::now().timestamp() as u64;
    group.step_start_timestamp = Some(now);
    group.step_end_timestamp = Some(now);
    group.modified_speed = 0.0;

    add_travel(http.clone(), server.server_id, actor, group).await?;
    Ok(("travel__started", road))
}

/// Arrête le voyage du groupe (chef de groupe uniquement). Équivaut à `/travel_stop`.
///
/// # Errors
/// `travel__not_in_move` si le groupe n'est pas en route, `travel__only_leader_can_stop`.
pub async fn stop(guild_id: u64, user_id: u64) -> Result<&'static str, Error> {
    let (_, group) = server_and_group(guild_id, user_id).await?;
    if !(group.is_in_move && group.actual_space_type == SpaceType::Road) {
        return Err("travel__not_in_move".into());
    }
    if group.members.first().is_some_and(|leader| *leader != user_id) {
        return Err("travel__only_leader_can_stop".into());
    }
    let stopped = stop_travel(group.universe_id, user_id).await.map_err(|_| Error::from("travel__not_in_move"))?;
    audit(stopped.universe_id, "travel.stop", user_id, &stopped)
        .detail("distance_km", (stopped.distance_traveled * 10.0).round() / 10.0)
        .detail("destination", stopped.destination_id.map(|d| d.to_string()).unwrap_or_default())
        .record();
    Ok("travel__stopped")
}

/// Rejoint le groupe de `target_id`. Équivaut à `/travel_join`.
pub async fn join(http: &Arc<Http>, guild_id: u64, actor: Actor<'_>, target_id: u64, target_fallback_name: &str, announce_in: Announce) -> Result<&'static str, Error> {
    if actor.user_id == target_id {
        return Err("travel__cannot_join_self".into());
    }
    let (server, my_group) = server_and_group(guild_id, actor.user_id).await?;
    let universe = get_universe_by_id(server.universe_id).await?.ok_or("travel__universe_not_found")?;
    let target_group = server.clone().get_player_move(target_id).await?.ok_or("travel__target_not_found")?;

    if my_group._id == target_group._id {
        return Err("travel__already_in_same_group".into());
    }
    // Un groupe qui compte un banni ne l'emmène pas (C2) : il ne se rejoint pas.
    if target_group.members.iter().any(|&m| crate::characters::ban::active(server.universe_id, m).is_some()) {
        return Err("travel__cannot_join_banned".into());
    }
    if my_group.actual_space_id != target_group.actual_space_id || my_group.actual_space_type != target_group.actual_space_type {
        return Err("travel__too_far_different_place".into());
    }
    // Rejoindre un groupe en route, c'est partir avec lui : même exclusion qu'un départ.
    let _lock = crate::occupation::lock(server.universe_id, actor.user_id).await;
    // Un échange ouvert immobilise le joueur : pas de changement de groupe (TRADE_SPEC).
    crate::trade::service::ensure_not_trading(server.universe_id, actor.user_id).await?;
    crate::theft::service::ensure_not_stealing(server.universe_id, actor.user_id).await?;
    crate::shuttle::service::ensure_not_riding(server.universe_id, actor.user_id).await?;
    crate::shuttle::service::ensure_not_riding(server.universe_id, target_id).await?;
    if target_group.is_in_move {
        crate::occupation::ensure_group_can_travel(server.universe_id, actor.user_id, &my_group.members).await?;
    }

    let threshold = get_travel_threshold(universe.global_time_modifier.into());

    if my_group.actual_space_type == SpaceType::Road {
        let road = get_road_by_channel_id(server.universe_id, my_group.actual_space_id).await?.ok_or("travel__road_not_found")?;
        let absolute_position = |g: &TravelGroup| {
            if g.source_id == Some(road.place_one_id) { calculate_current_distance(g) } else { road.distance as f64 - calculate_current_distance(g) }
        };
        let my_position = absolute_position(&my_group);
        let target_position = absolute_position(&target_group);
        if (my_position - target_position).abs() * 1000.0 > threshold {
            return Err("travel__too_far_to_join".into());
        }
    }

    // Les deux groupes changent seulement s'ils sont encore tels qu'on les a lus : un départ ou
    // une arrivée simultanée n'est jamais effacée (audit n°3, E4). La file et la base changent
    // pendant le même tour (audit n°6, V2).
    let (target_group, on_the_road) = {
        let _turns = group_turns(my_group._id, target_group._id).await;
        write_group_change(GroupChange::Join { mine: &my_group, target: &target_group }).await?;
        crate::travel::logic::forget_group(my_group._id).await;
        // En route : la vitesse est celle du plus lent, arrivant compris.
        let moving = match crate::travel::logic::restep(server.universe_id, target_group._id).await {
            Ok(moving) => moving,
            Err(e) => {
                tracing::warn!(error = %e, "voyage : vitesse non recalculée après une arrivée dans le groupe");
                None
            }
        };
        // Groupe tel qu'il est en base (un autre a pu partir ou arriver en même temps).
        let stored = crate::database::travel::get_group_by_id(server.universe_id, target_group._id).await?.unwrap_or(target_group);
        (stored, moving)
    };

    audit(server.universe_id, "travel.join", actor.user_id, &target_group).target_player(target_id).record();
    if let Some(moving) = on_the_road {
        // Tâche à part : une requête coupée ne prive pas l'arrivant de ses accès.
        let _ = tokio::spawn(crate::travel::logic::welcome_on_the_road(http.clone(), server.server_id, moving)).await;
    }
    if let Some(road_id) = target_group.road_id.filter(|_| target_group.actual_space_type == SpaceType::Road) {
        remember(http, server.universe_id, &my_group.members, road_id, actor.locale).await;
    }

    let mut args = fluent::FluentArgs::new();
    args.set("user", display_name(universe.universe_id, actor.user_id, actor.fallback_name).await);
    args.set("target", display_name(universe.universe_id, target_id, target_fallback_name).await);
    let content = get_by_locale(actor.locale, "travel__public_joined", None, Some(&args));
    let channel = match announce_in {
        Announce::In(c) => Some(c),
        Announce::AtPosition => position_channel(http, server.universe_id, &target_group).await,
    };
    announce(http, channel, content).await;
    Ok("travel__joined_group")
}

/// Tours de deux groupes ([`crate::travel::logic::GROUPS`]), toujours dans le même ordre : deux
/// joueurs qui se rejoignent l'un l'autre ne s'attendent pas sans fin.
async fn group_turns(a: mongodb::bson::oid::ObjectId, b: mongodb::bson::oid::ObjectId) -> (tokio::sync::OwnedMutexGuard<()>, tokio::sync::OwnedMutexGuard<()>) {
    use crate::travel::logic::GROUPS;
    (GROUPS.lock(a.min(b)).await, GROUPS.lock(a.max(b)).await)
}

/// Changement de groupe à écrire (rejoindre, quitter).
pub(crate) enum GroupChange<'g> {
    /// Le groupe `mine` disparaît dans `target`.
    Join { mine: &'g TravelGroup, target: &'g TravelGroup },
    /// `user_id` quitte `group` et forme `new_group`.
    Leave { group: &'g TravelGroup, new_group: &'g TravelGroup, user_id: u64 },
}

/// Écrit le changement ; faux si un groupe n'est plus tel qu'on l'a lu.
async fn apply_group_change(session: &mut mongodb::ClientSession, change: &GroupChange<'_>) -> mongodb::error::Result<bool> {
    use crate::database::travel::{add_members_with_session, delete_if_unchanged_with_session, pull_member_with_session};
    match change {
        GroupChange::Join { mine, target } => Ok(delete_if_unchanged_with_session(session, mine).await?
            && add_members_with_session(session, target, &mine.members).await?),
        GroupChange::Leave { group, new_group, user_id } => {
            if !pull_member_with_session(session, group.universe_id, group._id, *user_id).await? {
                return Ok(false);
            }
            new_group.insert_with_session(session).await?;
            Ok(true)
        }
    }
}

/// Écrit un changement de groupe dans une transaction, recommencée sur un conflit d'écriture.
/// Seules les listes de membres touchées changent (`$addToSet`, `$pull`), avec l'état attendu
/// dans le filtre : un groupe changé entre-temps donne `travel__group_changed`, rien n'est écrit.
pub(crate) async fn write_group_change(change: GroupChange<'_>) -> Result<(), Error> {
    let db_client = crate::database::db_client::get_db_client().await;
    let mut session = db_client.start_session().await?;
    for attempt in 1..=crate::trade::service::TRANSACTION_ATTEMPTS {
        session.start_transaction().await?;
        let transient = |e: &mongodb::error::Error| e.contains_label(mongodb::error::TRANSIENT_TRANSACTION_ERROR) && attempt < crate::trade::service::TRANSACTION_ATTEMPTS;
        match apply_group_change(&mut session, &change).await {
            Ok(true) => match crate::trade::service::commit(&mut session).await {
                Ok(()) => return Ok(()),
                Err(e) if transient(&e) => {}
                Err(e) => return Err(e.into()),
            },
            Ok(false) => {
                let _ = session.abort_transaction().await;
                return Err("travel__group_changed".into());
            }
            Err(e) => {
                let _ = session.abort_transaction().await;
                if !transient(&e) {
                    return Err(e.into());
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(20 * attempt as u64)).await;
    }
    Err("travel__group_changed".into())
}

/// Quitte son groupe : le joueur forme un groupe seul à sa position. Équivaut à `/travel_leave`.
pub async fn leave(http: &Arc<Http>, guild_id: u64, actor: Actor<'_>, announce_in: Announce) -> Result<&'static str, Error> {
    let (server, group) = server_and_group(guild_id, actor.user_id).await?;
    if group.members.len() <= 1 {
        return Err("travel__already_alone".into());
    }
    crate::trade::service::ensure_not_trading(server.universe_id, actor.user_id).await?;
    crate::theft::service::ensure_not_stealing(server.universe_id, actor.user_id).await?;
    crate::shuttle::service::ensure_not_riding(server.universe_id, actor.user_id).await?;

    let leader_before = group.members[0];
    let quitting_name = display_name(server.universe_id, actor.user_id, actor.fallback_name).await;
    let leader_name = display_name(server.universe_id, leader_before, &format!("Leader ({leader_before})")).await;

    // Écriture et file dans la même section, et dans une tâche à part : une requête coupée ne
    // laisse pas un groupe en route hors de la file (audit n°6, V1 et V5).
    let (user_id, universe_id) = (actor.user_id, server.universe_id);
    let new_group = tokio::spawn(leave_group(universe_id, group._id, user_id)).await.map_err(|_| "travel__group_changed")??;

    audit(server.universe_id, "travel.leave", actor.user_id, &new_group).target_player(leader_before).record();

    let mut args = fluent::FluentArgs::new();
    args.set("user", quitting_name);
    args.set("leader", leader_name);
    let content = get_by_locale(actor.locale, "travel__public_left", None, Some(&args));
    let channel = match announce_in {
        Announce::In(c) => Some(c),
        Announce::AtPosition => position_channel(http, server.universe_id, &new_group).await,
    };
    announce(http, channel, content).await;
    Ok("travel__left_group")
}

/// `user_id` quitte le groupe `group_id` et forme un groupe seul, là où il est ; s'ils étaient en
/// route, les deux continuent.
async fn leave_group(universe_id: mongodb::bson::oid::ObjectId, group_id: mongodb::bson::oid::ObjectId, user_id: u64) -> Result<TravelGroup, Error> {
    use crate::travel::logic::{restep, GROUPS};
    let _turn = GROUPS.lock(group_id).await;
    let group = crate::database::travel::get_group_by_id(universe_id, group_id).await?.ok_or("travel__group_changed")?;
    let new_group = TravelGroup { _id: mongodb::bson::oid::ObjectId::new(), members: vec![user_id], ..group.clone() };
    write_group_change(GroupChange::Leave { group: &group, new_group: &new_group, user_id }).await?;
    if group.is_in_move {
        for id in [group_id, new_group._id] {
            // En cas d'erreur, le groupe garde son étape : il arrive quand même.
            if let Err(e) = restep(universe_id, id).await {
                tracing::warn!(error = %e, "voyage : étape non recalculée après un départ du groupe");
            }
        }
    }
    Ok(crate::database::travel::get_group_by_id(universe_id, new_group._id).await?.unwrap_or(new_group))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn road(channel_id: u64, secret: bool) -> Road {
        super::tests_support_road(Default::default(), channel_id, 3, 4, secret)
    }

    #[test]
    fn public_roads_are_always_visible() {
        assert!(road_is_visible(&road(1, false), &HashSet::new(), None));
    }

    #[test]
    fn the_whole_map_counts_only_places_reachable_by_visible_roads() {
        // A–B et B–C publiques ; C–D seulement secrète (D n'est atteignable que par elle).
        let r = |id, a, b, secret| super::tests_support_road(Default::default(), id, a, b, secret);
        let roads = vec![r(1, 10, 20, false), r(2, 20, 30, false), r(3, 30, 40, true)];
        assert!(!whole_map_discovered(&roads, &HashSet::new()), "nothing travelled yet");
        assert!(!whole_map_discovered(&roads, &HashSet::from([1])), "C not reached");
        assert!(whole_map_discovered(&roads, &HashSet::from([1, 2])), "D hides behind an unknown secret road: the available map is done");
        // La route secrète empruntée rend D visible… et découvert du même coup.
        assert!(whole_map_discovered(&roads, &HashSet::from([1, 2, 3])));
        // Une route publique encore jamais prise entre deux lieux connus ne manque pas : ses deux
        // extrémités sont découvertes.
        let triangle = vec![r(1, 10, 20, false), r(2, 20, 30, false), r(4, 10, 30, false)];
        assert!(whole_map_discovered(&triangle, &HashSet::from([1, 2])));
        assert!(!whole_map_discovered(&[], &HashSet::new()), "no road, nothing to discover");
    }

    #[test]
    fn attempts_find_secret_roads_and_wait_after_a_failure() {
        let (public, secret) = (road(1, false), road(7, true));
        let none = HashSet::new();
        assert_eq!(attempt(Some(&public), &none, Some(500), 100, false), Attempt::Known, "a visible road ignores the cooldown");
        assert_eq!(attempt(Some(&secret), &HashSet::from([7]), Some(500), 100, false), Attempt::Known, "an already known secret road");
        assert_eq!(attempt(Some(&secret), &none, None, 100, false), Attempt::Discovered);
        assert_eq!(attempt(None, &none, None, 100, false), Attempt::NoPath);
        assert_eq!(attempt(None, &none, Some(500), 100, false), Attempt::Cooldown(500));
        assert_eq!(attempt(Some(&secret), &none, Some(500), 100, false), Attempt::Cooldown(500), "the cooldown also hides a secret road");
        assert_eq!(attempt(None, &none, Some(100), 100, false), Attempt::NoPath, "an elapsed cooldown no longer blocks");
    }

    #[test]
    fn impassable_roads_cannot_be_taken_on_foot() {
        let sea = Road { impassable: true, ..road(3, false) };
        let hidden_sea = Road { impassable: true, ..road(9, true) };
        let none = HashSet::new();
        assert_eq!(attempt(Some(&sea), &none, None, 100, false), Attempt::Impassable);
        assert_eq!(attempt(Some(&sea), &none, Some(500), 100, false), Attempt::Impassable, "no cooldown involved");
        assert_eq!(attempt(Some(&hidden_sea), &HashSet::from([9]), None, 100, false), Attempt::Impassable, "known through a shuttle trip");
        // Inconnue : rien ne trahit son existence, l'essai échoue comme sans route.
        assert_eq!(attempt(Some(&hidden_sea), &none, None, 100, false), Attempt::NoPath);
        assert_eq!(attempt(Some(&hidden_sea), &none, Some(500), 100, false), Attempt::Cooldown(500));
    }

    #[test]
    fn a_crossing_group_takes_impassable_roads() {
        let sea = Road { impassable: true, ..road(3, false) };
        let hidden_sea = Road { impassable: true, ..road(9, true) };
        let none = HashSet::new();
        assert_eq!(attempt(Some(&sea), &none, Some(500), 100, true), Attempt::Known);
        assert_eq!(attempt(Some(&hidden_sea), &none, None, 100, true), Attempt::Discovered, "a crossing group can find a hidden one");
        assert_eq!(attempt(Some(&hidden_sea), &none, Some(500), 100, true), Attempt::Cooldown(500));
    }

    #[test]
    fn secret_roads_are_hidden_until_taken() {
        let secret = road(7, true);
        assert!(!road_is_visible(&secret, &HashSet::new(), None));
        assert!(!road_is_visible(&secret, &HashSet::from([8]), Some(9)));
        assert!(road_is_visible(&secret, &HashSet::from([7]), None), "already taken");
        assert!(road_is_visible(&secret, &HashSet::new(), Some(7)), "currently on it");
    }

    #[test]
    fn the_first_text_channel_of_the_category_is_picked() {
        let channels = [
            (10, Some(1), ChannelType::Text, 3),
            (11, Some(1), ChannelType::Voice, 0),
            (12, Some(1), ChannelType::Text, 1),
            (13, Some(2), ChannelType::Text, 0),
            (14, None, ChannelType::Text, 0),
        ];
        assert_eq!(pick_place_channel(&channels, 1), Some(12));
        assert_eq!(pick_place_channel(&channels, 2), Some(13));
    }

    #[test]
    fn no_text_channel_means_no_announcement_channel() {
        let channels = [(11, Some(1), ChannelType::Voice, 0), (12, Some(1), ChannelType::Category, 0)];
        assert_eq!(pick_place_channel(&channels, 1), None);
        assert_eq!(pick_place_channel(&[], 1), None);
    }

    #[test]
    fn equal_positions_are_ordered_by_id() {
        let channels = [(20, Some(1), ChannelType::Text, 0), (15, Some(1), ChannelType::News, 0)];
        assert_eq!(pick_place_channel(&channels, 1), Some(15));
    }
}

/// Tests d'intégration MongoDB du service (sans Discord).
#[cfg(test)]
mod integration {
    use super::*;
    use crate::database::db_client::get_db_client;
    use crate::database::db_namespace::*;
    use crate::test_support::{block_on, random_id};
    use mongodb::bson::{doc, oid::ObjectId};

    fn place(universe_id: ObjectId, category_id: u64, name: &str) -> Place {
        Place { _id: ObjectId::new(), universe_id, server_id: 1, category_id, role: random_id(), name: name.into(), modifiers: vec![], central_channel_id: None, wiki: Default::default() }
    }

    #[test]
    #[ignore = "integration test: needs a running MongoDB (MONGODB_* env vars); run with --ignored"]
    fn secret_roads_appear_in_destinations_once_taken() {
        block_on(async {
            let universe_id = ObjectId::new();
            let guild_id = random_id();
            let user_id = random_id();
            let (a, b, c) = (random_id(), random_id(), random_id());

            let mut server = Server::default();
            server.server_id(guild_id).universe_id(universe_id);
            server.insert_server().await.unwrap();
            for p in [place(universe_id, a, "A"), place(universe_id, b, "B"), place(universe_id, c, "C")] {
                p.insert().await.unwrap();
            }
            let mut public = super::tests_support_road(universe_id, random_id(), a, b, false);
            public.distance = 12;
            public.insert().await.unwrap();
            let secret = super::tests_support_road(universe_id, random_id(), c, a, true);
            secret.insert().await.unwrap();
            TravelGroup { _id: ObjectId::new(), universe_id, actual_space_id: a, members: vec![user_id], server_id: guild_id, ..Default::default() }
                .insert()
                .await
                .unwrap();

            let before = destinations(guild_id, user_id).await;
            remember_road(universe_id, &[user_id], secret.channel_id).await.unwrap();
            let after = destinations(guild_id, user_id).await;

            let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
            for name in [PLACES_COLLECTION_NAME, ROADS_COLLECTION_NAME, TRAVELS_COLLECTION_NAME, KNOWN_ROADS_COLLECTION_NAME] {
                db.collection::<mongodb::bson::Document>(name).delete_many(doc! {"universe_id": universe_id}).await.unwrap();
            }
            db.collection::<mongodb::bson::Document>(SERVERS_COLLECTION_NAME).delete_one(doc! {"server_id": guild_id.to_string()}).await.unwrap();

            let names = |d: &[Destination]| { let mut n: Vec<_> = d.iter().map(|x| x.place.name.clone()).collect(); n.sort(); n };
            let before = before.unwrap();
            assert_eq!(names(&before), vec!["B"], "the secret road is hidden");
            assert_eq!(before[0].distance_km, 12.0);
            assert_eq!(names(&after.unwrap()), vec!["B", "C"], "a road already taken is shown");
        });
    }

    /// Tentative vers un lieu qu'aucune route ne relie : échec, délai enregistré, puis refus
    /// tant que le délai court. Rien n'est envoyé à Discord sur ce chemin.
    #[test]
    #[ignore = "integration test: needs a running MongoDB replica set (MONGODB_* env vars); run with --ignored"]
    fn a_try_without_any_path_starts_a_cooldown() {
        block_on(async {
            let universe_id = ObjectId::new();
            let (guild_id, user_id) = (random_id(), random_id());
            let (a, b) = (random_id(), random_id());
            let mut server = Server::default();
            server.server_id(guild_id).universe_id(universe_id);
            server.insert_server().await.unwrap();
            for p in [place(universe_id, a, "A"), place(universe_id, b, "B")] {
                p.insert().await.unwrap();
            }
            TravelGroup { _id: ObjectId::new(), universe_id, actual_space_id: a, members: vec![user_id], server_id: guild_id, ..Default::default() }
                .insert()
                .await
                .unwrap();
            let http = std::sync::Arc::new(serenity::all::Http::new(""));
            let actor = || Actor { user_id, fallback_name: "Testeur", locale: "fr" };
            let here = start(&http, guild_id, actor(), a, Announce::AtPosition).await;
            let first = start(&http, guild_id, actor(), b, Announce::AtPosition).await;
            let cooldown = crate::database::travel_attempts::cooldown_until(universe_id, user_id).await.unwrap();
            let second = start(&http, guild_id, actor(), b, Announce::AtPosition).await;

            let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
            for name in [PLACES_COLLECTION_NAME, TRAVELS_COLLECTION_NAME, crate::database::db_namespace::TRAVEL_ATTEMPTS_COLLECTION_NAME, crate::database::db_namespace::AUDIT_LOG_COLLECTION_NAME] {
                db.collection::<mongodb::bson::Document>(name).delete_many(doc! {"universe_id": universe_id}).await.unwrap();
            }
            db.collection::<mongodb::bson::Document>(SERVERS_COLLECTION_NAME).delete_one(doc! {"server_id": guild_id.to_string()}).await.unwrap();

            assert_eq!(here.unwrap_err().to_string(), "travel__already_here");
            assert_eq!(first.unwrap_err().to_string(), "travel__no_path_found");
            let until = cooldown.expect("a cooldown is recorded");
            let now = crate::trade::service::now_secs();
            assert!(until > now && until <= now + crate::database::universe::DEFAULT_TRAVEL_ATTEMPT_COOLDOWN_SECS, "{until} vs {now}");
            assert_eq!(second.unwrap_err().to_string(), "travel__attempt_cooldown");
        });
    }

    /// Audit n°6, V1 et V2 : quitter un groupe en route, puis y revenir à plusieurs, ne perd personne :
    /// chaque joueur garde un groupe, et chaque groupe en route reste dans la file.
    #[test]
    #[ignore = "integration test: needs a running MongoDB replica set (MONGODB_* env vars); run with --ignored"]
    fn nobody_is_lost_when_a_moving_group_changes() {
        use crate::item::eco_test_support as eco;
        use futures::TryStreamExt;
        block_on(async {
            crate::database::db_client::constraint().await.unwrap();
            let http = eco::fake_discord(0).await;
            let (u, guild) = eco::universe().await;
            let (a, b) = (random_id() >> 8, random_id() >> 8);
            for p in [place(u, a, "A"), place(u, b, "B")] {
                Place { server_id: guild, ..p }.insert().await.unwrap();
            }
            let road = super::tests_support_road(u, random_id() >> 8, a, b, false);
            road.insert().await.unwrap();
            let users: Vec<u64> = (0..4).map(|_| random_id()).collect();
            for user in &users {
                eco::player(u, *user, a).await;
            }
            let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
            let travels = db.collection::<TravelGroup>(TRAVELS_COLLECTION_NAME);
            travels.delete_many(doc! {"universe_id": u}).await.unwrap();
            let now = crate::trade::service::now_secs();
            let group = TravelGroup {
                _id: ObjectId::new(), universe_id: u, server_id: guild, actual_space_type: SpaceType::Road, actual_space_id: road.channel_id,
                road_id: Some(road.channel_id), road_server_id: Some(guild), is_in_move: true, is_end: true, modified_speed: 3.0,
                source_id: Some(a), source_server_id: Some(guild), destination_id: Some(b), destination_server_id: Some(guild),
                step_start_timestamp: Some(now), step_end_timestamp: Some(now + 600), members: users.clone(), ..Default::default()
            };
            group.clone().upsert().await.unwrap();
            crate::travel::logic::add_move(group).await;

            let check = async |step: &str| {
                let groups: Vec<TravelGroup> = travels.find(doc! {"universe_id": u}).await.unwrap().try_collect().await.unwrap();
                let mut everyone: Vec<u64> = groups.iter().flat_map(|g| g.members.clone()).collect();
                everyone.sort();
                let mut expected = users.clone();
                expected.sort();
                assert_eq!(everyone, expected, "{step}: one group each");
                let queue: Vec<ObjectId> = crate::travel::logic::MOVES.lock().await.iter().map(|m| m._id).collect();
                assert!(groups.iter().filter(|g| g.is_in_move).all(|g| queue.contains(&g._id)), "{step}: a moving group left the queue");
                groups.len()
            };
            let actor = |user_id| Actor { user_id, fallback_name: "x", locale: "fr" };
            for user in &users[1..] {
                assert_eq!(leave(&http, guild, actor(*user), Announce::AtPosition).await.unwrap(), "travel__left_group");
            }
            assert_eq!(check("left").await, 4);
            let joins = users[1..].iter().map(|user| join(&http, guild, actor(*user), users[0], "x", Announce::AtPosition));
            let results: Vec<_> = futures::future::join_all(joins).await.into_iter().map(|r| r.map_err(|e| e.to_string())).collect();
            let left = check("joined together").await;
            assert_eq!(left, 4 - results.iter().filter(|r| r.is_ok()).count(), "{results:?}");
            crate::erasure::erase_universe(u).await.unwrap();
        });
    }

    /// Voyage réel par le service partagé (commandes slash et activité) : au départ, le voyageur
    /// reçoit une permission individuelle sur le salon de la route ; à l'arrivée, elle est retirée.
    /// Aucun rôle de route n'est utilisé (Q1). Le serveur VerseEngine est fictif ; seul le salon de
    /// la route est réel, dans le serveur de test, et le voyageur est le propriétaire de ce serveur.
    #[test]
    #[ignore = "integration test: needs MongoDB, DISCORD_TOKEN and VERSEENGINE_TEST_GUILD_ID; run with --ignored"]
    fn a_trip_grants_then_revokes_the_road_access_on_discord() {
        use crate::database::characters::Character;
        use crate::database::stats::{Stat, StatValue, SPEED_STAT};
        use crate::test_support::{discord_http, required_env_u64, TempChannel};
        use serenity::all::{GuildId, PermissionOverwriteType, UserId};
        block_on(async {
            // MongoDB d'abord : sans base, rien ne doit être créé sur Discord.
            let _ = crate::database::db_client::get_db_client().await;
            let http = discord_http();
            *crate::travel::logic::HTTP_CLIENT.lock().await = Some(http.clone());
            let test_guild = GuildId::new(required_env_u64("VERSEENGINE_TEST_GUILD_ID"));
            let owner = http.get_guild(test_guild).await.unwrap().owner_id.get();
            let road_channel = TempChannel::create(&http, "test-road-access").await;

            let universe_id = ObjectId::new();
            let guild_id = random_id();
            let (a, b) = (random_id(), random_id());
            let mut server = Server::default();
            server.server_id(guild_id).universe_id(universe_id);
            server.insert_server().await.unwrap();
            for mut p in [place(universe_id, a, "A"), place(universe_id, b, "B")] {
                p.server_id = guild_id;
                p.insert().await.unwrap();
            }
            let mut road = super::tests_support_road(universe_id, road_channel.id.get(), a, b, false);
            road.server_id = guild_id;
            road.distance = 1;
            road.insert().await.unwrap();
            let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
            // 1 km à 600 km/h : 6 s de trajet.
            let speed = Stat { _id: ObjectId::new(), universe_id, name: SPEED_STAT.into(), base_value: StatValue::F64(600.0), formula: None, min: None, max: None, modifiers: vec![], hidden: false };
            db.collection::<Stat>(STATS_COLLECTION_NAME).insert_one(&speed).await.unwrap();
            let character = Character { _id: ObjectId::new(), user_id: owner, universe_id, name: "Testeur".into(), stats: vec![], description: None, image: None };
            db.collection::<Character>(CHARACTERS_COLLECTION_NAME).insert_one(&character).await.unwrap();
            TravelGroup { _id: ObjectId::new(), universe_id, actual_space_id: a, members: vec![owner], server_id: guild_id, ..Default::default() }
                .insert()
                .await
                .unwrap();

            let has_access = || async {
                let c = http.get_channel(road_channel.id).await.unwrap().guild().unwrap();
                c.permission_overwrites.iter().any(|o| o.kind == PermissionOverwriteType::Member(UserId::new(owner)))
            };
            let actor = Actor { user_id: owner, fallback_name: "Testeur", locale: "fr" };
            let started = start(&http, guild_id, actor, b, Announce::In(road_channel.id)).await;
            let access_during_trip = has_access().await;
            let group_during_trip = crate::database::travel::get_group_of_user(universe_id, owner).await.unwrap().unwrap();

            let mut arrived = None;
            for _ in 0..40 {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                let g = crate::database::travel::get_group_of_user(universe_id, owner).await.unwrap().unwrap();
                if g.actual_space_type == SpaceType::Place && !has_access().await {
                    arrived = Some(g);
                    break;
                }
            }

            for name in [PLACES_COLLECTION_NAME, ROADS_COLLECTION_NAME, TRAVELS_COLLECTION_NAME, KNOWN_ROADS_COLLECTION_NAME, STATS_COLLECTION_NAME, CHARACTERS_COLLECTION_NAME] {
                db.collection::<mongodb::bson::Document>(name).delete_many(doc! {"universe_id": universe_id}).await.unwrap();
            }
            db.collection::<mongodb::bson::Document>(SERVERS_COLLECTION_NAME).delete_one(doc! {"server_id": guild_id.to_string()}).await.unwrap();
            road_channel.delete(&http).await;

            assert_eq!(started.unwrap(), "travel__started");
            assert!(access_during_trip, "the traveller can see the road channel");
            assert_eq!(group_during_trip.road_role_id, None, "no road role any more");
            let arrived = arrived.expect("the group arrives and loses the road access");
            assert_eq!(arrived.actual_space_id, b);
        });
    }
}

#[cfg(test)]
pub(crate) fn tests_support_road(universe_id: mongodb::bson::oid::ObjectId, channel_id: u64, place_one_id: u64, place_two_id: u64, secret: bool) -> Road {
    Road {
        _id: mongodb::bson::oid::ObjectId::new(),
        universe_id,
        server_id: 1,
        server_two_id: None,
        road_name: "road".into(),
        role_id: None,
        channel_id,
        place_one_id,
        place_two_id,
        distance: 10,
        secret,
        modifiers: vec![], impassable: false, crossing: None, wiki: Default::default(),
    }
}

#[cfg(test)]
mod audit3_tests {
    use super::*;
    use crate::database::db_namespace::TRAVELS_COLLECTION_NAME;
    use crate::item::eco_test_support::{db, fake_discord, player, universe};
    use crate::test_support::{block_on, random_id};
    use mongodb::bson::{doc, Document};

    /// E4 (audit n°3) : B quitte le groupe de A pendant que C le rejoint. Personne ne doit se
    /// retrouver sans groupe (ni dans deux).
    #[test]
    #[ignore = "needs MongoDB"]
    fn leaving_while_another_joins_keeps_everyone_on_the_map() {
        block_on(async {
            let http = fake_discord(0).await;
            for round in 0..30u64 {
                let (u, guild) = universe().await;
                let (a, b, c) = (random_id(), random_id(), random_id());
                for x in [a, b, c] {
                    player(u, x, 5).await;
                }
                let act = |x: u64| Actor { user_id: x, fallback_name: "x", locale: "fr" };
                join(&http, guild, act(b), a, "a", Announce::AtPosition).await.unwrap();
                let (h1, h2) = (http.clone(), http.clone());
                let l = tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_micros((round % 20) * 400)).await;
                    leave(&h1, guild, Actor { user_id: b, fallback_name: "x", locale: "fr" }, Announce::AtPosition).await.map(|_| ()).map_err(|e| e.to_string())
                });
                let j = tokio::spawn(async move {
                    join(&h2, guild, Actor { user_id: c, fallback_name: "x", locale: "fr" }, a, "a", Announce::AtPosition).await.map(|_| ()).map_err(|e| e.to_string())
                });
                let _ = tokio::join!(l, j);
                for x in [a, b, c] {
                    let n = db().await.collection::<Document>(TRAVELS_COLLECTION_NAME).count_documents(doc! {"universe_id": u, "members": x.to_string()}).await.unwrap();
                    assert_eq!(n, 1, "tour {round} : joueur dans {n} groupe(s)");
                }
            }
        });
    }
}

#[cfg(test)]
mod audit7_tests {
    use super::*;
    use crate::database::db_namespace::TRAVELS_COLLECTION_NAME;
    use crate::database::shuttles::{LineMode, ShuttleKind};
    use crate::item::eco_test_support::{db, fake_discord, move_to, player, universe};
    use crate::test_support::{block_on, random_id};
    use mongodb::bson::{doc, oid::ObjectId, Document};

    async fn place(u: ObjectId, server: u64, name: &str) -> Place {
        let p = Place { _id: ObjectId::new(), universe_id: u, server_id: server, category_id: random_id(), role: random_id(), name: name.into(), modifiers: vec![], central_channel_id: None, wiki: Default::default() };
        p.insert().await.unwrap();
        p
    }

    async fn group_of(u: ObjectId, user: u64) -> TravelGroup {
        crate::database::travel::get_group_of_user(u, user).await.unwrap().unwrap()
    }

    async fn riding(u: ObjectId, user: u64) -> bool {
        crate::shuttle::service::is_riding(u, user).await.unwrap()
    }

    /// Audit n°7, V1 : un groupe ne part qu'avec les membres contrôlés, et aucun d'eux ne commence
    /// autre chose pendant ce temps.
    #[test]
    #[ignore = "needs MongoDB"]
    fn a_group_leaves_only_as_it_was_checked() {
        block_on(async {
            let http = fake_discord(0).await;
            let (u, guild) = universe().await;
            let (a, b) = (place(u, guild, "A").await, place(u, guild, "B").await);
            tests_support_road(u, random_id(), a.category_id, b.category_id, false).insert().await.unwrap();
            let mut users = [random_id(), random_id()];
            users.sort_unstable();
            let [mate, leader] = users;
            for x in users {
                player(u, x, a.category_id).await;
            }
            let act = |x: u64| Actor { user_id: x, fallback_name: "x", locale: "fr" };
            let server = get_server_by_id(guild).await.unwrap().unwrap();
            let alone = group_of(u, leader).await;
            join(&http, guild, act(mate), leader, "x", Announce::AtPosition).await.unwrap();
            let err = move_from_place(&http, b.category_id, &server, leader, alone).await.unwrap_err();
            assert_eq!(err.to_string(), "travel__group_changed", "the newcomer was never checked");
            let busy = crate::occupation::lock(u, mate).await;
            assert_eq!(start(&http, guild, act(leader), b.category_id, Announce::AtPosition).await.unwrap_err().to_string(), "travel__group_member_busy");
            assert!(!group_of(u, leader).await.is_in_move);
            drop(busy);
            start(&http, guild, act(leader), b.category_id, Announce::AtPosition).await.unwrap();
            let left = group_of(u, leader).await;
            assert_eq!((left.is_in_move, left.members.len()), (true, 2));
            crate::erasure::erase_universe(u).await.unwrap();
        });
    }

    /// Audit n°7, V4 : rejoindre un groupe ne défait pas une téléportation faite entre-temps.
    #[test]
    #[ignore = "needs MongoDB"]
    fn joining_does_not_undo_a_teleport() {
        block_on(async {
            let (u, _) = universe().await;
            let (a, b) = (random_id(), random_id());
            for x in [a, b] {
                player(u, x, 5).await;
            }
            let (mine, target) = (group_of(u, b).await, group_of(u, a).await);
            move_to(u, b, 6).await;
            let mut session = crate::database::db_client::get_db_client().await.start_session().await.unwrap();
            session.start_transaction().await.unwrap();
            assert!(!apply_group_change(&mut session, &GroupChange::Join { mine: &mine, target: &target }).await.unwrap());
            session.abort_transaction().await.unwrap();
            assert_eq!(group_of(u, b).await.actual_space_id, 6);
            crate::erasure::erase_universe(u).await.unwrap();
        });
    }

    /// Audit n°7, V5 : seul le passager téléporté quitte la navette, même s'il voyage en groupe.
    #[test]
    #[ignore = "needs MongoDB"]
    fn a_teleported_passenger_leaves_the_shuttle_alone() {
        block_on(async {
            crate::database::shuttles::ensure_indexes().await;
            let http = fake_discord(0).await;
            let (u, guild) = universe().await;
            // 07:59 dans l'univers : la course de 08:00 est à quai.
            let origin = (chrono::Utc::now().timestamp() - (7 * 3600 + 59 * 60)) * 1000;
            db().await.collection::<Document>(crate::database::db_namespace::UNIVERSES_COLLECTION_NAME).update_one(doc! {"_id": u}, doc! {"$set": {"time_origin_timestamp": origin.to_string()}}).await.unwrap();
            let (a, b) = (place(u, guild, "A").await, place(u, guild, "B").await);
            tests_support_road(u, random_id(), a.category_id, b.category_id, false).insert().await.unwrap();
            let input = crate::shuttle::service::LineInput { name: "Bac".into(), kind: ShuttleKind::Sea, mode: LineMode::RoundTrip, stops: vec![a.category_id, b.category_id], departures: vec![480], dwell_minutes: 5, speed_kmh: 30.0, capacity: 9, fare: 0, avoid_secret: false, enabled: true };
            let line = crate::shuttle::service::create_line(u, 1, input).await.unwrap().id;
            let (x, y) = (random_id(), random_id());
            for user in [x, y] {
                player(u, user, a.category_id).await;
            }
            join(&http, guild, Actor { user_id: y, fallback_name: "y", locale: "fr" }, x, "x", Announce::AtPosition).await.unwrap();
            crate::shuttle::service::board(u, x, line, None).await.unwrap();
            assert!(riding(u, x).await && riding(u, y).await);
            crate::teleport::service::teleport_player(&http, u, 1, y, &b, false).await.unwrap();
            assert_eq!((riding(u, x).await, riding(u, y).await), (true, false));
            assert_eq!(db().await.collection::<Document>(TRAVELS_COLLECTION_NAME).count_documents(doc! {"universe_id": u}).await.unwrap(), 2);
            crate::erasure::erase_universe(u).await.unwrap();
        });
    }
}
