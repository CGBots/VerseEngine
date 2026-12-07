//! Côté Discord des propriétés (`docs/activity/PROPERTY_SPEC.md`).
//!
//! - **Permissions du salon** ([`sync_channel`]) : recalculées depuis la base (source de vérité)
//!   après chaque changement et au démarrage ; une permission par membre, jamais de rôle.
//! - **Alerte d'effraction** : postée dans tous les salons textuels du lieu (salon central
//!   d'abord, au plus [`MAX_ALERT_CHANNELS`]), avec le bouton **Arrêter**
//!   (`property:stop:<id>`) ; le propriétaire la reçoit aussi en message privé. Jamais le nom de
//!   l'intrus. Supprimée à la fin.
//! - **Intrus entré** : message dans le salon de la propriété avec **Expulser**
//!   (`property:expel:<propriété>:<joueur>`).
//!
//! Un échec Discord (permission, limite) est journalisé ; il ne défait jamais l'état en base.

use fluent::FluentArgs;
use mongodb::bson::doc;
use mongodb::bson::oid::ObjectId;
use serenity::all::{
    ButtonStyle, ChannelId, ChannelType, CreateActionRow, CreateAllowedMentions, CreateButton, CreateChannel, CreateMessage, EditChannel, GuildId, Http, MessageId,
    PermissionOverwrite, UserId,
};

use crate::database::places::{get_place_by_category_id, Place};
use crate::database::properties::{self, Intrusion, Posted, Property};
use crate::property::logic::{self, MAX_ALERT_CHANNELS};
use crate::translation::get_by_locale;

pub const PREFIX: &str = "property";

pub fn stop_id(intrusion: ObjectId) -> String {
    format!("{PREFIX}:stop:{}", intrusion.to_hex())
}

pub fn intrude_id(property: ObjectId) -> String {
    format!("{PREFIX}:intrude:{}", property.to_hex())
}

pub fn expel_id(property: ObjectId, user: u64) -> String {
    format!("{PREFIX}:expel:{}:{user}", property.to_hex())
}

/// Bouton cliqué, décodé depuis son identifiant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Click {
    Stop(ObjectId),
    Intrude(ObjectId),
    Expel(ObjectId, u64),
}

pub fn parse_click(custom_id: &str) -> Option<Click> {
    let parts: Vec<&str> = custom_id.split(':').collect();
    match parts.as_slice() {
        [PREFIX, "stop", id] => Some(Click::Stop(ObjectId::parse_str(id).ok()?)),
        [PREFIX, "intrude", id] => Some(Click::Intrude(ObjectId::parse_str(id).ok()?)),
        [PREFIX, "expel", id, user] => Some(Click::Expel(ObjectId::parse_str(id).ok()?, user.parse().ok().filter(|u| *u != 0)?)),
        _ => None,
    }
}

/// Erreur « introuvable » de Discord (salon supprimé à la main).
pub fn is_not_found(e: &serenity::Error) -> bool {
    matches!(e, serenity::Error::Http(serenity::all::HttpError::UnsuccessfulRequest(r)) if r.status_code.as_u16() == 404)
}

async fn locale_of(http: &Http, server_id: u64) -> String {
    crate::place::create_place_sub_command::guild_locale(http, server_id).await
}

fn name_args(name: &str) -> FluentArgs<'static> {
    let mut args = FluentArgs::new();
    args.set("property", name.to_string());
    args
}

fn no_mentions() -> CreateAllowedMentions {
    CreateAllowedMentions::new().empty_users().empty_roles().everyone(false)
}

// ---------------------------------------------------------------------------
// Salons
// ---------------------------------------------------------------------------

/// Résultat d'une synchronisation des permissions.
#[derive(Debug, PartialEq, Eq)]
pub enum Sync {
    Done,
    /// Le salon n'existe plus sur Discord.
    ChannelGone,
    Failed,
}

