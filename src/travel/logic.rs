/// # Moteur de Logique de Voyage
/// 
/// Ce module gère le déplacement asynchrone des personnages dans l'univers.
/// Il utilise un système de file d'attente globale (`MOVES`) et un minuteur unique (`MOVE_TIMER`)
/// pour traiter les étapes de voyage de manière efficace sans bloquer le bot.
///
/// **Concepts clés :**
/// - **Segmentation :** Les voyages sont découpés en "steps" (étapes) basées sur la vitesse actuelle.
/// - **Dynamisme :** Si la vitesse d'un membre change (fin d'un buff), le voyage recalcule son temps d'arrivée.
/// - **Multi-serveur :** Gère les invitations automatiques lors des changements de serveurs Discord.

use std::sync::Arc;
use mongodb::bson::oid::ObjectId;
use std::time::{SystemTime, UNIX_EPOCH};
use serenity::all::{Http, GuildId, UserId, RoleId, ChannelId, CreateMessage, CreateEmbed, Color, PermissionOverwrite, PermissionOverwriteType, Permissions};
use anyhow::bail;
use once_cell::sync::Lazy;
use tokio::sync::{Mutex};
use crate::database::travel::{TravelGroup, SpaceType};
use crate::database::characters::get_character_by_user_id;
use chrono::{Local, Timelike, Utc};
use fluent::FluentArgs;
use crate::database::road::get_road_by_channel_id;
use crate::database::stats::{get_stat_by_name, SPEED_STAT};
use crate::tr_locale;
use crate::utility::keyed::{Busy, Locks, Taken};
use crate::translation::{get_by_locale};

/// Liste globale des déplacements actifs, triée par temps de fin d'étape (`step_end_timestamp`).
///
/// Cette file est maintenue en permanence par le moteur de voyage. Lorsqu'un groupe de voyage est ajouté
/// ou mis à jour, il est inséré de manière à conserver l'ordre chronologique.
/// Le premier élément de cette liste est toujours celui qui doit expirer le plus tôt.
pub static MOVES: Lazy<Arc<Mutex<Vec<TravelGroup>>>> = Lazy::new(|| Arc::new(Mutex::new(vec![])));

/// Minuteur unique de la file `MOVES` (voir [`crate::utility::timer`]) : il se réveille à
/// l'échéance du premier groupe. Un groupe ajouté en tête de file avance le réveil.
pub static MOVE_TIMER: Lazy<crate::utility::timer::Timer> = Lazy::new(|| crate::utility::timer::Timer::new("travel"));

/// Client HTTP partagé pour les notifications de voyage hors contexte de commande.
pub static HTTP_CLIENT: Lazy<Arc<Mutex<Option<Arc<Http>>>>> = Lazy::new(|| Arc::new(Mutex::new(None)));

/// Récupère une URL d'invitation existante ou en crée une nouvelle pour un salon cible.
async fn get_or_create_invite(http: &Arc<Http>, target_guild_id: u64, target_channel_id: ChannelId) -> String {
    let mut invite_url = None;
    let mut server_to_update = None;
    
    if let Ok(Some(target_server)) = crate::database::server::get_server_by_id(target_guild_id).await {
        invite_url = target_server.universal_invite_url.clone();
        server_to_update = Some(target_server);
    }

    if let Some(url) = invite_url {
        return url;
    }

    let mut found_url = None;
    if let Ok(invites) = GuildId::new(target_guild_id).invites(http).await {
        if let Some(invite) = invites.iter().find(|i| i.max_age == 0 && i.max_uses == 0) {
            found_url = Some(invite.url());
        }
    }
    
    if let Some(url) = found_url {
        if let Some(mut s) = server_to_update {
            s.universal_invite_url = Some(url.clone());
            let _ = s.update().await;
        }
        return url;
    }

    if let Ok(invite) = target_channel_id.create_invite(http, serenity::all::CreateInvite::new().max_age(0).max_uses(0).unique(true)).await {
        let url = invite.url();
        if let Some(mut s) = server_to_update {
            s.universal_invite_url = Some(url.clone());
            let _ = s.update().await;
        }
        return url;
    }

    String::new()
}

/// Envoie une invitation de voyage par message privé à un utilisateur.
async fn send_travel_invitation(http: &Arc<Http>, user: &serenity::all::User, user_display_name: &str, universe_id: mongodb::bson::oid::ObjectId, url: &str, target_guild_id: u64) {
    if url.is_empty() { return; }

    // Vérifier si l'utilisateur est déjà sur le serveur cible
    if let Ok(_member) = http.get_member(GuildId::new(target_guild_id), user.id).await {
        println!("User {} is already in guild {}, skipping invitation.", user.id, target_guild_id);
        return;
    }

    let mut universe_name = String::new();
    if let Ok(Some(universe)) = crate::database::universe::get_universe_by_id(universe_id).await {
        universe_name = universe.name;
    }

    let mut args = FluentArgs::new();
    args.set("user", user_display_name);
    args.set("universe", universe_name.as_str());
    args.set("link", url.trim());

    let title = get_by_locale("fr", "travel__invitation", Some("title"), None);
    let description = get_by_locale("fr", "travel__invitation", Some("message"), Some(&args));

    let embed = CreateEmbed::new()
        .title(title)
        .description(description)
        .url(url.trim())
        .color(Color::from_rgb(0, 255, 255));

    let _ = user.direct_message(http, CreateMessage::new().allowed_mentions(crate::utility::people_only()).content(url).embed(embed)).await;
}

/// Travail du minuteur `MOVE_TIMER`, exécuté à l'échéance du premier groupe : confie les groupes
/// échus à une tâche par univers ([`advance_universe`]) et retourne le délai avant la prochaine
/// échéance. Un univers lent (gros groupes, Discord) ne retarde que ses propres
/// voyages (audit n°5, T1).
fn move_job() -> crate::utility::timer::Job {
    crate::utility::timer::job(process_due_move)
}

/// Délai (secondes) avant la fin de l'étape du premier groupe de la file, 0 s'il est échu.
/// `None` si la file est vide. Un groupe sans échéance est considéré comme échu.
pub fn first_move_delay(moves: &[TravelGroup], now: u64) -> Option<u64> {
    moves.first().map(|m| m.step_end_timestamp.unwrap_or(0).saturating_sub(now))
}

/// Univers dont une tâche fait avancer les groupes en ce moment.
static ADVANCING: Busy<ObjectId> = Busy::new();
/// Gardé en lecture par chaque tâche d'univers ; [`setup`] le prend en écriture avant de relire la
/// base : aucun groupe n'avance pendant ce temps.
static WORKERS: Lazy<tokio::sync::RwLock<()>> = Lazy::new(Default::default);
/// Suites Discord des arrivées (rôles, accès aux routes) : dans l'ordre, univers par univers.
static ARRIVALS: Locks<ObjectId> = Locks::new();
/// Un groupe à la fois change d'étape, de membres ou de voyage : la base et la file changent
/// ensemble (audit n°6, V1). Se prend avant [`MOVES`], jamais pendant un appel à Discord.
pub static GROUPS: Locks<ObjectId> = Locks::new();
/// Nouvel essai d'une étape après une écriture en conflit.
const CONFLICT_RETRY_SECS: u64 = 2;
/// Délai maximal des changements Discord d'un voyageur arrivé.
const DISCORD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// Échu à `now` ? Un groupe sans échéance est considéré comme échu.
fn is_due(m: &TravelGroup, now: u64) -> bool {
    m.step_end_timestamp.unwrap_or(0) <= now
}

/// Insère un groupe à sa place dans la file (triée par échéance), à la place de toute entrée
/// précédente du même groupe (audit n°5, N3).
fn insert_move(moves: &mut Vec<TravelGroup>, group: TravelGroup) -> usize {
    moves.retain(|m| m._id != group._id);
    let i = moves.partition_point(|a| a.step_end_timestamp.unwrap_or(0) < group.step_end_timestamp.unwrap_or(0));
    moves.insert(i, group);
    i
}

/// Lance une tâche pour chaque univers qui a des groupes échus, et retourne le délai avant la
/// prochaine échéance des autres.
async fn process_due_move() -> Option<u64> {
    let moves = MOVES.lock().await;
    let now = Utc::now().timestamp() as u64;
    for m in moves.iter().take_while(|m| is_due(m, now)) {
        if let Some(turn) = ADVANCING.take(m.universe_id) {
            tokio::spawn(advance_universe(m.universe_id, turn));
        }
    }
    // La file est triée : le premier groupe non échu est le prochain réveil. Les groupes échus
    // sont pris en charge par leur tâche, qui réveille le minuteur en finissant.
    moves.iter().find(|m| !is_due(m, now)).map(|m| m.step_end_timestamp.unwrap_or(0).saturating_sub(now))
}

/// Fait avancer, un par un, les groupes échus d'un univers.
async fn advance_universe(universe_id: ObjectId, turn: Taken<ObjectId>) {
    loop {
        let now = Utc::now().timestamp() as u64;
        let due = MOVES.lock().await.iter().find(|m| m.universe_id == universe_id && is_due(m, now)).cloned();
        let Some(due) = due else { break };
        advance_group(due).await;
    }
    // Univers rendu avant de regarder la file : un groupe échu entre-temps est repris au réveil.
    drop(turn);
    if let Some(delay) = first_move_delay(&MOVES.lock().await, Utc::now().timestamp() as u64) {
        MOVE_TIMER.schedule(delay, move_job());
    }
}

/// Place de `due` dans la file, s'il y est encore tel quel (ni arrêt, ni demi-tour, ni retrait).
fn position_of(moves: &[TravelGroup], due: &TravelGroup) -> Option<usize> {
    moves.iter().position(|m| m._id == due._id && m.step_end_timestamp == due.step_end_timestamp && m.is_end == due.is_end && m.members == due.members)
}

