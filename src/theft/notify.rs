//! Messages Discord du vol.
//!
//! - **Alerte** dans le salon du lieu (salon central, sinon premier salon textuel de la
//!   catégorie) : « Quelqu'un tente de voler {cible} », avec les boutons **Arrêter**
//!   (`theft:stop:<id>`) et **Fermer les yeux** (`theft:consent:<id>`), traités par
//!   `discord::handler`, donc encore valables après un redémarrage du bot. Jamais le nom du
//!   voleur (D3) : le texte ne reçoit que `$target`. Le message privé de la victime porte les
//!   mêmes boutons.
//! - **Fin** : l'alerte est supprimée (aucune trace) ; un défaut de permission est seulement
//!   journalisé.
//! - Le voleur reçoit en message privé l'échec (arrêté) ou l'expiration de son vol.

use fluent::FluentArgs;
use mongodb::bson::oid::ObjectId;
use serenity::all::{ButtonStyle, ChannelId, CreateActionRow, CreateButton, CreateMessage, Http, MessageId, UserId};

use crate::database::places::get_place_by_category_id;
use crate::database::thefts::{self, Theft};
use crate::theft::logic::Outcome;
use crate::translation::get_by_locale;
use crate::travel::service::pick_place_channel;

/// Préfixe de l'ancien bouton **S'opposer** (messages postés avant **Arrêter**).
pub const OPPOSE_PREFIX: &str = "theft:oppose:";
/// Préfixe du bouton **Fermer les yeux** du message privé de la victime (consentement).
pub const CONSENT_PREFIX: &str = "theft:consent:";

/// Arguments du message d'alerte : la cible, et rien d'autre (D3).
pub fn alert_args(target: &str) -> FluentArgs<'static> {
    let mut args = FluentArgs::new();
    args.set("target", target.to_string());
    args
}

/// Cible affichée dans l'alerte : la mention de la victime (`<@id>`, seule mention permise) si
/// l'admin l'a choisi et que la cible est un joueur ; sinon son nom, sans aucune mention.
pub fn alert_target(name: &str, victim: Option<u64>, ping: bool) -> (String, serenity::all::CreateAllowedMentions) {
    let none = serenity::all::CreateAllowedMentions::new().empty_users().empty_roles().everyone(false);
    match victim.filter(|_| ping) {
        Some(id) => (format!("<@{id}>"), none.users(vec![UserId::new(id)])),
        None => (name.to_string(), none),
    }
}

/// Texte de l'alerte du salon.
pub fn alert_content(locale: &str, target: &str) -> String {
    get_by_locale(locale, "theft__alert", Some("public"), Some(&alert_args(target)))
}

/// Boutons **Arrêter** et **Fermer les yeux** d'un vol (message du salon et message privé de la
/// victime) : cliquables par n'importe qui, l'effet dépend de qui clique.
pub fn alert_buttons(theft_id: ObjectId, locale: &str) -> Vec<CreateActionRow> {
    vec![CreateActionRow::Buttons(vec![
        CreateButton::new(crate::theft::components::stop_id(theft_id)).label(get_by_locale(locale, "theft__button", Some("stop"), None)).style(ButtonStyle::Danger),
        CreateButton::new(crate::theft::components::consent_id(theft_id)).label(get_by_locale(locale, "theft__button", Some("close_eyes"), None)).style(ButtonStyle::Secondary),
    ])]
}

/// Salon d'annonce du lieu et langue du serveur.
async fn place_channel(http: &Http, theft: &Theft) -> Option<(ChannelId, String)> {
    let place = get_place_by_category_id(theft.universe_id, theft.place_id).await.ok().flatten()?;
    let locale = crate::place::create_place_sub_command::guild_locale(http, place.server_id).await;
    if let Some(c) = place.central_channel_id {
        return Some((ChannelId::new(c), locale));
    }
    let channels = crate::discord::channels::guild_channels(http, place.server_id).await.ok()?;
    let list: Vec<_> = channels.iter().map(|c| (c.id.get(), c.parent_id.map(|p| p.get()), c.kind, c.position)).collect();
    pick_place_channel(&list, place.category_id).map(|c| (ChannelId::new(c), locale))
}

/// Poste l'alerte et l'enregistre sur le vol. Si le vol s'est terminé entre-temps, l'alerte est
/// aussitôt supprimée.
pub async fn post_alert(http: &Http, theft: &Theft) {
    let Some((channel, locale)) = place_channel(http, theft).await else {
        tracing::warn!(place = theft.place_id, "theft: salon du lieu introuvable, alerte non postée");
        return;
    };
    let name = crate::theft::service::target_name(theft).await;
    // Réglage admin : mentionner la victime (elle reçoit une notification) ou la nommer seulement.
    let ping = crate::database::universe::get_universe_by_id(theft.universe_id).await.ok().flatten().is_some_and(|u| u.theft_ping_victim);
    let victim = crate::theft::logic::victim_of(theft);
    let (target, mentions) = alert_target(&name, victim, ping);
    let message = CreateMessage::new()
        .content(alert_content(&locale, &target))
        .allowed_mentions(mentions)
        .components(alert_buttons(theft._id, &locale));
    let posted = match channel.send_message(http, message).await {
        Ok(m) => m,
        Err(e) => {
            tracing::warn!(channel = %channel, error = %e, "theft: alerte non postée");
            return;
        }
    };
    let update = mongodb::bson::doc! {"$set": {"channel_id": channel.get().to_string(), "message_id": posted.id.get().to_string()}};
    match thefts::update_if(thefts::by_id(theft.universe_id, theft._id), update).await {
        Ok(Some(_)) => {}
        // Déjà terminé : pas de trace.
        Ok(None) => delete_message(http, channel.get(), posted.id.get()).await,
        Err(e) => tracing::warn!(error = %e, "theft: alerte postée mais non enregistrée"),
    }
}

