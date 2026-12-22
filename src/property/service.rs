//! # Service des propriétés privées
//!
//! Toute la logique sans `poise::Context` : les commandes `/property`, `/adminproperty`, les
//! boutons Discord et l'API de l'activité (`activity::property_api`) appellent ces mêmes
//! fonctions (`docs/activity/PROPERTY_SPEC.md`). Les droits d'admin sont vérifiés par
//! l'appelant ; tout le reste (lieu, propriétaire, présence, monnaie) l'est ici.
//!
//! Sécurité :
//! - l'achat est une **transaction** : la propriété passe au joueur seulement si elle est encore
//!   sans propriétaire et au même prix, et la monnaie est retirée dans la même transaction ;
//! - la revente passe par l'échange (`trade`) : [`transfer_with_session`] change le
//!   propriétaire dans la transaction de l'échange, seulement s'il est encore le vendeur ;
//! - une effraction **se termine** en supprimant son document avec l'état attendu dans le filtre :
//!   seule la première fin (arrêt, abandon, entrée, annulation) l'obtient ;
//! - la base est la source de vérité ; les permissions Discord du salon en sont recalculées
//!   ([`resync`], sérialisé), au démarrage aussi ;
//! - **anonymat** de l'intrus pendant le délai, comme pour le vol : seul celui qui l'arrête
//!   apprend son nom ([`stop`]).
//!
//! Les erreurs sont des clés Fluent (`property__…`).

use std::sync::Arc;
use std::time::Duration;

use mongodb::bson::doc;
use mongodb::bson::oid::ObjectId;

use serenity::all::Http;

use crate::activity::events::{notify_users, EventKind};
use crate::audit::{Audit, Dir};
use crate::characters::ban;
use crate::database::characters::get_character_by_user_id;
use crate::database::inventory::{HolderType, Inventory};
use crate::database::places::{get_place_by_category_id, Place};
use crate::database::properties::{self, Intrusion, Presence, PresenceMode, Property};
use crate::database::thefts::TheftTarget;
use crate::database::tool::Tool;
use crate::discord::poise_structs::Error;
use crate::occupation;
use crate::property::logic::{self, Entry};
use crate::property::notify::{self, Outcome};
use crate::trade::service::{commit, ensure_not_trading, place_of, TRANSACTION_ATTEMPTS};
use crate::utility::keyed::{Busy, Locks};

pub use crate::trade::service::{now_secs, player_name};

/// Propriétés au plus dans une offre d'échange.
pub const MAX_TRADE_PROPERTIES: usize = 5;

// ---------------------------------------------------------------------------
// Outils communs
// ---------------------------------------------------------------------------

/// Prévient tout l'univers (activité) : la liste des propriétés et les alertes sont à relire.
/// L'évènement ne transporte rien (jamais l'intrus).
fn publish(universe_id: ObjectId) {
    notify_users(EventKind::PropertyUpdated, universe_id, vec![]);
}

fn audit(p: &Property, kind: &str) -> Audit {
    Audit::new(p.universe_id, kind).at_place(p.place_id).target("property", p._id.to_hex(), p.name.clone())
}

async fn bot_http() -> Option<Arc<Http>> {
    crate::travel::logic::HTTP_CLIENT.lock().await.clone()
}

/// Propriété `id` de l'univers.
pub async fn get(universe_id: ObjectId, id: ObjectId) -> Result<Property, Error> {
    Ok(properties::get(universe_id, id).await?.ok_or("property__not_found")?)
}

async fn place(universe_id: ObjectId, place_id: u64) -> Result<Place, Error> {
    Ok(get_place_by_category_id(universe_id, place_id).await?.ok_or("property__place_not_found")?)
}

/// Intrus actuellement entrés dans la propriété.
async fn intruders_in(p: &Property) -> mongodb::error::Result<Vec<u64>> {
    Ok(properties::presence_in(p.universe_id, p._id).await?.into_iter().filter(|x| x.mode == PresenceMode::Intruder).map(|x| x.user_id).collect())
}

/// Les synchronisations Discord d'une même propriété passent une à une : la dernière lit toujours
/// l'état le plus récent. Deux propriétés ne s'attendent jamais (audit n°5, N5).
static SYNC: Locks<ObjectId> = Locks::new();
/// Propriétés dont une synchronisation attend déjà son tour : elle lira aussi les changements
/// suivants, inutile d'en ajouter une.
static WAITING: Busy<ObjectId> = Busy::new();
/// Délai maximal d'une synchronisation (Discord lent).
const SYNC_TIMEOUT: Duration = Duration::from_secs(60);

async fn resync_now(http: &Http, universe_id: ObjectId, id: ObjectId) {
    let Some(waiting) = WAITING.take(id) else { return };
    let one_at_a_time = SYNC.lock(id).await;
    drop(waiting);
    let Ok(Some(p)) = properties::get(universe_id, id).await else { return };
    // Lecture en échec : le salon reste comme il est, plutôt que fermé à ceux qui sont dedans.
    let Ok(intruders) = intruders_in(&p).await else { return };
    // Un joueur banni n'a accès à aucun salon (audit n°5, D6).
    let intruders = ban::not_banned(universe_id, &intruders);
    match tokio::time::timeout(SYNC_TIMEOUT, notify::sync_channel(http, &p, &intruders)).await {
        Ok(notify::Sync::ChannelGone) => {
            drop(one_at_a_time);
            if let Err(e) = on_channel_deleted(p.channel_id).await {
                tracing::warn!(error = %e, "property: salon disparu, propriété non retirée");
            }
        }
        Ok(_) => {}
        Err(_) => tracing::warn!(channel = p.channel_id, "property: Discord trop lent, permissions non appliquées"),
    }
}

/// Recalcule (en tâche de fond) les permissions Discord du salon depuis la base.
pub async fn resync(p: &Property) {
    let Some(http) = bot_http().await else { return };
    let (universe_id, id) = (p.universe_id, p._id);
    tokio::spawn(async move { resync_now(&http, universe_id, id).await });
}

// ---------------------------------------------------------------------------
// Administration
// ---------------------------------------------------------------------------

/// Enregistre un salon existant du lieu `place` comme propriété (sans Discord : le salon a été
/// vérifié ou créé par l'appelant). `price` : à vendre à ce prix ; `None` : privé, pas à vendre.
#[allow(clippy::too_many_arguments)]
pub async fn register(universe_id: ObjectId, by: u64, place: &Place, channel_id: u64, name: &str, price: Option<u64>, entry_secs: u64, now: u64) -> Result<Property, Error> {
    let name = logic::check_name(name)?;
    let price = price.map(logic::check_price).transpose()?;
    if place.universe_id != universe_id {
        return Err("property__place_not_found".into());
    }
    if place.central_channel_id == Some(channel_id) {
        return Err("property__central_channel".into());
    }
    let p = Property {
        _id: ObjectId::new(),
        universe_id,
        place_id: place.category_id,
        server_id: place.server_id,
        channel_id,
        name,
        owner_id: None,
        price,
        authorized: vec![],
        entry_secs: logic::clamp_entry_secs(entry_secs),
        created_by: by,
        created_at: now,
        acquired_at: None,
    };
    if let Err(e) = properties::insert(&p).await {
        return Err(if properties::is_duplicate_key(&e) { "property__already_property".into() } else { e.into() });
    }
    let a = audit(&p, "property.create").by(by).detail_id("channel", channel_id).detail_n("entry_secs", p.entry_secs);
    match price {
        Some(price) => a.detail_n("price", price),
        None => a,
    }
    .record();
    publish(universe_id);
    resync(&p).await;
    Ok(p)
}