/// Fait passer un groupe échu à son étape suivante : il est remis dans la file, ou en sort s'il
/// est arrivé ou arrêté.
async fn advance_group(due: TravelGroup) {
    let _worker = WORKERS.read().await;
    let group_turn = GROUPS.lock(due._id).await;
    // Le groupe a pu changer pendant ce temps : il est repris tel qu'il est au tour suivant.
    if position_of(&MOVES.lock().await, &due).is_none() {
        return;
    }
    let stepped = next_step_logic(&due).await;
    let mut moves = MOVES.lock().await;
    // Retiré de la file pendant l'écriture (univers effacé, import) : il n'y revient pas.
    let queued = position_of(&moves, &due);
    if let Some(i) = queued {
        moves.remove(i);
    }
    match stepped {
        Ok(updated) => {
            let arrived_now = due.is_end && !updated.is_in_move;
            // Membres de la base : ceux qui ont rejoint ou quitté le groupe en route comptent.
            let trip = TravelGroup { members: updated.members.clone(), ..due };
            if updated.is_in_move && queued.is_some() {
                insert_move(&mut moves, updated);
            }
            drop(moves);
            drop(group_turn);
            if arrived_now {
                arrived(trip).await;
            }
        }
        Err(e) => {
            eprintln!("Error in next_step for group {}: {:?}", due._id, e);
            drop(moves);
            if queued.is_some() {
                requeue_after_error(due, &e).await;
            }
        }
    }
}

/// Remet en file, un peu plus tard, un groupe dont l'étape a échoué : une erreur passagère de la
/// base ne fait pas perdre un voyage (audit n°6, V3). La base fait foi : un groupe disparu ou
/// arrêté sort de la file.
async fn requeue_after_error(due: TravelGroup, error: &anyhow::Error) {
    let delay = if error.downcast_ref::<Superseded>().is_some() {
        0
    } else if error.downcast_ref::<mongodb::error::Error>().is_some() {
        CONFLICT_RETRY_SECS
    } else {
        crate::utility::timer::RETRY_SECS
    };
    let mut again = match crate::database::travel::get_group_by_id(due.universe_id, due._id).await {
        Ok(Some(g)) if g.is_in_move => g,
        Ok(_) => return,
        Err(_) => due,
    };
    let retry_at = Utc::now().timestamp() as u64 + delay;
    again.step_end_timestamp = Some(again.step_end_timestamp.unwrap_or(0).max(retry_at));
    insert_move(&mut *MOVES.lock().await, again);
}

/// Le groupe a disparu de la base, ou n'est plus en route sur cette route : l'étape calculée ne
/// vaut plus.
#[derive(Debug)]
struct Superseded;

impl std::fmt::Display for Superseded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("travel__group_changed")
    }
}

impl std::error::Error for Superseded {}

/// Recalcule l'étape d'un groupe en route depuis la base (membre arrivé ou parti, vitesse
/// changée) et le remet dans la file. À appeler en tenant son tour dans [`GROUPS`]. `None` : il
/// n'est pas en route. En cas d'erreur, il garde sa place dans la file, ou en reprend une.
pub async fn restep(universe_id: ObjectId, group_id: ObjectId) -> Result<Option<TravelGroup>, anyhow::Error> {
    let Some(group) = crate::database::travel::get_group_by_id(universe_id, group_id).await?.filter(|g| g.is_in_move) else { return Ok(None) };
    // Une arrivée déjà programmée n'est pas touchée : le groupe est au bout de la route.
    if group.is_end && group.step_start_timestamp.is_none() {
        add_move(group.clone()).await;
        return Ok(Some(group));
    }
    let now = Utc::now().timestamp() as u64;
    let mut frozen = group.clone();
    frozen.distance_traveled = calculate_distance_at(&group, now);
    frozen.step_start_timestamp = Some(now);
    frozen.step_end_timestamp = Some(now);
    frozen.modified_speed = 0.0;
    frozen.is_end = false;
    match next_step_logic(&frozen).await {
        Ok(next) => {
            add_move(next.clone()).await;
            Ok(Some(next))
        }
        Err(e) => {
            // Le groupe reprend son étape d'avant : il ne doit pas rester hors de la file.
            add_move(group).await;
            Err(e)
        }
    }
}

/// Suites d'une arrivée : journal, messages, rôles et accès. `trip` : le groupe avant d'arriver.
/// Tout ce qui parle à Discord part dans une tâche à part.
async fn arrived(trip: TravelGroup) {
    // Journal : arrivée du groupe (le chef en acteur, les membres en détail).
    if let (Some(&leader), Some(dest)) = (trip.members.first(), trip.destination_id) {
        crate::audit::Audit::new(trip.universe_id, "travel.arrive")
            .by(leader)
            .at_place(dest)
            .detail("members", trip.members.iter().map(|m| m.to_string()).collect::<Vec<_>>())
            .detail("from", trip.source_id.map(|s| s.to_string()).unwrap_or_default())
            .detail("road_id", trip.road_id.map(|r| r.to_string()).unwrap_or_default())
            .record();
    }
    println!("[{}] Trip for group {} finished. Destination role: {:?}, road: {:?}", Local::now().format("%H:%M:%S"), trip._id, trip.destination_role_id, trip.road_id);
    let Some(http) = HTTP_CLIENT.lock().await.clone() else {
        eprintln!("HTTP client not initialized in the travel timer, cannot update roles");
        return;
    };
    tokio::spawn(announce_arrival(http.clone(), trip.clone()));
    tokio::spawn(async move {
        let _turn = ARRIVALS.lock(trip.universe_id).await;
        for &user_id in &trip.members {
            if tokio::time::timeout(DISCORD_TIMEOUT, arrival_access(&http, &trip, user_id)).await.is_err() {
                tracing::warn!(universe = %trip.universe_id, user = user_id, "travel : Discord trop lent, rôles d'arrivée non appliqués");
            }
        }
    });
}

/// Accès d'un voyageur arrivé : la route se ferme, le lieu s'ouvre.
async fn arrival_access(http: &Arc<Http>, trip: &TravelGroup, user_id: u64) {
    // Le joueur a pu repartir pendant l'attente de Discord : ses accès suivent où il est.
    let now_at = crate::database::travel::get_group_of_user(trip.universe_id, user_id).await.ok().flatten();
    let is_at = |kind: SpaceType, id: Option<u64>| now_at.as_ref().is_some_and(|g| g.actual_space_type == kind && Some(g.actual_space_id) == id);
    if let Some(road_id) = trip.road_id.filter(|r| !is_at(SpaceType::Road, Some(*r))) {
        revoke_road_access(http, road_id, user_id).await;
    }
    // Un banni n'est pas emmené : pas d'accès au lieu d'arrivée (C2).
    let welcome = now_at.is_none() || is_at(SpaceType::Place, trip.destination_id);
    if welcome && crate::characters::ban::active(trip.universe_id, user_id).is_none() {
        // La destination finale est sur le serveur spécifié dans le groupe (plus fiable que de recalculer)
        manage_roles(http.clone(), trip.destination_server_id.unwrap_or(trip.server_id), user_id, trip.destination_role_id, None).await;
    }
}

/// Messages de fin de voyage : salon de la route, puis lieu d'arrivée.
async fn announce_arrival(http: Arc<Http>, trip: TravelGroup) {
    let (guild_id, universe_id) = (trip.server_id, trip.universe_id);
    let place_name = |id: Option<u64>| async move {
        match id {
            Some(id) => crate::database::places::get_place_by_category_id(universe_id, id).await.ok().flatten().map(|p| p.name).unwrap_or_default(),
            None => String::new(),
        }
    };
    for &user_id in &trip.members {
        let Ok(user) = http.get_user(UserId::new(user_id)).await else { continue };
        let user_display_name = if let Ok(Some(char)) = get_character_by_user_id(universe_id, user_id).await {
            char.name
        } else {
            let member_nick = http.get_member(GuildId::new(guild_id), UserId::new(user_id)).await.ok().and_then(|m| m.nick.clone());
            member_nick.unwrap_or(user.name.clone())
        };

        // Message dans le salon de la route
        if let Some(rid) = trip.road_id {
            let destination_name = place_name(trip.destination_id).await;
            let msg = tr_locale!("fr", "travel__reached_destination", user: user_display_name.as_str(), destination: destination_name.as_str());
            let _ = ChannelId::new(rid).send_message(&http, CreateMessage::new().allowed_mentions(crate::utility::people_only()).content(msg)).await;
        }

        // Message dans le salon de destination
        let Some(did) = trip.destination_id else { continue };
        let source_name = place_name(trip.source_id).await;
        let target_guild_id = trip.destination_server_id.unwrap_or(guild_id);
        if let Ok(mut channels) = http.get_channels(GuildId::new(target_guild_id)).await {
            // On trie les salons par position pour être sûr de prendre le "premier"
            channels.sort_by_key(|c| c.position);
            // On cherche un salon dans la catégorie de destination, sinon n'importe quel salon textuel
            let readable = |c: &&serenity::all::GuildChannel| c.is_text_based() && c.kind != serenity::all::ChannelType::Voice && c.kind != serenity::all::ChannelType::Stage;
            let target_channel = channels.iter().find(|c| c.parent_id == Some(ChannelId::new(did)) && readable(c)).or_else(|| channels.iter().find(readable));
            if let Some(target_channel) = target_channel {
                let msg = tr_locale!("fr", "travel__arrived_at_destination", user: user_display_name.as_str(), source: source_name.as_str());
                let _ = target_channel.id.send_message(&http, CreateMessage::new().allowed_mentions(crate::utility::people_only()).content(msg)).await;
            }
        }
    }
}

