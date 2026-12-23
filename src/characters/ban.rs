//! # Bannissement d'un joueur d'un univers
//!
//! Un modérateur bannit un joueur depuis la fenêtre « Joueurs » de l'activité, pour une durée
//! (temporaire) ou sans fin (définitif). Tant qu'il est banni, le joueur ne joue plus :
//!
//! - sur Discord, il perd le rôle « joueur » des serveurs de l'univers et l'accès à sa position
//!   (rôle du lieu ou salon de la route) ; ses commandes sont refusées, sauf celles qui
//!   concernent ses données (voir [`OPEN_COMMANDS`]) ;
//! - dans l'activité, seules la session, sa fiche, l'envoi de ses données et la suppression de son
//!   personnage restent ouverts (voir [`open_path`]).
//!
//! Il quitte la propriété ou la navette où il est, puis son groupe, et s'arrête là où il est : un groupe qui voyage ne l'emmène pas (le voyage
//! lui rendrait l'accès aux lieux). Le bannissement s'annule à tout moment ; un bannissement
//! temporaire est levé tout seul à son échéance ([`run_sweeper`]). La levée rend les rôles
//! « joueur » retirés et l'accès à la position actuelle.
//!
//! Les bannissements actifs sont gardés en mémoire (lus au démarrage) : l'activité les vérifie à
//! chaque requête sans lire la base.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, RwLock};
use std::time::Duration;

use futures::TryStreamExt;
use mongodb::bson::{doc, oid::ObjectId};
use mongodb::options::IndexOptions;
use mongodb::IndexModel;
use serde::{Deserialize, Serialize};
use serenity::all::{CreateMessage, GuildId, Http, RoleId, UserId};

use crate::database::db_client::get_db_client;
use crate::database::db_namespace::VERSEENGINE_DB_NAME;
use crate::discord::poise_structs::Error;

pub const COLLECTION: &str = "bans";

/// Durée la plus courte et la plus longue d'un bannissement temporaire.
pub const MIN_DURATION_SECS: i64 = 60;
pub const MAX_DURATION_SECS: i64 = 10 * 365 * 24 * 3600;
/// Motif : longueur maximale (caractères).
pub const MAX_REASON: usize = 500;

/// Commandes Discord permises à un joueur banni : ses données et la licence.
pub const OPEN_COMMANDS: &[&str] = &["my_data", "license", "help"];

/// Un bannissement. Les identifiants Discord sont en texte, comme ailleurs dans la base.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Ban {
    #[serde(rename = "_id")]
    pub id: ObjectId,
    pub universe_id: ObjectId,
    pub user_id: String,
    pub by: String,
    #[serde(default)]
    pub reason: String,
    pub created_at: i64,
    /// Échéance (secondes UNIX) ; `None` : définitif.
    #[serde(default)]
    pub until: Option<i64>,
    /// Rôles « joueur » retirés, `(serveur, rôle)`, rendus à la levée.
    #[serde(default)]
    pub removed_roles: Vec<(String, String)>,
}

impl Ban {
    pub fn is_active(&self, now: i64) -> bool { self.until.is_none_or(|u| u > now) }
}

/// Ce que le joueur (ou un modérateur) voit d'un bannissement.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct BanView {
    pub until: Option<i64>,
    pub reason: String,
    pub created_at: i64,
}

impl From<&Ban> for BanView {
    fn from(b: &Ban) -> Self { BanView { until: b.until, reason: b.reason.clone(), created_at: b.created_at } }
}

fn now() -> i64 { chrono::Utc::now().timestamp() }

/// Bannissements connus, par (univers, joueur).
static ACTIVE: LazyLock<RwLock<HashMap<(ObjectId, u64), Ban>>> = LazyLock::new(Default::default);

fn remember(ban: Ban) {
    let Ok(user) = ban.user_id.parse::<u64>() else { return };
    ACTIVE.write().unwrap().insert((ban.universe_id, user), ban);
}

pub(crate) fn forget(universe_id: ObjectId, user_id: u64) { ACTIVE.write().unwrap().remove(&(universe_id, user_id)); }

