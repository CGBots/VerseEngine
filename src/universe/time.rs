use serenity::all::{ChannelId, CreateMessage, EditMessage, GetMessages, Http, MessageId, UserId};
use once_cell::sync::Lazy;
use tokio::sync::Mutex;
use chrono::{Utc};
use std::sync::Arc;
use mongodb::bson::oid::ObjectId;
use crate::database::universe::Universe;
use crate::tr_locale;
use crate::utility::timer::{self, Timer};
use crate::travel::logic::HTTP_CLIENT;

/// Minuteur des changements de phase de tous les univers (voir [`crate::utility::timer`]).
static TIME_TIMER: Lazy<Timer> = Lazy::new(|| Timer::new("time"));
/// Prochaine phase de chaque univers, triée par échéance : une entrée au plus par univers.
static PENDING_TIME_EVENTS: Mutex<Vec<TimeEvent>> = Mutex::const_new(vec![]);

/// Durée d'une phase (un quart de journée) en secondes, pour un temps d'univers égal au temps réel.
const PHASE_SECS_AT_REAL_TIME: f64 = 21600.0;

/// Nombre maximal de messages relus pour retrouver l'annonce du bot (limite de l'API Discord).
const HISTORY_LOOKUP_LIMIT: u8 = 100;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TimePhase {
    Midnight,
    Sunrise,
    Noon,
    Sunset,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TimeEvent {
    pub universe_id: ObjectId,
    pub trigger_timestamp: u64,
    pub phase_index: u64,
    /// Origine du temps de l'univers (secondes UNIX), mémorisée pour pouvoir replanifier
    /// même si la base de données est momentanément injoignable.
    pub origin_secs: u64,
    /// Durée d'une phase de cet univers en secondes (voir [`phase_duration_secs`]).
    pub phase_duration_secs: u64,
}

impl TimeEvent {
    /// Crée l'événement de début de la phase `phase_index`.
    pub fn new(universe_id: ObjectId, origin_secs: u64, phase_duration_secs: u64, phase_index: u64) -> Self {
        Self {
            universe_id,
            trigger_timestamp: phase_start(origin_secs, phase_duration_secs, phase_index),
            phase_index,
            origin_secs,
            phase_duration_secs,
        }
    }
}

impl TimePhase {
    pub fn get_message_key(&self) -> &'static str {
        match self {
            TimePhase::Midnight => "time__midnight",
            TimePhase::Sunrise => "time__sunrise",
            TimePhase::Noon => "time__noon",
            TimePhase::Sunset => "time__sunset",
        }
    }

    pub fn from_index(index: u64) -> Self {
        match index % 4 {
            0 => TimePhase::Midnight,
            1 => TimePhase::Sunrise,
            2 => TimePhase::Noon,
            _ => TimePhase::Sunset,
        }
    }
}

/// Durée d'une phase en secondes pour un modificateur de temps (1.0 = temps réel, 2.0 = deux fois plus vite).
///
/// Retourne `None` si le modificateur n'est pas strictement positif (temps à l'arrêt).
/// La durée n'est jamais nulle : un modificateur énorme donnerait sinon une division par zéro.
pub fn phase_duration_secs(time_modifier: f64) -> Option<u64> {
    if !time_modifier.is_finite() || time_modifier <= 0.0 {
        return None;
    }
    Some(((PHASE_SECS_AT_REAL_TIME / time_modifier) as u64).max(1))
}

/// Index de la phase en cours à l'instant `now` (secondes UNIX).
///
/// `phase_duration_secs` doit être non nul (voir [`phase_duration_secs`]).
pub fn phase_index_at(now: u64, origin_secs: u64, phase_duration_secs: u64) -> u64 {
    now.saturating_sub(origin_secs) / phase_duration_secs.max(1)
}

/// Instant (secondes UNIX) où commence la phase `phase_index`.
pub fn phase_start(origin_secs: u64, phase_duration_secs: u64, phase_index: u64) -> u64 {
    origin_secs.saturating_add(phase_index.saturating_mul(phase_duration_secs))
}

/// Paramètres temporels d'un univers : `(origine en secondes, durée d'une phase en secondes)`.
/// `None` si le temps de l'univers est à l'arrêt.
pub fn universe_time_params(universe: &Universe) -> Option<(u64, u64)> {
    let modifier = universe.global_time_modifier as f64 / 100.0;
    let duration = phase_duration_secs(modifier)?;
    Some(((universe.time_origin_timestamp / 1000) as u64, duration))
}

