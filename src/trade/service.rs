//! # Service d'échange partagé
//!
//! Toute la logique de `/trade` sans `poise::Context` : la commande slash et l'API de l'activité
//! (`activity::trade_api`) appellent ces mêmes fonctions, donc les règles sont identiques quelle
//! que soit l'origine (voir `docs/activity/TRADE_SPEC.md`).
//!
//! Sécurité :
//! - chaque transition est une mise à jour **conditionnelle** (statut et `version` attendus) :
//!   deux requêtes concurrentes ne peuvent pas toutes deux réussir sur le même état ;
//! - l'exécution de l'échange est une **transaction** MongoDB qui passe d'abord l'échange en
//!   `done` (seulement s'il est encore `open`, à la même version, validé des deux côtés), puis
//!   retire et ajoute les objets. Une seconde exécution concurrente trouve l'échange déjà `done`
//!   (ou entre en conflit d'écriture et recommence, puis le trouve `done`) : les objets ne
//!   bougent qu'une fois. Une quantité manquante annule toute la transaction ;
//! - proposer et accepter prennent le verrou d'occupation des deux joueurs
//!   (`occupation::lock_pair`), comme un départ en voyage, un craft ou un farm.
//!
//! Les erreurs sont des clés Fluent (`trade__…`), affichées telles quelles par le bot et
//! renvoyées par l'API.

use std::collections::HashSet;
use std::time::Duration;

use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, Document};

use crate::activity::events::{notify_users, EventKind};
use crate::audit::{Audit, Dir};
use crate::database::characters::get_character_by_user_id;
use crate::database::inventory::{HolderType, Inventory};
use crate::database::trades::{self, Trade, TradeLine, TradeStatus};
use crate::database::travel::{get_group_of_user, SpaceType};
use crate::discord::poise_structs::Error;
use crate::occupation;
use crate::trade::logic::{self, Side, INACTIVITY_SECS, LAST_SHOWN_SECS};

pub fn now_secs() -> u64 {
    chrono::Utc::now().timestamp().max(0) as u64
}

/// Entrée du journal (`trade.*`) : lieu de l'échange ; l'acteur et l'autre joueur en cible.
/// Sans acteur (expiration, annulation par téléportation), la cible est le proposant et
/// `other` le destinataire.
fn audit(trade: &Trade, kind: &str, actor: Option<u64>) -> Audit {
    let a = Audit::new(trade.universe_id, kind).at_place(trade.place_id).detail("trade_id", trade._id.to_hex());
    match actor {
        Some(user) => {
            let other = if user == trade.a.user_id { trade.b.user_id } else { trade.a.user_id };
            a.by(user).target_player(other)
        }
        None => a.target_player(trade.a.user_id).detail_id("other", trade.b.user_id),
    }
}

/// Prévient les deux joueurs (activité) que l'échange a changé.
fn publish(trade: &Trade) {
    notify_users(EventKind::TradeUpdated, trade.universe_id, vec![trade.a.user_id, trade.b.user_id]);
}

// ---------------------------------------------------------------------------
// Occupation
// ---------------------------------------------------------------------------

/// Le joueur a-t-il un échange `open` encore vivant ? (`occupation::busy`)
pub async fn is_trading(universe_id: ObjectId, user_id: u64) -> mongodb::error::Result<bool> {
    trades::has_open_trade(universe_id, user_id, now_secs().saturating_sub(INACTIVITY_SECS)).await
}

/// Refuse une action (utiliser, consommer ou poser un objet, gestion de groupe…) pendant un
/// échange ouvert : `trade__busy`.
pub async fn ensure_not_trading(universe_id: ObjectId, user_id: u64) -> Result<(), Error> {
    if is_trading(universe_id, user_id).await? {
        return Err("trade__busy".into());
    }
    Ok(())
}

/// Même chose à partir du personnage (actions d'inventaire qui ne connaissent que lui).
pub async fn ensure_character_not_trading(universe_id: ObjectId, character_id: ObjectId) -> Result<(), Error> {
    match crate::database::characters::get_character_by_id(character_id).await? {
        Some(c) => ensure_not_trading(universe_id, c.user_id).await,
        None => Ok(()),
    }
}

/// Catégorie du lieu où le joueur est arrêté, `None` s'il est sur une route ou en voyage.
pub(crate) async fn place_of(universe_id: ObjectId, user_id: u64) -> Result<Option<u64>, Error> {
    Ok(get_group_of_user(universe_id, user_id)
        .await?
        .filter(|g| g.actual_space_type == SpaceType::Place && !g.is_in_move)
        .map(|g| g.actual_space_id))
}

// ---------------------------------------------------------------------------
// Lecture et expiration
// ---------------------------------------------------------------------------