/// Le groupe `m` est-il celui de `user_id` dans `universe_id` ? Un joueur a un groupe par univers :
/// la file des voyages, commune à tous les univers, se cherche toujours avec l'univers.
fn is_group_of(m: &TravelGroup, universe_id: ObjectId, user_id: u64) -> bool {
    m.universe_id == universe_id && m.members.contains(&user_id)
}

/// Retire de la file tous les voyages d'un univers, avant son effacement : une arrivée ne réécrit
/// pas un groupe effacé (audit n°5, N8).
pub async fn forget_universe(universe_id: ObjectId) {
    MOVES.lock().await.retain(|m| m.universe_id != universe_id);
}

/// Retire un groupe de la file.
pub async fn forget_group(group_id: ObjectId) {
    MOVES.lock().await.retain(|m| m._id != group_id);
}

/// Retire un utilisateur (et son groupe) de la liste des déplacements actifs.
pub async fn remove_move(universe_id: ObjectId, user_id: u64){
    let mut moves = MOVES.lock().await;
    let task_index = moves.iter().position(|a| is_group_of(a, universe_id, user_id));

    if let Some(player_move_index) = task_index {
        let p_move_id = moves[player_move_index]._id;
        moves.remove(player_move_index);

        let current = Local::now();
        let date = format!("{:02}:{:02}:{:02}", current.hour(), current.minute(), current.second());
        println!("[{date}] Move for group {p_move_id} successfully removed");

        // Rien à faire sur le minuteur : s'il se réveille pour ce groupe, il ne trouve rien
        // d'échu et se reprogramme sur le nouveau premier groupe.
    } else {
        println!("task not found for user {user_id}");
    }
}

/// Ajoute un nouveau groupe de voyage à la file d'attente globale et avance le réveil si nécessaire.
///
/// **Actions :**
/// 1. Verrouille la file `MOVES`.
/// 2. Retire l'entrée précédente du même groupe, s'il y en a une.
/// 3. Insère le groupe à sa place chronologique.
/// 4. Si l'élément devient le plus proche, avance le réveil de `MOVE_TIMER` (un réveil plus
///    proche déjà prévu n'est jamais repoussé).
pub async fn add_move(player_move: TravelGroup){
    let mut moves = MOVES.lock().await;
    let i = insert_move(&mut moves, player_move.clone());

    let current = Local::now();
    let date = format!("{:02}:{:02}:{:02}", current.hour(), current.minute(), current.second());
    println!("[{date}] Move for group {} successfully added at index {i}", player_move._id);

    // N'avance le réveil que si ce groupe devient le plus proche.
    if let Some(delay) = first_move_delay(&moves, Utc::now().timestamp() as u64) {
        MOVE_TIMER.schedule(delay, move_job());
    }
}


/// Calcule l'état suivant d'un groupe de voyage après une étape de mouvement.
/// 
/// **Logique de calcul :**
/// - Calcule la distance parcourue depuis la dernière étape : `(temps_écoulé * vitesse_précédente)`.
/// - Met à jour `distance_traveled`.
/// - Résout la vitesse actuelle du groupe (la plus petite vitesse parmi tous les membres).
/// - Calcule le "temps de segment" jusqu'au prochain changement de vitesse prévu
///   (ex: fin d'un bonus/malus de vitesse sur un des membres).
/// - Détermine si la distance restante jusqu'à la destination sera parcourue avant la fin de ce segment.
/// - Si oui, marque le voyage comme `is_end` et calcule le timestamp d'arrivée.
/// - Si non, définit le prochain `step_end_timestamp` à la fin du segment actuel.
///
/// Cette segmentation permet de gérer dynamiquement les changements de vitesse en cours de route.
pub async fn next_step_logic(actual_move: &TravelGroup) -> Result<TravelGroup, anyhow::Error> {
    // Une seule écriture, sur un seul document, et sans les membres : pas de transaction.
    async {
        let mut new_move = actual_move.clone();

        // Si le move est déjà marqué comme terminé, on applique la logique d'arrivée
        if actual_move.is_end {
            println!("[Arrival DB Update] Members: {:?}, DestRole: {:?}, road: {:?}", new_move.members, new_move.destination_role_id, new_move.road_id);
            apply_arrival(&mut new_move);

            // Sauvegarde en base de données pour la persistance de l'arrivée
            let mut new_move = saved(&new_move).await?;

            // Nettoyage des informations de trajet APRES l'upsert pour que le minuteur puisse encore les lire
            // mais l'objet retourné sera propre pour les prochaines étapes si besoin.
            clear_route(&mut new_move);

            return Ok(new_move);
        }

        // Membres d'après la base : la copie en mémoire peut dater d'avant une arrivée ou un départ.
        let Some(stored) = crate::database::travel::get_group_by_id(new_move.universe_id, new_move._id).await? else { return Err(Superseded.into()) };
        new_move.members = stored.members;

        // Récupère le stat speed
        let stat_opt = get_stat_by_name(actual_move.universe_id, SPEED_STAT).await?;
        let stat = stat_opt.ok_or_else(|| anyhow::anyhow!("Speed stat not found"))?;

        // Récupère timestamps du step précédent (sécurisé)
        let end_timestamp = new_move.step_end_timestamp.ok_or_else(|| anyhow::anyhow!("step_end_timestamp missing"))?;
        let start_timestamp = new_move.step_start_timestamp.ok_or_else(|| anyhow::anyhow!("step_start_timestamp missing"))?;

        // vitesse utilisée pour le pas précédent (km/h)
        let prev_speed_kmh = new_move.modified_speed;
        if prev_speed_kmh < 0.0 {
            bail!("previous modified speed is negative");
        }

        // travel_time en secondes (peut être 0)
        let traveled_distance_km = step_distance_km(start_timestamp, end_timestamp, prev_speed_kmh);
        new_move.distance_traveled += traveled_distance_km;


        // résolution du stat pour obtenir la vitesse actuelle et le modifier le plus court
        let mut final_speed_kmh = f64::MAX;
        let mut shortest_modifier_end_ts: Option<u64> = None;

        for &member_id in &new_move.members {
            let (stat_speed_bson, mod_opt) =
                stat.clone().resolve(actual_move.actual_space_id, member_id).await
                    .map_err(|e| anyhow::anyhow!("stat.resolve error for member {}: {:?}", member_id, e))?;

            let speed = stat_speed_bson.as_f64();
            if speed < final_speed_kmh {
                final_speed_kmh = speed;
            }

            // On cherche le modifier qui se termine le plus tôt parmi tous les membres
            shortest_modifier_end_ts = earliest_timestamp(shortest_modifier_end_ts, mod_opt.and_then(|m| m.end_timestamp));
        }

        if final_speed_kmh == f64::MAX {
            bail!("No members in travel group or speed could not be determined");
        }

        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();

        // récupère road
        let road_opt = get_road_by_channel_id(actual_move.universe_id, actual_move.road_id.ok_or_else(|| anyhow::anyhow!("road_id missing"))?).await?;
        let road = road_opt.ok_or_else(|| anyhow::anyhow!("road not found"))?;

        // Calcul pur du prochain segment (voir `plan_step`)
        let plan = plan_step(road.distance as f64, new_move.distance_traveled, final_speed_kmh, shortest_modifier_end_ts, now)?;

        let (time_to_wait_secs, is_end) = match plan {
            // si on est déjà arrivé
            StepPlan::Arrived => {
                new_move.is_end = true;
                new_move.step_start_timestamp = None;
                new_move.step_end_timestamp = None;
                return Ok(new_move);
            }
            StepPlan::Step { remaining_distance_km, full_time_needed_secs, time_to_wait_secs, is_end } => {
                println!("[Travel Debug] Group: {}, Speed: {:.2} km/h, Remaining Time: {}s (Dist: {:.2}km)",
                         new_move._id, final_speed_kmh, full_time_needed_secs, remaining_distance_km);
                (time_to_wait_secs, is_end)
            }
        };

        // met à jour timestamps et speed
        new_move.is_end = is_end;
        new_move.step_start_timestamp = Some(now);
        new_move.step_end_timestamp = Some(now.saturating_add(time_to_wait_secs));
        new_move.modified_speed = final_speed_kmh;

        saved(&new_move).await
    }.await
}

/// Enregistre une étape ; rend le groupe tel qu'il est en base, membres compris.
async fn saved(group: &TravelGroup) -> Result<TravelGroup, anyhow::Error> {
    group.save_step().await?.ok_or_else(|| Superseded.into())
}

/// Initialise le système de voyage au démarrage du bot.
/// 
/// Recharge tous les voyages actifs depuis la base de données et relance les processus.
///
/// Appelé au premier `ready` Discord. L'ancien minuteur est arrêté, l'écriture en cours se termine
/// d'abord, et la file est remplacée par la base. Faux si un univers n'a pas pu être lu : sa file en
/// mémoire est gardée, et l'appelant recommence.
pub async fn setup() -> bool {
    MOVE_TIMER.stop();
    let _exclusive = MOVE_TIMER.exclusive().await;
    let _workers = WORKERS.write().await;
    // Gardé jusqu'au remplacement de la file : un départ pendant la relecture n'est pas perdu.
    let mut moves = MOVES.lock().await;

    let universes = match crate::database::universe::Universe::get_all_universes().await {
        Ok(u) => u,
        Err(e) => {
            eprintln!("Failed to get universes for travel setup: {:?}", e);
            MOVE_TIMER.restart(first_move_delay(&moves, Utc::now().timestamp() as u64), move_job());
            return false;
        }
    };

    let mut all_moves = Vec::new();
    let mut complete = true;
    for universe in universes {
        match crate::database::travel::TravelGroup::get_active_moves(universe.universe_id).await {
            Ok(moves) => all_moves.extend(moves),
            Err(e) => {
                complete = false;
                eprintln!("Failed to get active moves for universe {}: {:?}", universe.universe_id, e);
                all_moves.extend(moves.iter().filter(|m| m.universe_id == universe.universe_id).cloned());
            }
        }
    }

    // Tri par step_end_timestamp croissant. Les groupes en retard (bot arrêté) sont échus : le
    // minuteur les fait avancer tout de suite, univers par univers, comme les autres.
    all_moves.sort_by_key(|m| m.step_end_timestamp.unwrap_or(0));
    *moves = all_moves;

    let delay = first_move_delay(&moves, Utc::now().timestamp() as u64);
    MOVE_TIMER.restart(delay, move_job());
    println!("Travel system initialized: {} active moves, next in {:?}s", moves.len(), delay);
    complete
}