/// Bannissement en cours de `user_id` dans l'univers, s'il y en a un.
pub fn active(universe_id: ObjectId, user_id: u64) -> Option<Ban> {
    let now = now();
    ACTIVE.read().unwrap().get(&(universe_id, user_id)).filter(|b| b.is_active(now)).cloned()
}

pub fn view(universe_id: ObjectId, user_id: u64) -> Option<BanView> { active(universe_id, user_id).as_ref().map(BanView::from) }

/// `user_id` est banni d'au moins un univers (test rapide avant de chercher lequel).
pub fn banned_somewhere(user_id: u64) -> bool {
    let now = now();
    ACTIVE.read().unwrap().iter().any(|((_, u), b)| *u == user_id && b.is_active(now))
}

/// Univers dont `user_id` est banni en ce moment.
pub fn banned_universes(user_id: u64) -> Vec<ObjectId> {
    let now = now();
    ACTIVE.read().unwrap().iter().filter(|((_, u), b)| *u == user_id && b.is_active(now)).map(|((universe, _), _)| *universe).collect()
}

/// Routes de l'activité (sans `/api`) qui restent ouvertes à un joueur banni.
pub fn open_path(path: &str) -> bool {
    let path = path.strip_prefix("/api").unwrap_or(path);
    matches!(path, "/me" | "/me/session" | "/me/character" | "/me/data" | "/me/character/delete" | "/ws" | "/client-error") || path.starts_with("/i18n/")
}

/// Commande Discord permise à un joueur banni.
pub fn open_command(name: &str) -> bool { OPEN_COMMANDS.contains(&name) }

/// Bouton, menu ou fenêtre permis à un joueur banni : supprimer sa fiche.
pub fn open_component(custom_id: &str) -> bool { custom_id == "create_character__delete_character" }

/// Membres d'un groupe qui reçoivent l'accès à son arrivée : pas les bannis de l'univers.
pub fn not_banned(universe_id: ObjectId, members: &[u64]) -> Vec<u64> {
    members.iter().copied().filter(|&m| active(universe_id, m).is_none()).collect()
}

/// Échéance d'un bannissement de `duration` secondes (`None` : définitif).
pub fn until_of(now: i64, duration: Option<i64>) -> Result<Option<i64>, &'static str> {
    match duration {
        None => Ok(None),
        Some(d) if (MIN_DURATION_SECS..=MAX_DURATION_SECS).contains(&d) => Ok(Some(now + d)),
        Some(_) => Err("ban__bad_duration"),
    }
}

/// Motif nettoyé, ou l'erreur s'il est trop long.
pub fn clean_reason(reason: &str) -> Result<String, &'static str> {
    let reason = reason.trim();
    if reason.chars().count() > MAX_REASON {
        return Err("ban__reason_too_long");
    }
    Ok(reason.to_string())
}

fn collection() -> impl std::future::Future<Output = mongodb::Collection<Ban>> {
    async { get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<Ban>(COLLECTION) }
}

/// Un seul bannissement par joueur et par univers.
pub async fn ensure_indexes() {
    let index = IndexModel::builder().keys(doc! { "universe_id": 1, "user_id": 1 }).options(IndexOptions::builder().unique(true).build()).build();
    if let Err(e) = collection().await.create_index(index).await {
        tracing::warn!(error = %e, "bannissements : index impossible");
    }
}

/// Relit tous les bannissements en mémoire.
pub async fn load() -> mongodb::error::Result<()> {
    let all: Vec<Ban> = collection().await.find(doc! {}).await?.try_collect().await?;
    let mut map = ACTIVE.write().unwrap();
    map.clear();
    for b in all {
        if let Ok(user) = b.user_id.parse::<u64>() {
            map.insert((b.universe_id, user), b);
        }
    }
    Ok(())
}

async fn universe_servers(universe_id: ObjectId) -> Result<Vec<crate::database::server::Server>, Error> {
    Ok(crate::database::universe::get_servers_from_universe(&universe_id).await?.try_collect().await?)
}