/// Termine l'échange avec `status` s'il correspond encore à `filter`. Renvoie l'échange terminé.
async fn finish(filter: Document, status: TradeStatus, now: u64) -> mongodb::error::Result<Option<Trade>> {
    let done = trades::update_if(filter, doc! {"$set": {"status": status.as_str(), "active": false, "updated_at": now as i64}}).await?;
    if let Some(t) = &done {
        publish(t);
    }
    Ok(done)
}

/// Filtre « l'échange n'a pas bougé depuis qu'on l'a lu ».
fn unchanged(trade: &Trade) -> Document {
    doc! {"_id": trade._id, "status": trade.status.as_str(), "version": trade.version as i64, "updated_at": trade.updated_at as i64, "active": true}
}

/// Passe l'échange en `expired` s'il est arrivé à échéance (vérifié à chaque lecture, en plus du
/// balayage périodique). Renvoie l'échange à jour.
async fn expire_if_overdue(trade: Trade, now: u64) -> Result<Trade, Error> {
    if !logic::is_overdue(&trade, now) {
        return Ok(trade);
    }
    if let Some(t) = finish(unchanged(&trade), TradeStatus::Expired, now).await? {
        audit(&t, "trade.expire", None).detail("was", trade.status.as_str()).record();
        return Ok(t);
    }
    // Modifié entre-temps : relire.
    Ok(trades::get(trade.universe_id, trade._id).await?.unwrap_or(trade))
}

/// Échange `id` de l'univers, dont `user_id` est l'un des joueurs, expiration appliquée.
async fn load(universe_id: ObjectId, id: ObjectId, user_id: u64, now: u64) -> Result<Trade, Error> {
    let trade = trades::get(universe_id, id).await?.ok_or("trade__not_found")?;
    logic::side_of(&trade, user_id)?;
    expire_if_overdue(trade, now).await
}

/// Erreur d'une mise à jour conditionnelle refusée : l'échange a changé entre la lecture et
/// l'écriture. On relit pour donner la raison.
async fn conflict(universe_id: ObjectId, id: ObjectId, wanted: TradeStatus) -> Error {
    match trades::get(universe_id, id).await {
        Ok(Some(t)) if t.status == TradeStatus::Expired => "trade__expired".into(),
        Ok(Some(t)) if t.status != wanted => match wanted {
            TradeStatus::Pending => "trade__not_pending".into(),
            _ => "trade__not_open".into(),
        },
        Ok(Some(_)) => "trade__stale".into(),
        Ok(None) => "trade__not_found".into(),
        Err(e) => e.into(),
    }
}

/// Ce que voit un joueur : son échange actif, les propositions reçues et le dernier échange
/// terminé (moins de [`LAST_SHOWN_SECS`]).
#[derive(Debug, Clone, Default)]
pub struct TradeState {
    pub trade: Option<Trade>,
    pub invitations: Vec<Trade>,
    pub last: Option<Trade>,
}

pub async fn state(universe_id: ObjectId, user_id: u64, now: u64) -> Result<TradeState, Error> {
    let trade = match trades::active_of(universe_id, user_id).await? {
        Some(t) => Some(expire_if_overdue(t, now).await?).filter(|t| t.active),
        None => None,
    };
    let mut invitations = Vec::new();
    for t in trades::pending_for(universe_id, user_id).await? {
        let t = expire_if_overdue(t, now).await?;
        if t.active && t.status == TradeStatus::Pending {
            invitations.push(t);
        }
    }
    let last = trades::last_finished(universe_id, user_id, now.saturating_sub(LAST_SHOWN_SECS)).await?;
    Ok(TradeState { trade, invitations, last })
}

/// Échange actif du joueur (commande `/trade` sans identifiant), sinon `trade__not_found`.
pub async fn active(universe_id: ObjectId, user_id: u64, now: u64) -> Result<Trade, Error> {
    state(universe_id, user_id, now).await?.trade.ok_or_else(|| "trade__not_found".into())
}

// ---------------------------------------------------------------------------
// Proposer, répondre, annuler
// ---------------------------------------------------------------------------

/// `from` propose un échange à `to`. Les deux doivent avoir un personnage, être libres et au
/// même lieu.
///
/// # Errors
/// `trade__self`, `trade__no_character`, `trade__partner_no_character`,
/// `trade__already_trading`, `trade__partner_already_trading`, `trade__busy`,
/// `trade__partner_busy`, `trade__not_here`.
pub async fn propose(universe_id: ObjectId, from: u64, to: u64, now: u64) -> Result<Trade, Error> {
    if from == to {
        return Err("trade__self".into());
    }
    get_character_by_user_id(universe_id, from).await?.ok_or("trade__no_character")?;
    get_character_by_user_id(universe_id, to).await?.ok_or("trade__partner_no_character")?;

    // Vérification puis écriture sans qu'une autre action de l'un des deux joueurs s'intercale.
    let _locks = occupation::lock_pair(universe_id, from, to).await;
    for (user, key) in [(from, "trade__already_trading"), (to, "trade__partner_already_trading")] {
        if let Some(t) = trades::active_of(universe_id, user).await? {
            if expire_if_overdue(t, now).await?.active {
                return Err(key.into());
            }
        }
    }
    logic::check_free(&occupation::busy(universe_id, from).await?, true)?;
    logic::check_free(&occupation::busy(universe_id, to).await?, false)?;
    let place_id = logic::common_place(place_of(universe_id, from).await?, place_of(universe_id, to).await?)?;

    let trade = logic::new_trade(universe_id, from, to, place_id, now);
    if let Err(e) = trades::insert(&trade).await {
        // Index unique : un autre échange actif est apparu (autre processus).
        return Err(if trades::is_duplicate_key(&e) { "trade__already_trading".into() } else { e.into() });
    }
    publish(&trade);
    audit(&trade, "trade.propose", Some(from)).record();
    Ok(trade)
}