async fn delete_message(http: &Http, channel: u64, message: u64) {
    if let Err(e) = ChannelId::new(channel).delete_message(http, MessageId::new(message)).await {
        tracing::warn!(channel, message, error = %e, "theft: alerte non supprimée (permission ?)");
    }
}

/// Supprime l'alerte d'un vol terminé, et le message privé de la victime.
pub async fn remove_alert(http: &Http, theft: &Theft) {
    if let (Some(channel), Some(message)) = (theft.channel_id, theft.message_id) {
        delete_message(http, channel, message).await;
    }
    if let (Some(channel), Some(message)) = (theft.victim_dm_channel_id, theft.victim_dm_message_id) {
        delete_message(http, channel, message).await;
    }
}

/// Prévient la victime (joueur) en privé : elle sait qu'on la vole et peut réagir de loin
/// (Arrêter) ou consentir (Fermer les yeux). Jamais le nom du voleur. Le message est
/// supprimé à la fin du vol.
pub async fn tell_victim(http: &Http, theft: &Theft) {
    let Some(victim) = crate::theft::logic::victim_of(theft) else { return };
    if crate::activity::online::is_online(theft.universe_id, victim) {
        return;
    }
    let (locale, place_name) = match get_place_by_category_id(theft.universe_id, theft.place_id).await.ok().flatten() {
        Some(p) => (crate::place::create_place_sub_command::guild_locale(http, p.server_id).await, p.name),
        None => ("fr".to_string(), String::new()),
    };
    let mut args = FluentArgs::new();
    args.set("place", place_name);
    args.set("until", format!("<t:{}:R>", theft.opens_at));
    let buttons = alert_buttons(theft._id, &locale);
    let text = get_by_locale(&locale, "theft__victim", Some("dm"), Some(&args));
    let sent = match UserId::new(victim).create_dm_channel(http).await {
        Ok(dm) => dm.id.send_message(http, CreateMessage::new().content(text).components(buttons)).await,
        Err(e) => Err(e),
    };
    let message = match sent {
        Ok(m) => m,
        Err(e) => {
            tracing::warn!(error = %e, "theft: victime non prévenue en privé");
            return;
        }
    };
    let update = mongodb::bson::doc! {"$set": {"victim_dm_channel_id": message.channel_id.get().to_string(), "victim_dm_message_id": message.id.get().to_string()}};
    match thefts::update_if(thefts::by_id(theft.universe_id, theft._id), update).await {
        Ok(Some(_)) => {}
        Ok(None) => delete_message(http, message.channel_id.get(), message.id.get()).await,
        Err(e) => tracing::warn!(error = %e, "theft: message privé de la victime non enregistré"),
    }
}

/// Prévient le voleur, en privé, que son vol est ouvert (délai écoulé, ou la victime a fermé les
/// yeux) et lui rappelle la commande pour choisir son butin : avec un délai de 24 h, il n'est
/// sans doute plus devant Discord.
pub async fn tell_thief_open(http: &Http, theft: &Theft) {
    if crate::activity::online::is_online(theft.universe_id, theft.thief_id) {
        return;
    }
    let locale = match get_place_by_category_id(theft.universe_id, theft.place_id).await.ok().flatten() {
        Some(p) => crate::place::create_place_sub_command::guild_locale(http, p.server_id).await,
        None => "fr".to_string(),
    };
    let target = crate::theft::service::target_name(theft).await;
    let text = get_by_locale(&locale, "theft__opened", Some("dm"), Some(&alert_args(&target)));
    // Le bouton transforme ce message privé en panneau du butin (carrousel).
    let open_panel = vec![CreateActionRow::Buttons(vec![CreateButton::new(crate::theft::components::loot_id(crate::theft::components::LootAction::Page, theft._id, 0))
        .label(get_by_locale(&locale, "theft__button", Some("loot"), None))
        .style(ButtonStyle::Primary)])];
    let sent = match UserId::new(theft.thief_id).create_dm_channel(http).await {
        Ok(dm) => dm.id.send_message(http, CreateMessage::new().content(text).components(open_panel)).await.map(|_| ()),
        Err(e) => Err(e),
    };
    if let Err(e) = sent {
        tracing::warn!(error = %e, "theft: voleur non prévenu de l'ouverture");
    }
}

/// Prévient le voleur, en privé, qu'il a été arrêté (échec) ou de l'expiration de son vol (attribut `.notice`).
pub async fn tell_thief(http: &Http, theft: &Theft, outcome: Outcome) {
    if crate::activity::online::is_online(theft.universe_id, theft.thief_id) {
        return;
    }
    let locale = match get_place_by_category_id(theft.universe_id, theft.place_id).await.ok().flatten() {
        Some(p) => crate::place::create_place_sub_command::guild_locale(http, p.server_id).await,
        None => "fr".to_string(),
    };
    let target = crate::theft::service::target_name(theft).await;
    let text = get_by_locale(&locale, outcome.key(), Some("notice"), Some(&alert_args(&target)));
    let sent = match UserId::new(theft.thief_id).create_dm_channel(http).await {
        Ok(dm) => dm.id.send_message(http, CreateMessage::new().content(text)).await.map(|_| ()),
        Err(e) => Err(e),
    };
    if let Err(e) = sent {
        tracing::warn!(error = %e, "theft: voleur non prévenu en privé");
    }
}