/// Applique au salon les permissions voulues (propriétaire, autorisés, intrus entrés).
pub async fn sync_channel(http: &Http, property: &Property, intruders: &[u64]) -> Sync {
    let place_role = get_place_by_category_id(property.universe_id, property.place_id).await.ok().flatten().map(|p| p.role).unwrap_or(0);
    let channel = match ChannelId::new(property.channel_id).to_channel(http).await {
        Ok(c) => c,
        Err(e) if is_not_found(&e) => return Sync::ChannelGone,
        Err(e) => {
            tracing::warn!(channel = property.channel_id, error = %e, "property: salon illisible");
            return Sync::Failed;
        }
    };
    let Some(guild_channel) = channel.guild() else { return Sync::ChannelGone };
    let desired = logic::desired_overwrites(property, place_role, intruders);
    let merged = logic::merge_overwrites(&guild_channel.permission_overwrites, &desired);
    if logic::same_overwrites(&merged, &guild_channel.permission_overwrites) {
        return Sync::Done;
    }
    match ChannelId::new(property.channel_id).edit(http, EditChannel::new().permissions(merged)).await {
        Ok(_) => Sync::Done,
        Err(e) if is_not_found(&e) => Sync::ChannelGone,
        Err(e) => {
            tracing::warn!(channel = property.channel_id, error = %e, "property: permissions non appliquées");
            Sync::Failed
        }
    }
}

/// La propriété n'en est plus une : le salon reprend les permissions de sa catégorie.
pub async fn unseal(http: &Http, property: &Property) {
    let category = match ChannelId::new(property.place_id).to_channel(http).await {
        Ok(c) => c.guild().map(|g| g.permission_overwrites).unwrap_or_default(),
        Err(_) => vec![],
    };
    if let Err(e) = ChannelId::new(property.channel_id).edit(http, EditChannel::new().permissions(category)).await {
        if !is_not_found(&e) {
            tracing::warn!(channel = property.channel_id, error = %e, "property: salon non rendu public");
        }
    }
}

/// Salon textuel existant : `(serveur, catégorie parente, nom)`.
pub async fn channel_info(http: &Http, channel_id: u64) -> Option<(u64, Option<u64>, String)> {
    let channel = ChannelId::new(channel_id).to_channel(http).await.ok()?.guild()?;
    if channel.kind != ChannelType::Text {
        return None;
    }
    Some((channel.guild_id.get(), channel.parent_id.map(|p| p.get()), channel.name))
}

/// Salons textuels de la catégorie d'un lieu : `(id, nom)`, par position.
pub async fn place_text_channels(http: &Http, place: &Place) -> Vec<(u64, String)> {
    let Ok(channels) = crate::discord::channels::guild_channels(http, place.server_id).await else { return vec![] };
    let mut list: Vec<_> = channels.iter().filter(|c| c.kind == ChannelType::Text && c.parent_id.map(|p| p.get()) == Some(place.category_id)).collect();
    list.sort_by_key(|c| c.position);
    list.into_iter().map(|c| (c.id.get(), c.name.clone())).collect()
}

/// Attente maximale de la création d'un salon de propriété.
const CREATE_CHANNEL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// Crée le salon privé d'une nouvelle propriété dans la catégorie du lieu, déjà fermé.
pub async fn create_channel(http: &Http, place: &Place, name: &str) -> Result<u64, &'static str> {
    let draft = Property {
        _id: ObjectId::new(),
        universe_id: place.universe_id,
        place_id: place.category_id,
        server_id: place.server_id,
        channel_id: 0,
        name: name.to_string(),
        owner_id: None,
        price: None,
        authorized: vec![],
        entry_secs: 0,
        created_by: 0,
        created_at: 0,
        acquired_at: None,
    };
    let overwrites: Vec<PermissionOverwrite> = logic::desired_overwrites(&draft, place.role, &[]);
    let builder = CreateChannel::new(crate::provisioning::place::discord_name(name)).kind(ChannelType::Text).category(ChannelId::new(place.category_id)).permissions(overwrites);
    // Discord peut bloquer la création de salons d'un serveur (limite cachée) : la bibliothèque
    // réessaierait en silence toutes les minutes et la demande ne répondrait jamais.
    let request = GuildId::new(place.server_id).create_channel(http, builder);
    let Ok(result) = tokio::time::timeout(CREATE_CHANNEL_TIMEOUT, request).await else {
        tracing::warn!(place = place.category_id, "property: salon non créé, Discord limite la création de salons");
        return Err("property__channel_rate_limited");
    };
    match result {
        Ok(c) => {
            crate::discord::channels::forget_guild_channels(place.server_id);
            Ok(c.id.get())
        }
        Err(e) => {
            tracing::warn!(place = place.category_id, error = %e, "property: salon non créé");
            Err("property__channel_not_created")
        }
    }
}