/// Bannit `user_id` de l'univers (ou change le bannissement en cours). `guild_id` : serveur de
/// l'univers d'où vient la décision (annonce du départ du groupe). `duration` : secondes,
/// `None` pour un bannissement définitif.
pub async fn ban(http: &Arc<Http>, guild_id: u64, universe_id: ObjectId, user_id: u64, by: u64, reason: &str, duration: Option<i64>, locale: &str) -> Result<&'static str, Error> {
    if user_id == by {
        return Err("ban__self".into());
    }
    let reason = clean_reason(reason)?;
    let now = now();
    let until = until_of(now, duration)?;
    let universe = crate::database::universe::get_universe_by_id(universe_id).await?.ok_or("ban__not_found")?;
    if universe.creator_id == user_id {
        return Err("ban__creator".into());
    }
    let character = crate::database::characters::get_character_by_user_id(universe_id, user_id).await?.ok_or("ban__no_character")?;
    // Deux modérateurs au même instant : le second change le bannissement du premier (audit n°8, F17).
    let _one = SAVING.lock((universe_id, user_id)).await;
    let already = active(universe_id, user_id);

    // Enregistré avant tout le reste : ce qui se termine pendant ce temps (navette, effraction,
    // voyage) ne lui rend plus aucun accès (audit n°5, D6 et D7).
    let mut ban = Ban {
        id: already.as_ref().map_or_else(ObjectId::new, |b| b.id),
        universe_id,
        user_id: user_id.to_string(),
        by: by.to_string(),
        reason: reason.clone(),
        created_at: now,
        until,
        removed_roles: already.as_ref().map(|b| b.removed_roles.clone()).unwrap_or_default(),
    };
    save(&ban).await?;
    remember(ban.clone());

    // Ce qui suppose d'être en jeu s'arrête : échange, vol, propriété, navette, groupe, voyage.
    let _ = crate::trade::service::cancel_for(universe_id, user_id).await;
    let _ = crate::theft::service::cancel_for(universe_id, user_id).await;
    crate::property::service::expel_banned(universe_id, user_id).await;
    if let Err(e) = crate::shuttle::runner::put_off(universe_id, user_id).await {
        tracing::warn!(error = %e, "bannissement : descente de navette impossible");
    }
    leave_group(http, guild_id, universe_id, user_id, &character.name, locale).await;

    // Accès Discord retirés (sauf s'ils l'ont déjà été par un bannissement en cours).
    if already.is_none() {
        if let Ok(Some(group)) = crate::database::travel::get_group_of_user(universe_id, user_id).await {
            revoke_position(http, &group, user_id).await;
        }
        ban.removed_roles = remove_player_roles(http, universe_id, user_id).await;
        save(&ban).await?;
        remember(ban.clone());
    }

    crate::audit::Audit::new(universe_id, "character.ban")
        .by(by)
        .target("player", user_id, character.name.clone())
        .detail("until", until.map(|u| u.to_string()).unwrap_or_else(|| "permanent".into()))
        .detail("reason", reason.clone())
        .record();
    let dm = match until {
        Some(u) => crate::tr_locale!(locale, "ban__dm_temporary", universe: universe.name.clone(), until: format!("<t:{u}:F>"), reason: reason_text(locale, &reason)),
        None => crate::tr_locale!(locale, "ban__dm_permanent", universe: universe.name.clone(), reason: reason_text(locale, &reason)),
    };
    send_dm(http, user_id, dm).await;
    notify(universe_id, user_id);
    Ok(if already.is_some() { "ban__updated" } else { "ban__done" })
}

/// Un bannissement à la fois par joueur et par univers.
static SAVING: crate::utility::keyed::Locks<(ObjectId, u64)> = crate::utility::keyed::Locks::new();

/// L'identifiant du document en base ne change jamais : il n'est posé qu'à la création.
async fn save(ban: &Ban) -> mongodb::error::Result<()> {
    let key = doc! { "universe_id": ban.universe_id, "user_id": ban.user_id.clone() };
    let mut fields = mongodb::bson::to_document(ban)?;
    let id = fields.remove("_id").unwrap_or_else(|| ObjectId::new().into());
    collection().await.update_one(key, doc! { "$set": fields, "$setOnInsert": { "_id": id } }).upsert(true).await.map(|_| ())
}