/// Ajoute ou retire un rôle Discord à un utilisateur. Un joueur banni de l'univers ne reçoit aucun
/// rôle, d'où que vienne la demande (audit n°5, D7).
pub async fn manage_roles(http: Arc<Http>, guild_id: u64, user_id: u64, role_to_add: Option<u64>, role_to_remove: Option<u64>) {
    let role_to_add = match role_to_add {
        Some(_) if crate::characters::ban::banned_in_guild(guild_id, user_id).await => None,
        role => role,
    };
    if role_to_add.is_none() && role_to_remove.is_none() {
        return;
    }
    let guild_id_obj = GuildId::new(guild_id);
    let user_id_obj = UserId::new(user_id);
    let current = Local::now();
    let date = format!("{:02}:{:02}:{:02}", current.hour(), current.minute(), current.second());

    // Vérifier si l'utilisateur est présent sur le serveur
    let member = match http.get_member(guild_id_obj, user_id_obj).await {
        Ok(m) => m,
        Err(_) => {
            println!("[{date}] User {} not found on guild {}, skipping role updates.", user_id, guild_id);
            return;
        }
    };

    // Récupérer les rôles du serveur pour vérifier l'existence
    let guild_roles = match http.get_guild_roles(guild_id_obj).await {
        Ok(roles) => roles,
        Err(_) => {
            eprintln!("[{date}] Failed to fetch roles for guild {}, skipping role updates.", guild_id);
            return;
        }
    };

    if let Some(role_id) = role_to_remove {
        if guild_roles.iter().any(|r| r.id.get() == role_id) {
            if member.roles.iter().any(|r| r.get() == role_id) {
                println!("[{date}] Removing role {} from user {} on guild {}", role_id, user_id, guild_id);
                if let Err(e) = http.remove_member_role(guild_id_obj, user_id_obj, RoleId::new(role_id), None).await {
                    eprintln!("[{date}] Failed to remove role {} from member {} on guild {}: {:?}", role_id, user_id, guild_id, e);
                }
            }
        } else {
            println!("[{date}] Role {} does not exist on guild {}, skipping removal.", role_id, guild_id);
        }
    }

    if let Some(role_id) = role_to_add {
        if guild_roles.iter().any(|r| r.id.get() == role_id) {
            if !member.roles.iter().any(|r| r.get() == role_id) {
                println!("[{date}] Adding role {} to user {} on guild {}", role_id, user_id, guild_id);
                if let Err(e) = http.add_member_role(guild_id_obj, user_id_obj, RoleId::new(role_id), None).await {
                    eprintln!("[{date}] Failed to add role {} to member {} on guild {}: {:?}", role_id, user_id, guild_id, e);
                }
            }
        } else {
            println!("[{date}] Role {} does not exist on guild {}, skipping addition.", role_id, guild_id);
        }
    }
}

/// Permissions données à un voyageur sur le salon de la route qu'il emprunte.
pub fn road_access_permissions() -> Permissions {
    Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES | Permissions::READ_MESSAGE_HISTORY
}

/// Permission individuelle d'un voyageur sur le salon d'une route (remplace l'ancien rôle de
/// route, décision Q1).
pub fn road_access_overwrite(user_id: u64) -> PermissionOverwrite {
    PermissionOverwrite {
        allow: road_access_permissions(),
        deny: Permissions::empty(),
        kind: PermissionOverwriteType::Member(UserId::new(user_id)),
    }
}

/// Donne au joueur l'accès au salon de la route. Idempotent. Un joueur absent du serveur de la
/// route est ignoré (Discord répond 10009) : l'accès lui est donné quand il rejoint ce serveur
/// (`guild_member_addition`). Un joueur banni de l'univers ne le reçoit pas.
pub async fn grant_road_access(http: &Http, road_channel_id: u64, user_id: u64) {
    for universe_id in crate::characters::ban::banned_universes(user_id) {
        if !matches!(get_road_by_channel_id(universe_id, road_channel_id).await, Ok(None)) {
            return;
        }
    }
    if let Err(e) = ChannelId::new(road_channel_id).create_permission(http, road_access_overwrite(user_id)).await {
        println!("Road access not granted to {user_id} on road {road_channel_id} (not a member of its server?): {e:?}");
    }
}

/// Retire au joueur l'accès au salon de la route. Idempotent : retirer une permission absente
/// réussit (vérifié contre l'API REST).
pub async fn revoke_road_access(http: &Http, road_channel_id: u64, user_id: u64) {
    if let Err(e) = ChannelId::new(road_channel_id)
        .delete_permission(http, PermissionOverwriteType::Member(UserId::new(user_id)))
        .await
    {
        eprintln!("Failed to revoke road access of {user_id} on road {road_channel_id}: {e:?}");
    }
}

/// Enregistre un nouveau voyage pour un groupe de joueurs et initialise le mouvement.
/// 
/// **Étapes clés :**
/// 1. **Validation :** Le groupe compte toujours les membres contrôlés, et aucun n'est occupé.
/// 2. **Initialisation :** Définit les flags `is_in_move`, `is_end`, et les timestamps de départ.
/// 3. **Gestion des Rôles :** Retire le rôle du lieu de départ pour tous les membres.
/// 4. **Multi-serveur :** Si la route se trouve sur un autre serveur Discord :
///    - Identifie le salon cible.
///    - Crée ou récupère une invitation permanente.
///    - Envoie l'invitation en DM à chaque membre du groupe.
/// 5. **Mise en file :** Appelle `add_move` pour insérer le voyage dans le moteur asynchrone.
///
/// Tout se passe dans une tâche à part : une requête coupée (connexion fermée) n'arrête pas un
/// départ à mi-chemin (audit n°6, V5). Le groupe est dans la file avant tout appel à Discord.
///
/// `actor` : qui fait partir le groupe ; l'appelant tient son verrou d'occupation. Les membres de
/// `player_move` sont ceux dont le départ a été contrôlé : si le groupe a changé depuis, il ne part
/// pas (audit n°7, V1).
pub async fn add_travel(http: Arc<Http>, guild_id: u64, actor: u64, player_move: TravelGroup) -> Result<(), anyhow::Error> {
    tokio::spawn(depart(http, guild_id, actor, player_move)).await?
}

async fn depart(http: Arc<Http>, guild_id: u64, actor: u64, mut player_move: TravelGroup) -> Result<(), anyhow::Error> {
    let is_starting_from_place = player_move.distance_traveled == 0.0 && player_move.source_id.is_some() && {
        // Position en base : l'appelant a déjà placé sa copie sur la route.
        let now_at = crate::database::travel::get_group_by_id(player_move.universe_id, player_move._id).await?;
        now_at.is_some_and(|g| g.actual_space_type == SpaceType::Place)
    };
    let key = |e: crate::discord::poise_structs::Error| anyhow::anyhow!(e.to_string());
    let companions = crate::occupation::lock_companions(player_move.universe_id, actor, &player_move.members).await.map_err(key)?;
    let turn = GROUPS.lock(player_move._id).await;
    let stored = crate::database::travel::get_group_by_id(player_move.universe_id, player_move._id).await?;
    if stored.is_none_or(|g| g.members != player_move.members) {
        return Err(anyhow::anyhow!("travel__group_changed"));
    }
    crate::occupation::ensure_group_can_travel(player_move.universe_id, actor, &player_move.members).await.map_err(key)?;

    // Étape de départ, finie à 'now' : la vraie vitesse est calculée juste après.
    let now = Utc::now().timestamp() as u64;
    player_move.is_in_move = true;
    player_move.is_end = false;
    player_move.step_start_timestamp = Some(now);
    player_move.step_end_timestamp = Some(now);
    player_move.modified_speed = 0.0;

    // Déterminer le serveur cible au cas où la route commence sur un autre serveur
    player_move.server_id = guild_id;
    if let Some(road_id) = player_move.road_id {
        if let Ok(Some(road)) = get_road_by_channel_id(player_move.universe_id, road_id).await {
            player_move.server_id = road.server_id;
        }
    }
    if player_move.road_server_id.is_none() {
        player_move.road_server_id = Some(player_move.server_id);
    }
    // Parti, arrivé ou déplacé entre-temps : rien n'est écrit.
    let player_move = player_move.save_departure().await?.ok_or(Superseded)?;
    // Première étape réelle (vitesse des membres), puis la file. Si elle échoue, le voyage est
    // commencé quand même : l'étape est retentée, comme les suivantes.
    let first_step = match restep(player_move.universe_id, player_move._id).await {
        Ok(Some(g)) => g,
        Ok(None) => return Err(Superseded.into()),
        Err(e) => {
            tracing::warn!(group = %player_move._id, error = %e, "travel : première étape retentée");
            player_move.clone()
        }
    };
    drop(turn);
    drop(companions);
    departure_on_discord(http, guild_id, player_move, first_step, is_starting_from_place).await;
    Ok(())
}

