//! # Service de vol partagé
//!
//! Toute la logique du vol sans `poise::Context` : la commande `/steal`, le bouton
//! **S'opposer** du salon du lieu et l'API de l'activité (`activity::theft_api`) appellent ces
//! mêmes fonctions (voir `docs/activity/THEFT_SPEC.md`).
//!
//! Sécurité :
//! - un vol **se termine** en supprimant son document avec l'état attendu dans le filtre
//!   (`find_one_and_delete`) : seule la première fin (validation, opposition, abandon,
//!   expiration) l'obtient, les autres trouvent le vol déjà terminé ;
//! - la validation est une **transaction** MongoDB : suppression du vol (seulement s'il est encore
//!   ouvert), puis retrait de chaque ligne (quantité complète exigée, objet non protégé revérifié
//!   dans la transaction) et ajout au voleur. Deux validations concurrentes ne prennent qu'une fois
//!   (la seconde entre en conflit d'écriture, recommence et ne trouve plus le vol) ; une quantité
//!   manquante annule tout et le vol reste ouvert ;
//! - lancer un vol prend le verrou d'occupation du voleur (`occupation::lock`) ; un index unique
//!   partiel garantit en base un seul vol par voleur et par cible ;
//! - **anonymat** (D3) : le nom du voleur n'est renvoyé que par [`oppose`] (à l'opposant) ; les
//!   vues des témoins ([`TheftStateView::alerts`]) et le message du salon ne le contiennent pas.
//!
//! Les erreurs sont des clés Fluent (`theft__…`).

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use mongodb::bson::doc;
use mongodb::bson::oid::ObjectId;
use once_cell::sync::Lazy;

use crate::activity::events::{notify_users, EventKind};
use crate::audit::{Audit, Dir};
use crate::database::characters::get_character_by_user_id;
use crate::database::inventory::{HolderType, Inventory};
use crate::database::thefts::{self, Theft, TheftStatus, TheftTarget};
use crate::database::tool::Tool;
use crate::database::travel::get_groups_at_place;
use crate::discord::poise_structs::Error;
use crate::occupation;
use crate::theft::logic::{self, Outcome, LAST_SHOWN_SECS};
use crate::trade::service::{commit, place_of, TRANSACTION_ATTEMPTS};

pub use crate::trade::service::{now_secs, player_name};

// ---------------------------------------------------------------------------
// Dernier résultat du voleur (en mémoire : le vol est supprimé à la fin)
// ---------------------------------------------------------------------------

static LAST: Lazy<Mutex<HashMap<(ObjectId, u64), (Outcome, u64)>>> = Lazy::new(Default::default);
const MAX_LAST: usize = 10_000;

fn remember_last(theft: &Theft, outcome: Outcome, now: u64) {
    let mut map = LAST.lock().unwrap_or_else(|p| p.into_inner());
    if map.len() >= MAX_LAST {
        map.retain(|_, (_, at)| at.saturating_add(LAST_SHOWN_SECS) > now);
        if map.len() >= MAX_LAST {
            map.clear();
        }
    }
    map.insert((theft.universe_id, theft.thief_id), (outcome, now));
}

/// Résultat du dernier vol du joueur, s'il date de moins de [`LAST_SHOWN_SECS`].
pub fn last_of(universe_id: ObjectId, user_id: u64, now: u64) -> Option<(Outcome, u64)> {
    LAST.lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&(universe_id, user_id))
        .copied()
        .filter(|(_, at)| at.saturating_add(LAST_SHOWN_SECS) > now)
}

// ---------------------------------------------------------------------------
// Occupation, présence
// ---------------------------------------------------------------------------

/// Le joueur est-il le voleur d'un vol en cours ? (`occupation::busy`)
pub async fn is_stealing(universe_id: ObjectId, user_id: u64) -> mongodb::error::Result<bool> {
    Ok(thefts::of_thief(universe_id, user_id).await?.is_some_and(|t| logic::phase(&t, now_secs()).is_some()))
}

/// Refuse une action (utiliser, consommer ou poser un objet, gestion de groupe, échange…)
/// pendant un vol : `theft__busy`.
pub async fn ensure_not_stealing(universe_id: ObjectId, user_id: u64) -> Result<(), Error> {
    if is_stealing(universe_id, user_id).await? {
        return Err("theft__busy".into());
    }
    Ok(())
}

/// Même chose à partir du personnage.
pub async fn ensure_character_not_stealing(universe_id: ObjectId, character_id: ObjectId) -> Result<(), Error> {
    match crate::database::characters::get_character_by_id(character_id).await? {
        Some(c) => ensure_not_stealing(universe_id, c.user_id).await,
        None => Ok(()),
    }
}

/// Joueurs présents au lieu : membres des groupes arrêtés dans ce lieu.
pub async fn present_players(universe_id: ObjectId, place_id: u64) -> Result<Vec<u64>, Error> {
    let mut out: Vec<u64> = get_groups_at_place(universe_id, place_id).await?.into_iter().filter(|g| !g.is_in_move).flat_map(|g| g.members).collect();
    out.sort_unstable();
    out.dedup();
    Ok(out)
}

/// Joueurs à prévenir d'un changement du vol (présents, voleur, victime).
async fn witnesses_of(theft: &Theft) -> Vec<u64> {
    let present = present_players(theft.universe_id, theft.place_id).await.unwrap_or_default();
    logic::witnesses(&present, theft.thief_id, theft.target.victim())
}

async fn publish(theft: &Theft) {
    notify_users(EventKind::TheftUpdated, theft.universe_id, witnesses_of(theft).await);
}