/// Lève le bannissement de `user_id` (`by` : `None` à l'échéance). Rend les rôles « joueur »
/// retirés et l'accès à la position actuelle, si le personnage existe encore.
pub async fn unban(http: &Arc<Http>, universe_id: ObjectId, user_id: u64, by: Option<u64>, locale: &str) -> Result<&'static str, Error> {
    let found = collection().await.find_one_and_delete(doc! { "universe_id": universe_id, "user_id": user_id.to_string() }).await?;
    forget(universe_id, user_id);
    let Some(ban) = found else { return Err("ban__not_banned".into()) };

    let character = crate::database::characters::get_character_by_user_id(universe_id, user_id).await.ok().flatten();
    if character.is_some() {
        for (guild, role) in &ban.removed_roles {
            if let (Ok(g), Ok(r)) = (guild.parse::<u64>(), role.parse::<u64>()) {
                if let Err(e) = http.add_member_role(GuildId::new(g), UserId::new(user_id), RoleId::new(r), Some("VerseEngine : fin du bannissement")).await {
                    tracing::warn!(error = %e, "fin de bannissement : rôle joueur non rendu");
                }
            }
        }
        if let Ok(Some(group)) = crate::database::travel::get_group_of_user(universe_id, user_id).await {
            grant_position(http, &group, user_id).await;
        }
    }

    let mut audit = crate::audit::Audit::new(universe_id, "character.unban").target("player", user_id, character.map(|c| c.name).unwrap_or_default());
    audit = match by {
        Some(by) => audit.by(by),
        None => audit.detail("source", "expired"),
    };
    audit.record();
    let universe = crate::database::universe::get_universe_by_id(universe_id).await.ok().flatten().map(|u| u.name).unwrap_or_default();
    send_dm(http, user_id, crate::tr_locale!(locale, "ban__dm_lifted", universe: universe)).await;
    notify(universe_id, user_id);
    Ok("ban__lifted")
}

fn reason_text(locale: &str, reason: &str) -> String {
    if reason.is_empty() { crate::tr_locale!(locale, "ban__no_reason") } else { reason.to_string() }
}

/// Quitte son groupe (les autres continuent) et s'arrête s'il voyage. Au mieux : un échec (navette
/// en route, par exemple) n'empêche pas le bannissement.
async fn leave_group(http: &Arc<Http>, guild_id: u64, universe_id: ObjectId, user_id: u64, name: &str, locale: &str) {
    use crate::travel::service::{Actor, Announce};
    let Ok(Some(group)) = crate::database::travel::get_group_of_user(universe_id, user_id).await else { return };
    if group.members.len() > 1 {
        let actor = Actor { user_id, fallback_name: name, locale };
        if let Err(e) = crate::travel::service::leave(http, guild_id, actor, Announce::AtPosition).await {
            tracing::warn!(error = %e, "bannissement : départ du groupe impossible");
        }
    }
    if let Ok(Some(g)) = crate::database::travel::get_group_of_user(universe_id, user_id).await {
        if g.is_in_move {
            let _ = crate::travel::logic::stop_travel(universe_id, user_id).await;
        }
    }
}

/// Retire l'accès à la position (rôle du lieu, ou salon de la route).
async fn revoke_position(http: &Arc<Http>, group: &crate::database::travel::TravelGroup, user_id: u64) {
    use crate::teleport::service::PreviousAccess;
    match crate::teleport::service::previous_access(group).await {
        Ok(PreviousAccess::PlaceRole { server_id, role_id }) => crate::travel::logic::manage_roles(http.clone(), server_id, user_id, None, Some(role_id)).await,
        Ok(PreviousAccess::Road { channel_id }) => crate::travel::logic::revoke_road_access(http, channel_id, user_id).await,
        _ => {}
    }
}

/// Rend l'accès à la position actuelle.
async fn grant_position(http: &Arc<Http>, group: &crate::database::travel::TravelGroup, user_id: u64) {
    use crate::teleport::service::PreviousAccess;
    match crate::teleport::service::previous_access(group).await {
        Ok(PreviousAccess::PlaceRole { server_id, role_id }) => crate::travel::logic::manage_roles(http.clone(), server_id, user_id, Some(role_id), None).await,
        Ok(PreviousAccess::Road { channel_id }) => crate::travel::logic::grant_road_access(http, channel_id, user_id).await,
        _ => {}
    }
}