/// Rôles, invitations, accès à la route et annonces d'un groupe qui part (ou qu'un joueur vient de
/// rejoindre en route).
async fn departure_on_discord(http: Arc<Http>, guild_id: u64, player_move: TravelGroup, first_step: TravelGroup, is_starting_from_place: bool) {
    let start_guild_id = player_move.server_id;

    // Gestion des rôles au début du voyage pour tous les membres
    for &user_id in &player_move.members {
        if let Some(source_server) = player_move.source_server_id {
            manage_roles(http.clone(), source_server, user_id, None, player_move.source_role_id).await;
        } else {
            manage_roles(http.clone(), guild_id, user_id, None, player_move.source_role_id).await;
        }
    }
    
    // Si la route est sur un serveur distant, envoyer une invitation à tous les membres
    if start_guild_id != guild_id {
        let http_arc = http.clone();
        let members = player_move.members.clone();
        let road_id = player_move.road_id;
        let universe_id = player_move.universe_id;
        
        println!("[Invitation Debug] Road server {} is different from current server {}. Attempting to send road invitations.", start_guild_id, guild_id);
        
        tokio::spawn(async move {
            if let Some(rid) = road_id {
                for &user_id in &members {
                    if let Ok(user) = http_arc.get_user(UserId::new(user_id)).await {
                        if let Ok(channels) = http_arc.get_channels(GuildId::new(start_guild_id)).await {
                            // On cherche le salon de la route directement par son ID
                            let target_channel = channels.iter().find(|c| c.id.get() == rid)
                                .or_else(|| {
                                    // Fallback: premier salon textuel
                                    let mut sorted_channels: Vec<serenity::all::GuildChannel> = channels.clone();
                                    sorted_channels.sort_by_key(|c| c.position);
                                    None
                                });

                            // Si on n'a pas trouvé par ID, on cherche dans la liste originale pour le fallback
                            let target_channel = if target_channel.is_none() {
                                let mut sorted_channels = channels.clone();
                                sorted_channels.sort_by_key(|c| c.position);
                                sorted_channels.into_iter().find(|c| c.is_text_based() && c.kind != serenity::all::ChannelType::Voice && c.kind != serenity::all::ChannelType::Stage)
                            } else {
                                target_channel.cloned()
                            };

                            if let Some(target_channel) = target_channel {
                                 println!("[Invitation Debug] Found channel {} on road server {}. Creating invite.", target_channel.id, start_guild_id);
                                 let url = get_or_create_invite(&http_arc, start_guild_id, target_channel.id).await;
                                 
                                 let character_name = if let Ok(Some(char)) = get_character_by_user_id(universe_id, user_id).await {
                                     char.name
                                 } else {
                                     let member_nick = http_arc.get_member(GuildId::new(guild_id), UserId::new(user_id)).await.ok().and_then(|m| m.nick.clone());
                                     member_nick.unwrap_or(user.name.clone())
                                 };
                                 let user_display_name = character_name;
                                 
                                 send_travel_invitation(&http_arc, &user, &user_display_name, universe_id, &url, start_guild_id).await;
                            } else {
                                 println!("[Invitation Debug] No suitable channel found on road server {} for road invitation.", start_guild_id);
                            }
                        } else {
                            println!("[Invitation Debug] Failed to fetch channels for road server {}.", start_guild_id);
                        }
                    }
                }
            }
        });
    }

    // Si la destination est sur un serveur distant, envoyer une invitation également dès le début à tous les membres
    if let Some(dest_guild_id) = player_move.destination_server_id {
        if dest_guild_id != guild_id && Some(dest_guild_id) != player_move.road_server_id {
            let http_arc = http.clone();
            let members = player_move.members.clone();
            let dest_id = player_move.destination_id;
            let universe_id = player_move.universe_id;
            
            println!("[Invitation Debug] Destination server {} is different from current server {} and road server. Attempting to send destination invitations.", dest_guild_id, guild_id);
            
            tokio::spawn(async move {
                for &user_id in &members {
                    if let Ok(user) = http_arc.get_user(UserId::new(user_id)).await {
                        if let Ok(channels) = http_arc.get_channels(GuildId::new(dest_guild_id)).await {
                             // On cherche un salon dans la catégorie de destination, sinon n'importe quel salon textuel
                             let target_channel = if let Some(did) = dest_id {
                                 channels.iter().find(|c| c.parent_id == Some(ChannelId::new(did)) && (c.is_text_based() && c.kind != serenity::all::ChannelType::Voice && c.kind != serenity::all::ChannelType::Stage))
                                     .or_else(|| {
                                         let mut sorted_channels: Vec<serenity::all::GuildChannel> = channels.clone();
                                         sorted_channels.sort_by_key(|c| c.position);
                                         None
                                     })
                             } else {
                                 None
                             };

                             // Si on n'a pas trouvé par ID, on cherche dans la liste originale pour le fallback
                             let target_channel = if target_channel.is_none() {
                                 let mut sorted_channels = channels.clone();
                                 sorted_channels.sort_by_key(|c| c.position);
                                 sorted_channels.into_iter().find(|c| c.is_text_based() && c.kind != serenity::all::ChannelType::Voice && c.kind != serenity::all::ChannelType::Stage)
                             } else {
                                 target_channel.cloned()
                             };

                             if let Some(target_channel) = target_channel {
                                 println!("[Invitation Debug] Found channel {} on destination server {}. Creating invite.", target_channel.id, dest_guild_id);
                                 let url = get_or_create_invite(&http_arc, dest_guild_id, target_channel.id).await;
                                 
                                 let character_name = if let Ok(Some(char)) = get_character_by_user_id(universe_id, user_id).await {
                                     char.name
                                 } else {
                                     let member_nick = http_arc.get_member(GuildId::new(guild_id), UserId::new(user_id)).await.ok().and_then(|m| m.nick.clone());
                                     member_nick.unwrap_or(user.name.clone())
                                 };
                                 let user_display_name = character_name;
                                 
                                 send_travel_invitation(&http_arc, &user, &user_display_name, universe_id, &url, dest_guild_id).await;
                             }
                        }
                    }
                }
            });
        }
    }

    if let Some(road_id) = player_move.road_id {
        for user_id in crate::characters::ban::not_banned(player_move.universe_id, &player_move.members) {
            grant_road_access(&http, road_id, user_id).await;
            // Trajet instantané : déjà arrivé ailleurs, l'accès est repris.
            let still_there = crate::database::travel::get_group_of_user(player_move.universe_id, user_id).await;
            if still_there.is_ok_and(|g| g.is_some_and(|g| (g.actual_space_type != SpaceType::Road) || g.actual_space_id != road_id)) {
                revoke_road_access(&http, road_id, user_id).await;
            }
        }
    }

        // Envoi du message de début de voyage ou reprise de route
        if let Some(_road_id) = first_step.road_id {
            let is_starting_from_road = player_move.actual_space_type == crate::database::travel::SpaceType::Road;

            if is_starting_from_place || is_starting_from_road {
                let http_clone = http.clone();
                let universe_id = first_step.universe_id;
                let dest_id = first_step.destination_id;
                let first_step_members = first_step.members.clone();
                let first_step_road_id = first_step.road_id;
                let first_step_source_id = first_step.source_id;
                let first_step_source_server_id = first_step.source_server_id;

                tokio::spawn(async move {
                    for &user_id in &first_step_members {
                        if let Ok(user) = http_clone.get_user(UserId::new(user_id)).await {
                            let character_name = if let Ok(Some(char)) = get_character_by_user_id(universe_id, user_id).await {
                                char.name
                            } else {
                                let member_nick = http_clone.get_member(GuildId::new(guild_id), UserId::new(user_id)).await.ok().and_then(|m| m.nick.clone());
                                member_nick.unwrap_or(user.name.clone())
                            };
                            let user_display_name = character_name;

                            let mut destination_name = String::new();
                            let mut is_secret = false;
                            if let Some(rid) = first_step_road_id {
                                if let Ok(Some(road)) = crate::database::road::get_road_by_channel_id(universe_id, rid).await {
                                    is_secret = road.secret;
                                }
                            }

                            if let Some(did) = dest_id {
                                if let Ok(Some(place)) = crate::database::places::get_place_by_category_id(universe_id, did).await {
                                    destination_name = place.name;
                                }
                            }
                            
                            let msg_key = if is_starting_from_place { "travel__moving_to_place" } else { "travel__rejoining_route" };
                            let msg = tr_locale!("fr", msg_key, user: user_display_name.as_str(), destination: destination_name.as_str());

                            if let Some(rid) = first_step_road_id {
                                let _ = ChannelId::new(rid).send_message(&http_clone, CreateMessage::new().allowed_mentions(crate::utility::people_only()).content(msg.clone())).await;
                            }

                            // Envoi du message dans le lieu de départ seulement si on commence depuis un lieu
                            if is_starting_from_place {
                                if let Some(source_id) = first_step_source_id {
                                    let source_guild_id = first_step_source_server_id.unwrap_or(guild_id);
                                    if let Ok(mut channels) = http_clone.get_channels(GuildId::new(source_guild_id)).await {
                                        channels.sort_by_key(|c| c.position);
                                        let target_channel = channels.iter().find(|c| c.parent_id == Some(ChannelId::new(source_id)) && (c.is_text_based() && c.kind != serenity::all::ChannelType::Voice && c.kind != serenity::all::ChannelType::Stage))
                                            .or_else(|| channels.iter().find(|c| c.is_text_based() && c.kind != serenity::all::ChannelType::Voice && c.kind != serenity::all::ChannelType::Stage));

                                        if let Some(target_channel) = target_channel {
                                            let departure_msg = if is_secret {
                                                tr_locale!("fr", "travel__taking_unknown_road", user: user_display_name.as_str())
                                            } else {
                                                tr_locale!("fr", "travel__moving_to_place_from_start", user: user_display_name.as_str(), destination: destination_name.as_str())
                                            };
                                            let _ = target_channel.id.send_message(&http_clone, CreateMessage::new().allowed_mentions(crate::utility::people_only()).content(departure_msg)).await;
                                        }
                                    }
                                }
                            }
                        }
                    }
                });
            }
        }

}