/// Entrée du journal (`theft.*`) : lieu, cible (joueur ou contenant) ; le voleur en acteur, ou
/// en détail `thief` quand l'acteur est un autre (opposant, victime) ou le bot. Le journal est
/// réservé aux admins : il ne contredit pas l'anonymat du vol.
fn audit(theft: &Theft, kind: &str, actor: Option<u64>) -> Audit {
    let a = Audit::new(theft.universe_id, kind).at_place(theft.place_id).detail("theft_id", theft._id.to_hex());
    let a = match theft.target {
        TheftTarget::Player { user_id } => a.target_player(user_id),
        TheftTarget::Container { tool_id } => a.target("container", tool_id.to_hex(), ""),
    };
    match actor {
        Some(user) if user == theft.thief_id => a.by(user),
        Some(user) => a.by(user).detail_id("thief", theft.thief_id),
        None => a.detail_id("thief", theft.thief_id),
    }
}

/// Nom affiché de la cible : personnage ou contenant.
pub async fn target_name(theft: &Theft) -> String {
    match theft.target {
        TheftTarget::Player { user_id } => player_name(theft.universe_id, user_id).await.unwrap_or_else(|_| format!("<@{user_id}>")),
        TheftTarget::Container { tool_id } => Tool::get_by_id(theft.universe_id, tool_id).await.ok().flatten().map(|t| t.name).unwrap_or_else(|| "?".into()),
    }
}

// ---------------------------------------------------------------------------
// Fin d'un vol
// ---------------------------------------------------------------------------

/// Après la suppression du vol (par celui qui l'a obtenue) : résultat retenu pour le voleur,
/// témoins prévenus (l'alerte disparaît), message du salon supprimé, voleur prévenu sur Discord
/// d'un échec ou d'une expiration. Aucune trace dans le salon.
async fn finish(theft: &Theft, outcome: Outcome, now: u64) {
    remember_last(theft, outcome, now);
    publish(theft).await;
    let http = crate::travel::logic::HTTP_CLIENT.lock().await.clone();
    if let Some(http) = http {
        let theft = theft.clone();
        tokio::spawn(async move {
            crate::theft::notify::remove_alert(&http, &theft).await;
            if matches!(outcome, Outcome::Failed | Outcome::Expired) {
                crate::theft::notify::tell_thief(&http, &theft, outcome).await;
            }
        });
    }
}

/// Termine un vol expiré (s'il l'est toujours). Vrai si c'est cet appel qui l'a terminé.
async fn expire(theft: &Theft, now: u64) -> mongodb::error::Result<bool> {
    let filter = doc! {"_id": theft._id, "closes_at": {"$lte": now as i64}};
    match thefts::delete_if(filter).await? {
        Some(t) => {
            finish(&t, Outcome::Expired, now).await;
            audit(&t, "theft.expire", None).record();
            Ok(true)
        }
        None => Ok(false),
    }
}

/// Vol `id` de l'univers, encore en cours (expiration appliquée).
async fn load(universe_id: ObjectId, id: ObjectId, now: u64) -> Result<Theft, Error> {
    let theft = thefts::get(universe_id, id).await?.ok_or("theft__not_found")?;
    if logic::phase(&theft, now).is_none() {
        expire(&theft, now).await?;
        return Err("theft__expired".into());
    }
    Ok(theft)
}

/// Vol en cours de `user_id` (voleur), expiration appliquée.
async fn current_of(universe_id: ObjectId, user_id: u64, now: u64) -> Result<Option<Theft>, Error> {
    match thefts::of_thief(universe_id, user_id).await? {
        Some(t) if logic::phase(&t, now).is_none() => {
            expire(&t, now).await?;
            Ok(None)
        }
        other => Ok(other),
    }
}

/// Vol en cours du joueur (commande `/steal` sans identifiant), sinon `theft__not_found`.
pub async fn active(universe_id: ObjectId, user_id: u64, now: u64) -> Result<Theft, Error> {
    current_of(universe_id, user_id, now).await?.ok_or_else(|| "theft__not_found".into())
}

// ---------------------------------------------------------------------------
// Vues
// ---------------------------------------------------------------------------

/// Ce que voit un joueur : son vol (s'il est le voleur), les vols en cours dans son lieu (alertes,
/// sauf les siens et ceux qu'il ignore) et le résultat de son dernier vol.
#[derive(Debug, Clone, Default)]
pub struct TheftStateView {
    pub mine: Option<Theft>,
    pub alerts: Vec<Theft>,
    pub last: Option<(Outcome, u64)>,
}

pub async fn state(universe_id: ObjectId, user_id: u64, now: u64) -> Result<TheftStateView, Error> {
    let mine = current_of(universe_id, user_id, now).await?;
    let mut alerts = Vec::new();
    // La victime voit le vol qui la vise, même si elle a quitté le lieu.
    let mine_as_victim = thefts::targeting(universe_id, &TheftTarget::Player { user_id }).await?;
    let here = match place_of(universe_id, user_id).await? {
        Some(place) => thefts::at_place(universe_id, place).await?,
        None => vec![],
    };
    let mut candidates: Vec<Theft> = here;
    if let Some(t) = mine_as_victim.filter(|t| !candidates.iter().any(|c| c._id == t._id)) {
        candidates.push(t);
    }
    {
        for t in candidates {
            if t.thief_id == user_id || t.ignored_by.contains(&user_id) {
                continue;
            }
            if logic::phase(&t, now).is_none() {
                expire(&t, now).await?;
                continue;
            }
            alerts.push(t);
        }
    }
    Ok(TheftStateView { mine, alerts, last: last_of(universe_id, user_id, now) })
}

/// Cibles possibles au lieu du joueur.
#[derive(Debug, Clone, Default)]
pub struct Targets {
    /// `(joueur, nom)`.
    pub players: Vec<(u64, String)>,
    /// `(contenant, nom, protégé)`.
    pub containers: Vec<(ObjectId, String, bool)>,
}