// ---------------------------------------------------------------------------
// Effraction
// ---------------------------------------------------------------------------

fn stop_button(intrusion: ObjectId, locale: &str) -> Vec<CreateActionRow> {
    vec![CreateActionRow::Buttons(vec![CreateButton::new(stop_id(intrusion)).label(get_by_locale(locale, "property__button", Some("stop"), None)).style(ButtonStyle::Danger)])]
}

/// Poste l'alerte dans les salons du lieu et prévient le propriétaire en privé. Si l'effraction
/// s'est terminée entre-temps, les messages sont aussitôt supprimés.
pub async fn post_alerts(http: &Http, intrusion: &Intrusion, property: &Property) {
    let Some(place) = get_place_by_category_id(intrusion.universe_id, intrusion.place_id).await.ok().flatten() else { return };
    let locale = locale_of(http, place.server_id).await;
    let mut channels: Vec<u64> = place_text_channels(http, &place).await.into_iter().map(|(id, _)| id).collect();
    // Salon central d'abord : c'est « le salon du lieu ».
    if let Some(central) = place.central_channel_id {
        channels.retain(|c| *c != central);
        channels.insert(0, central);
    }
    channels.truncate(MAX_ALERT_CHANNELS);
    let mut args = name_args(&property.name);
    args.set("until", format!("<t:{}:R>", intrusion.ends_at));
    let text = get_by_locale(&locale, "property__alert", Some("public"), Some(&args));
    for channel in channels {
        let message = CreateMessage::new().content(text.clone()).allowed_mentions(no_mentions()).components(stop_button(intrusion._id, &locale));
        match ChannelId::new(channel).send_message(http, message).await {
            Ok(m) => record(http, intrusion, Posted { channel_id: channel, message_id: m.id.get() }, false).await,
            Err(e) => tracing::warn!(channel, error = %e, "property: alerte non postée"),
        }
    }
    if let Some(owner) = property.owner_id.filter(|o| !crate::activity::online::is_online(intrusion.universe_id, *o)) {
        let text = get_by_locale(&locale, "property__alert", Some("owner_dm"), Some(&args));
        let sent = match UserId::new(owner).create_dm_channel(http).await {
            Ok(dm) => dm.id.send_message(http, CreateMessage::new().content(text).components(stop_button(intrusion._id, &locale))).await,
            Err(e) => Err(e),
        };
        match sent {
            Ok(m) => record(http, intrusion, Posted { channel_id: m.channel_id.get(), message_id: m.id.get() }, true).await,
            Err(e) => tracing::warn!(error = %e, "property: propriétaire non prévenu"),
        }
    }
}

/// Enregistre un message posté sur l'effraction ; s'il est déjà fini, le message disparaît.
async fn record(http: &Http, intrusion: &Intrusion, posted: Posted, dm: bool) {
    let value = doc! {"channel_id": posted.channel_id.to_string(), "message_id": posted.message_id.to_string()};
    let update = if dm { doc! {"$set": {"owner_dm": value}} } else { doc! {"$push": {"alerts": value}} };
    match properties::update_intrusion_if(properties::intrusion_by_id(intrusion.universe_id, intrusion._id), update).await {
        Ok(Some(_)) => {}
        Ok(None) => delete_message(http, posted).await,
        Err(e) => tracing::warn!(error = %e, "property: alerte postée mais non enregistrée"),
    }
}

async fn delete_message(http: &Http, posted: Posted) {
    if let Err(e) = ChannelId::new(posted.channel_id).delete_message(http, MessageId::new(posted.message_id)).await {
        if !is_not_found(&e) {
            tracing::warn!(channel = posted.channel_id, error = %e, "property: alerte non supprimée");
        }
    }
}

/// Supprime les alertes d'une effraction terminée (aucune trace).
pub async fn remove_alerts(http: &Http, intrusion: &Intrusion) {
    for posted in intrusion.alerts.iter().chain(intrusion.owner_dm.iter()) {
        delete_message(http, *posted).await;
    }
}