/// Durée réelle d'une journée de l'univers, à lire : « 12 h », « 14 min 24 s ».
pub fn day_length_text(phase_duration_secs: u64) -> String {
    let secs = phase_duration_secs.saturating_mul(4);
    let parts = [(secs / 3600, "h"), (secs % 3600 / 60, "min"), (secs % 60, "s")];
    let text: Vec<String> = parts.iter().filter(|(n, _)| *n > 0).map(|(n, unit)| format!("{n} {unit}")).collect();
    text.join(" ")
}

/// Suites d'un changement de vitesse ou de point zéro : annonces des phases replanifiées (de cet
/// univers seulement : audit n°5, N4), horaires des navettes relus (audit n°9, G2), voyages en cours
/// recalculés si la vitesse a changé.
pub fn after_time_change(universe_id: ObjectId, speed_changed: bool) {
    crate::shuttle::runner::reload(universe_id);
    tokio::spawn(reschedule(universe_id));
    if speed_changed {
        tokio::spawn(async move { crate::travel::logic::refresh_moving_groups_of(universe_id).await });
    }
}

/// Heure de l'univers à l'instant `now` : `(heures, minutes, phase)`.
///
/// Une journée de l'univers dure 4 phases (`phase_duration_secs` chacune) ; minuit correspond au
/// début de la phase 0. Même calcul que `/universe_time` et que l'horloge de l'activité.
pub fn time_of_day(now: u64, origin_secs: u64, phase_duration_secs: u64) -> (u32, u32, TimePhase) {
    let cycle = phase_duration_secs.max(1).saturating_mul(4);
    let position = now.saturating_sub(origin_secs) % cycle;
    let phase = TimePhase::from_index(position / phase_duration_secs.max(1));
    let day_seconds = (position as f64 / cycle as f64) * 86_400.0;
    ((day_seconds / 3600.0) as u32, ((day_seconds % 3600.0) / 60.0) as u32, phase)
}

/// Heure de l'univers pour les formules (`heure`, `minute`, `jour`) à l'instant `now`. `None` si
/// le temps de l'univers est à l'arrêt.
pub fn world_time(universe: &Universe, now: u64) -> Option<crate::utility::formula::WorldTime> {
    let (origin, phase) = universe_time_params(universe)?;
    let (hour, minute, _) = time_of_day(now, origin, phase);
    let day = now.saturating_sub(origin) / phase.max(1).saturating_mul(4);
    Some(crate::utility::formula::WorldTime { hour, minute, day })
}

/// Retire de la file (triée) tous les événements échus à `now` et les retourne.
/// Les événements qui ne sont pas encore dus ne sont jamais touchés.
fn drain_due_events(events: &mut Vec<TimeEvent>, now: u64) -> Vec<TimeEvent> {
    let due_count = events.partition_point(|e| e.trigger_timestamp <= now);
    events.drain(..due_count).collect()
}

/// Insère un événement dans la file en gardant l'ordre chronologique.
fn insert_sorted(events: &mut Vec<TimeEvent>, event: TimeEvent) {
    let index = events.partition_point(|e| e.trigger_timestamp <= event.trigger_timestamp);
    events.insert(index, event);
}

/// Délai (secondes) avant le prochain événement de la file, 0 s'il est déjà en retard.
fn delay_until_next(events: &[TimeEvent], now: u64) -> Option<u64> {
    events.first().map(|e| e.trigger_timestamp.saturating_sub(now))
}

/// Choisit, parmi les messages d'un salon, le plus récent écrit par le bot.
///
/// `skip` permet d'écarter un message déjà essayé sans succès.
pub fn pick_bot_message_id(messages: &[(MessageId, UserId)], bot_id: UserId, skip: Option<MessageId>) -> Option<MessageId> {
    messages
        .iter()
        .filter(|(id, author)| *author == bot_id && Some(*id) != skip)
        .map(|(id, _)| *id)
        .max()
}

/// Prochain changement de phase de l'univers ; `None` si son temps est à l'arrêt.
fn next_event(universe: &Universe, now: u64) -> Option<TimeEvent> {
    let (origin_secs, duration) = universe_time_params(universe)?;
    // La prochaine phase est la phase actuelle + 1
    Some(TimeEvent::new(universe.universe_id, origin_secs, duration, phase_index_at(now, origin_secs, duration) + 1))
}

fn time_job() -> timer::Job {
    timer::job(process_due_phases)
}