/// Retire le rôle « joueur » sur chaque serveur de l'univers où le membre l'a ; renvoie ceux
/// retirés.
async fn remove_player_roles(http: &Arc<Http>, universe_id: ObjectId, user_id: u64) -> Vec<(String, String)> {
    let mut removed = Vec::new();
    let Ok(servers) = universe_servers(universe_id).await else { return removed };
    for server in servers {
        let Some(role) = server.player_role_id.as_ref().map(|r| r.id) else { continue };
        let Ok(member) = http.get_member(GuildId::new(server.server_id), UserId::new(user_id)).await else { continue };
        if !member.roles.iter().any(|r| r.get() == role) {
            continue;
        }
        match http.remove_member_role(GuildId::new(server.server_id), UserId::new(user_id), RoleId::new(role), Some("VerseEngine : bannissement")).await {
            Ok(()) => removed.push((server.server_id.to_string(), role.to_string())),
            Err(e) => tracing::warn!(error = %e, "bannissement : rôle joueur non retiré"),
        }
    }
    removed
}

async fn send_dm(http: &Http, user_id: u64, content: String) {
    let Ok(channel) = UserId::new(user_id).create_dm_channel(http).await else { return };
    let _ = channel.send_message(http, CreateMessage::new().content(content)).await;
}

/// Le joueur relit sa session ; la fenêtre « Joueurs » des modérateurs se relit.
fn notify(universe_id: ObjectId, user_id: u64) {
    crate::activity::events::notify_player(crate::activity::events::EventKind::AccessUpdated, universe_id, user_id);
    crate::activity::events::notify_bans_changed(universe_id);
}

/// Tâche de fond, lancée une fois au démarrage : index, lecture des bannissements, puis levée des
/// bannissements temporaires échus, toutes les minutes.
pub async fn run_sweeper() {
    ensure_indexes().await;
    if let Err(e) = load().await {
        tracing::warn!(error = %e, "bannissements : lecture impossible");
    }
    let mut tick = tokio::time::interval(Duration::from_secs(60));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let now = now();
        let due: Vec<(ObjectId, u64)> = ACTIVE.read().unwrap().iter().filter(|(_, b)| !b.is_active(now)).map(|(k, _)| *k).collect();
        if due.is_empty() {
            continue;
        }
        let Some(http) = crate::travel::logic::HTTP_CLIENT.lock().await.clone() else { continue };
        for (universe_id, user_id) in due {
            let locale = locale_of(&http, universe_id).await;
            if let Err(e) = unban(&http, universe_id, user_id, None, &locale).await {
                tracing::warn!(error = %e, "fin de bannissement impossible");
            }
        }
    }
}

/// Langue d'un serveur de l'univers (messages privés de levée).
async fn locale_of(http: &Http, universe_id: ObjectId) -> String {
    match universe_servers(universe_id).await.ok().and_then(|s| s.first().map(|s| s.server_id)) {
        Some(guild) => crate::place::create_place_sub_command::guild_locale(http, guild).await,
        None => "fr".to_string(),
    }
}

/// Joueur banni de l'univers relié au serveur `guild_id` (commandes Discord).
pub async fn banned_in_guild(guild_id: u64, user_id: u64) -> bool {
    if !banned_somewhere(user_id) {
        return false;
    }
    match crate::database::server::get_server_by_id(guild_id).await {
        Ok(Some(server)) => active(server.universe_id, user_id).is_some(),
        _ => false,
    }
}