/// Un groupe en route vient d'accueillir des joueurs : vitesse recalculée avec eux, puis rôles,
/// accès et annonces. À appeler sans tenir son tour dans [`GROUPS`].
pub async fn welcome_on_the_road(http: Arc<Http>, guild_id: u64, group: TravelGroup) {
    departure_on_discord(http, guild_id, group.clone(), group, false).await;
}

/// Retire un voyage de la file active pour un utilisateur donné.
#[allow(dead_code)]
pub async fn remove_travel(universe_id: ObjectId, user_id: u64) {
    remove_move(universe_id, user_id).await;
}

/// Calcule le seuil de proximité autorisé pour rejoindre ou estimer, basé sur le modificateur de temps.
pub fn get_travel_threshold(modifier: u64) -> f64 {
    100.0 + (modifier as f64 / 10.0)
}

/// Calcule la distance parcourue réelle (en km) d'un groupe à l'instant T.
pub fn calculate_current_distance(player_move: &TravelGroup) -> f64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    calculate_distance_at(player_move, now)
}

/// Version pure de [`calculate_current_distance`] : distance parcourue (en km) à l'instant `now`
/// (timestamp UNIX en secondes).
///
/// La distance de l'étape en cours est plafonnée à la fin de l'étape : un groupe ne peut pas
/// avoir avancé plus que ce que le segment actuel lui permettait.
pub fn calculate_distance_at(player_move: &TravelGroup, now: u64) -> f64 {
    let start_ts = player_move.step_start_timestamp.unwrap_or(now);
    let end_ts = player_move.step_end_timestamp.unwrap_or(now);

    // Si on est déjà après la fin du step, on est censé avoir parcouru toute la distance du step
    let effective_now = now.min(end_ts);
    let elapsed_secs = (effective_now.saturating_sub(start_ts)) as f64;
    let speed_kmh = player_move.modified_speed;

    let step_distance = (elapsed_secs / 3600.0) * speed_kmh;
    player_move.distance_traveled + step_distance
}

/// Distance (en km) parcourue pendant une étape allant de `start_ts` à `end_ts` (secondes UNIX)
/// à la vitesse `speed_kmh`. Une étape dont la fin précède le début ne fait jamais reculer le groupe.
pub fn step_distance_km(start_ts: u64, end_ts: u64, speed_kmh: f64) -> f64 {
    let travel_time_secs = (end_ts as i128 - start_ts as i128) as f64;
    ((travel_time_secs / 3600.0) * speed_kmh).max(0.0)
}

/// Retourne le plus petit des deux timestamps présents (`None` si aucun n'est défini).
///
/// Sert à retenir le modificateur de vitesse qui expire le plus tôt parmi les membres d'un groupe.
pub fn earliest_timestamp(current: Option<u64>, candidate: Option<u64>) -> Option<u64> {
    match (current, candidate) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, None) => a,
        (None, b) => b,
    }
}

/// Un trajet (ou le reste d'un trajet) plus court que ceci est instantané : le groupe arrive
/// aussitôt, sans attendre la seconde entière.
pub const INSTANT_TRAVEL_SECS: f64 = 1.0;
/// Durée d'une étape au plus : au-delà, la vitesse est relue en route.
const MAX_STEP_SECS: u64 = 365 * 86_400;

/// Résultat du calcul du prochain segment d'un voyage (voir [`plan_step`]).
#[derive(Debug, Clone, PartialEq)]
pub enum StepPlan {
    /// Il ne reste plus aucune distance à parcourir.
    Arrived,
    /// Il reste de la distance : prochain segment à parcourir.
    Step {
        /// Distance restante jusqu'à la fin de la route, en km.
        remaining_distance_km: f64,
        /// Temps nécessaire pour finir la route à la vitesse actuelle, en secondes (arrondi au supérieur).
        full_time_needed_secs: u64,
        /// Durée du segment, en secondes : raccourcie si un modificateur de vitesse expire avant l'arrivée.
        time_to_wait_secs: u64,
        /// `true` si ce segment mène jusqu'à l'arrivée.
        is_end: bool,
    },
}

/// Calcule le prochain segment d'un voyage, sans accès à la base de données.
///
/// - `road_distance_km` : longueur totale de la route.
/// - `distance_traveled_km` : distance déjà parcourue sur cette route.
/// - `speed_kmh` : vitesse actuelle du groupe (celle du membre le plus lent).
/// - `modifier_end_ts` : fin (timestamp absolu) du modificateur de vitesse qui expire le plus tôt, s'il y en a un.
/// - `now` : instant courant (timestamp UNIX, secondes).
///
/// Un modificateur déjà expiré (`modifier_end_ts <= now`) est ignoré. Si le modificateur expire avant
/// l'arrivée, le segment est raccourci pour recalculer la vitesse à ce moment-là.
///
/// # Errors
/// Erreur si la vitesse n'est pas strictement positive (ou pas un nombre fini).
pub fn plan_step(
    road_distance_km: f64,
    distance_traveled_km: f64,
    speed_kmh: f64,
    modifier_end_ts: Option<u64>,
    now: u64,
) -> Result<StepPlan, anyhow::Error> {
    if !speed_kmh.is_finite() || speed_kmh <= 0.0 {
        bail!("final_speed must be > 0");
    }

    let remaining_distance_km = (road_distance_km - distance_traveled_km).max(0.0);
    if remaining_distance_km <= f64::EPSILON {
        return Ok(StepPlan::Arrived);
    }

    // remaining_distance_km / speed_kmh => heures ; *3600 => secondes
    let exact_secs = (remaining_distance_km / speed_kmh) * 3600.0;
    // Moins d'une seconde : trajet instantané, arrivée immédiate (même si un modificateur de
    // vitesse expire entre-temps : il n'a pas le temps de jouer).
    if exact_secs < INSTANT_TRAVEL_SECS {
        return Ok(StepPlan::Step { remaining_distance_km, full_time_needed_secs: 0, time_to_wait_secs: 0, is_end: true });
    }
    let full_time_needed_secs = exact_secs.ceil() as u64;

    // Une vitesse infime donnerait une fin d'étape hors du temps, tenue pour passée (audit n°8, F2) :
    // l'étape s'arrête là, et le trajet se recalcule.
    let mut time_to_wait_secs = full_time_needed_secs.min(MAX_STEP_SECS);
    if let Some(mod_end_ts) = modifier_end_ts {
        // un modificateur qui se termine avant `now` est expiré : pas d'effet
        if mod_end_ts > now {
            time_to_wait_secs = time_to_wait_secs.min(mod_end_ts - now);
        }
    }

    Ok(StepPlan::Step {
        remaining_distance_km,
        full_time_needed_secs,
        time_to_wait_secs,
        is_end: time_to_wait_secs >= full_time_needed_secs,
    })
}

/// Applique à un groupe l'état d'arrivée à destination (avant sa sauvegarde en base).
///
/// Les informations de route/destination ne sont pas effacées ici : voir [`clear_route`].
fn apply_arrival(group: &mut TravelGroup) {
    group.actual_space_id = group.destination_id.unwrap_or(group.actual_space_id);
    group.actual_space_type = SpaceType::Place;
    group.step_end_timestamp = None;
    group.step_start_timestamp = None;
    group.is_in_move = false;
    group.is_end = false;
    group.distance_traveled = 0.0; // Reset distance at arrival
}

/// Efface les informations de route et de destination d'un groupe arrivé.
fn clear_route(group: &mut TravelGroup) {
    group.road_id = None;
    group.road_role_id = None; // ancien champ (Q1), toujours vidé
    group.destination_id = None;
    group.destination_role_id = None;
}

/// Arrête immédiatement le voyage d'un groupe et met à jour sa position finale.
///
/// La base fait foi : un groupe en route sorti de la file s'arrête aussi.
pub async fn stop_travel(universe_id: ObjectId, user_id: u64) -> Result<TravelGroup, anyhow::Error> {
    let not_moving = || anyhow::anyhow!("No active move found for user {}", user_id);
    let found = crate::database::travel::get_group_of_user(universe_id, user_id).await?.ok_or_else(not_moving)?;
    let turn = GROUPS.lock(found._id).await;
    let mut stopped = crate::database::travel::get_group_by_id(universe_id, found._id).await?
        .filter(|g| g.is_in_move && g.members.contains(&user_id))
        .ok_or_else(not_moving)?;
    // Calculer la distance actuelle avant de l'arrêter
    stopped.distance_traveled = calculate_current_distance(&stopped);
    stopped.is_in_move = false;
    stopped.is_end = false;
    stopped.step_start_timestamp = None;
    stopped.step_end_timestamp = None;
    let player_move = saved(&stopped).await?;
    forget_group(player_move._id).await;
    drop(turn);

    // Envoi du message d'interruption dans le salon de la route pour chaque membre
    if let Some(road_id) = player_move.road_id {
        if let Some(http) = HTTP_CLIENT.lock().await.clone() {
            let universe_id = player_move.universe_id;
            let members = player_move.members.clone();
            let guild_id = player_move.server_id;

            tokio::spawn(async move {
                for &m_id in &members {
                    let character_name = if let Ok(Some(char)) = get_character_by_user_id(universe_id, m_id).await {
                        char.name
                    } else {
                        let member_nick = http.get_member(GuildId::new(guild_id), UserId::new(m_id)).await.ok().and_then(|m| m.nick.clone());
                        if let Some(nick) = member_nick {
                            nick
                        } else if let Ok(user) = http.get_user(UserId::new(m_id)).await {
                            user.name
                        } else {
                            format!("User {}", m_id)
                        }
                    };

                    let mut destination_name = String::new();
                    if let Some(did) = player_move.destination_id {
                        if let Ok(Some(place)) = crate::database::places::get_place_by_category_id(universe_id, did).await {
                            destination_name = place.name;
                        }
                    }

                    let msg = tr_locale!("fr", "travel__interrupted_towards", user: character_name, destination: destination_name);
                    let _ = ChannelId::new(road_id).send_message(&http, CreateMessage::new().allowed_mentions(crate::utility::people_only()).content(msg)).await;
                }
            });
        }
    }

    Ok(player_move)
}