/// Lit tous les univers et arme le minuteur. Rappelé à chaque `ready` (reconnexion comprise).
pub async fn setup_universal_time() -> bool {
    let universes = match Universe::get_all_universes().await {
        Ok(u) => u,
        Err(e) => {
            eprintln!("Failed to get universes for universal time setup: {:?}", e);
            return false;
        }
    };
    let _exclusive = TIME_TIMER.exclusive().await;
    let now = Utc::now().timestamp() as u64;
    let mut events: Vec<TimeEvent> = universes.iter().filter_map(|u| next_event(u, now)).collect();
    events.sort_by_key(|e| e.trigger_timestamp);
    let mut pending = PENDING_TIME_EVENTS.lock().await;
    *pending = events;
    let delay = delay_until_next(&pending, now);
    TIME_TIMER.restart(delay, time_job());
    println!("Universal Time system initialized: {} universes. Next event in {:?}s", pending.len(), delay);
    true
}

/// Replanifie la prochaine phase d'un seul univers ; les annonces des autres ne bougent pas.
async fn reschedule(universe_id: ObjectId) {
    let event = match crate::database::universe::get_universe_by_id(universe_id).await {
        Ok(universe) => universe.and_then(|u| next_event(&u, Utc::now().timestamp() as u64)),
        Err(e) => {
            eprintln!("[time] cannot read universe {universe_id}: {e:?}. Its next phase keeps the previous settings.");
            return;
        }
    };
    let mut pending = PENDING_TIME_EVENTS.lock().await;
    pending.retain(|e| e.universe_id != universe_id);
    if let Some(event) = event {
        insert_sorted(&mut pending, event);
    }
    if let Some(delay) = delay_until_next(&pending, Utc::now().timestamp() as u64) {
        TIME_TIMER.schedule(delay, time_job());
    }
}

/// Annonce les phases commencées et programme les suivantes.
async fn process_due_phases() -> Option<u64> {
    let now = Utc::now().timestamp() as u64;
    // On ne retire que les événements réellement échus. Aucun verrou n'est gardé pendant
    // les appels réseau / base de données qui suivent.
    let due = drain_due_events(&mut *PENDING_TIME_EVENTS.lock().await, now);
    let http_opt = HTTP_CLIENT.lock().await.clone();

    for event in due {
        // Paramètres à jour (le modificateur de temps a pu changer). Si la base est injoignable,
        // on garde ceux mémorisés : une erreur passagère ne doit pas arrêter le cycle.
        let params = match crate::database::universe::get_universe_by_id(event.universe_id).await {
            Ok(Some(universe)) => universe_time_params(&universe), // `None` : temps à l'arrêt
            Ok(None) => None, // univers supprimé
            Err(e) => {
                eprintln!("[time] cannot read universe {}: {:?}. Using the cached time settings.", event.universe_id, e);
                Some((event.origin_secs, event.phase_duration_secs))
            }
        };
        let Some((origin_secs, duration)) = params else { continue };

        // L'heure réelle de l'univers fait foi : après une coupure ou un retard, on annonce la
        // phase actuelle au lieu de rejouer les phases manquées une par une.
        let phase_index = phase_index_at(now, origin_secs, duration);

        if let Some(http) = &http_opt {
            let phase = TimePhase::from_index(phase_index);
            tokio::spawn(process_universe_phase_change(event.universe_id, phase, http.clone()));
        }

        // La phase suivante commence toujours après `now` : pas de boucle de réveils immédiats.
        let next = TimeEvent::new(event.universe_id, origin_secs, duration, phase_index + 1);
        let mut pending = PENDING_TIME_EVENTS.lock().await;
        // Déjà replanifié par un changement de vitesse pendant ce traitement : on garde le sien.
        if !pending.iter().any(|e| e.universe_id == event.universe_id) {
            insert_sorted(&mut pending, next);
        }
    }

    delay_until_next(&*PENDING_TIME_EVENTS.lock().await, Utc::now().timestamp() as u64)
}