#[cfg(test)]
pub fn remember_for_tests(universe_id: ObjectId, user_id: u64) {
    remember(Ban { id: ObjectId::new(), universe_id, user_id: user_id.to_string(), by: "1".into(), reason: String::new(), created_at: 0, until: None, removed_roles: vec![] });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ban(until: Option<i64>) -> Ban {
        Ban { id: ObjectId::new(), universe_id: ObjectId::new(), user_id: "7".into(), by: "1".into(), reason: String::new(), created_at: 0, until, removed_roles: vec![] }
    }

    #[test]
    fn a_temporary_ban_ends_at_its_deadline() {
        assert!(ban(None).is_active(i64::MAX));
        assert!(ban(Some(100)).is_active(99));
        assert!(!ban(Some(100)).is_active(100));
    }

    #[test]
    fn durations_are_bounded() {
        assert_eq!(until_of(1000, None), Ok(None));
        assert_eq!(until_of(1000, Some(3600)), Ok(Some(4600)));
        assert_eq!(until_of(1000, Some(10)), Err("ban__bad_duration"));
        assert_eq!(until_of(1000, Some(MAX_DURATION_SECS + 1)), Err("ban__bad_duration"));
        assert_eq!(clean_reason("  triche  "), Ok("triche".into()));
        assert!(clean_reason(&"x".repeat(MAX_REASON + 1)).is_err());
    }

    #[test]
    fn a_banned_player_keeps_his_data_routes_only() {
        for open in ["/me/session", "/api/me/session", "/me/character", "/me/data", "/me/character/delete", "/i18n/fr", "/ws"] {
            assert!(open_path(open), "{open}");
        }
        for closed in ["/me/travel", "/me/travel/start", "/map", "/me/inventory", "/me/character_request", "/admin/players"] {
            assert!(!open_path(closed), "{closed}");
        }
        assert!(open_command("my_data"));
        assert!(!open_command("travel"));
    }

    #[test]
    fn the_cache_answers_for_the_right_universe_and_player() {
        let mut b = ban(None);
        b.user_id = "424242".into();
        let u = b.universe_id;
        remember(b);
        assert!(active(u, 424242).is_some());
        assert!(active(ObjectId::new(), 424242).is_none());
        assert!(active(u, 1).is_none());
        assert!(banned_somewhere(424242));
        forget(u, 424242);
        assert!(active(u, 424242).is_none());
    }

    /// Un banni ne garde que la suppression de sa fiche parmi les boutons, et n'est pas emmené
    /// par son groupe (C2).
    #[test]
    fn a_banned_player_gets_no_button_and_no_access_on_arrival() {
        assert!(open_component("create_character__delete_character"));
        for closed in ["create_character__submit_character", "item_consume:select:a:b:0", "travel_destination_select", "inv:next:a:b:0", "theft:stop:1"] {
            assert!(!open_component(closed), "{closed}");
        }
        let mut b = ban(None);
        b.user_id = "434343".into();
        let u = b.universe_id;
        remember(b);
        assert_eq!(not_banned(u, &[1, 434343, 2]), vec![1, 2]);
        assert_eq!(not_banned(ObjectId::new(), &[434343]), vec![434343], "another universe");
        forget(u, 434343);
    }
}

#[cfg(test)]
mod audit8_tests {
    use super::*;
    use crate::item::eco_test_support as eco;
    use crate::test_support::{block_on, random_id};

    /// Audit n°8, F17 : deux modérateurs bannissent au même instant, sans erreur ; un seul
    /// bannissement en base, qui se lève.
    #[test]
    #[ignore = "needs MongoDB"]
    fn two_bans_at_once_make_one() {
        block_on(async {
            ensure_indexes().await;
            let http = eco::fake_discord(5).await;
            let (u, guild) = eco::universe().await;
            let user = random_id();
            eco::player(u, user, 5).await;
            let (a, b) = tokio::join!(ban(&http, guild, u, user, 2, "a", None, "fr"), ban(&http, guild, u, user, 3, "b", Some(3600), "fr"));
            let mut done = [a.unwrap(), b.unwrap()];
            done.sort();
            assert_eq!(done, ["ban__done", "ban__updated"]);
            // Enregistré avec un autre identifiant (mémoire vidée entre-temps) : pas d'erreur non plus.
            let mut other = active(u, user).unwrap();
            other.id = ObjectId::new();
            save(&other).await.unwrap();
            assert_eq!(collection().await.count_documents(doc! { "universe_id": u }).await.unwrap(), 1);
            unban(&http, u, user, Some(2), "fr").await.unwrap();
            crate::erasure::erase_universe(u).await.unwrap();
        });
    }
}