#[cfg(test)]
mod travel_pure_tests {
    use super::*;

    fn group() -> TravelGroup {
        TravelGroup::default()
    }

    fn ending_at(end: Option<u64>) -> TravelGroup {
        TravelGroup { step_end_timestamp: end, ..TravelGroup::default() }
    }

    #[test]
    fn an_empty_queue_needs_no_wake_up() {
        assert_eq!(first_move_delay(&[], 100), None);
    }

    #[test]
    fn a_group_is_not_processed_before_its_step_ends() {
        // Réveil en avance (ancien minuteur, groupe retiré) : on attend encore 50 s.
        assert_eq!(first_move_delay(&[ending_at(Some(150)), ending_at(Some(10))], 100), Some(50));
    }

    #[test]
    fn a_group_is_due_at_or_after_its_step_end() {
        assert_eq!(first_move_delay(&[ending_at(Some(100))], 100), Some(0));
        assert_eq!(first_move_delay(&[ending_at(Some(40))], 100), Some(0));
    }

    #[test]
    fn a_group_without_step_end_is_due() {
        assert_eq!(first_move_delay(&[ending_at(None)], 100), Some(0));
    }

    #[test]
    fn threshold_grows_with_the_time_modifier() {
        assert_eq!(get_travel_threshold(0), 100.0);
        assert_eq!(get_travel_threshold(100), 110.0);
        assert_eq!(get_travel_threshold(1000), 200.0);
    }

    #[test]
    fn step_distance_is_speed_times_duration() {
        assert_eq!(step_distance_km(0, 3600, 5.0), 5.0);
        assert_eq!(step_distance_km(1000, 2800, 10.0), 5.0);
        assert_eq!(step_distance_km(500, 500, 12.0), 0.0);
    }

    #[test]
    fn step_distance_never_goes_backwards() {
        assert_eq!(step_distance_km(5000, 1000, 10.0), 0.0);
    }

    #[test]
    fn earliest_timestamp_keeps_the_smallest_defined_value() {
        assert_eq!(earliest_timestamp(None, None), None);
        assert_eq!(earliest_timestamp(Some(5), None), Some(5));
        assert_eq!(earliest_timestamp(None, Some(7)), Some(7));
        assert_eq!(earliest_timestamp(Some(9), Some(4)), Some(4));
        assert_eq!(earliest_timestamp(Some(4), Some(9)), Some(4));
    }

    #[test]
    fn plan_step_rejects_invalid_speeds() {
        assert!(plan_step(10.0, 0.0, 0.0, None, 0).is_err());
        assert!(plan_step(10.0, 0.0, -3.0, None, 0).is_err());
        assert!(plan_step(10.0, 0.0, f64::NAN, None, 0).is_err());
        assert!(plan_step(10.0, 0.0, f64::INFINITY, None, 0).is_err());
    }

    #[test]
    fn plan_step_detects_arrival() {
        assert_eq!(plan_step(10.0, 10.0, 5.0, None, 0).unwrap(), StepPlan::Arrived);
        // dépassement de la distance (arrondis) : toujours "arrivé", jamais de distance négative
        assert_eq!(plan_step(10.0, 10.4, 5.0, None, 0).unwrap(), StepPlan::Arrived);
    }

    /// Audit n°8, F2 : une vitesse infime ne fait pas arriver tout de suite.
    #[test]
    fn a_tiny_speed_does_not_arrive() {
        let now = 1_800_000_000;
        for speed in [1e-15, 1e-300, f64::MIN_POSITIVE] {
            let StepPlan::Step { time_to_wait_secs, is_end, .. } = plan_step(10.0, 0.0, speed, None, now).unwrap() else { panic!("{speed}") };
            assert_eq!((time_to_wait_secs, is_end), (MAX_STEP_SECS, false), "{speed}");
        }
        assert!(matches!(plan_step(10.0, 0.0, 5.0, None, now).unwrap(), StepPlan::Step { time_to_wait_secs: 7200, is_end: true, .. }));
    }

    #[test]
    fn a_trip_shorter_than_a_second_is_instant() {
        let instant = |p: StepPlan| matches!(p, StepPlan::Step { time_to_wait_secs: 0, full_time_needed_secs: 0, is_end: true, .. });
        // 10 km à 100 000 km/h : 0,36 s.
        assert!(instant(plan_step(10.0, 0.0, 100_000.0, None, 1_000).unwrap()));
        // Un modificateur qui expire avant ne coupe pas un trajet instantané.
        assert!(instant(plan_step(10.0, 0.0, 100_000.0, Some(1_000 + 1), 1_000).unwrap()));
        // Exactement une seconde : pas instantané (36 000 km/h sur 10 km).
        assert!(matches!(plan_step(10.0, 0.0, 36_000.0, None, 0).unwrap(), StepPlan::Step { time_to_wait_secs: 1, is_end: true, .. }));
        // Le reste d'un trajet, après un changement de vitesse, aussi.
        assert!(instant(plan_step(10.0, 9.999, 5_000.0, None, 0).unwrap()));
    }

    #[test]
    fn plan_step_without_modifier_goes_to_the_end() {
        // 10 km à 5 km/h = 2 h
        assert_eq!(
            plan_step(10.0, 0.0, 5.0, None, 1_000).unwrap(),
            StepPlan::Step { remaining_distance_km: 10.0, full_time_needed_secs: 7200, time_to_wait_secs: 7200, is_end: true }
        );
    }

    #[test]
    fn plan_step_only_counts_the_remaining_distance() {
        // 10 km de route, 5 déjà faits, 5 km/h => 1 h
        assert_eq!(
            plan_step(10.0, 5.0, 5.0, None, 0).unwrap(),
            StepPlan::Step { remaining_distance_km: 5.0, full_time_needed_secs: 3600, time_to_wait_secs: 3600, is_end: true }
        );
    }

    #[test]
    fn plan_step_rounds_the_remaining_time_up() {
        // 1 km à 7 km/h = 514,28... s => 515 s
        match plan_step(1.0, 0.0, 7.0, None, 0).unwrap() {
            StepPlan::Step { full_time_needed_secs, .. } => assert_eq!(full_time_needed_secs, 515),
            other => panic!("unexpected plan: {other:?}"),
        }
    }

    #[test]
    fn plan_step_is_cut_short_by_a_modifier_ending_before_arrival() {
        // il reste 7200 s mais le modificateur expire dans 600 s : on recalcule à ce moment-là
        assert_eq!(
            plan_step(10.0, 0.0, 5.0, Some(1_600), 1_000).unwrap(),
            StepPlan::Step { remaining_distance_km: 10.0, full_time_needed_secs: 7200, time_to_wait_secs: 600, is_end: false }
        );
    }

    #[test]
    fn plan_step_ignores_expired_modifiers() {
        for end_ts in [500, 1_000] {
            match plan_step(10.0, 0.0, 5.0, Some(end_ts), 1_000).unwrap() {
                StepPlan::Step { time_to_wait_secs, is_end, .. } => {
                    assert_eq!(time_to_wait_secs, 7200);
                    assert!(is_end);
                }
                other => panic!("unexpected plan: {other:?}"),
            }
        }
    }

    #[test]
    fn plan_step_ignores_modifiers_ending_after_arrival() {
        match plan_step(10.0, 0.0, 5.0, Some(1_000 + 99_999), 1_000).unwrap() {
            StepPlan::Step { time_to_wait_secs, is_end, .. } => {
                assert_eq!(time_to_wait_secs, 7200);
                assert!(is_end);
            }
            other => panic!("unexpected plan: {other:?}"),
        }
    }

    #[test]
    fn plan_step_modifier_ending_exactly_at_arrival_finishes_the_trip() {
        match plan_step(10.0, 0.0, 5.0, Some(1_000 + 7_200), 1_000).unwrap() {
            StepPlan::Step { time_to_wait_secs, is_end, .. } => {
                assert_eq!(time_to_wait_secs, 7200);
                assert!(is_end);
            }
            other => panic!("unexpected plan: {other:?}"),
        }
    }

    #[test]
    fn a_trip_with_a_speed_change_ends_with_the_right_total_time() {
        // Route de 20 km. Premier segment : 10 km/h, un modificateur expire au bout d'1 h.
        let road_km = 20.0;
        let mut traveled = 0.0;
        let mut now = 0u64;

        let first = plan_step(road_km, traveled, 10.0, Some(3_600), now).unwrap();
        let StepPlan::Step { time_to_wait_secs, is_end, .. } = first else { panic!("expected a step") };
        assert_eq!(time_to_wait_secs, 3_600);
        assert!(!is_end);
        traveled += step_distance_km(now, now + time_to_wait_secs, 10.0);
        now += time_to_wait_secs;
        assert_eq!(traveled, 10.0);

        // Deuxième segment : plus de modificateur, la vitesse tombe à 5 km/h => 10 km restants = 2 h
        let second = plan_step(road_km, traveled, 5.0, None, now).unwrap();
        let StepPlan::Step { time_to_wait_secs, is_end, .. } = second else { panic!("expected a step") };
        assert_eq!(time_to_wait_secs, 7_200);
        assert!(is_end);
        traveled += step_distance_km(now, now + time_to_wait_secs, 5.0);
        now += time_to_wait_secs;

        assert_eq!(now, 10_800); // 3 h au total
        assert_eq!(plan_step(road_km, traveled, 5.0, None, now).unwrap(), StepPlan::Arrived);
    }