async fn process_universe_phase_change(universe_id: mongodb::bson::oid::ObjectId, phase: TimePhase, http: Arc<Http>) {
    let db_client = crate::database::db_client::get_db_client().await;
    let filter = mongodb::bson::doc! { "universe_id": universe_id };

    let mut cursor = match db_client
        .database(crate::database::db_namespace::VERSEENGINE_DB_NAME)
        .collection::<crate::database::server::Server>(crate::database::db_namespace::SERVERS_COLLECTION_NAME)
        .find(filter)
        .await {
            Ok(c) => c,
            Err(e) => {
                eprintln!("[time] cannot list the servers of universe {}: {:?}", universe_id, e);
                return;
            }
        };

    // Météo du jour, ajoutée sous l'annonce (univers avec un climat seulement). Le message est
    // modifié sur place : aucun bruit.
    let universe = crate::database::universe::get_universe_by_id(universe_id).await.ok().flatten();
    let now = Utc::now().timestamp().max(0) as u64;

    let bot_user_id = match http.get_current_user().await {
        Ok(u) => u.id,
        Err(e) => {
            eprintln!("[time] cannot get the bot user: {:?}", e);
            return;
        }
    };

    use futures::TryStreamExt;
    loop {
        match cursor.try_next().await {
            Ok(Some(server)) => {
                if let Some(channel_id) = server.universal_time_channel_id {
                    if channel_id.id == 0 {
                        continue;
                    }
                    let locale = match http.get_guild(server.server_id.into()).await {
                        Ok(g) => g.preferred_locale,
                        Err(_) => "fr".to_string()
                    };
                    let mut msg = tr_locale!(locale.as_str(), phase.get_message_key());
                    if let Some(line) = universe.as_ref().and_then(|u| crate::weather::announcement(u, now, locale.as_str())) {
                        msg = format!("{msg}\n{line}");
                    }
                    let http_clone = http.clone();
                    let channel = ChannelId::new(channel_id.id);
                    let server_id = server.server_id;
                    let stored_message_id = server.universal_time_message_id;
                    tokio::spawn(async move {
                        announce_phase(&http_clone, bot_user_id, server_id, channel, stored_message_id, msg).await;
                    });
                }
            },
            Ok(None) => break,
            Err(e) => {
                eprintln!("[time] error while reading the servers of universe {}: {:?}", universe_id, e);
                break
            },
        }
    }
}

/// Met à jour l'annonce jour/nuit d'un salon.
///
/// 1. Modifie le message mémorisé pour ce serveur.
/// 2. À défaut (serveur antérieur à ce champ, message supprimé…), retrouve le dernier message du
///    bot dans les 100 derniers messages du salon et le modifie.
/// 3. Si aucune modification n'est possible, poste un nouveau message, le mémorise, puis supprime
///    les anciens messages qui n'ont pas pu être modifiés.
///
/// Chaque échec est journalisé avec l'erreur Discord, pour pouvoir en diagnostiquer la cause.
async fn announce_phase(
    http: &Http,
    bot_user_id: UserId,
    server_id: u64,
    channel: ChannelId,
    stored_message_id: Option<u64>,
    content: String,
) {
    let edit = || EditMessage::new().content(content.clone()).suppress_embeds(true);
    let mut stale: Vec<MessageId> = Vec::new();
    let mut tried: Option<MessageId> = None;

    // 1) Message mémorisé
    if let Some(id) = stored_message_id.filter(|id| *id != 0).map(MessageId::new) {
        tried = Some(id);
        match channel.edit_message(http, id, edit()).await {
            Ok(_) => return,
            Err(e) => {
                eprintln!("[time] server {server_id}: cannot edit the stored message {id} in channel {channel}: {e:?}");
                // Un message déjà supprimé (404) n'a pas besoin d'être nettoyé.
                if !is_unknown_message(&e) {
                    stale.push(id);
                }
            }
        }
    }

    // 2) Dernier message du bot dans l'historique du salon
    match channel.messages(http, GetMessages::new().limit(HISTORY_LOOKUP_LIMIT)).await {
        Ok(messages) => {
            let authors: Vec<(MessageId, UserId)> = messages.iter().map(|m| (m.id, m.author.id)).collect();
            if let Some(id) = pick_bot_message_id(&authors, bot_user_id, tried) {
                match channel.edit_message(http, id, edit()).await {
                    Ok(_) => {
                        remember_message(server_id, stored_message_id, id).await;
                        delete_stale(http, channel, &stale).await;
                        return;
                    }
                    Err(e) => {
                        eprintln!("[time] server {server_id}: cannot edit message {id} in channel {channel}: {e:?}");
                        stale.push(id);
                    }
                }
            }
        }
        Err(e) => eprintln!("[time] server {server_id}: cannot read the history of channel {channel}: {e:?}"),
    }

    // 3) Nouveau message
    match channel.send_message(http, CreateMessage::new().content(content.clone())).await {
        Ok(message) => {
            remember_message(server_id, stored_message_id, message.id).await;
            delete_stale(http, channel, &stale).await;
        }
        Err(e) => eprintln!("[time] server {server_id}: cannot send the announcement in channel {channel}: {e:?}"),
    }
}

/// Code d'erreur JSON de Discord pour « Unknown Message ».
const DISCORD_UNKNOWN_MESSAGE: isize = 10008;