/// Fin d'une effraction, vue par l'intrus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Entré : il écrit dans le salon, sans l'historique.
    Entered,
    /// Arrêté par quelqu'un.
    Stopped,
    /// Abandonnée, ou annulée (parti du lieu, propriété retirée…).
    Cancelled,
}

impl Outcome {
    pub fn key(self) -> &'static str {
        match self {
            Outcome::Entered => "property__intrusion_entered",
            Outcome::Stopped => "property__intrusion_stopped",
            Outcome::Cancelled => "property__intrusion_cancelled",
        }
    }
}

/// Prévient l'intrus en privé.
pub async fn tell_intruder(http: &Http, intrusion: &Intrusion, property_name: &str, outcome: Outcome) {
    if crate::activity::online::is_online(intrusion.universe_id, intrusion.intruder_id) {
        return;
    }
    let locale = match get_place_by_category_id(intrusion.universe_id, intrusion.place_id).await.ok().flatten() {
        Some(p) => locale_of(http, p.server_id).await,
        None => "fr".to_string(),
    };
    let text = get_by_locale(&locale, outcome.key(), Some("notice"), Some(&name_args(property_name)));
    let sent = match UserId::new(intrusion.intruder_id).create_dm_channel(http).await {
        Ok(dm) => dm.id.send_message(http, CreateMessage::new().content(text)).await.map(|_| ()),
        Err(e) => Err(e),
    };
    if let Err(e) = sent {
        tracing::warn!(error = %e, "property: intrus non prévenu");
    }
}

/// Prévient en privé un joueur expulsé.
pub async fn tell_expelled(http: &Http, server_id: u64, user: u64, property_name: &str) {
    let locale = locale_of(http, server_id).await;
    let text = get_by_locale(&locale, "property__expelled", Some("notice"), Some(&name_args(property_name)));
    let sent = match UserId::new(user).create_dm_channel(http).await {
        Ok(dm) => dm.id.send_message(http, CreateMessage::new().content(text)).await.map(|_| ()),
        Err(e) => Err(e),
    };
    if let Err(e) = sent {
        tracing::warn!(error = %e, "property: expulsé non prévenu");
    }
}

/// Annonce l'intrus dans le salon de la propriété, avec le bouton **Expulser** (résidents).
pub async fn announce_intruder(http: &Http, property: &Property, intruder: u64, intruder_name: &str) {
    let locale = locale_of(http, property.server_id).await;
    let mut args = name_args(&property.name);
    args.set("intruder", intruder_name.to_string());
    let text = get_by_locale(&locale, "property__alert", Some("inside"), Some(&args));
    let button = CreateButton::new(expel_id(property._id, intruder)).label(get_by_locale(&locale, "property__button", Some("expel"), None)).style(ButtonStyle::Danger);
    let message = CreateMessage::new().content(text).allowed_mentions(no_mentions()).components(vec![CreateActionRow::Buttons(vec![button])]);
    if let Err(e) = ChannelId::new(property.channel_id).send_message(http, message).await {
        tracing::warn!(channel = property.channel_id, error = %e, "property: intrus non annoncé");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn button_ids_round_trip_and_fit_discord() {
        let id = ObjectId::new();
        assert_eq!(parse_click(&stop_id(id)), Some(Click::Stop(id)));
        assert_eq!(parse_click(&intrude_id(id)), Some(Click::Intrude(id)));
        assert_eq!(parse_click(&expel_id(id, u64::MAX)), Some(Click::Expel(id, u64::MAX)));
        assert!(expel_id(id, u64::MAX).len() <= 100);
        assert_eq!(parse_click("property:expel:nope:1"), None);
        assert_eq!(parse_click(&format!("property:expel:{}:0", id.to_hex())), None);
        assert_eq!(parse_click("theft:stop:x"), None);
    }

    #[test]
    fn outcomes_have_distinct_keys() {
        assert_ne!(Outcome::Entered.key(), Outcome::Stopped.key());
        assert_ne!(Outcome::Stopped.key(), Outcome::Cancelled.key());
    }
}