/// Le destinataire accepte : l'échange s'ouvre. Lieu commun et disponibilité revérifiés.
///
/// # Errors
/// `trade__not_found`, `trade__not_yours`, `trade__expired`, `trade__not_pending`,
/// `trade__busy`, `trade__partner_busy`, `trade__not_here`.
pub async fn accept(universe_id: ObjectId, user_id: u64, id: ObjectId, now: u64) -> Result<Trade, Error> {
    let trade = load(universe_id, id, user_id, now).await?;
    logic::check_answer(&trade, user_id)?;
    let (a, b) = (trade.a.user_id, trade.b.user_id);

    let _locks = occupation::lock_pair(universe_id, a, b).await;
    logic::check_free(&occupation::busy(universe_id, b).await?, true)?;
    logic::check_free(&occupation::busy(universe_id, a).await?, false)?;
    logic::common_place(place_of(universe_id, b).await?, place_of(universe_id, a).await?)?;

    let mut filter = unchanged(&trade);
    filter.insert("status", "pending");
    let opened = trades::update_if(filter, doc! {"$set": {"status": "open", "updated_at": now as i64}, "$unset": {"expires_at": ""}}).await?;
    let Some(opened) = opened else { return Err(conflict(universe_id, id, TradeStatus::Pending).await) };
    publish(&opened);
    audit(&opened, "trade.accept", Some(user_id)).record();
    Ok(opened)
}

/// Le destinataire refuse la proposition.
pub async fn decline(universe_id: ObjectId, user_id: u64, id: ObjectId, now: u64) -> Result<Trade, Error> {
    let trade = load(universe_id, id, user_id, now).await?;
    logic::check_answer(&trade, user_id)?;
    let filter = doc! {"_id": id, "status": "pending", "active": true};
    match finish(filter, TradeStatus::Declined, now).await? {
        Some(t) => {
            audit(&t, "trade.decline", Some(user_id)).record();
            Ok(t)
        }
        None => Err(conflict(universe_id, id, TradeStatus::Pending).await),
    }
}

/// L'un ou l'autre annule, à tout moment avant la fin.
pub async fn cancel(universe_id: ObjectId, user_id: u64, id: ObjectId, now: u64) -> Result<Trade, Error> {
    let trade = load(universe_id, id, user_id, now).await?;
    logic::check_cancel(&trade, user_id)?;
    let filter = doc! {"_id": id, "status": {"$in": ["pending", "open"]}, "active": true};
    match finish(filter, TradeStatus::Cancelled, now).await? {
        Some(t) => {
            audit(&t, "trade.cancel", Some(user_id)).record();
            Ok(t)
        }
        None => Err(conflict(universe_id, id, TradeStatus::Open).await),
    }
}

/// Annule l'échange actif d'un joueur (téléportation par un admin). Renvoie l'échange annulé.
pub async fn cancel_for(universe_id: ObjectId, user_id: u64) -> Result<Option<Trade>, Error> {
    let Some(trade) = trades::active_of(universe_id, user_id).await? else { return Ok(None) };
    let filter = doc! {"_id": trade._id, "status": {"$in": ["pending", "open"]}, "active": true};
    let cancelled = finish(filter, TradeStatus::Cancelled, now_secs()).await?;
    if let Some(t) = &cancelled {
        audit(t, "trade.cancel", None).detail("reason", "teleport").detail_id("teleported", user_id).record();
    }
    Ok(cancelled)
}