pub async fn targets(universe_id: ObjectId, user_id: u64) -> Result<Targets, Error> {
    let place = logic::thief_place(place_of(universe_id, user_id).await?)?;
    let mut players = Vec::new();
    for other in present_players(universe_id, place).await?.into_iter().filter(|u| *u != user_id) {
        if let Some(c) = get_character_by_user_id(universe_id, other).await? {
            players.push((other, c.name));
        }
    }
    let mut containers = Vec::new();
    for t in Tool::get_by_category_id(universe_id, place).await?.into_iter().filter(|t| t.inventory_id.is_some()) {
        let Some(id) = t._id else { continue };
        containers.push((id, t.name, t.protected));
    }
    // Propriétés privées : seulement ce qui est dans la même pièce que le voleur.
    let mut same_room = Vec::new();
    for p in players {
        if crate::property::service::check_theft(universe_id, user_id, &TheftTarget::Player { user_id: p.0 }).await.is_ok() {
            same_room.push(p);
        }
    }
    let mut reachable = Vec::new();
    for c in containers {
        if crate::property::service::check_theft(universe_id, user_id, &TheftTarget::Container { tool_id: c.0 }).await.is_ok() {
            reachable.push(c);
        }
    }
    Ok(Targets { players: same_room, containers: reachable })
}

// ---------------------------------------------------------------------------
// Lancer
// ---------------------------------------------------------------------------

/// `thief` tente de voler `target`.
///
/// # Errors
/// `theft__no_character`, `theft__already_stealing`, `theft__not_free`, `theft__not_here`,
/// `theft__self`, `theft__target_no_character`, `theft__target_not_here`,
/// `theft__target_not_found`, `theft__not_a_container`, `theft__protected_container`,
/// `theft__target_busy`.
pub async fn start(universe_id: ObjectId, thief: u64, target: TheftTarget, now: u64) -> Result<Theft, Error> {
    get_character_by_user_id(universe_id, thief).await?.ok_or("theft__no_character")?;
    let _lock = occupation::lock(universe_id, thief).await;
    if current_of(universe_id, thief, now).await?.is_some() {
        return Err("theft__already_stealing".into());
    }
    logic::check_free(&occupation::busy(universe_id, thief).await?)?;
    let place = logic::thief_place(place_of(universe_id, thief).await?)?;
    match target {
        TheftTarget::Player { user_id } => {
            if user_id != thief {
                get_character_by_user_id(universe_id, user_id).await?.ok_or("theft__target_no_character")?;
            }
            logic::check_player_target(thief, user_id, place, place_of(universe_id, user_id).await?)?;
        }
        TheftTarget::Container { tool_id } => {
            let tool = Tool::get_by_id(universe_id, tool_id).await?.ok_or("theft__target_not_found")?;
            logic::check_container_target(&tool, universe_id, place)?;
        }
    }
    // Propriétés privées : on ne vole que dans la même pièce (dehors, ou la même propriété).
    crate::property::service::check_theft(universe_id, thief, &target).await?;
    if let Some(other) = thefts::targeting(universe_id, &target).await? {
        if logic::phase(&other, now).is_some() {
            return Err("theft__target_busy".into());
        }
        // Vol expiré pas encore balayé : il se termine ici.
        expire(&other, now).await?;
    }
    let delay = crate::database::universe::get_universe_by_id(universe_id)
        .await?
        .map(|u| u.theft_delay_secs)
        .unwrap_or(crate::database::universe::DEFAULT_THEFT_DELAY_SECS);
    let theft = logic::new_theft(universe_id, place, thief, target, now, delay);
    if let Err(e) = thefts::insert(&theft).await {
        if !thefts::is_duplicate_key(&e) {
            return Err(e.into());
        }
        // Index unique : un autre vol est apparu entre-temps (autre processus).
        return Err(if thefts::of_thief(universe_id, thief).await?.is_some() { "theft__already_stealing" } else { "theft__target_busy" }.into());
    }
    publish(&theft).await;
    audit(&theft, "theft.start", Some(thief)).detail_n("delay_secs", delay).record();
    if theft.status == TheftStatus::Open {
        audit(&theft, "theft.open", None).detail("reason", "no_delay").record();
    }
    let http = crate::travel::logic::HTTP_CLIENT.lock().await.clone();
    if let Some(http) = http {
        let posted = theft.clone();
        tokio::spawn(async move {
            crate::theft::notify::post_alert(&http, &posted).await;
            crate::theft::notify::tell_victim(&http, &posted).await;
            // Délai nul : ouvert dès le départ.
            if posted.status == TheftStatus::Open {
                crate::theft::notify::tell_thief_open(&http, &posted).await;
            }
        });
    }
    Ok(theft)
}

// ---------------------------------------------------------------------------
// S'opposer, fermer les yeux
// ---------------------------------------------------------------------------

/// `user_id`, présent au lieu, arrête le vol (D4 : annulé, rien n'est pris). Renvoie le nom du
/// voleur, **pour l'opposant seulement** (D3).
///
/// # Errors
/// `theft__not_found`, `theft__expired`, `theft__own_theft`, `theft__not_here`.
pub async fn oppose(universe_id: ObjectId, user_id: u64, id: ObjectId, now: u64) -> Result<String, Error> {
    let theft = load(universe_id, id, now).await?;
    logic::check_oppose(&theft, user_id, place_of(universe_id, user_id).await?, now)?;
    let Some(stopped) = thefts::delete_if(thefts::by_id(universe_id, id)).await? else { return Err("theft__not_found".into()) };
    finish(&stopped, Outcome::Failed, now).await;
    audit(&stopped, "theft.stop", Some(user_id)).record();
    player_name(universe_id, stopped.thief_id).await
}