/// Vrai si l'erreur est un « Unknown Message » de Discord (message supprimé ou inexistant).
fn is_unknown_message(error: &serenity::Error) -> bool {
    matches!(
        error,
        serenity::Error::Http(serenity::http::HttpError::UnsuccessfulRequest(response))
            if response.error.code == DISCORD_UNKNOWN_MESSAGE
    )
}

/// Mémorise l'identifiant du message d'annonce s'il a changé.
async fn remember_message(server_id: u64, previous: Option<u64>, message_id: MessageId) {
    if previous == Some(message_id.get()) {
        return;
    }
    if let Err(e) = crate::database::server::set_universal_time_message_id(server_id, Some(message_id.get())).await {
        eprintln!("[time] server {server_id}: cannot save the announcement message id: {e:?}");
    }
}

/// Supprime (au mieux) les anciens messages d'annonce devenus inutiles.
async fn delete_stale(http: &Http, channel: ChannelId, stale: &[MessageId]) {
    for id in stale {
        if let Err(e) = channel.delete_message(http, *id).await {
            // Souvent un 404 : le message n'existe déjà plus. Rien d'autre à faire.
            eprintln!("[time] cannot delete the old announcement {id} in channel {channel}: {e:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Audit n°5, N4 : régler la vitesse d'un univers ne touche pas l'annonce d'un autre.
    #[test]
    #[ignore = "needs MongoDB"]
    fn rescheduling_one_universe_keeps_the_others() {
        crate::test_support::block_on(async {
            let now = Utc::now().timestamp() as u64;
            let other = event(now + 50_000);
            let (other_id, other_at) = (other.universe_id, other.trigger_timestamp);
            let changed = ObjectId::new();
            Universe { weather_climate: None, year_days: None, universe_id: changed, name: "Temps".into(), creator_id: 1, global_time_modifier: 100, time_origin_timestamp: now as u128 * 1000,
                creation_timestamp: 0, fog_enabled: false, theft_delay_secs: 0, theft_ping_victim: false, currency_item_id: None, travel_attempt_cooldown_secs: 0 }
                .insert_universe()
                .await
                .unwrap();
            insert_sorted(&mut *PENDING_TIME_EVENTS.lock().await, other);
            for _ in 0..3 {
                reschedule(changed).await;
            }
            let pending = PENDING_TIME_EVENTS.lock().await;
            let of = |u| pending.iter().filter(|e| e.universe_id == u).map(|e| e.trigger_timestamp).collect::<Vec<_>>();
            assert_eq!(of(other_id), vec![other_at]);
            assert_eq!(of(changed), vec![now + 21_600], "one entry, never several");
        });
    }

    #[test]
    fn day_length_is_readable() {
        let day = |percent: f64| day_length_text(phase_duration_secs(percent / 100.0).unwrap());
        assert_eq!(day(100.0), "24 h");
        assert_eq!(day(50.0), "48 h");
        assert_eq!(day(5000.0), "28 min 48 s");
        assert_eq!(day(10_000.0), "14 min 24 s");
    }

    fn event(trigger: u64) -> TimeEvent {
        TimeEvent { universe_id: ObjectId::new(), trigger_timestamp: trigger, phase_index: 0, origin_secs: 0, phase_duration_secs: 100 }
    }

    fn triggers(events: &[TimeEvent]) -> Vec<u64> {
        events.iter().map(|e| e.trigger_timestamp).collect()
    }

    // ---- phases ----

    #[test]
    fn phases_cycle_through_the_day() {
        assert_eq!(TimePhase::from_index(0), TimePhase::Midnight);
        assert_eq!(TimePhase::from_index(1), TimePhase::Sunrise);
        assert_eq!(TimePhase::from_index(2), TimePhase::Noon);
        assert_eq!(TimePhase::from_index(3), TimePhase::Sunset);
        assert_eq!(TimePhase::from_index(4), TimePhase::Midnight);
        assert_eq!(TimePhase::from_index(7), TimePhase::Sunset);
    }

    #[test]
    fn phase_duration_follows_the_time_modifier() {
        assert_eq!(phase_duration_secs(1.0), Some(21_600)); // 24 h par jour
        assert_eq!(phase_duration_secs(2.0), Some(10_800));
        assert_eq!(phase_duration_secs(0.5), Some(43_200));
    }

    #[test]
    fn phase_duration_is_none_when_time_is_stopped_or_invalid() {
        assert_eq!(phase_duration_secs(0.0), None);
        assert_eq!(phase_duration_secs(-1.0), None);
        assert_eq!(phase_duration_secs(f64::NAN), None);
        assert_eq!(phase_duration_secs(f64::INFINITY), None);
    }

    #[test]
    fn phase_duration_is_never_zero() {
        // Un modificateur démesuré ne doit pas produire une durée de 0 s (division par zéro ensuite).
        assert_eq!(phase_duration_secs(1.0e9), Some(1));
    }

    #[test]
    fn phase_index_counts_elapsed_phases() {
        assert_eq!(phase_index_at(1_000, 1_000, 100), 0);
        assert_eq!(phase_index_at(1_099, 1_000, 100), 0);
        assert_eq!(phase_index_at(1_100, 1_000, 100), 1);
        assert_eq!(phase_index_at(1_950, 1_000, 100), 9);
    }

    #[test]
    fn phase_index_before_the_origin_is_zero() {
        assert_eq!(phase_index_at(500, 1_000, 100), 0);
    }

    #[test]
    fn phase_start_is_the_inverse_of_phase_index() {
        for index in [0u64, 1, 7, 1_000] {
            let start = phase_start(1_000, 100, index);
            assert_eq!(phase_index_at(start, 1_000, 100), index);
            assert_eq!(phase_index_at(start + 99, 1_000, 100), index);
        }
    }

    #[test]
    fn phase_start_does_not_overflow() {
        assert_eq!(phase_start(u64::MAX - 1, u64::MAX, u64::MAX), u64::MAX);
    }

    #[test]
    fn time_event_is_scheduled_at_the_start_of_its_phase() {
        let e = TimeEvent::new(ObjectId::new(), 1_000, 100, 5);
        assert_eq!(e.trigger_timestamp, 1_500);
        assert_eq!(e.phase_index, 5);
        assert_eq!((e.origin_secs, e.phase_duration_secs), (1_000, 100));
    }

    // ---- heure de l'univers ----

    #[test]
    fn the_universe_day_starts_at_midnight() {
        // Temps réel : 6 h de phase, journée de 24 h.
        assert_eq!(time_of_day(1_000, 1_000, 21_600), (0, 0, TimePhase::Midnight));
        assert_eq!(time_of_day(1_000 + 6 * 3600, 1_000, 21_600), (6, 0, TimePhase::Sunrise));
        assert_eq!(time_of_day(1_000 + 13 * 3600 + 30 * 60, 1_000, 21_600), (13, 30, TimePhase::Noon));
        assert_eq!(time_of_day(1_000 + 23 * 3600 + 59 * 60, 1_000, 21_600), (23, 59, TimePhase::Sunset));
        assert_eq!(time_of_day(1_000 + 24 * 3600, 1_000, 21_600), (0, 0, TimePhase::Midnight));
    }

    #[test]
    fn a_faster_universe_turns_faster() {
        // Modificateur ×2 : une journée en 12 h réelles ; 3 h réelles = 06:00.
        assert_eq!(time_of_day(3 * 3600, 0, 10_800), (6, 0, TimePhase::Sunrise));
    }

    #[test]
    fn before_the_origin_it_is_midnight() {
        assert_eq!(time_of_day(10, 1_000, 21_600), (0, 0, TimePhase::Midnight));
    }

    // ---- file d'événements ----

    #[test]
    fn only_due_events_are_drained() {
        let mut events = vec![event(100), event(200), event(300)];
        let due = drain_due_events(&mut events, 200);
        assert_eq!(triggers(&due), vec![100, 200]); // un événement pile à `now` est échu
        assert_eq!(triggers(&events), vec![300]);
    }

    #[test]
    fn nothing_is_drained_before_the_first_event() {
        let mut events = vec![event(100), event(200)];
        assert!(drain_due_events(&mut events, 99).is_empty());
        assert_eq!(triggers(&events), vec![100, 200]);
    }

    #[test]
    fn events_are_inserted_in_chronological_order() {
        let mut events = vec![event(100), event(300)];
        insert_sorted(&mut events, event(200));
        insert_sorted(&mut events, event(50));
        insert_sorted(&mut events, event(400));
        assert_eq!(triggers(&events), vec![50, 100, 200, 300, 400]);
    }

    #[test]
    fn delay_until_next_event() {
        assert_eq!(delay_until_next(&[], 1_000), None);
        assert_eq!(delay_until_next(&[event(1_500)], 1_000), Some(500));
        assert_eq!(delay_until_next(&[event(900)], 1_000), Some(0)); // en retard : tout de suite
    }

    // ---- scénarios du planificateur ----

    #[test]
    fn after_downtime_the_real_current_phase_is_announced_once() {
        // Phases de 100 s à partir de 1 000 s. L'événement attendu était la phase 5, mais le bot
        // n'a pas tourné pendant 4 phases : il se réveille à 1 910 s (phase 9).
        let (origin, duration) = (1_000u64, 100u64);
        let scheduled = TimeEvent::new(ObjectId::new(), origin, duration, 5);
        let now = 1_910;

        let announced = phase_index_at(now, origin, duration);
        assert_eq!(announced, 9);
        assert_eq!(TimePhase::from_index(announced), TimePhase::Sunrise);

        // Le suivant est dans le futur : pas de rafale d'annonces pour rattraper les phases manquées.
        let next = TimeEvent::new(scheduled.universe_id, origin, duration, announced + 1);
        assert_eq!(next.trigger_timestamp, 2_000);
        assert!(next.trigger_timestamp > now);
    }

    #[test]
    fn the_next_event_is_always_in_the_future() {
        let (origin, duration) = (1_000u64, 100u64);
        for now in [1_000u64, 1_001, 1_099, 1_100, 1_150, 5_000, 123_456] {
            let announced = phase_index_at(now, origin, duration);
            let next = TimeEvent::new(ObjectId::new(), origin, duration, announced + 1);
            assert!(next.trigger_timestamp > now, "now = {now}");
            assert!(next.trigger_timestamp - now <= duration, "now = {now}");
        }
    }

    // ---- choix du message du bot ----

    fn msg(id: u64, author: u64) -> (MessageId, UserId) {
        (MessageId::new(id), UserId::new(author))
    }

    #[test]
    fn the_most_recent_bot_message_is_picked() {
        let bot = UserId::new(7);
        let messages = [msg(30, 1), msg(20, 7), msg(10, 7), msg(40, 2)];
        assert_eq!(pick_bot_message_id(&messages, bot, None), Some(MessageId::new(20)));
    }

    #[test]
    fn the_message_order_does_not_matter() {
        let bot = UserId::new(7);
        let messages = [msg(10, 7), msg(20, 7), msg(15, 7)];
        assert_eq!(pick_bot_message_id(&messages, bot, None), Some(MessageId::new(20)));
    }

    #[test]
    fn a_message_already_tried_is_skipped() {
        let bot = UserId::new(7);
        let messages = [msg(20, 7), msg(10, 7)];
        assert_eq!(pick_bot_message_id(&messages, bot, Some(MessageId::new(20))), Some(MessageId::new(10)));
        assert_eq!(pick_bot_message_id(&[msg(20, 7)], bot, Some(MessageId::new(20))), None);
    }

    #[test]
    fn no_bot_message_means_nothing_to_edit() {
        let bot = UserId::new(7);
        assert_eq!(pick_bot_message_id(&[msg(10, 1), msg(20, 2)], bot, None), None);
        assert_eq!(pick_bot_message_id(&[], bot, None), None);
    }
}

/// Tests d'intégration du cycle d'annonce contre la vraie API REST Discord et un vrai MongoDB.
///
/// Variables : `MONGODB_*`, `DISCORD_TOKEN` (n'importe quelle valeur derrière le proxy
/// d'identifiants), `VERSEENGINE_TEST_GUILD_ID` (serveur où le bot peut gérer les salons et les
/// webhooks). Le test crée son propre salon et le supprime à la fin.
#[cfg(test)]
mod discord_integration {
    use super::*;
    use crate::database::db_namespace::{SERVERS_COLLECTION_NAME, VERSEENGINE_DB_NAME};
    use crate::database::server::{get_server_by_id, Server};
    use crate::test_support::{block_on, discord_http, random_id, TempChannel};
    use mongodb::bson::doc;
    use serenity::all::{CreateWebhook, ExecuteWebhook, Message};

    async fn history(http: &Http, channel: ChannelId) -> Vec<Message> {
        channel.messages(http, GetMessages::new().limit(100)).await.expect("cannot read the history")
    }

    async fn stored_id(server_id: u64) -> Option<u64> {
        get_server_by_id(server_id).await.unwrap().expect("server document").universal_time_message_id
    }

    /// Message posté par un webhook : le bot ne peut pas le modifier (403, code 50005).
    async fn foreign_message(http: &Http, webhook: &serenity::all::Webhook, content: &str) -> MessageId {
        webhook
            .execute(http, true, ExecuteWebhook::new().content(content))
            .await
            .expect("cannot execute the webhook")
            .expect("wait=true returns the message")
            .id
    }

    #[test]
    #[ignore = "integration test: needs MongoDB, DISCORD_TOKEN and VERSEENGINE_TEST_GUILD_ID; run with --ignored"]
    fn announcement_cycle_against_discord() {
        block_on(async {
            let http = discord_http();
            let bot = http.get_current_user().await.expect("REST access to Discord").id;
            let channel = TempChannel::create(&http, "verseengine-it-time").await;
            let server_id = random_id();
            let mut server = Server::default();
            server.server_id(server_id).universal_time_channel_id(channel.id.get());
            server.insert_server().await.expect("insert the test server");

            let result = std::panic::AssertUnwindSafe(scenario(&http, bot, server_id, channel.id));
            let outcome = futures::FutureExt::catch_unwind(result).await;

            crate::database::db_client::get_db_client()
                .await
                .database(VERSEENGINE_DB_NAME)
                .collection::<Server>(SERVERS_COLLECTION_NAME)
                .delete_one(doc! {"server_id": server_id.to_string()})
                .await
                .ok();
            channel.delete(&http).await;
            if let Err(panic) = outcome {
                std::panic::resume_unwind(panic);
            }
        });
    }

    async fn scenario(http: &Http, bot: UserId, server_id: u64, channel: ChannelId) {
        // 1) Premier passage : salon vide, rien de mémorisé -> un message est posté et mémorisé.
        announce_phase(http, bot, server_id, channel, None, "phase 1".into()).await;
        let messages = history(http, channel).await;
        assert_eq!(messages.len(), 1, "a single announcement is posted");
        let first = messages[0].id;
        assert_eq!(messages[0].author.id, bot);
        assert_eq!(messages[0].content, "phase 1");
        assert_eq!(stored_id(server_id).await, Some(first.get()), "the posted message is remembered");

        // 2) Message mémorisé -> il est modifié, aucun nouveau message.
        announce_phase(http, bot, server_id, channel, Some(first.get()), "phase 2".into()).await;
        let messages = history(http, channel).await;
        assert_eq!(messages.len(), 1);
        assert_eq!((messages[0].id, messages[0].content.as_str()), (first, "phase 2"));

        // 3) Identifiant perdu (serveur antérieur au champ) -> le message est retrouvé dans
        //    l'historique, modifié et de nouveau mémorisé.
        crate::database::server::set_universal_time_message_id(server_id, None).await.unwrap();
        announce_phase(http, bot, server_id, channel, None, "phase 3".into()).await;
        let messages = history(http, channel).await;
        assert_eq!(messages.len(), 1);
        assert_eq!((messages[0].id, messages[0].content.as_str()), (first, "phase 3"));
        assert_eq!(stored_id(server_id).await, Some(first.get()), "the message found again is remembered");

        // 4) Message mémorisé supprimé à la main (404) -> nouveau message, mémorisé.
        channel.delete_message(http, first).await.unwrap();
        announce_phase(http, bot, server_id, channel, Some(first.get()), "phase 4".into()).await;
        let messages = history(http, channel).await;
        assert_eq!(messages.len(), 1);
        let second = messages[0].id;
        assert_ne!(second, first);
        assert_eq!(messages[0].content, "phase 4");
        assert_eq!(stored_id(server_id).await, Some(second.get()));

        // 5) L'identifiant mémorisé désigne un message non modifiable (403) et un message du bot
        //    existe -> le message du bot est modifié, l'identifiant corrigé, l'autre supprimé.
        let webhook = channel.create_webhook(http, CreateWebhook::new("verseengine-it")).await.expect("create a webhook");
        let foreign = foreign_message(http, &webhook, "not editable by the bot").await;
        announce_phase(http, bot, server_id, channel, Some(foreign.get()), "phase 5".into()).await;
        let messages = history(http, channel).await;
        assert_eq!(messages.len(), 1, "the non-editable message is removed");
        assert_eq!((messages[0].id, messages[0].content.as_str()), (second, "phase 5"));
        assert_eq!(stored_id(server_id).await, Some(second.get()));

        // 6) Message non modifiable mémorisé et plus aucun message du bot -> remplacement par un
        //    nouveau message, mémorisé, et l'ancien est supprimé.
        channel.delete_message(http, second).await.unwrap();
        let foreign = foreign_message(http, &webhook, "still not editable").await;
        announce_phase(http, bot, server_id, channel, Some(foreign.get()), "phase 6".into()).await;
        let messages = history(http, channel).await;
        assert_eq!(messages.len(), 1);
        let third = messages[0].id;
        assert_eq!(messages[0].author.id, bot);
        assert_eq!(messages[0].content, "phase 6");
        assert_eq!(stored_id(server_id).await, Some(third.get()));

        webhook.delete(http).await.ok();
    }
}
