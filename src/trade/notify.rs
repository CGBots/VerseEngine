//! Messages Discord des échanges : l'avis court au partenaire après chaque changement, posté dans
//! le salon du lieu de l'échange (premier salon textuel de sa catégorie, comme les annonces de
//! voyage), ou en message privé si ce salon n'est pas trouvable.
//!
//! Les échecs d'envoi sont journalisés : l'action de jeu a déjà eu lieu.

use fluent::FluentArgs;
use serenity::all::{ChannelId, CreateMessage, Http, UserId};

use crate::database::places::get_place_by_category_id;
use crate::database::trades::Trade;
use crate::translation::get_by_locale;
use crate::travel::service::pick_place_channel;

/// Salon d'annonce du lieu de l'échange.
async fn place_channel(http: &Http, trade: &Trade) -> Option<(ChannelId, u64)> {
    let place = get_place_by_category_id(trade.universe_id, trade.place_id).await.ok().flatten()?;
    let channels = crate::discord::channels::guild_channels(http, place.server_id).await.ok()?;
    let list: Vec<_> = channels.iter().map(|c| (c.id.get(), c.parent_id.map(|p| p.get()), c.kind, c.position)).collect();
    pick_place_channel(&list, place.category_id).map(|c| (ChannelId::new(c), place.server_id))
}

/// Envoie `text` à `users` : un message dans le salon du lieu qui les mentionne, sinon un
/// message privé à chacun.
async fn post(http: &Http, trade: &Trade, users: &[u64], text: &str) {
    let mentions: Vec<String> = users.iter().map(|u| format!("<@{u}>")).collect();
    if let Some((channel, _)) = place_channel(http, trade).await {
        let content = format!("{} {text}", mentions.join(" "));
        match channel.send_message(http, CreateMessage::new().allowed_mentions(crate::utility::people_only()).content(content)).await {
            Ok(_) => return,
            Err(e) => eprintln!("[trade] cannot send the notice in {channel}: {e:?}"),
        }
    }
    // Les joueurs qui ont l'activité ouverte y voient l'échange : pas de message privé.
    for user in users.iter().filter(|u| !crate::activity::online::is_online(trade.universe_id, **u)) {
        let sent = match UserId::new(*user).create_dm_channel(http).await {
            Ok(dm) => dm.id.send_message(http, CreateMessage::new().allowed_mentions(crate::utility::people_only()).content(text)).await.map(|_| ()),
            Err(e) => Err(e),
        };
        if let Err(e) = sent {
            eprintln!("[trade] cannot send the notice to {user}: {e:?}");
        }
    }
}

/// Arguments communs des messages d'échange : `from` (l'auteur de l'action) et `partner`.
pub fn args(from: &str, partner: &str) -> FluentArgs<'static> {
    let mut args = FluentArgs::new();
    args.set("from", from.to_string());
    args.set("partner", partner.to_string());
    args
}

/// Prévient l'autre joueur que `actor` vient de faire l'action `key` (`trade__accepted`,
/// `trade__offer_updated`…) : attribut `.notice` de la clé.
pub async fn partner(http: &Http, trade: &Trade, actor: u64, key: &str, locale: &str) {
    let other = if trade.a.user_id == actor { trade.b.user_id } else { trade.a.user_id };
    let from = crate::trade::service::player_name(trade.universe_id, actor).await.unwrap_or_else(|_| format!("<@{actor}>"));
    let to = crate::trade::service::player_name(trade.universe_id, other).await.unwrap_or_else(|_| format!("<@{other}>"));
    let text = get_by_locale(locale, key, Some("notice"), Some(&args(&from, &to)));
    post(http, trade, &[other], &text).await;
}

/// Échange expiré (balayage) : les deux joueurs sont prévenus, dans la langue du serveur du lieu.
pub async fn expired(http: &Http, trade: &Trade) {
    let locale = match get_place_by_category_id(trade.universe_id, trade.place_id).await.ok().flatten() {
        Some(p) => crate::place::create_place_sub_command::guild_locale(http, p.server_id).await,
        None => "fr".to_string(),
    };
    let text = get_by_locale(&locale, "trade__expired", Some("notice"), Some(&args("", "")));
    post(http, trade, &[trade.a.user_id, trade.b.user_id], &text).await;
}