/// « Fermer les yeux » : l'alerte est masquée pour `user_id`. Pour un témoin, sans effet sur le
/// vol. Pour la **victime**, c'est un consentement : le délai d'attente prend fin et le voleur
/// accède aussitôt à son inventaire (toujours arrêtable par les autres jusqu'à sa validation).
pub async fn ignore(universe_id: ObjectId, user_id: u64, id: ObjectId, now: u64) -> Result<(), Error> {
    let theft = load(universe_id, id, now).await?;
    if theft.thief_id == user_id {
        return Err("theft__own_theft".into());
    }
    let hide = doc! {"$addToSet": {"ignored_by": user_id.to_string()}};
    if logic::victim_of(&theft) == Some(user_id) {
        if let Some((opens_at, closes_at)) = logic::consent(&theft, user_id, now)? {
            // Seulement s'il attend encore (une opposition concurrente l'a peut-être supprimé).
            let filter = doc! {"_id": id, "universe_id": universe_id, "opens_at": {"$gt": now as i64}};
            let update = doc! {
                "$set": {"opens_at": opens_at as i64, "closes_at": closes_at as i64, "status": "open"},
                "$addToSet": {"ignored_by": user_id.to_string()},
            };
            if let Some(opened) = thefts::update_if(filter, update).await? {
                publish(&opened).await;
                announce_open(&opened).await;
                audit(&opened, "theft.consent", Some(user_id)).record();
                audit(&opened, "theft.open", None).detail("reason", "consent").record();
                return Ok(());
            }
        }
    }
    thefts::update_if(thefts::by_id(universe_id, id), hide).await?;
    notify_users(EventKind::TheftUpdated, universe_id, vec![user_id]);
    Ok(())
}

// ---------------------------------------------------------------------------
// Butin, validation, abandon
// ---------------------------------------------------------------------------

/// Où sont les objets de la cible : `(titulaire, est un contenant)`.
async fn holder_of(theft: &Theft) -> Result<(ObjectId, bool), Error> {
    match theft.target {
        TheftTarget::Player { user_id } => {
            // La victime a pu partir : on ne vole que quelqu'un qui est là.
            if place_of(theft.universe_id, user_id).await? != Some(theft.place_id) {
                return Err("theft__target_gone".into());
            }
            let c = get_character_by_user_id(theft.universe_id, user_id).await?.ok_or("theft__target_gone")?;
            Ok((c._id, false))
        }
        TheftTarget::Container { tool_id } => {
            let tool = Tool::get_by_id(theft.universe_id, tool_id).await?.filter(|t| t.category_id == theft.place_id);
            tool.ok_or("theft__target_gone")?;
            Ok((tool_id, true))
        }
    }
}

fn holder_type(container: bool) -> HolderType {
    if container {
        HolderType::Item
    } else {
        HolderType::Character
    }
}

/// Contenu volable de la cible.
async fn stealable_of(theft: &Theft) -> Result<Vec<(ObjectId, u64)>, Error> {
    let (holder, container) = holder_of(theft).await?;
    let stock = crate::craft::service::stock_of(&Inventory::get_by_holder(theft.universe_id, holder, holder_type(container)).await?);
    Ok(logic::stealable(&stock))
}

/// Ce que le voleur peut prendre (`open`, voleur seulement).
pub async fn loot(universe_id: ObjectId, user_id: u64, id: ObjectId, now: u64) -> Result<Vec<(ObjectId, u64)>, Error> {
    let theft = load(universe_id, id, now).await?;
    logic::check_take(&theft, user_id, now)?;
    stealable_of(&theft).await
}

/// Le voleur valide sa prise `lines` (`(objet, quantité)`).
///
/// # Errors
/// `theft__empty`, `theft__too_many_lines`, `theft__bad_amount`, `theft__duplicate_item`,
/// `theft__not_found`, `theft__expired`, `theft__not_yours`, `theft__not_open_yet`,
/// `theft__target_gone`, `theft__not_enough`, `theft__no_character`, `theft__items_missing`.
pub async fn take(universe_id: ObjectId, user_id: u64, id: ObjectId, lines: Vec<(ObjectId, u64)>, now: u64) -> Result<(), Error> {
    logic::check_take_shape(&lines)?;
    let theft = load(universe_id, id, now).await?;
    logic::check_take(&theft, user_id, now)?;
    logic::check_take_stock(&lines, &stealable_of(&theft).await?)?;
    let (holder, container) = holder_of(&theft).await?;
    let thief_character = get_character_by_user_id(universe_id, user_id).await?.ok_or("theft__no_character")?;

    for attempt in 1..=TRANSACTION_ATTEMPTS {
        match run_take(&theft, holder, container, thief_character._id, &lines, now).await {
            Ok(Some(done)) => {
                finish(&done, Outcome::Done, now).await;
                audit(&done, "theft.done", Some(user_id)).items(lines.iter().copied(), Some(Dir::In)).record();
                return Ok(());
            }
            // Terminé entre-temps (opposition, abandon, validation concurrente) : rien n'a bougé ici.
            Ok(None) => return Err("theft__not_found".into()),
            Err(TakeError::ItemsMissing) => return Err("theft__items_missing".into()),
            Err(TakeError::Protected) => return Err("theft__protected_container".into()),
            Err(TakeError::Db(e)) if e.contains_label(mongodb::error::TRANSIENT_TRANSACTION_ERROR) && attempt < TRANSACTION_ATTEMPTS => {
                tokio::time::sleep(Duration::from_millis(20 * attempt as u64)).await;
            }
            Err(TakeError::Db(e)) => return Err(e.into()),
        }
    }
    Err("theft__not_found".into())
}

enum TakeError {
    ItemsMissing,
    /// Contenant protégé par un admin depuis le début du vol.
    Protected,
    Db(mongodb::error::Error),
}

impl From<mongodb::error::Error> for TakeError {
    fn from(e: mongodb::error::Error) -> Self {
        TakeError::Db(e)
    }
}