/// Marque un salon existant (textuel, dans la catégorie d'un lieu de l'univers) comme propriété.
pub async fn mark_channel(http: &Http, universe_id: ObjectId, by: u64, channel_id: u64, name: Option<&str>, price: Option<u64>, entry_secs: u64) -> Result<Property, Error> {
    let (guild, parent, channel_name) = notify::channel_info(http, channel_id).await.ok_or("property__channel_not_found")?;
    let place = place(universe_id, parent.ok_or("property__not_a_place_channel")?).await.map_err(|_| Error::from("property__not_a_place_channel"))?;
    if place.server_id != guild {
        return Err("property__not_a_place_channel".into());
    }
    let name = name.map(str::to_string).unwrap_or(channel_name);
    register(universe_id, by, &place, channel_id, &name, price, entry_secs, now_secs()).await
}

/// Crée un salon privé dans le lieu, puis la propriété. Le salon est supprimé si l'enregistrement
/// échoue.
pub async fn create_with_channel(http: &Http, universe_id: ObjectId, by: u64, place_id: u64, name: &str, price: Option<u64>, entry_secs: u64) -> Result<Property, Error> {
    let name = logic::check_name(name)?;
    price.map(logic::check_price).transpose()?;
    let place = place(universe_id, place_id).await?;
    let channel_id = notify::create_channel(http, &place, &name).await?;
    match register(universe_id, by, &place, channel_id, &name, price, entry_secs, now_secs()).await {
        Ok(p) => Ok(p),
        Err(e) => {
            let _ = serenity::all::ChannelId::new(channel_id).delete(http).await;
            Err(e)
        }
    }
}

/// Modifie le prix (`Some(None)` : plus à vendre) et/ou le temps d'entrée.
pub async fn update(universe_id: ObjectId, by: u64, id: ObjectId, price: Option<Option<u64>>, entry_secs: Option<u64>) -> Result<Property, Error> {
    let before = get(universe_id, id).await?;
    let mut set = doc! {};
    if let Some(price) = price {
        match price.map(logic::check_price).transpose()? {
            Some(p) => set.insert("price", p as i64),
            None => set.insert("price", mongodb::bson::Bson::Null),
        };
    }
    if let Some(secs) = entry_secs {
        set.insert("entry_secs", logic::clamp_entry_secs(secs) as i64);
    }
    if set.is_empty() {
        return Ok(before);
    }
    let after = properties::update_if(properties::by_id(universe_id, id), doc! {"$set": set}).await?.ok_or("property__not_found")?;
    let opt = |p: Option<u64>| p.map(|p| p as i64);
    audit(&after, "property.update").by(by).change("price", opt(before.price), opt(after.price)).change("entry_secs", before.entry_secs as i64, after.entry_secs as i64).record();
    publish(universe_id);
    Ok(after)
}

/// Fin forcée de l'effraction en cours sur une propriété (retirée, reprise…).
async fn cancel_intrusion_on(universe_id: ObjectId, property_id: ObjectId, name: &str, now: u64) -> Result<(), Error> {
    if let Some(i) = properties::delete_intrusion_if(doc! {"universe_id": universe_id, "property_id": property_id}).await? {
        finish(&i, name, Outcome::Cancelled, now, true).await;
    }
    Ok(())
}

/// L'univers reprend la propriété : plus de propriétaire ni d'autorisés, présences vidées ;
/// remise en vente à `price` (sinon à son dernier prix, s'il y en a un).
pub async fn reclaim(universe_id: ObjectId, by: Option<u64>, id: ObjectId, price: Option<u64>, reason: &str) -> Result<Property, Error> {
    let before = get(universe_id, id).await?;
    let price = match price {
        Some(p) => Some(logic::check_price(p)?),
        None => before.price,
    };
    let price_bson = price.map(|p| mongodb::bson::Bson::Int64(p as i64)).unwrap_or(mongodb::bson::Bson::Null);
    let after = properties::update_if(
        properties::by_id(universe_id, id),
        doc! {"$set": {"owner_id": mongodb::bson::Bson::Null, "authorized": [], "price": price_bson, "acquired_at": mongodb::bson::Bson::Null}},
    )
    .await?
    .ok_or("property__not_found")?;
    properties::clear_presence(universe_id, id, &[]).await?;
    cancel_intrusion_on(universe_id, id, &after.name, now_secs()).await?;
    let a = audit(&after, "property.reclaim").detail("reason", reason);
    let a = if let Some(by) = by { a.by(by) } else { a };
    let a = if let Some(owner) = before.owner_id { a.detail_id("former_owner", owner) } else { a };
    match price {
        Some(p) => a.detail_n("price", p),
        None => a,
    }
    .record();
    publish(universe_id);
    resync(&after).await;
    Ok(after)
}

/// Retire la propriété : le salon redevient un salon ordinaire du lieu (permissions de sa
/// catégorie). Le salon n'est pas supprimé.
pub async fn remove(universe_id: ObjectId, by: u64, id: ObjectId) -> Result<Property, Error> {
    let p = properties::delete_if(properties::by_id(universe_id, id)).await?.ok_or("property__not_found")?;
    properties::clear_presence(universe_id, id, &[]).await?;
    cancel_intrusion_on(universe_id, id, &p.name, now_secs()).await?;
    let a = audit(&p, "property.delete").by(by);
    if let Some(owner) = p.owner_id { a.detail_id("former_owner", owner) } else { a }.record();
    publish(universe_id);
    if let Some(http) = bot_http().await {
        let gone = p.clone();
        tokio::spawn(async move { notify::unseal(&http, &gone).await });
    }
    Ok(p)
}