/// Personnage supprimé : tous ses échanges en cours, proposés ou reçus, sont annulés.
pub async fn cancel_all_of(universe_id: ObjectId, user_id: u64) -> Result<(), Error> {
    let mut all = trades::pending_for(universe_id, user_id).await?;
    all.extend(trades::active_of(universe_id, user_id).await?);
    for trade in all {
        let filter = doc! {"_id": trade._id, "status": {"$in": ["pending", "open"]}, "active": true};
        if let Some(t) = finish(filter, TradeStatus::Cancelled, now_secs()).await? {
            audit(&t, "trade.cancel", None).detail("reason", "character_deleted").record();
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Offres et validation
// ---------------------------------------------------------------------------

/// Remplace toute l'offre de `user_id`. Annule les deux validations et incrémente la version.
///
/// # Errors
/// `trade__too_many_lines`, `trade__bad_amount`, `trade__duplicate_item`, `trade__not_found`,
/// `trade__not_yours`, `trade__expired`, `trade__not_open`, `trade__stale`,
/// `trade__no_character`, `trade__unknown_item`, `trade__not_enough`.
pub async fn set_offer(universe_id: ObjectId, user_id: u64, id: ObjectId, lines: Vec<TradeLine>, version: u64, now: u64) -> Result<Trade, Error> {
    logic::check_offer_shape(&lines)?;
    let trade = load(universe_id, id, user_id, now).await?;
    let side = logic::check_edit(&trade, user_id, version)?;

    let character = get_character_by_user_id(universe_id, user_id).await?.ok_or("trade__no_character")?;
    let mut known = HashSet::new();
    for line in &lines {
        if let Some(item) = crate::database::items::get_item_by_id(universe_id, line.item_id).await? {
            if item.universe_id == universe_id {
                known.insert(item._id);
            }
        }
    }
    let stock = crate::craft::service::stock_of(&Inventory::get_by_character_id(universe_id, character._id).await?);
    logic::check_offer_stock(&lines, &known, &stock)?;

    let mut next = trade.clone();
    logic::apply_offer(&mut next, side, lines, now);
    let items = mongodb::bson::to_bson(&logic::side(&next, side).items)?;
    let update = doc! {"$set": {
        format!("{}.items", side.field()): items,
        "a.validated": false,
        "b.validated": false,
        "version": next.version as i64,
        "updated_at": now as i64,
    }};
    let filter = doc! {"_id": id, "status": "open", "version": trade.version as i64, "active": true};
    let Some(updated) = trades::update_if(filter, update).await? else { return Err(conflict(universe_id, id, TradeStatus::Open).await) };
    publish(&updated);
    Ok(updated)
}

/// Résultat d'une validation.
#[derive(Debug, Clone)]
pub struct Validated {
    pub trade: Trade,
    /// Vrai si l'échange vient d'être exécuté (les deux joueurs avaient validé).
    pub executed: bool,
}

/// `user_id` valide la version `version`. Si l'autre joueur a déjà validé la même version,
/// l'échange est exécuté.
///
/// # Errors
/// `trade__not_found`, `trade__not_yours`, `trade__expired`, `trade__not_open`,
/// `trade__stale`, `trade__empty`, `trade__items_missing`.
pub async fn validate(universe_id: ObjectId, user_id: u64, id: ObjectId, version: u64, now: u64) -> Result<Validated, Error> {
    let trade = load(universe_id, id, user_id, now).await?;
    let side = logic::check_edit(&trade, user_id, version)?;
    logic::check_not_empty(&trade)?;

    let filter = doc! {"_id": id, "status": "open", "version": version as i64, "active": true};
    let update = doc! {"$set": {format!("{}.validated", side.field()): true, "updated_at": now as i64}};
    let Some(after) = trades::update_if(filter, update).await? else { return Err(conflict(universe_id, id, TradeStatus::Open).await) };
    publish(&after);
    // Relu après l'écriture : la validation de l'autre joueur est celle de la même version.
    if logic::apply_validation(&mut after.clone(), side, now) {
        return execute(after, user_id, now).await;
    }
    Ok(Validated { trade: after, executed: false })
}

/// Nombre d'essais d'une transaction en conflit d'écriture (exécution concurrente).
pub(crate) const TRANSACTION_ATTEMPTS: usize = 5;

/// Exécute un échange validé des deux côtés, dans une transaction. `by` : la dernière validation.
async fn execute(trade: Trade, by: u64, now: u64) -> Result<Validated, Error> {
    let universe_id = trade.universe_id;
    let (char_a, char_b) = (
        get_character_by_user_id(universe_id, trade.a.user_id).await?,
        get_character_by_user_id(universe_id, trade.b.user_id).await?,
    );
    let (Some(char_a), Some(char_b)) = (char_a, char_b) else {
        reset_validations(&trade, now).await?;
        return Err("trade__items_missing".into());
    };

    for attempt in 1..=TRANSACTION_ATTEMPTS {
        match run_exchange(&trade, char_a._id, char_b._id, now).await {
            Ok(Some(done)) => {
                publish(&done);
                for (side, to) in [(&done.a, done.b.user_id), (&done.b, done.a.user_id)] {
                    crate::property::service::after_transfer(universe_id, &side.properties, side.user_id, to, done._id).await;
                }
                // Les deux offres, du point de vue du dernier qui a validé.
                let (mine, theirs) = if by == done.a.user_id { (&done.a.items, &done.b.items) } else { (&done.b.items, &done.a.items) };
                audit(&done, "trade.done", Some(by))
                    .items(mine.iter().map(|l| (l.item_id, l.amount)), Some(Dir::Out))
                    .items(theirs.iter().map(|l| (l.item_id, l.amount)), Some(Dir::In))
                    .detail_n("version", done.version)
                    .record();
                return Ok(Validated { trade: done, executed: true });
            }
            // Déjà exécuté (ou modifié) par une requête concurrente : rien n'a bougé ici.
            Ok(None) => {
                let current = trades::get(universe_id, trade._id).await?.ok_or("trade__not_found")?;
                let executed = current.status == TradeStatus::Done;
                return Ok(Validated { trade: current, executed });
            }
            Err(ExchangeError::ItemsMissing) => {
                reset_validations(&trade, now).await?;
                return Err("trade__items_missing".into());
            }
            Err(ExchangeError::Db(e)) if e.contains_label(mongodb::error::TRANSIENT_TRANSACTION_ERROR) && attempt < TRANSACTION_ATTEMPTS => {
                tokio::time::sleep(Duration::from_millis(20 * attempt as u64)).await;
            }
            Err(ExchangeError::Db(e)) => return Err(e.into()),
        }
    }
    Err("trade__stale".into())
}

enum ExchangeError {
    ItemsMissing,
    Db(mongodb::error::Error),
}

impl From<mongodb::error::Error> for ExchangeError {
    fn from(e: mongodb::error::Error) -> Self {
        ExchangeError::Db(e)
    }
}

/// Une tentative de la transaction. `Ok(None)` : l'échange n'est plus exécutable (déjà fait).
async fn run_exchange(trade: &Trade, char_a: ObjectId, char_b: ObjectId, now: u64) -> Result<Option<Trade>, ExchangeError> {
    let client = crate::database::db_client::get_db_client().await;
    let mut session = client.start_session().await?;
    session.start_transaction().await?;
    let result: Result<Option<Trade>, ExchangeError> = async {
        // D'abord l'échange : seule la première exécution le trouve encore ouvert et validé.
        let filter = doc! {
            "_id": trade._id, "universe_id": trade.universe_id, "status": "open", "active": true,
            "version": trade.version as i64, "a.validated": true, "b.validated": true,
        };
        let update = doc! {"$set": {"status": "done", "active": false, "updated_at": now as i64}};
        let Some(done) = trades::update_if_with_session(&mut session, filter, update).await? else { return Ok(None) };

        // Les offres relues dans la transaction (celles du document qu'on vient de verrouiller).
        let moves = [(&done.a.items, char_a, char_b), (&done.b.items, char_b, char_a)];
        for (lines, from, _) in moves {
            for line in lines {
                if !Inventory::remove_item_from_holder_with_session(&mut session, trade.universe_id, from, HolderType::Character, line.item_id, line.amount).await? {
                    return Err(ExchangeError::ItemsMissing);
                }
            }
        }
        for (lines, _, to) in moves {
            for line in lines {
                Inventory::add_item_to_inventory_with_session(&mut session, trade.universe_id, to, HolderType::Character, line.item_id, line.amount).await?;
            }
        }
        // Propriétés offertes : changent de main seulement si chacun possède encore les siennes.
        for (side, to) in [(&done.a, done.b.user_id), (&done.b, done.a.user_id)] {
            if !crate::property::service::transfer_with_session(&mut session, trade.universe_id, &side.properties, side.user_id, to, now).await? {
                return Err(ExchangeError::ItemsMissing);
            }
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

/// Valide la transaction ; recommence si le résultat est incertain (coupure réseau au moment du
/// commit), comme le recommande MongoDB.
pub(crate) async fn commit(session: &mut mongodb::ClientSession) -> mongodb::error::Result<()> {
    let mut tries = 0;
    loop {
        match session.commit_transaction().await {
            Err(e) if e.contains_label(mongodb::error::UNKNOWN_TRANSACTION_COMMIT_RESULT) && tries < 3 => tries += 1,
            other => return other,
        }
    }
}

/// Après un échec d'exécution : les validations sont annulées (l'offre n'est plus honorable).
async fn reset_validations(trade: &Trade, now: u64) -> mongodb::error::Result<()> {
    let filter = doc! {"_id": trade._id, "status": "open", "version": trade.version as i64, "active": true};
    if let Some(t) = trades::update_if(filter, doc! {"$set": {"a.validated": false, "b.validated": false, "updated_at": now as i64}}).await? {
        publish(&t);
    }
    Ok(())
}

/// Remplace les propriétés offertes par `user_id` (`docs/activity/PROPERTY_SPEC.md`). Comme une
/// offre d'objets : annule les deux validations et incrémente la version.
///
/// # Errors
/// `trade__not_found`, `trade__not_yours`, `trade__expired`, `trade__not_open`, `trade__stale`,
/// `property__not_owner`, `property__not_found`, `property__too_many_in_offer`.
pub async fn set_property_offer(universe_id: ObjectId, user_id: u64, id: ObjectId, property_ids: Vec<ObjectId>, version: u64, now: u64) -> Result<Trade, Error> {
    let trade = load(universe_id, id, user_id, now).await?;
    let side = logic::check_edit(&trade, user_id, version)?;
    crate::property::service::check_offer(universe_id, user_id, &property_ids).await?;
    let ids: Vec<mongodb::bson::Bson> = property_ids.iter().map(|p| mongodb::bson::Bson::ObjectId(*p)).collect();
    let update = doc! {"$set": {
        format!("{}.properties", side.field()): ids,
        "a.validated": false,
        "b.validated": false,
        "version": (trade.version + 1) as i64,
        "updated_at": now as i64,
    }};
    let filter = doc! {"_id": id, "status": "open", "version": trade.version as i64, "active": true};
    let Some(updated) = trades::update_if(filter, update).await? else { return Err(conflict(universe_id, id, TradeStatus::Open).await) };
    publish(&updated);
    Ok(updated)
}

// ---------------------------------------------------------------------------
// Balayage périodique
// ---------------------------------------------------------------------------

/// Passe en `expired` les échanges arrivés à échéance. Renvoie les échanges expirés.
pub async fn sweep(now: u64) -> mongodb::error::Result<Vec<Trade>> {
    let mut expired = Vec::new();
    for t in trades::overdue(now, now.saturating_sub(INACTIVITY_SECS)).await? {
        if !logic::is_overdue(&t, now) {
            continue;
        }
        if let Some(done) = finish(unchanged(&t), TradeStatus::Expired, now).await? {
            audit(&done, "trade.expire", None).detail("was", t.status.as_str()).record();
            expired.push(done);
        }
    }
    Ok(expired)
}

/// Tâche de fond, lancée une fois au démarrage (`main`) : index de la collection, puis balayage
/// toutes les minutes. Les joueurs d'un échange ouvert expiré sont prévenus sur Discord.
pub async fn run_sweeper() {
    trades::ensure_indexes().await;
    let mut tick = tokio::time::interval(Duration::from_secs(60));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        match sweep(now_secs()).await {
            Ok(expired) if !expired.is_empty() => {
                let http = crate::travel::logic::HTTP_CLIENT.lock().await.clone();
                if let Some(http) = http {
                    for t in &expired {
                        crate::trade::notify::expired(&http, t).await;
                    }
                }
            }
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "trade: balayage des échanges expirés impossible"),
        }
    }
}

// ---------------------------------------------------------------------------
// Vues (commande et activité)
// ---------------------------------------------------------------------------

/// Côté du joueur dans l'échange.
pub fn my_side(trade: &Trade, user_id: u64) -> Option<Side> {
    logic::side_of(trade, user_id).ok()
}

/// Ligne d'offre prête à afficher.
#[derive(Debug, Clone)]
pub struct LineView {
    pub item_id: ObjectId,
    pub name: String,
    pub amount: u64,
    /// Image de l'objet, seulement si elle est sur le CDN de Discord (seule origine permise).
    pub image_url: Option<String>,
}

/// Noms et images des objets d'une offre.
pub async fn describe(universe_id: ObjectId, lines: &[TradeLine]) -> Result<Vec<LineView>, Error> {
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        let item = crate::database::items::get_item_by_id(universe_id, line.item_id).await?;
        let name = item.as_ref().map(|i| i.item_name.clone()).unwrap_or_else(|| line.item_id.to_hex());
        let image_url = item.and_then(|i| i.image).filter(|u| crate::activity::images::is_allowed_image_url(u));
        out.push(LineView { item_id: line.item_id, name, amount: line.amount, image_url });
    }
    Ok(out)
}

/// Nom du personnage d'un joueur, sinon sa mention.
pub async fn player_name(universe_id: ObjectId, user_id: u64) -> Result<String, Error> {
    Ok(get_character_by_user_id(universe_id, user_id).await?.map(|c| c.name).unwrap_or_else(|| format!("<@{user_id}>")))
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

    struct World {
        universe_id: ObjectId,
        a: u64,
        b: u64,
        char_a: ObjectId,
        char_b: ObjectId,
        sword: ObjectId,
        bread: ObjectId,
    }

    async fn setup() -> World {
        trades::ensure_indexes().await;
        let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
        let universe_id = ObjectId::new();
        let (a, b, place) = (random_id(), random_id(), random_id());
        let (char_a, char_b) = (ObjectId::new(), ObjectId::new());
        for (user_id, id, name) in [(a, char_a, "Alice"), (b, char_b, "Bob")] {
            let c = Character { _id: id, user_id, universe_id, name: name.into(), stats: vec![], description: None, image: None };
            db.collection::<Character>(CHARACTERS_COLLECTION_NAME).insert_one(&c).await.unwrap();
            TravelGroup { _id: ObjectId::new(), universe_id, actual_space_id: place, members: vec![user_id], ..Default::default() }.insert().await.unwrap();
        }
        let (sword, bread) = (ObjectId::new(), ObjectId::new());
        for (id, name) in [(sword, "sword"), (bread, "bread")] {
            db.collection::<Document>(ITEM_COLLECTION_NAME)
                .insert_one(doc! {"_id": id, "universe_id": universe_id, "item_name": name, "item_usage": "None", "effects": [], "description": null,
                    "secret_informations": null, "image": null, "wiki_post_id": null, "inventory_id": null, "inventory_size": 0_i64})
                .await
                .unwrap();
        }
        Inventory::add_item_to_inventory(universe_id, char_a, HolderType::Character, sword, 1).await.unwrap();
        Inventory::add_item_to_inventory(universe_id, char_b, HolderType::Character, bread, 5).await.unwrap();
        World { universe_id, a, b, char_a, char_b, sword, bread }
    }

    async fn cleanup(w: &World) {
        let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
        for name in [CHARACTERS_COLLECTION_NAME, TRAVELS_COLLECTION_NAME, ITEM_COLLECTION_NAME, INVENTORY_COLLECTION_NAME, TRADES_COLLECTION_NAME, AUDIT_LOG_COLLECTION_NAME] {
            db.collection::<Document>(name).delete_many(doc! {"universe_id": w.universe_id}).await.unwrap();
        }
    }

    async fn quantity(w: &World, character: ObjectId, item: ObjectId) -> u64 {
        Inventory::get_by_character_id(w.universe_id, character).await.unwrap().iter().filter(|i| i.item_id == item).map(|i| i.quantity).sum()
    }

    /// Proposer, accepter, composer les offres, valider : les objets changent de main exactement
    /// une fois, même si la dernière validation arrive deux fois en même temps.
    #[test]
    #[ignore = "integration test: needs a running MongoDB replica set (MONGODB_* env vars); run with --ignored"]
    fn a_full_trade_moves_items_exactly_once() {
        block_on(async {
            let w = setup().await;
            let result = async {
                let now = now_secs();
                let t = propose(w.universe_id, w.a, w.b, now).await.unwrap();
                assert_eq!(propose(w.universe_id, w.b, w.a, now).await.unwrap_err().to_string(), "trade__already_trading");
                assert_eq!(accept(w.universe_id, w.a, t._id, now).await.unwrap_err().to_string(), "trade__not_yours", "only the recipient accepts");
                let t = accept(w.universe_id, w.b, t._id, now).await.unwrap();
                assert_eq!(t.status, TradeStatus::Open);
                assert!(is_trading(w.universe_id, w.a).await.unwrap(), "an open trade makes both players busy");
                assert_eq!(occupation::busy(w.universe_id, w.b).await.unwrap().check(occupation::Occupation::Craft), Err("trade__busy"));

                // Offres : trop demander est refusé, puis chacun offre ce qu'il a.
                let too_much = vec![TradeLine { item_id: w.sword, amount: 2 }];
                assert_eq!(set_offer(w.universe_id, w.a, t._id, too_much, 0, now).await.unwrap_err().to_string(), "trade__not_enough");
                let t = set_offer(w.universe_id, w.a, t._id, vec![TradeLine { item_id: w.sword, amount: 1 }], 0, now).await.unwrap();
                assert_eq!(t.version, 1);
                assert_eq!(validate(w.universe_id, w.a, t._id, 0, now).await.unwrap_err().to_string(), "trade__stale");
                let v = validate(w.universe_id, w.a, t._id, 1, now).await.unwrap();
                assert!(v.trade.a.validated && !v.executed);
                // Une modification de l'autre annule la validation déjà donnée.
                let t = set_offer(w.universe_id, w.b, t._id, vec![TradeLine { item_id: w.bread, amount: 3 }], 1, now).await.unwrap();
                assert!(!t.a.validated && !t.b.validated && t.version == 2);
                assert_eq!(set_offer(w.universe_id, 999, t._id, vec![], 2, now).await.unwrap_err().to_string(), "trade__not_yours");

                validate(w.universe_id, w.a, t._id, 2, now).await.unwrap();
                // Plusieurs validations finales simultanées : une seule exécution.
                let attempts = (0..8).map(|_| validate(w.universe_id, w.b, t._id, 2, now));
                let outcomes: Vec<_> = futures::future::join_all(attempts).await.into_iter().filter_map(|r| r.ok()).collect();
                assert!(!outcomes.is_empty(), "at least one validation succeeds");
                assert!(outcomes.iter().all(|v| v.trade.status == TradeStatus::Done));

                assert_eq!(quantity(&w, w.char_a, w.sword).await, 0);
                assert_eq!(quantity(&w, w.char_b, w.sword).await, 1, "the sword moved once");
                assert_eq!(quantity(&w, w.char_b, w.bread).await, 2);
                assert_eq!(quantity(&w, w.char_a, w.bread).await, 3, "three breads moved once");
                assert!(!is_trading(w.universe_id, w.a).await.unwrap());
                let s = state(w.universe_id, w.a, now).await.unwrap();
                assert!(s.trade.is_none());
                assert_eq!(s.last.map(|l| l.status), Some(TradeStatus::Done));
                assert_eq!(validate(w.universe_id, w.a, t._id, 2, now).await.unwrap_err().to_string(), "trade__not_open");

                // Journal : un seul `trade.done` (écrit en tâche de fond), noms figés, les deux offres.
                let done = crate::audit::wait_for(w.universe_id, "trade.done").await;
                assert_eq!(done.len(), 1, "{done:?}");
                let e = &done[0];
                assert_eq!(e.actor.as_deref(), Some(w.b.to_string().as_str()), "the last validation");
                assert_eq!(e.actor_name.as_deref(), Some("Bob"));
                assert_eq!(e.target.as_ref().map(|t| (t.id.clone(), t.name.clone())), Some((w.a.to_string(), "Alice".to_string())));
                let items: Vec<(String, i64, Option<String>)> = e.items.iter().map(|i| (i.name.clone(), i.amount, i.dir.clone())).collect();
                assert!(items.contains(&("bread".into(), 3, Some("out".into()))) && items.contains(&("sword".into(), 1, Some("in".into()))), "{items:?}");
                for kind in ["trade.propose", "trade.accept"] {
                    assert_eq!(crate::audit::wait_for(w.universe_id, kind).await.len(), 1, "{kind}");
                }
            }
            .await;
            cleanup(&w).await;
            result
        });
    }

    /// Une quantité qui manque au moment de l'exécution : rien n'est transféré.
    #[test]
    #[ignore = "integration test: needs a running MongoDB replica set (MONGODB_* env vars); run with --ignored"]
    fn a_missing_item_at_execution_moves_nothing() {
        block_on(async {
            let w = setup().await;
            let result = async {
                let now = now_secs();
                let t = propose(w.universe_id, w.a, w.b, now).await.unwrap();
                let t = accept(w.universe_id, w.b, t._id, now).await.unwrap();
                let t = set_offer(w.universe_id, w.a, t._id, vec![TradeLine { item_id: w.sword, amount: 1 }], 0, now).await.unwrap();
                let t = set_offer(w.universe_id, w.b, t._id, vec![TradeLine { item_id: w.bread, amount: 5 }], 1, now).await.unwrap();
                validate(w.universe_id, w.a, t._id, 2, now).await.unwrap();
                // Le pain disparaît entre l'offre et la validation (hors échange).
                assert!(Inventory::remove_item_from_holder(w.universe_id, w.char_b, HolderType::Character, w.bread, 1).await.unwrap());
                assert_eq!(validate(w.universe_id, w.b, t._id, 2, now).await.unwrap_err().to_string(), "trade__items_missing");
                assert_eq!(quantity(&w, w.char_a, w.sword).await, 1, "nothing moved");
                assert_eq!(quantity(&w, w.char_b, w.bread).await, 4);
                let t = trades::get(w.universe_id, t._id).await.unwrap().unwrap();
                assert_eq!(t.status, TradeStatus::Open);
                assert!(!t.a.validated && !t.b.validated, "validations are cancelled");

                // Annulation, puis plus d'échange actif.
                let t = cancel(w.universe_id, w.b, t._id, now).await.unwrap();
                assert_eq!(t.status, TradeStatus::Cancelled);
                assert!(state(w.universe_id, w.b, now).await.unwrap().trade.is_none());
            }
            .await;
            cleanup(&w).await;
            result
        });
    }

    /// Proposition non acceptée à temps, et échange ouvert inactif : expirés à la lecture.
    #[test]
    #[ignore = "integration test: needs a running MongoDB replica set (MONGODB_* env vars); run with --ignored"]
    fn overdue_trades_expire() {
        block_on(async {
            let w = setup().await;
            let result = async {
                let now = now_secs();
                let t = propose(w.universe_id, w.a, w.b, now - 200).await.unwrap();
                assert_eq!(accept(w.universe_id, w.b, t._id, now).await.unwrap_err().to_string(), "trade__expired");
                let t = propose(w.universe_id, w.a, w.b, now).await.unwrap();
                accept(w.universe_id, w.b, t._id, now - INACTIVITY_SECS).await.unwrap();
                assert!(!is_trading(w.universe_id, w.a).await.unwrap(), "an inactive open trade no longer blocks");
                let expired = sweep(now).await.unwrap();
                assert!(expired.iter().any(|e| e._id == t._id && e.status == TradeStatus::Expired));
            }
            .await;
            cleanup(&w).await;
            result
        });
    }
}