    #[test]
    fn current_distance_is_interpolated_inside_the_step() {
        let mut g = group();
        g.distance_traveled = 2.0;
        g.modified_speed = 4.0;
        g.step_start_timestamp = Some(1_000);
        g.step_end_timestamp = Some(1_000 + 3_600);

        assert_eq!(calculate_distance_at(&g, 1_000), 2.0);
        assert_eq!(calculate_distance_at(&g, 1_000 + 1_800), 4.0);
    }

    #[test]
    fn current_distance_is_capped_at_the_end_of_the_step() {
        let mut g = group();
        g.distance_traveled = 2.0;
        g.modified_speed = 4.0;
        g.step_start_timestamp = Some(1_000);
        g.step_end_timestamp = Some(1_000 + 3_600);

        assert_eq!(calculate_distance_at(&g, 1_000 + 7_200), 6.0);
    }

    #[test]
    fn current_distance_without_a_running_step_is_the_stored_distance() {
        let mut g = group();
        g.distance_traveled = 3.5;
        g.modified_speed = 10.0;
        assert_eq!(calculate_distance_at(&g, 50_000), 3.5);
    }

    #[test]
    fn current_distance_before_the_step_starts_does_not_go_backwards() {
        let mut g = group();
        g.distance_traveled = 1.0;
        g.modified_speed = 10.0;
        g.step_start_timestamp = Some(2_000);
        g.step_end_timestamp = Some(5_000);
        assert_eq!(calculate_distance_at(&g, 1_000), 1.0);
    }

    #[test]
    fn arrival_moves_the_group_to_its_destination_and_resets_the_trip() {
        let mut g = group();
        g.actual_space_id = 1;
        g.actual_space_type = SpaceType::Road;
        g.destination_id = Some(42);
        g.is_in_move = true;
        g.is_end = true;
        g.step_start_timestamp = Some(10);
        g.step_end_timestamp = Some(20);
        g.distance_traveled = 19.7;

        apply_arrival(&mut g);

        assert_eq!(g.actual_space_id, 42);
        assert_eq!(g.actual_space_type, SpaceType::Place);
        assert!(!g.is_in_move);
        assert!(!g.is_end);
        assert_eq!(g.step_start_timestamp, None);
        assert_eq!(g.step_end_timestamp, None);
        assert_eq!(g.distance_traveled, 0.0);
    }

    #[test]
    fn arrival_without_destination_keeps_the_current_space() {
        let mut g = group();
        g.actual_space_id = 7;
        g.destination_id = None;
        apply_arrival(&mut g);
        assert_eq!(g.actual_space_id, 7);
    }

    #[test]
    fn clearing_the_route_keeps_the_server_ids() {
        let mut g = group();
        g.road_id = Some(1);
        g.road_role_id = Some(2);
        g.destination_id = Some(3);
        g.destination_role_id = Some(4);
        g.road_server_id = Some(5);
        g.destination_server_id = Some(6);

        clear_route(&mut g);

        assert_eq!((g.road_id, g.road_role_id, g.destination_id, g.destination_role_id), (None, None, None, None));
        assert_eq!((g.road_server_id, g.destination_server_id), (Some(5), Some(6)));
    }
}

/// Recalcule tout de suite la vitesse du groupe en route de `user_id` (une statistique d'un des
/// membres vient de changer : objet consommé…). La distance parcourue est figée à maintenant, puis
/// l'étape suivante est recalculée avec la vitesse actuelle du membre le plus lent, comme à
/// l'expiration d'un modificateur. Sans effet si le joueur ne voyage pas.
pub async fn refresh_moving_group(universe_id: ObjectId, user_id: u64) -> Result<(), anyhow::Error> {
    let Some(group) = crate::database::travel::get_group_of_user(universe_id, user_id).await?.filter(|g| g.is_in_move) else { return Ok(()) };
    let _turn = GROUPS.lock(group._id).await;
    restep(universe_id, group._id).await.map(|_| ())
}

/// Recalcule l'étape de tous les groupes en voyage de l'univers (vitesse du temps modifiée).
pub async fn refresh_moving_groups_of(universe_id: ObjectId) {
    let players: Vec<u64> = MOVES.lock().await.iter().filter(|m| m.universe_id == universe_id).filter_map(|m| m.members.first().copied()).collect();
    for user_id in players {
        if let Err(e) = refresh_moving_group(universe_id, user_id).await {
            tracing::warn!(user = user_id, error = %e, "voyage non recalculé après le changement de vitesse du temps");
        }
    }
}

#[cfg(test)]
mod audit3_tests {
    use super::*;
    use crate::test_support::{block_on, random_id};

    fn group(universe_id: ObjectId, members: &[u64], secs: u64) -> TravelGroup {
        let now = Utc::now().timestamp() as u64;
        TravelGroup { _id: ObjectId::new(), universe_id, actual_space_type: SpaceType::Road, actual_space_id: 5, is_in_move: true, is_end: true, modified_speed: 1.0,
            step_start_timestamp: Some(now), step_end_timestamp: Some(now + secs), members: members.to_vec(), destination_id: Some(8), ..Default::default() }
    }
    async fn read(g: &TravelGroup) -> TravelGroup {
        crate::database::travel::get_group_by_id(g.universe_id, g._id).await.unwrap().unwrap()
    }
    async fn queued(g: &TravelGroup) -> bool {
        MOVES.lock().await.iter().any(|m| m._id == g._id)
    }
    async fn add(g: &TravelGroup) {
        g.clone().upsert().await.unwrap();
        add_move(g.clone()).await
    }

    /// U2 (audit n°3) : un joueur en route dans deux univers. Arrêter, retirer ou faire arriver
    /// son voyage de B ne touche jamais son groupe de A.
    #[test]
    #[ignore = "needs MongoDB"]
    fn the_travel_queue_is_searched_within_the_universe() {
        block_on(async {
            let (a, b) = (ObjectId::new(), ObjectId::new());
            let (x, mate) = (random_id(), random_id());
            // A part en premier (arrivée plus proche) : avant, c'était lui qu'on trouvait.
            let ga = group(a, &[x, mate], 3_600);
            let gb = group(b, &[x], 7_200);
            add(&ga).await;
            add(&gb).await;

            let stopped = stop_travel(b, x).await.unwrap();
            assert_eq!(stopped._id, gb._id);
            assert!(read(&ga).await.is_in_move && queued(&ga).await, "le groupe de A continue");
            assert!(!read(&gb).await.is_in_move);

            // Même groupe : un joueur n'en a qu'un par univers.
            let gb = TravelGroup { _id: gb._id, ..group(b, &[x], 7_200) };
            add(&gb).await;
            remove_travel(b, x).await;
            assert!(queued(&ga).await && !queued(&gb).await);
            forget_group(ga._id).await;
        });
    }
}

#[cfg(test)]
mod audit5 {
    use super::*;
    use crate::test_support::{block_on, random_id};
    use std::time::Duration;

    fn group(universe_id: ObjectId, members: &[u64], secs: u64) -> TravelGroup {
        let now = Utc::now().timestamp() as u64;
        TravelGroup { _id: ObjectId::new(), universe_id, actual_space_type: SpaceType::Road, actual_space_id: 5, is_in_move: true, is_end: true, modified_speed: 1.0,
            step_start_timestamp: Some(now), step_end_timestamp: Some(now + secs), members: members.to_vec(), destination_id: Some(8), ..Default::default() }
    }

    /// N3 : rejoindre un groupe en route remplace son entrée dans la file, sans laisser l'ancienne.
    #[test]
    fn a_group_is_queued_once() {
        let u = ObjectId::new();
        let first = group(u, &[1], 10);
        let joined = TravelGroup { members: vec![1, 2], step_end_timestamp: first.step_end_timestamp.map(|e| e + 20), ..first.clone() };
        let mut moves = vec![];
        insert_move(&mut moves, first);
        insert_move(&mut moves, group(u, &[3], 15));
        insert_move(&mut moves, joined.clone());
        assert_eq!(moves.len(), 2);
        assert_eq!(moves[1].members, vec![1, 2], "sorted by deadline");
    }

    /// N8 : un univers effacé pendant un voyage n'empêche pas les voyageurs d'un autre d'arriver.
    #[test]
    #[ignore = "needs MongoDB"]
    fn an_erased_universe_does_not_stop_the_others() {
        block_on(async {
            let (erased, other) = (ObjectId::new(), ObjectId::new());
            let (gx, go) = (group(erased, &[random_id()], 2), group(other, &[random_id()], 3));
            for g in [&gx, &go] {
                g.clone().upsert().await.unwrap();
                add_move(g.clone()).await;
            }
            crate::erasure::erase_universe(erased).await.unwrap();
            let read = |g: &TravelGroup| crate::database::travel::get_group_by_id(g.universe_id, g._id);
            let start = std::time::Instant::now();
            while read(&go).await.unwrap().unwrap().is_in_move && start.elapsed() < Duration::from_secs(15) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let arrived = read(&go).await.unwrap().unwrap();
            assert_eq!((arrived.is_in_move, arrived.actual_space_type), (false, SpaceType::Place), "arrived on time");
            assert!(read(&gx).await.unwrap().is_none(), "an erased universe does not come back");
            assert!(!MOVES.lock().await.iter().any(|m| [erased, other].contains(&m.universe_id)));
            crate::erasure::erase_universe(other).await.unwrap();
        });
    }
}