/// Salon supprimé à la main sur Discord : la propriété disparaît (le propriétaire n'est pas
/// remboursé ; l'admin le voit dans le journal).
pub async fn on_channel_deleted(channel_id: u64) -> Result<(), Error> {
    for p in properties::by_channel_any(channel_id).await? {
        if properties::delete_if(properties::by_id(p.universe_id, p._id)).await?.is_none() {
            continue;
        }
        properties::clear_presence(p.universe_id, p._id, &[]).await?;
        cancel_intrusion_on(p.universe_id, p._id, &p.name, now_secs()).await?;
        let a = audit(&p, "property.delete").detail("reason", "channel_deleted");
        if let Some(owner) = p.owner_id { a.detail_id("former_owner", owner) } else { a }.record();
        publish(p.universe_id);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Achat
// ---------------------------------------------------------------------------

/// Le joueur achète la propriété à l'univers. `expected_price` : prix affiché ; s'il a changé,
/// refus `property__price_changed`.
///
/// # Errors
/// `property__not_found`, `property__no_character`, `property__not_here`, `trade__busy`,
/// `property__not_for_sale`, `property__already_yours`, `property__price_changed`,
/// `property__no_currency`, `property__not_enough_money`.
pub async fn buy(universe_id: ObjectId, user_id: u64, id: ObjectId, expected_price: Option<u64>) -> Result<Property, Error> {
    let character = get_character_by_user_id(universe_id, user_id).await?.ok_or("property__no_character")?;
    let _lock = occupation::lock(universe_id, user_id).await;
    let p = get(universe_id, id).await?;
    logic::check_at_place(&p, place_of(universe_id, user_id).await?)?;
    ensure_not_trading(universe_id, user_id).await?;
    let price = logic::check_buy(&p, user_id, expected_price)?;
    let currency = if price > 0 { Some(crate::shop::service::currency_of(universe_id).await?.ok_or("property__no_currency")?) } else { None };
    let now = now_secs();
    for attempt in 1..=TRANSACTION_ATTEMPTS {
        match run_buy(&p, user_id, character._id, currency.as_ref().map(|c| c._id), price, now).await {
            Ok(bought) => {
                let a = audit(&bought, "property.buy").by(user_id).detail_n("price", price);
                match &currency {
                    Some(c) => a.item(c._id, price, Some(Dir::Out)),
                    None => a,
                }
                .record();
                publish(universe_id);
                resync(&bought).await;
                return Ok(bought);
            }
            Err(TxError::Refused(key)) => return Err(key.into()),
            Err(TxError::Db(e)) if e.contains_label(mongodb::error::TRANSIENT_TRANSACTION_ERROR) && attempt < TRANSACTION_ATTEMPTS => {
                tokio::time::sleep(Duration::from_millis(20 * attempt as u64)).await;
            }
            Err(TxError::Db(e)) => return Err(e.into()),
        }
    }
    Err("property__busy_retry".into())
}

enum TxError {
    Refused(&'static str),
    Db(mongodb::error::Error),
}

impl From<mongodb::error::Error> for TxError {
    fn from(e: mongodb::error::Error) -> Self {
        TxError::Db(e)
    }
}

/// Une tentative : la propriété est relue dans la transaction (toujours à vendre, même prix),
/// puis propriétaire et monnaie changent ensemble ou pas du tout.
async fn run_buy(p: &Property, user_id: u64, character_id: ObjectId, currency: Option<ObjectId>, price: u64, now: u64) -> Result<Property, TxError> {
    let client = crate::database::db_client::get_db_client().await;
    let mut session = client.start_session().await?;
    session.start_transaction().await?;
    let result: Result<Property, TxError> = async {
        let filter = doc! {"_id": p._id, "universe_id": p.universe_id, "owner_id": null, "price": price as i64};
        let update = doc! {"$set": {"owner_id": user_id.to_string(), "authorized": [], "acquired_at": now as i64}};
        let bought = properties::update_if_with_session(&mut session, filter, update).await?.ok_or(TxError::Refused("property__not_for_sale"))?;
        if let Some(currency) = currency {
            if !Inventory::remove_item_from_holder_with_session(&mut session, p.universe_id, character_id, HolderType::Character, currency, price).await? {
                return Err(TxError::Refused("property__not_enough_money"));
            }
        }
        Ok(bought)
    }
    .await;
    match result {
        Ok(bought) => {
            commit(&mut session).await?;
            Ok(bought)
        }
        Err(e) => {
            let _ = session.abort_transaction().await;
            Err(e)
        }
    }
}

// ---------------------------------------------------------------------------
// Autorisés
// ---------------------------------------------------------------------------

/// Remplace la liste des joueurs autorisés (propriétaire seulement). Un joueur retiré qui était
/// dans la propriété en sort.
pub async fn set_authorized(universe_id: ObjectId, owner: u64, id: ObjectId, users: &[u64]) -> Result<Property, Error> {
    let before = get(universe_id, id).await?;
    logic::check_owner(&before, owner)?;
    let list = logic::clean_authorized(owner, users)?;
    for u in &list {
        if get_character_by_user_id(universe_id, *u).await?.is_none() {
            return Err("property__unknown_player".into());
        }
    }
    let as_str: Vec<String> = list.iter().map(|u| u.to_string()).collect();
    let after = properties::update_if(doc! {"_id": id, "universe_id": universe_id, "owner_id": owner.to_string()}, doc! {"$set": {"authorized": as_str}})
        .await?
        .ok_or("property__not_owner")?;
    // Ceux qui perdent la clé sortent (les intrus restent jusqu'à leur expulsion).
    for pr in properties::presence_in(universe_id, id).await? {
        if pr.mode == PresenceMode::Resident && !logic::has_access(&after, pr.user_id) {
            properties::remove_presence(universe_id, pr.user_id, Some(id)).await?;
        }
    }
    let added: Vec<u64> = list.iter().filter(|u| !before.authorized.contains(u)).copied().collect();
    let removed: Vec<u64> = before.authorized.iter().filter(|u| !list.contains(u)).copied().collect();
    let to_bson = |v: &[u64]| v.iter().map(|u| mongodb::bson::Bson::String(u.to_string())).collect::<Vec<_>>();
    audit(&after, "property.authorize").by(owner).detail("added", to_bson(&added)).detail("removed", to_bson(&removed)).detail_n("count", list.len() as u64).record();
    publish(universe_id);
    resync(&after).await;
    Ok(after)
}

/// Ajoute (ou retire) un seul joueur (commandes `/property allow|revoke`).
pub async fn toggle_authorized(universe_id: ObjectId, owner: u64, id: ObjectId, user: u64, allow: bool) -> Result<Property, Error> {
    let p = get(universe_id, id).await?;
    logic::check_owner(&p, owner)?;
    let mut list = p.authorized.clone();
    if allow {
        list.push(user);
    } else {
        list.retain(|u| *u != user);
    }
    set_authorized(universe_id, owner, id, &list).await
}

// ---------------------------------------------------------------------------
// Entrer, sortir, expulser
// ---------------------------------------------------------------------------

/// Le joueur entre. Avec la clé : il est dedans (`Entry::Resident`). Sans : rien ne change, il
/// reçoit l'avertissement « violation de propriété » (`Entry::Trespass`) et peut confirmer par
/// [`intrude`].
pub async fn enter(universe_id: ObjectId, user_id: u64, id: ObjectId) -> Result<Entry, Error> {
    get_character_by_user_id(universe_id, user_id).await?.ok_or("property__no_character")?;
    let _lock = occupation::lock(universe_id, user_id).await;
    let p = get(universe_id, id).await?;
    logic::check_at_place(&p, place_of(universe_id, user_id).await?)?;
    if let Some(pr) = properties::presence_of(universe_id, user_id).await? {
        if pr.property_id == id {
            return Err("property__already_inside".into());
        }
    }
    if properties::intrusion_of(universe_id, user_id).await?.is_some() {
        return Err("property__already_intruding".into());
    }
    match logic::entry_for(&p, user_id) {
        Entry::Trespass => Ok(Entry::Trespass),
        Entry::Resident => {
            let left = properties::presence_of(universe_id, user_id).await?;
            properties::set_presence(&Presence { universe_id, user_id, property_id: id, place_id: p.place_id, mode: PresenceMode::Resident, since: now_secs() }).await?;
            after_leaving(left.as_ref()).await;
            audit(&p, "property.enter").by(user_id).record();
            publish(universe_id);
            Ok(Entry::Resident)
        }
    }
}

/// Après une sortie : un intrus perd ses permissions sur l'autre salon.
async fn after_leaving(left: Option<&Presence>) {
    if let Some(pr) = left.filter(|pr| pr.mode == PresenceMode::Intruder) {
        if let Ok(Some(p)) = properties::get(pr.universe_id, pr.property_id).await {
            resync(&p).await;
        }
    }
}

/// Le joueur sort de la propriété où il est.
pub async fn leave(universe_id: ObjectId, user_id: u64) -> Result<(), Error> {
    let left = properties::remove_presence(universe_id, user_id, None).await?.ok_or("property__not_inside")?;
    if let Ok(Some(p)) = properties::get(universe_id, left.property_id).await {
        audit(&p, "property.leave").by(user_id).detail("mode", left.mode.as_str()).record();
    }
    after_leaving(Some(&left)).await;
    publish(universe_id);
    Ok(())
}

/// `by`, résident **dans** la propriété, en expulse `target`. `from_channel` : le bouton a été
/// cliqué dans le salon de la propriété ; un propriétaire ou autorisé arrêté au lieu y est alors
/// considéré comme présent (il agit dans le salon).
pub async fn expel(universe_id: ObjectId, by: u64, id: ObjectId, target: u64, from_channel: bool) -> Result<(), Error> {
    let p = get(universe_id, id).await?;
    let mut by_presence = properties::presence_of(universe_id, by).await?;
    if from_channel && logic::has_access(&p, by) && place_of(universe_id, by).await? == Some(p.place_id) && by_presence.as_ref().is_none_or(|pr| pr.property_id != id) {
        let here = Presence { universe_id, user_id: by, property_id: id, place_id: p.place_id, mode: PresenceMode::Resident, since: now_secs() };
        properties::set_presence(&here).await?;
        by_presence = Some(here);
    }
    let target_presence = properties::presence_of(universe_id, target).await?;
    logic::check_expel(&p, by, by_presence.as_ref(), target, target_presence.as_ref())?;
    let gone = properties::remove_presence(universe_id, target, Some(id)).await?.ok_or("property__target_not_inside")?;
    audit(&p, "property.expel").by(by).detail_id("expelled", target).detail("mode", gone.mode.as_str()).record();
    publish(universe_id);
    after_leaving(Some(&gone)).await;
    if let Some(http) = bot_http().await.filter(|_| !crate::activity::online::is_online(universe_id, target)) {
        let (name, server) = (p.name.clone(), p.server_id);
        tokio::spawn(async move { notify::tell_expelled(&http, server, target, &name).await });
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Effraction
// ---------------------------------------------------------------------------

async fn delay_of(p: &Property) -> Result<u64, Error> {
    let theft = crate::database::universe::get_universe_by_id(p.universe_id).await?.map(|u| u.theft_delay_secs).unwrap_or(crate::database::universe::DEFAULT_THEFT_DELAY_SECS);
    Ok(logic::intrusion_delay(p.entry_secs, theft))
}

/// Le joueur, averti, confirme : effraction. Pendant `max(temps d'entrée, délai de vol)`,
/// toute personne présente au lieu (ou le propriétaire, d'où qu'il soit) peut l'arrêter ; sinon
/// il entre, avec le droit d'écrire mais sans l'historique.
///
/// # Errors
/// `property__no_character`, `property__already_intruding`, `property__not_found`,
/// `property__not_here`, `property__already_allowed`, `property__already_inside`,
/// `property__busy`, `property__intrusion_busy`.
pub async fn intrude(universe_id: ObjectId, user_id: u64, id: ObjectId, now: u64) -> Result<Intrusion, Error> {
    get_character_by_user_id(universe_id, user_id).await?.ok_or("property__no_character")?;
    let _lock = occupation::lock(universe_id, user_id).await;
    if properties::intrusion_of(universe_id, user_id).await?.is_some() {
        return Err("property__already_intruding".into());
    }
    let p = get(universe_id, id).await?;
    logic::check_at_place(&p, place_of(universe_id, user_id).await?)?;
    if logic::has_access(&p, user_id) {
        return Err("property__already_allowed".into());
    }
    if properties::presence_of(universe_id, user_id).await?.is_some_and(|pr| pr.property_id == id) {
        return Err("property__already_inside".into());
    }
    logic::check_free(&occupation::busy(universe_id, user_id).await?)?;
    if properties::intrusion_on(universe_id, id).await?.is_some() {
        return Err("property__intrusion_busy".into());
    }
    let delay = delay_of(&p).await?;
    let intrusion = logic::new_intrusion(&p, user_id, now, delay);
    if let Err(e) = properties::insert_intrusion(&intrusion).await {
        if !properties::is_duplicate_key(&e) {
            return Err(e.into());
        }
        return Err(if properties::intrusion_of(universe_id, user_id).await?.is_some() { "property__already_intruding" } else { "property__intrusion_busy" }.into());
    }
    audit(&p, "property.intrude").by(user_id).detail_n("delay_secs", delay).record();
    publish(universe_id);
    if delay == 0 {
        drop(_lock);
        succeed(&intrusion, now).await?;
        return Ok(intrusion);
    }
    if let Some(http) = bot_http().await {
        let (i, posted) = (intrusion.clone(), p.clone());
        tokio::spawn(async move { notify::post_alerts(&http, &i, &posted).await });
    }
    Ok(intrusion)
}

/// Après la suppression de l'effraction (par celui qui l'a obtenue) : alertes retirées, intrus
/// prévenu (sauf s'il l'a lui-même abandonnée).
async fn finish(i: &Intrusion, property_name: &str, outcome: Outcome, _now: u64, tell: bool) {
    publish(i.universe_id);
    if let Some(http) = bot_http().await {
        let (i, name) = (i.clone(), property_name.to_string());
        tokio::spawn(async move {
            notify::remove_alerts(&http, &i).await;
            if tell {
                notify::tell_intruder(&http, &i, &name, outcome).await;
            }
        });
    }
}

/// Fin du délai sans opposition : l'intrus entre (s'il est toujours au lieu et la propriété
/// toujours là ; sinon l'effraction est annulée).
async fn succeed(i: &Intrusion, now: u64) -> Result<bool, Error> {
    let filter = doc! {"_id": i._id, "universe_id": i.universe_id, "ends_at": {"$lte": now as i64}};
    let Some(done) = properties::delete_intrusion_if(filter).await? else { return Ok(false) };
    let property = properties::get(done.universe_id, done.property_id).await?;
    // Un joueur banni pendant le délai n'entre pas (audit n°5, D6).
    let here = match ban::active(done.universe_id, done.intruder_id) {
        Some(_) => None,
        None => place_of(done.universe_id, done.intruder_id).await?,
    };
    let Some(p) = property.filter(|p| here == Some(p.place_id)) else {
        finish(&done, "", Outcome::Cancelled, now, true).await;
        if let Ok(Some(p)) = properties::get(done.universe_id, done.property_id).await {
            audit(&p, "property.intrude_cancel").detail_id("intruder", done.intruder_id).detail("reason", "left_place").record();
        }
        return Ok(true);
    };
    // Devenu autorisé entre-temps : il entre comme résident.
    let mode = if logic::has_access(&p, done.intruder_id) { PresenceMode::Resident } else { PresenceMode::Intruder };
    properties::set_presence(&Presence { universe_id: p.universe_id, user_id: done.intruder_id, property_id: p._id, place_id: p.place_id, mode, since: now }).await?;
    audit(&p, "property.intrude_success").detail_id("intruder", done.intruder_id).detail("mode", mode.as_str()).record();
    finish(&done, &p.name, Outcome::Entered, now, true).await;
    resync(&p).await;
    if mode == PresenceMode::Intruder {
        if let Some(http) = bot_http().await {
            let name = player_name(p.universe_id, done.intruder_id).await.unwrap_or_default();
            let (p, intruder) = (p.clone(), done.intruder_id);
            tokio::spawn(async move { notify::announce_intruder(&http, &p, intruder, &name).await });
        }
    }
    Ok(true)
}

/// `user_id` arrête l'effraction (présent au lieu, ou propriétaire / autorisé d'où qu'il soit).
/// Renvoie le nom de l'intrus, **pour lui seul**.
pub async fn stop(universe_id: ObjectId, user_id: u64, intrusion_id: ObjectId, now: u64) -> Result<String, Error> {
    // Le bouton d'une alerte se clique aussi en message privé, hors du contrôle du serveur.
    if ban::active(universe_id, user_id).is_some() {
        return Err("ban__active".into());
    }
    let i = properties::get_intrusion(universe_id, intrusion_id).await?.ok_or("property__intrusion_not_found")?;
    let p = get(universe_id, i.property_id).await?;
    logic::check_stop(&p, &i, user_id, place_of(universe_id, user_id).await?)?;
    let Some(stopped) = properties::delete_intrusion_if(properties::intrusion_by_id(universe_id, intrusion_id)).await? else {
        return Err("property__intrusion_not_found".into());
    };
    finish(&stopped, &p.name, Outcome::Stopped, now, true).await;
    audit(&p, "property.intrude_stop").by(user_id).detail_id("intruder", stopped.intruder_id).record();
    player_name(universe_id, stopped.intruder_id).await
}

/// L'intrus renonce.
pub async fn abort(universe_id: ObjectId, user_id: u64) -> Result<(), Error> {
    let i = properties::delete_intrusion_if(doc! {"universe_id": universe_id, "intruder_id": user_id.to_string()}).await?.ok_or("property__intrusion_not_found")?;
    let name = properties::get(universe_id, i.property_id).await?.map(|p| p.name).unwrap_or_default();
    finish(&i, &name, Outcome::Cancelled, now_secs(), false).await;
    if let Ok(Some(p)) = properties::get(universe_id, i.property_id).await {
        audit(&p, "property.intrude_cancel").by(user_id).detail("reason", "abort").record();
    }
    Ok(())
}

/// Le joueur est banni : son effraction s'arrête et il quitte la propriété où il est.
pub async fn expel_banned(universe_id: ObjectId, user_id: u64) {
    for (what, result) in [("effraction", abort(universe_id, user_id).await), ("présence", leave(universe_id, user_id).await)] {
        match result {
            Err(e) if !matches!(e.to_string().as_str(), "property__intrusion_not_found" | "property__not_inside") => {
                tracing::warn!(error = %e, what, "bannissement : propriété non quittée");
            }
            _ => {}
        }
    }
}

/// Masque l'alerte pour `user_id` (sans effet sur l'effraction).
pub async fn ignore(universe_id: ObjectId, user_id: u64, intrusion_id: ObjectId) -> Result<(), Error> {
    properties::update_intrusion_if(properties::intrusion_by_id(universe_id, intrusion_id), doc! {"$addToSet": {"ignored_by": user_id.to_string()}})
        .await?
        .ok_or("property__intrusion_not_found")?;
    notify_users(EventKind::PropertyUpdated, universe_id, vec![user_id]);
    Ok(())
}

// ---------------------------------------------------------------------------
// Crochet du vol : position dans le lieu
// ---------------------------------------------------------------------------

/// Propriété où se trouve le joueur (`None` : dehors, dans les salons communs du lieu).
pub async fn position_of(universe_id: ObjectId, user_id: u64) -> Result<Option<ObjectId>, Error> {
    Ok(properties::presence_of(universe_id, user_id).await?.map(|p| p.property_id))
}

/// Propriété où est posé un contenant (son salon), s'il y en a une.
pub async fn room_of_tool(universe_id: ObjectId, tool: &Tool) -> Result<Option<Property>, Error> {
    Ok(properties::by_channel(universe_id, tool.channel_id).await?)
}

/// Le voleur et sa cible sont-ils au même endroit du lieu (dehors, ou la même propriété) ?
pub async fn check_theft(universe_id: ObjectId, thief: u64, target: &TheftTarget) -> Result<(), Error> {
    let thief_room = position_of(universe_id, thief).await?;
    let target_room = match target {
        TheftTarget::Player { user_id } => match position_of(universe_id, *user_id).await? {
            Some(id) => properties::get(universe_id, id).await?.map(|p| p._id),
            None => None,
        },
        TheftTarget::Container { tool_id } => match Tool::get_by_id(universe_id, *tool_id).await? {
            Some(tool) => room_of_tool(universe_id, &tool).await?.map(|p| p._id),
            None => None,
        },
    };
    logic::check_theft_position(thief_room, target_room)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Revente par échange (`crate::trade`)
// ---------------------------------------------------------------------------

/// Propriétés que `user_id` peut mettre dans une offre : les siennes, sans doublon.
pub async fn check_offer(universe_id: ObjectId, user_id: u64, ids: &[ObjectId]) -> Result<(), Error> {
    if ids.len() > MAX_TRADE_PROPERTIES {
        return Err("property__too_many_in_offer".into());
    }
    for (n, id) in ids.iter().enumerate() {
        if ids[..n].contains(id) {
            return Err("trade__duplicate_item".into());
        }
        let p = get(universe_id, *id).await?;
        logic::check_owner(&p, user_id)?;
    }
    Ok(())
}

/// Dans la transaction de l'échange : chaque propriété passe de `from` à `to`, seulement si
/// `from` la possède encore. Faux : une propriété a changé de main (rien ne doit bouger).
pub async fn transfer_with_session(session: &mut mongodb::ClientSession, universe_id: ObjectId, ids: &[ObjectId], from: u64, to: u64, now: u64) -> mongodb::error::Result<bool> {
    for id in ids {
        let filter = doc! {"_id": id, "universe_id": universe_id, "owner_id": from.to_string()};
        let update = doc! {"$set": {"owner_id": to.to_string(), "authorized": [], "acquired_at": now as i64}};
        if properties::update_if_with_session(session, filter, update).await?.is_none() {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Après un échange exécuté : les anciens résidents sortent (la liste des autorisés est remise à
/// zéro), le salon suit, et chaque transfert est noté au journal.
pub async fn after_transfer(universe_id: ObjectId, ids: &[ObjectId], from: u64, to: u64, trade_id: ObjectId) {
    for id in ids {
        let Ok(Some(p)) = properties::get(universe_id, *id).await else { continue };
        if let Ok(present) = properties::presence_in(universe_id, *id).await {
            for pr in present.into_iter().filter(|pr| pr.mode == PresenceMode::Resident && !logic::has_access(&p, pr.user_id)) {
                let _ = properties::remove_presence(universe_id, pr.user_id, Some(*id)).await;
            }
        }
        audit(&p, "property.transfer").by(from).detail_id("to", to).detail("trade_id", trade_id.to_hex()).record();
        resync(&p).await;
    }
    if !ids.is_empty() {
        publish(universe_id);
    }
}

/// Noms des propriétés (affichage d'une offre).
pub async fn names(universe_id: ObjectId, ids: &[ObjectId]) -> Vec<(ObjectId, String, u64)> {
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        match properties::get(universe_id, *id).await {
            Ok(Some(p)) => out.push((p._id, p.name, p.place_id)),
            _ => out.push((*id, "?".into(), 0)),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Vues
// ---------------------------------------------------------------------------

/// Ce que voit un joueur.
#[derive(Debug, Clone, Default)]
pub struct PlayerState {
    /// Lieu où il est arrêté.
    pub place: Option<u64>,
    /// Propriétés de ce lieu.
    pub here: Vec<Property>,
    /// Ses propriétés (partout).
    pub mine: Vec<Property>,
    /// Où il est.
    pub presence: Option<Presence>,
    /// Présents dans la propriété où il est (s'il y est résident).
    pub occupants: Vec<Presence>,
    /// Son effraction en cours.
    pub intrusion: Option<Intrusion>,
    /// Effractions qu'il peut arrêter (lieu où il est, ou propriétés dont il a la clé), sans la
    /// sienne ni celles qu'il a masquées. Jamais l'intrus.
    pub alerts: Vec<Intrusion>,
}

pub async fn state(universe_id: ObjectId, user_id: u64) -> Result<PlayerState, Error> {
    let place = place_of(universe_id, user_id).await?;
    let here = match place {
        Some(pl) => properties::at_place(universe_id, pl).await?,
        None => vec![],
    };
    let mine = properties::of_owner(universe_id, user_id).await?;
    let presence = properties::presence_of(universe_id, user_id).await?;
    let occupants = match &presence {
        Some(pr) if pr.mode == PresenceMode::Resident => properties::presence_in(universe_id, pr.property_id).await?,
        _ => vec![],
    };
    let intrusion = properties::intrusion_of(universe_id, user_id).await?;
    let mut alerts: Vec<Intrusion> = match place {
        Some(pl) => properties::intrusions_at_place(universe_id, pl).await?,
        None => vec![],
    };
    let keyed: Vec<ObjectId> = properties::of_universe(universe_id).await?.into_iter().filter(|p| logic::has_access(p, user_id)).map(|p| p._id).collect();
    if !keyed.is_empty() {
        for i in properties::intrusions_on_properties(universe_id, &keyed).await? {
            if !alerts.iter().any(|a| a._id == i._id) {
                alerts.push(i);
            }
        }
    }
    alerts.retain(|i| i.intruder_id != user_id && !i.ignored_by.contains(&user_id));
    Ok(PlayerState { place, here, mine, presence, occupants, intrusion, alerts })
}

// ---------------------------------------------------------------------------
// Balayage périodique
// ---------------------------------------------------------------------------

/// Effractions arrivées au bout du délai (l'intrus entre) ou dont l'intrus est parti du lieu
/// (annulées) ; présences devenues sans objet (joueur parti, clé retirée) ; et, si
/// `check_owners`, propriétés dont le propriétaire n'a plus de personnage (reprises par
/// l'univers). Tout est en base : un délai en cours reprend après un redémarrage.
/// Un univers lent (règles de mods, Discord) ou un document illisible ne retient que lui : une
/// tâche par univers, jamais deux à la fois pour le même.
pub async fn sweep(now: u64, check_owners: bool) -> Result<(), Error> {
    for universe_id in properties::universes_to_sweep(check_owners).await? {
        let Some(turn) = SWEEPING.take(universe_id) else { continue };
        tokio::spawn(async move {
            let _turn = turn;
            if let Err(e) = sweep_universe(universe_id, now, check_owners).await {
                tracing::warn!(error = %e, universe = %universe_id, "property: balayage impossible");
            }
        });
    }
    Ok(())
}

static SWEEPING: Busy<ObjectId> = Busy::new();

async fn sweep_universe(universe_id: ObjectId, now: u64, check_owners: bool) -> Result<(), Error> {
    for i in properties::all_intrusions(universe_id).await? {
        if let Err(e) = sweep_intrusion(&i, now).await {
            tracing::warn!(error = %e, intrusion = %i._id, "property: effraction non traitée");
        }
    }
    for pr in properties::all_presence(universe_id).await? {
        if let Err(e) = sweep_presence(&pr).await {
            tracing::warn!(error = %e, property = %pr.property_id, "property: présence non vérifiée");
        }
    }
    if check_owners {
        for p in properties::owned(universe_id).await? {
            let Some(owner) = p.owner_id else { continue };
            if get_character_by_user_id(p.universe_id, owner).await?.is_none() {
                reclaim(p.universe_id, None, p._id, None, "owner_gone").await?;
            }
        }
    }
    Ok(())
}

async fn sweep_intrusion(i: &Intrusion, now: u64) -> Result<(), Error> {
    let property = properties::get(i.universe_id, i.property_id).await?;
    let gone = property.is_none() || place_of(i.universe_id, i.intruder_id).await? != Some(i.place_id);
    if !gone {
        if i.ends_at <= now {
            succeed(i, now).await?;
        }
        return Ok(());
    }
    if let Some(done) = properties::delete_intrusion_if(properties::intrusion_by_id(i.universe_id, i._id)).await? {
        let name = property.as_ref().map(|p| p.name.clone()).unwrap_or_default();
        finish(&done, &name, Outcome::Cancelled, now, true).await;
        if let Some(p) = &property {
            audit(p, "property.intrude_cancel").detail_id("intruder", done.intruder_id).detail("reason", "left_place").record();
        }
    }
    Ok(())
}

async fn sweep_presence(pr: &Presence) -> Result<(), Error> {
    let property = properties::get(pr.universe_id, pr.property_id).await?;
    let stale = match &property {
        Some(p) => logic::presence_is_stale(p, pr, place_of(pr.universe_id, pr.user_id).await?),
        None => true,
    };
    if !stale {
        return Ok(());
    }
    if let Some(left) = properties::remove_presence(pr.universe_id, pr.user_id, Some(pr.property_id)).await? {
        if let Some(p) = &property {
            audit(p, "property.leave").detail_id("player", left.user_id).detail("mode", left.mode.as_str()).detail("reason", "left_place").record();
        }
        after_leaving(Some(&left)).await;
        publish(pr.universe_id);
    }
    Ok(())
}

/// Tâche de fond, lancée une fois au démarrage (`main`) : index, balayage toutes les 5 secondes
/// (propriétaires sans personnage : toutes les minutes) et, dès que le bot est connecté, une
/// resynchronisation des permissions de tous les salons (rattrape ce qu'un arrêt a manqué).
pub async fn run_sweeper() {
    properties::ensure_indexes().await;
    let mut tick = tokio::time::interval(Duration::from_secs(5));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut synced = false;
    let mut n: u64 = 0;
    loop {
        tick.tick().await;
        n = n.wrapping_add(1);
        if let Err(e) = sweep(now_secs(), n % 12 == 0).await {
            tracing::warn!(error = %e, "property: balayage impossible");
        }
        if !synced {
            if let Some(http) = bot_http().await {
                synced = true;
                if let Ok(all) = properties::all().await {
                    for p in all {
                        resync_now(&http, p.universe_id, p._id).await;
                    }
                }
            }
        }
    }
}

/// Tests d'intégration MongoDB du service (sans Discord : aucun salon n'est créé).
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
        owner: u64,
        buyer: u64,
        witness: u64,
        char_buyer: ObjectId,
        place: Place,
        coin: ObjectId,
    }

    async fn setup(theft_delay: u64) -> World {
        properties::ensure_indexes().await;
        let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
        let universe_id = ObjectId::new();
        let coin = ObjectId::new();
        crate::database::universe::Universe { weather_climate: None, year_days: None,
            universe_id,
            name: "Propriété test".into(),
            creator_id: 1,
            global_time_modifier: 100,
            time_origin_timestamp: 0,
            creation_timestamp: 0,
            fog_enabled: false,
            theft_delay_secs: theft_delay,
                        theft_ping_victim: false,
            currency_item_id: Some(coin),
            travel_attempt_cooldown_secs: crate::database::universe::DEFAULT_TRAVEL_ATTEMPT_COOLDOWN_SECS,
        }
        .insert_universe()
        .await
        .unwrap();
        db.collection::<Document>(ITEM_COLLECTION_NAME)
            .insert_one(doc! {"_id": coin, "universe_id": universe_id, "item_name": "Écu", "item_usage": "None", "effects": [], "description": null,
                "secret_informations": null, "image": null, "wiki_post_id": null, "inventory_id": null, "inventory_size": 0_i64, "value": 1_i64})
            .await
            .unwrap();
        let (owner, buyer, witness, category) = (random_id(), random_id(), random_id(), random_id() >> 8);
        let mut char_buyer = ObjectId::new();
        for (user_id, name) in [(owner, "Olga"), (buyer, "Bruno"), (witness, "Wanda")] {
            let id = ObjectId::new();
            if user_id == buyer {
                char_buyer = id;
            }
            let c = Character { _id: id, user_id, universe_id, name: name.into(), stats: vec![], description: None, image: None };
            db.collection::<Character>(CHARACTERS_COLLECTION_NAME).insert_one(&c).await.unwrap();
            TravelGroup { _id: ObjectId::new(), universe_id, actual_space_id: category, members: vec![user_id], ..Default::default() }.insert().await.unwrap();
        }
        Inventory::add_item_to_inventory(universe_id, char_buyer, HolderType::Character, coin, 100).await.unwrap();
        let place = Place {
            _id: ObjectId::new(),
            universe_id,
            server_id: 1,
            category_id: category,
            role: 2,
            name: "Bourg".into(),
            modifiers: vec![],
            central_channel_id: Some(3),
            wiki: Default::default(),
        };
        place.insert().await.unwrap();
        World { universe_id, owner, buyer, witness, char_buyer, place, coin }
    }

    async fn cleanup(w: &World) {
        let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
        for name in [
            CHARACTERS_COLLECTION_NAME,
            TRAVELS_COLLECTION_NAME,
            ITEM_COLLECTION_NAME,
            INVENTORY_COLLECTION_NAME,
            PLACES_COLLECTION_NAME,
            PROPERTIES_COLLECTION_NAME,
            PROPERTY_PRESENCE_COLLECTION_NAME,
            PROPERTY_INTRUSIONS_COLLECTION_NAME,
            PLACED_ITEMS_COLLECTION_NAME,
            AUDIT_LOG_COLLECTION_NAME,
        ] {
            db.collection::<Document>(name).delete_many(doc! {"universe_id": w.universe_id}).await.unwrap();
        }
        db.collection::<Document>(UNIVERSES_COLLECTION_NAME).delete_one(doc! {"_id": w.universe_id}).await.unwrap();
    }

    fn err<T: std::fmt::Debug>(r: Result<T, Error>) -> String {
        r.unwrap_err().to_string()
    }

    async fn coins(w: &World) -> u64 {
        crate::shop::service::held(w.universe_id, w.char_buyer, w.coin).await.unwrap()
    }

    /// Achat (une seule fois, même en parallèle), autorisés, entrée, sortie, reprise.
    #[test]
    #[ignore = "integration test: needs a running MongoDB replica set (MONGODB_* env vars); run with --ignored"]
    fn buying_moves_money_once_and_keys_open_the_door() {
        block_on(async {
            let w = setup(60).await;
            let result = async {
                let u = w.universe_id;
                let now = now_secs();
                assert_eq!(err(register(u, 1, &w.place, 3, "Place", Some(1), 0, now).await), "property__central_channel");
                let house = register(u, 1, &w.place, random_id(), "Maison", Some(40), 0, now).await.unwrap();
                assert_eq!(err(register(u, 1, &w.place, house.channel_id, "Bis", None, 0, now).await), "property__already_property");

                assert_eq!(err(buy(u, w.buyer, house._id, Some(39)).await), "property__price_changed");
                let attempts = (0..6).map(|_| buy(u, w.buyer, house._id, Some(40)));
                let outcomes = futures::future::join_all(attempts).await;
                assert_eq!(outcomes.iter().filter(|r| r.is_ok()).count(), 1, "{outcomes:?}");
                assert_eq!(coins(&w).await, 60, "paid once");
                let house = get(u, house._id).await.unwrap();
                assert_eq!(house.owner_id, Some(w.buyer));
                assert_eq!(err(buy(u, w.owner, house._id, None).await), "property__not_for_sale");

                // Trop cher : rien ne bouge.
                let manor = register(u, 1, &w.place, random_id(), "Manoir", Some(1_000), 0, now).await.unwrap();
                assert_eq!(err(buy(u, w.buyer, manor._id, None).await), "property__not_enough_money");
                assert!(get(u, manor._id).await.unwrap().owner_id.is_none());
                assert_eq!(coins(&w).await, 60);

                // Clés : le propriétaire autorise Wanda ; Olga n'a pas la clé.
                assert_eq!(err(set_authorized(u, w.owner, house._id, &[w.witness]).await), "property__not_owner");
                assert_eq!(err(set_authorized(u, w.buyer, house._id, &[424242]).await), "property__unknown_player");
                set_authorized(u, w.buyer, house._id, &[w.witness, w.buyer]).await.unwrap();
                assert_eq!(get(u, house._id).await.unwrap().authorized, vec![w.witness]);
                assert_eq!(enter(u, w.witness, house._id).await.unwrap(), Entry::Resident);
                assert_eq!(position_of(u, w.witness).await.unwrap(), Some(house._id));
                assert_eq!(enter(u, w.owner, house._id).await.unwrap(), Entry::Trespass, "a warning, nothing else");
                assert_eq!(position_of(u, w.owner).await.unwrap(), None);
                // Clé retirée : Wanda sort.
                set_authorized(u, w.buyer, house._id, &[]).await.unwrap();
                assert_eq!(position_of(u, w.witness).await.unwrap(), None);

                // Reprise par l'univers : remise en vente à son prix, plus de propriétaire.
                enter(u, w.buyer, house._id).await.unwrap();
                let back = reclaim(u, Some(1), house._id, Some(55), "admin").await.unwrap();
                assert!(back.owner_id.is_none() && logic::is_for_sale(&back) && back.price == Some(55));
                assert_eq!(position_of(u, w.buyer).await.unwrap(), None, "everyone leaves");
                assert_eq!(crate::audit::wait_for(u, "property.buy").await.len(), 1);
                assert_eq!(crate::audit::wait_for(u, "property.reclaim").await.len(), 1);
            }
            .await;
            cleanup(&w).await;
            result
        });
    }

    /// Effraction : arrêtée par un présent (nom révélé à lui seul), puis réussie au bout du délai
    /// (balayage), expulsion par un résident présent seulement.
    #[test]
    #[ignore = "integration test: needs a running MongoDB replica set (MONGODB_* env vars); run with --ignored"]
    fn an_intrusion_can_be_stopped_or_succeeds_after_the_delay() {
        block_on(async {
            let w = setup(30).await;
            let result = async {
                let u = w.universe_id;
                let now = now_secs();
                let mut house = register(u, 1, &w.place, random_id(), "Maison", Some(0), 120, now).await.unwrap();
                buy(u, w.owner, house._id, None).await.unwrap();
                house = get(u, house._id).await.unwrap();

                let i = intrude(u, w.buyer, house._id, now).await.unwrap();
                assert_eq!(i.ends_at, now + 120, "max(entry 120 s, theft 30 s)");
                assert_eq!(err(intrude(u, w.buyer, house._id, now).await), "property__already_intruding");
                assert_eq!(err(intrude(u, w.owner, house._id, now).await), "property__already_allowed");
                assert_eq!(err(stop(u, w.buyer, i._id, now).await), "property__own_intrusion");
                let seen = state(u, w.witness).await.unwrap();
                assert_eq!(seen.alerts.len(), 1, "a witness at the place sees the alert");
                assert_eq!(stop(u, w.witness, i._id, now).await.unwrap(), "Bruno", "the stopper alone learns the name");
                assert!(properties::intrusion_of(u, w.buyer).await.unwrap().is_none());
                assert_eq!(err(stop(u, w.owner, i._id, now).await), "property__intrusion_not_found", "only one stop");

                // Banni pendant le délai (audit n°5, D6) : il n'entre pas, ne peut plus arrêter
                // personne, et quitte la propriété où il est.
                let i = intrude(u, w.buyer, house._id, now).await.unwrap();
                ban::remember_for_tests(u, w.buyer);
                ban::remember_for_tests(u, w.witness);
                assert_eq!(err(stop(u, w.witness, i._id, now).await), "ban__active");
                sweep_universe(u, i.ends_at, false).await.unwrap();
                assert!(properties::presence_of(u, w.buyer).await.unwrap().is_none(), "a banned intruder stays out");
                assert!(properties::intrusion_of(u, w.buyer).await.unwrap().is_none());
                ban::forget(u, w.buyer);
                ban::forget(u, w.witness);
                enter(u, w.owner, house._id).await.unwrap();
                expel_banned(u, w.owner).await;
                assert_eq!(position_of(u, w.owner).await.unwrap(), None);

                // Nouvelle tentative, personne ne réagit : l'intrus entre au bout du délai.
                let i = intrude(u, w.buyer, house._id, now).await.unwrap();
                sweep_universe(u, now + 60, false).await.unwrap();
                assert!(properties::intrusion_of(u, w.buyer).await.unwrap().is_some(), "still waiting");
                sweep_universe(u, i.ends_at, false).await.unwrap();
                let inside = properties::presence_of(u, w.buyer).await.unwrap().unwrap();
                assert_eq!((inside.property_id, inside.mode), (house._id, PresenceMode::Intruder));

                // Le propriétaire dans un autre salon du lieu ne peut plus agir ; entré, il expulse.
                assert_eq!(err(expel(u, w.owner, house._id, w.buyer, false).await), "property__not_inside");
                assert_eq!(err(expel(u, w.buyer, house._id, w.owner, false).await), "property__not_inside", "an intruder expels nobody");
                enter(u, w.owner, house._id).await.unwrap();
                expel(u, w.owner, house._id, w.buyer, false).await.unwrap();
                assert_eq!(position_of(u, w.buyer).await.unwrap(), None);
                for kind in ["property.intrude", "property.intrude_stop", "property.intrude_success", "property.expel"] {
                    assert!(!crate::audit::wait_for(u, kind).await.is_empty(), "{kind}");
                }
            }
            .await;
            cleanup(&w).await;
            result
        });
    }

    /// Vol : seulement dans la même pièce ; un intrus parti du lieu perd sa place ; propriétaire
    /// sans personnage : la propriété revient à l'univers.
    #[test]
    #[ignore = "integration test: needs a running MongoDB replica set (MONGODB_* env vars); run with --ignored"]
    fn positions_gate_theft_and_the_sweeper_cleans_up() {
        block_on(async {
            let w = setup(0).await;
            let result = async {
                let u = w.universe_id;
                let now = now_secs();
                let house = register(u, 1, &w.place, random_id(), "Maison", Some(0), 0, now).await.unwrap();
                buy(u, w.owner, house._id, None).await.unwrap();
                let tool = Tool {
                    _id: Some(ObjectId::new()),
                    universe_id: u,
                    server_id: 1,
                    owner_id: None,
                    category_id: w.place.category_id,
                    channel_id: house.channel_id,
                    area_id: None,
                    original_item: ObjectId::new(),
                    name: "Coffre".into(),
                    chained: None,
                    inventory_id: Some(ObjectId::new()),
                    inventory_size: 5,
                    protected: false,
                };
                let tool_id = tool._id.unwrap();
                tool.save().await.unwrap();
                let chest = TheftTarget::Container { tool_id };
                assert_eq!(err(check_theft(u, w.buyer, &chest).await), "property__not_same_room", "from outside");
                // Délai nul : l'intrus entre aussitôt, et peut viser le coffre.
                intrude(u, w.buyer, house._id, now).await.unwrap();
                assert_eq!(position_of(u, w.buyer).await.unwrap(), Some(house._id));
                check_theft(u, w.buyer, &chest).await.unwrap();
                assert_eq!(err(check_theft(u, w.buyer, &TheftTarget::Player { user_id: w.witness }).await), "property__not_same_room");

                // L'intrus part du lieu : sa présence disparaît au balayage.
                get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<Document>(TRAVELS_COLLECTION_NAME)
                    .update_one(doc! {"universe_id": u, "members": w.buyer.to_string()}, doc! {"$set": {"actual_space_id": 42_i64}}).await.unwrap();
                sweep_universe(u, now, false).await.unwrap();
                assert_eq!(position_of(u, w.buyer).await.unwrap(), None);

                // Le personnage du propriétaire disparaît : reprise par l'univers.
                get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<Document>(CHARACTERS_COLLECTION_NAME)
                    .delete_one(doc! {"universe_id": u, "user_id": w.owner.to_string()}).await.unwrap();
                sweep_universe(u, now, true).await.unwrap();
                let back = get(u, house._id).await.unwrap();
                assert!(back.owner_id.is_none() && logic::is_for_sale(&back));
                assert_eq!(crate::audit::wait_for(u, "property.reclaim").await[0].details.get_str("reason").unwrap(), "owner_gone");

                // Salon supprimé sur Discord : la propriété disparaît.
                on_channel_deleted(house.channel_id).await.unwrap();
                assert!(properties::get(u, house._id).await.unwrap().is_none());
            }
            .await;
            cleanup(&w).await;
            result
        });
    }
}