/// Le contenant visé est encore là et n'a pas été protégé depuis le départ (audit n°5, E8).
async fn check_still_open(session: &mut mongodb::ClientSession, theft: &Theft, tool_id: ObjectId) -> Result<(), TakeError> {
    match Tool::claim_with_session(session, theft.universe_id, tool_id).await? {
        Some(t) if t.protected => Err(TakeError::Protected),
        Some(t) if t.category_id == theft.place_id => Ok(()),
        _ => Err(TakeError::ItemsMissing),
    }
}

/// Une tentative de la transaction. `Ok(None)` : le vol n'est plus ouvert (déjà terminé).
async fn run_take(
    theft: &Theft,
    holder: ObjectId,
    container: bool,
    thief_character: ObjectId,
    lines: &[(ObjectId, u64)],
    now: u64,
) -> Result<Option<Theft>, TakeError> {
    let client = crate::database::db_client::get_db_client().await;
    let mut session = client.start_session().await?;
    session.start_transaction().await?;
    let result: Result<Option<Theft>, TakeError> = async {
        // D'abord le vol : seule la première validation le trouve encore ouvert.
        let filter = doc! {
            "_id": theft._id, "universe_id": theft.universe_id, "thief_id": theft.thief_id.to_string(),
            "opens_at": {"$lte": now as i64}, "closes_at": {"$gt": now as i64},
        };
        let Some(done) = thefts::delete_if_with_session(&mut session, filter).await? else { return Ok(None) };
        if container {
            check_still_open(&mut session, theft, holder).await?;
        }

        for (item, amount) in lines {
            if !Inventory::remove_item_from_holder_with_session(&mut session, theft.universe_id, holder, holder_type(container), *item, *amount).await? {
                return Err(TakeError::ItemsMissing);
            }
        }
        for (item, amount) in lines {
            Inventory::add_item_to_inventory_with_session(&mut session, theft.universe_id, thief_character, HolderType::Character, *item, *amount).await?;
        }
        Ok(Some(done))
    }
    .await;
    match result {
        Ok(Some(done)) => {
            commit(&mut session).await?;
            Ok(Some(done))
        }
        other => {
            let _ = session.abort_transaction().await;
            other
        }
    }
}

/// Le voleur abandonne.
pub async fn abort(universe_id: ObjectId, user_id: u64, id: ObjectId, now: u64) -> Result<(), Error> {
    let theft = load(universe_id, id, now).await?;
    if theft.thief_id != user_id {
        return Err("theft__not_yours".into());
    }
    let filter = doc! {"_id": id, "universe_id": universe_id, "thief_id": user_id.to_string()};
    let Some(t) = thefts::delete_if(filter).await? else { return Err("theft__not_found".into()) };
    finish(&t, Outcome::Aborted, now).await;
    audit(&t, "theft.abort", Some(user_id)).record();
    Ok(())
}

/// Annule le vol en cours d'un voleur (téléportation par un admin).
pub async fn cancel_for(universe_id: ObjectId, user_id: u64) -> Result<(), Error> {
    let filter = doc! {"universe_id": universe_id, "thief_id": user_id.to_string()};
    if let Some(t) = thefts::delete_if(filter).await? {
        finish(&t, Outcome::Aborted, now_secs()).await;
        audit(&t, "theft.abort", None).detail("reason", "teleport").record();
    }
    Ok(())
}

/// Personnage supprimé : le vol dont il est la cible est annulé.
pub async fn cancel_targeting(universe_id: ObjectId, user_id: u64) -> Result<(), Error> {
    let filter = doc! {"universe_id": universe_id, "target_key": TheftTarget::Player { user_id }.key()};
    if let Some(t) = thefts::delete_if(filter).await? {
        finish(&t, Outcome::Aborted, now_secs()).await;
        audit(&t, "theft.abort", None).detail("reason", "character_deleted").record();
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Contenants protégés (réglage d'admin)
// ---------------------------------------------------------------------------

/// Protège (ou non) un contenant (admin `admin` : droits vérifiés par l'appelant).
pub async fn set_container_protected(universe_id: ObjectId, admin: u64, tool_id: ObjectId, protected: bool) -> Result<Tool, Error> {
    let tool = Tool::get_by_id(universe_id, tool_id).await?.ok_or("theft__target_not_found")?;
    if tool.inventory_id.is_none() {
        return Err("theft__not_a_container".into());
    }
    Tool::set_protected(universe_id, tool_id, protected).await?;
    Audit::new(universe_id, "item.container_protect")
        .by(admin)
        .at_place(tool.category_id)
        .target("container", tool_id.to_hex(), tool.name.clone())
        .detail("protected", protected)
        .detail("was", tool.protected)
        .record();
    Ok(Tool { protected, ..tool })
}

// ---------------------------------------------------------------------------
// Balayage périodique
// ---------------------------------------------------------------------------

/// Passe en `open` les vols dont le délai est fini, termine ceux dont la phase `open` est
/// dépassée. Les documents sont en base : un vol en attente depuis des jours survit à un
/// redémarrage et reprend ici.
pub async fn sweep(now: u64) -> mongodb::error::Result<()> {
    // Sans attendre la fin : un vol lent n'empêche pas le balayage suivant (les vols encore en
    // cours y sont sautés).
    start_sweep(None, now).await.map(drop)
}

/// Vols en cours de traitement, et vols en erreur mis de côté jusqu'à un instant.
static IN_FLIGHT: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<ObjectId>>> = std::sync::LazyLock::new(Default::default);
static RETRY_AT: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<ObjectId, u64>>> = std::sync::LazyLock::new(Default::default);
/// Un vol en erreur est repris après ce délai (secondes).
const RETRY_SECS: u64 = 60;
/// Un vol ne retient pas le balayage plus longtemps que ceci.
const STEP_TIMEOUT: Duration = Duration::from_secs(30);

/// Balayage, limité à un univers (tests : ne pas toucher aux vols des autres tests). Chaque vol est
/// traité à part et en même temps que les autres : un vol en erreur est repris une minute plus
/// tard, un vol lent ne retarde pas ceux des autres univers (audit n°3, U6).
async fn sweep_in(universe_id: Option<ObjectId>, now: u64) -> mongodb::error::Result<()> {
    futures::future::join_all(start_sweep(universe_id, now).await?).await;
    Ok(())
}

/// Lance le travail de chaque vol dû, chacun dans sa tâche.
async fn start_sweep(universe_id: Option<ObjectId>, now: u64) -> mongodb::error::Result<Vec<tokio::task::JoinHandle<()>>> {
    let mut steps = vec![];
    for t in thefts::opening(universe_id, now).await? {
        steps.push(step(t, now, false));
    }
    for t in thefts::overdue(universe_id, now).await? {
        steps.push(step(t, now, true));
    }
    Ok(steps.into_iter().flatten().map(tokio::spawn).collect())
}

/// Le travail d'un vol (ouverture ou fin), ou rien s'il est déjà en cours ou mis de côté.
fn step(t: Theft, now: u64, overdue: bool) -> Option<impl std::future::Future<Output = ()> + Send + 'static> {
    {
        let mut retry = RETRY_AT.lock().unwrap_or_else(|e| e.into_inner());
        retry.retain(|_, at| *at > now);
        if retry.contains_key(&t._id) {
            return None;
        }
    }
    if !IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner()).insert(t._id) {
        return None;
    }
    Some(async move {
        let id = t._id;
        let work = async {
            if overdue {
                return expire(&t, now).await.map(|_| ());
            }
            let filter = doc! {"_id": t._id, "status": TheftStatus::Waiting.as_str()};
            if let Some(opened) = thefts::update_if(filter, doc! {"$set": {"status": TheftStatus::Open.as_str()}}).await? {
                publish(&opened).await;
                announce_open(&opened).await;
                audit(&opened, "theft.open", None).detail("reason", "delay").record();
            }
            Ok(())
        };
        let failed = match tokio::time::timeout(STEP_TIMEOUT, work).await {
            Ok(Ok(())) => None,
            Ok(Err(e)) => Some(e.to_string()),
            Err(_) => Some("timeout".to_string()),
        };
        if let Some(error) = failed {
            tracing::warn!(theft = %id, error = %error, "theft: vol non traité, repris dans une minute");
            RETRY_AT.lock().unwrap_or_else(|e| e.into_inner()).insert(id, now + RETRY_SECS);
        }
        IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    })
}

/// Le vol vient de s'ouvrir : le voleur reçoit en privé la commande pour choisir son butin.
async fn announce_open(theft: &Theft) {
    let http = crate::travel::logic::HTTP_CLIENT.lock().await.clone();
    if let Some(http) = http {
        let opened = theft.clone();
        tokio::spawn(async move { crate::theft::notify::tell_thief_open(&http, &opened).await });
    }
}

/// Tâche de fond, lancée une fois au démarrage (`main`) : index, puis balayage toutes les
/// 5 secondes (le délai d'opposition peut être nul ou très court).
pub async fn run_sweeper() {
    thefts::ensure_indexes().await;
    crate::database::item_actions::ensure_indexes().await;
    let mut tick = tokio::time::interval(Duration::from_secs(5));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        if let Err(e) = sweep(now_secs()).await {
            tracing::warn!(error = %e, "theft: balayage des vols impossible");
        }
    }
}

/// Tests d'intégration MongoDB du service (sans Discord).
#[cfg(test)]
mod integration {
    use super::*;
    use crate::database::characters::Character;
    use crate::database::db_client::get_db_client;
    use crate::database::db_namespace::*;
    use crate::database::travel::TravelGroup;
    use crate::test_support::{block_on, random_id};
    use mongodb::bson::Document;

    struct World {
        universe_id: ObjectId,
        thief: u64,
        victim: u64,
        witness: u64,
        char_thief: ObjectId,
        char_victim: ObjectId,
        place: u64,
        sword: ObjectId,
        bread: ObjectId,
        gem: ObjectId,
    }

    async fn setup(delay: u64) -> World {
        thefts::ensure_indexes().await;
            let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
        let universe_id = ObjectId::new();
        let u = crate::database::universe::Universe { weather_climate: None, year_days: None,
            universe_id,
            name: "Vol".into(),
            creator_id: 1,
            global_time_modifier: 100,
            time_origin_timestamp: 0,
            creation_timestamp: 0,
            fog_enabled: false,
            theft_delay_secs: delay,
            theft_ping_victim: false, currency_item_id: None, travel_attempt_cooldown_secs: crate::database::universe::DEFAULT_TRAVEL_ATTEMPT_COOLDOWN_SECS,
        };
        u.insert_universe().await.unwrap();
        let (thief, victim, witness, place) = (random_id(), random_id(), random_id(), random_id() >> 8);
        let (char_thief, char_victim, char_witness) = (ObjectId::new(), ObjectId::new(), ObjectId::new());
        for (user_id, id, name) in [(thief, char_thief, "Voleur"), (victim, char_victim, "Victime"), (witness, char_witness, "Témoin")] {
            let c = Character { _id: id, user_id, universe_id, name: name.into(), stats: vec![], description: None, image: None };
            db.collection::<Character>(CHARACTERS_COLLECTION_NAME).insert_one(&c).await.unwrap();
            TravelGroup { _id: ObjectId::new(), universe_id, actual_space_id: place, members: vec![user_id], ..Default::default() }.insert().await.unwrap();
        }
        let (sword, bread, gem) = (ObjectId::new(), ObjectId::new(), ObjectId::new());
        for (id, name) in [(sword, "sword"), (bread, "bread"), (gem, "gem")] {
            db.collection::<Document>(ITEM_COLLECTION_NAME)
                .insert_one(doc! {"_id": id, "universe_id": universe_id, "item_name": name, "item_usage": "None", "effects": [], "description": null,
                    "secret_informations": null, "image": null, "wiki_post_id": null, "inventory_id": null, "inventory_size": 0_i64})
                .await
                .unwrap();
        }
        Inventory::add_item_to_inventory(universe_id, char_victim, HolderType::Character, sword, 1).await.unwrap();
        Inventory::add_item_to_inventory(universe_id, char_victim, HolderType::Character, bread, 5).await.unwrap();
        World { universe_id, thief, victim, witness, char_thief, char_victim, place, sword, bread, gem }
    }

    async fn container(w: &World, protected: bool) -> ObjectId {
        let tool_id = ObjectId::new();
        let inventory_id = Inventory::create_empty_inventory(w.universe_id, HolderType::Item, tool_id).await.unwrap();
        Tool {
            _id: Some(tool_id),
            universe_id: w.universe_id,
            server_id: 1,
            owner_id: None,
            category_id: w.place,
            channel_id: 2,
            area_id: None,
            original_item: ObjectId::new(),
            name: "Coffre".into(),
            chained: None,
            inventory_id: Some(inventory_id),
            inventory_size: 5,
            protected,
        }
        .save()
        .await
        .unwrap();
        Inventory::add_item_to_inventory(w.universe_id, tool_id, HolderType::Item, w.gem, 2).await.unwrap();
        tool_id
    }

    async fn cleanup(w: &World) {
        let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
        for name in [
            CHARACTERS_COLLECTION_NAME,
            TRAVELS_COLLECTION_NAME,
            ITEM_COLLECTION_NAME,
            INVENTORY_COLLECTION_NAME,
            THEFTS_COLLECTION_NAME,
            PLACED_ITEMS_COLLECTION_NAME,
            AUDIT_LOG_COLLECTION_NAME,
        ] {
            db.collection::<Document>(name).delete_many(doc! {"universe_id": w.universe_id}).await.unwrap();
        }
        db.collection::<Document>(UNIVERSES_COLLECTION_NAME).delete_one(doc! {"_id": w.universe_id}).await.unwrap();
    }

    async fn quantity(w: &World, holder: ObjectId, kind: HolderType, item: ObjectId) -> u64 {
        Inventory::get_by_holder(w.universe_id, holder, kind).await.unwrap().iter().filter(|i| i.item_id == item).map(|i| i.quantity).sum()
    }

    fn err<T: std::fmt::Debug>(r: Result<T, Error>) -> String {
        r.unwrap_err().to_string()
    }

    /// Lancer, puis un témoin s'oppose : le vol est annulé, seul l'opposant apprend le nom.
    #[test]
    #[ignore = "integration test: needs a running MongoDB replica set (MONGODB_* env vars); run with --ignored"]
    fn an_opposition_cancels_the_theft_and_reveals_the_thief_to_the_opposer_only() {
        block_on(async {
            let w = setup(60).await;
            let result = async {
                let now = now_secs();
                let target = TheftTarget::Player { user_id: w.victim };
                let t = start(w.universe_id, w.thief, target, now).await.unwrap();
                assert_eq!(t.status, TheftStatus::Waiting);
                assert_eq!(err(start(w.universe_id, w.thief, target, now).await), "theft__already_stealing");
                assert_eq!(err(start(w.universe_id, w.witness, target, now).await), "theft__target_busy", "one theft per target");
                assert!(is_stealing(w.universe_id, w.thief).await.unwrap());
                assert_eq!(occupation::busy(w.universe_id, w.thief).await.unwrap().check(occupation::Occupation::Travel), Err("theft__busy"));
                assert!(!is_stealing(w.universe_id, w.victim).await.unwrap(), "the target is not blocked");

                // Le témoin voit l'alerte, sans le voleur ; le voleur voit son vol.
                let seen = state(w.universe_id, w.witness, now).await.unwrap();
                assert_eq!(seen.alerts.len(), 1);
                assert!(seen.mine.is_none());
                assert!(state(w.universe_id, w.thief, now).await.unwrap().alerts.is_empty());
                assert_eq!(err(loot(w.universe_id, w.thief, t._id, now).await), "theft__not_open_yet");
                assert_eq!(err(oppose(w.universe_id, w.thief, t._id, now).await), "theft__own_theft");

                let name = oppose(w.universe_id, w.witness, t._id, now).await.unwrap();
                assert_eq!(name, "Voleur");
                assert!(thefts::get(w.universe_id, t._id).await.unwrap().is_none(), "no trace in the database");
                assert_eq!(err(oppose(w.universe_id, w.victim, t._id, now).await), "theft__not_found", "only one opposer");
                assert_eq!(last_of(w.universe_id, w.thief, now).map(|l| l.0), Some(Outcome::Failed));
                assert!(state(w.universe_id, w.witness, now).await.unwrap().alerts.is_empty());
                assert_eq!(quantity(&w, w.char_victim, HolderType::Character, w.sword).await, 1, "nothing taken");
            }
            .await;
            cleanup(&w).await;
            result
        });
    }

    /// Délai nul : la prise passe une seule fois, même validée plusieurs fois en même temps.
    #[test]
    #[ignore = "integration test: needs a running MongoDB replica set (MONGODB_* env vars); run with --ignored"]
    fn a_take_moves_items_exactly_once() {
        block_on(async {
            let w = setup(0).await;
            let result = async {
                let now = now_secs();
                let t = start(w.universe_id, w.thief, TheftTarget::Player { user_id: w.victim }, now).await.unwrap();
                assert_eq!(t.status, TheftStatus::Open, "zero delay");
                let available = loot(w.universe_id, w.thief, t._id, now).await.unwrap();
                assert_eq!(available.len(), 2);
                assert_eq!(err(loot(w.universe_id, w.witness, t._id, now).await), "theft__not_yours");
                assert_eq!(err(take(w.universe_id, w.thief, t._id, vec![(w.bread, 6)], now).await), "theft__not_enough");

                let lines = vec![(w.bread, 3), (w.sword, 1)];
                let attempts = (0..8).map(|_| take(w.universe_id, w.thief, t._id, lines.clone(), now));
                let outcomes = futures::future::join_all(attempts).await;
                assert_eq!(outcomes.iter().filter(|r| r.is_ok()).count(), 1, "{outcomes:?}");
                assert_eq!(quantity(&w, w.char_victim, HolderType::Character, w.bread).await, 2);
                assert_eq!(quantity(&w, w.char_thief, HolderType::Character, w.bread).await, 3, "taken once");
                assert_eq!(quantity(&w, w.char_thief, HolderType::Character, w.sword).await, 1);
                assert!(!is_stealing(w.universe_id, w.thief).await.unwrap());
                assert_eq!(last_of(w.universe_id, w.thief, now).map(|l| l.0), Some(Outcome::Done));

                // Journal : départ, ouverture immédiate (délai nul) et un seul butin.
                let done = crate::audit::wait_for(w.universe_id, "theft.done").await;
                assert_eq!(done.len(), 1, "taken once: {done:?}");
                assert_eq!(done[0].actor_name.as_deref(), Some("Voleur"));
                assert_eq!(done[0].target.as_ref().map(|t| t.name.as_str()), Some("Victime"));
                assert_eq!(done[0].items.iter().map(|i| i.amount).sum::<i64>(), 4);
                assert_eq!(crate::audit::wait_for(w.universe_id, "theft.open").await[0].details.get_str("reason").unwrap(), "no_delay");
                assert_eq!(crate::audit::wait_for(w.universe_id, "theft.start").await.len(), 1);
            }
            .await;
            cleanup(&w).await;
            result
        });
    }

    /// Contenant protégé : impossible à viser ; un contenant ordinaire se vide normalement.
    #[test]
    #[ignore = "integration test: needs a running MongoDB replica set (MONGODB_* env vars); run with --ignored"]
    fn protected_containers_are_never_taken() {
        block_on(async {
            let w = setup(0).await;
            let result = async {
                let now = now_secs();
                // Contenants.
                let locked = container(&w, true).await;
                assert_eq!(err(start(w.universe_id, w.thief, TheftTarget::Container { tool_id: locked }, now).await), "theft__protected_container");
                let chest = container(&w, false).await;
                let t = start(w.universe_id, w.thief, TheftTarget::Container { tool_id: chest }, now).await.unwrap();
                assert_eq!(loot(w.universe_id, w.thief, t._id, now).await.unwrap(), vec![(w.gem, 2)]);
                take(w.universe_id, w.thief, t._id, vec![(w.gem, 2)], now).await.unwrap();
                assert_eq!(quantity(&w, chest, HolderType::Item, w.gem).await, 0);
                assert_eq!(quantity(&w, locked, HolderType::Item, w.gem).await, 2, "the protected container is untouched");

            }
            .await;
            cleanup(&w).await;
            result
        });
    }

    /// Un vol s'ouvre à l'heure dite (balayage) et reste ensuite ouvert : pas de limite pour choisir.
    #[test]
    #[ignore = "integration test: needs a running MongoDB replica set (MONGODB_* env vars); run with --ignored"]
    fn an_open_theft_never_expires() {
        block_on(async {
            let w = setup(86_400).await;
            let result = async {
                let now = now_secs();
                let t = start(w.universe_id, w.thief, TheftTarget::Player { user_id: w.victim }, now).await.unwrap();
                assert_eq!(t.opens_at, now + 86_400, "a day to react");
                sweep_in(Some(w.universe_id), now + 86_400).await.unwrap();
                assert_eq!(thefts::get(w.universe_id, t._id).await.unwrap().unwrap().status, TheftStatus::Open);
                // Une semaine plus tard, toujours ouvert : le voleur choisit à son rythme.
                sweep_in(Some(w.universe_id), now + 86_400 * 8).await.unwrap();
                assert_eq!(thefts::get(w.universe_id, t._id).await.unwrap().unwrap().status, TheftStatus::Open);
                abort(w.universe_id, w.thief, t._id, now + 86_400 * 8).await.unwrap();
            }
            .await;
            cleanup(&w).await;
            result
        });
    }

    /// Audit n°3, U6 : un vol illisible n'empêche pas les autres de s'ouvrir.
    #[test]
    #[ignore = "integration test: needs a running MongoDB replica set (MONGODB_* env vars); run with --ignored"]
    fn an_unreadable_theft_does_not_hold_the_others() {
        block_on(async {
            let w = setup(60).await;
            let result = async {
                let now = now_secs();
                let t = start(w.universe_id, w.thief, TheftTarget::Player { user_id: w.victim }, now).await.unwrap();
                get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<Document>(THEFTS_COLLECTION_NAME)
                    .insert_one(doc! {"universe_id": w.universe_id, "status": "waiting", "opens_at": 0_i64, "closes_at": 0_i64, "broken": true})
                    .await
                    .unwrap();
                sweep_in(Some(w.universe_id), now + 61).await.unwrap();
                assert_eq!(thefts::get(w.universe_id, t._id).await.unwrap().unwrap().status, TheftStatus::Open);
                abort(w.universe_id, w.thief, t._id, now + 61).await.unwrap();
            }
            .await;
            get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<Document>(THEFTS_COLLECTION_NAME).delete_many(doc! {"universe_id": w.universe_id}).await.unwrap();
            cleanup(&w).await;
            result
        });
    }
}
