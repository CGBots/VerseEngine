//! # Fiches de personnage en attente : accepter ou refuser depuis l'activité
//!
//! Une fiche attend une décision entre son envoi (bouton « Soumettre » de `/character_create`, ou
//! demande depuis l'activité) et son acceptation ou son refus. Pendant ce temps, elle est gardée
//! dans `character_requests` (un document par message de fiche), pour que la fenêtre « Joueurs »
//! de l'activité la montre aux modérateurs. Les boutons Discord restent utilisables : chaque
//! décision, d'un côté ou de l'autre, retire la fiche de la liste.
//!
//! Acceptation depuis l'activité : statistiques et lieu de départ en une fois (Discord le fait en
//! deux étapes), mêmes effets (personnage, rôles, surnom, position) ; le message de la fiche passe
//! à l'état final. Refus : motif ajouté à la fiche, qui revient à son auteur (boutons Soumettre,
//! Modifier, Supprimer).

use std::collections::HashMap;

use futures::TryStreamExt;
use mongodb::bson::{doc, oid::ObjectId, Document};
use serde::{Deserialize, Serialize};
use serenity::all::{ButtonStyle, ChannelId, Color, CreateActionRow, CreateButton, CreateEmbed, CreateEmbedAuthor, CreateEmbedFooter, EditMember, EditMessage, GuildId, Http, Message, MessageId, RoleId, UserId};

use crate::characters::create_character_sub_command as cc;
use crate::database::characters::Character;
use crate::database::db_client::get_db_client;
use crate::database::db_namespace::VERSEENGINE_DB_NAME;
use crate::database::stats::{Stat, StatValue};
use crate::discord::poise_structs::Error;
use crate::translation::get_by_locale;

pub const COLLECTION: &str = "character_requests";

/// Fiche en attente. Les identifiants Discord sont en texte, comme ailleurs dans la base.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Request {
    #[serde(rename = "_id")]
    pub id: ObjectId,
    pub universe_id: ObjectId,
    pub server_id: String,
    pub channel_id: String,
    pub message_id: String,
    pub user_id: String,
    pub user_name: String,
    pub name: String,
    pub description: String,
    pub story: String,
    pub special_request: String,
    pub submitted_at: u64,
}

async fn collection() -> mongodb::Collection<Request> {
    get_db_client().await.database(VERSEENGINE_DB_NAME).collection(COLLECTION)
}

fn now() -> u64 {
    chrono::Utc::now().timestamp().max(0) as u64
}

/// Champs d'une fiche lus sur son message : (joueur, pseudo, nom, description, histoire, demande).
pub fn sheet_of(message: &Message) -> Option<(u64, String, String, String, String, String)> {
    let embed = message.embeds.first()?;
    let user_id = embed.footer.as_ref()?.text.parse::<u64>().ok()?;
    let field = |i: usize| embed.fields.get(i).map(|f| f.value.clone()).unwrap_or_default();
    let author = embed.author.as_ref().map(|a| a.name.clone()).unwrap_or_default();
    Some((user_id, author, embed.title.clone().unwrap_or_default(), field(0), field(1), field(2)))
}

/// La fiche de ce message est soumise : elle rejoint la liste (ou y est mise à jour).
pub async fn submitted(guild_id: u64, message: &Message) {
    let Some((user_id, user_name, name, description, story, special)) = sheet_of(message) else { return };
    let Ok(Some(server)) = crate::database::server::get_server_by_id(guild_id).await else { return };
    let set = doc! {
        "universe_id": server.universe_id, "server_id": guild_id.to_string(), "channel_id": message.channel_id.get().to_string(),
        "user_id": user_id.to_string(), "user_name": user_name, "name": name, "description": description, "story": story,
        "special_request": special, "submitted_at": now() as i64,
    };
    let coll = get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<Document>(COLLECTION);
    let result = coll
        .update_one(doc! {"message_id": message.id.get().to_string()}, doc! {"$set": set, "$setOnInsert": {"_id": ObjectId::new()}})
        .upsert(true)
        .await;
    match result {
        Ok(_) => crate::activity::events::notify_requests_changed(server.universe_id),
        Err(e) => tracing::warn!(error = %e, "fiche soumise non gardée en attente"),
    }
}

/// La fiche de ce message n'attend plus (acceptée, refusée ou supprimée).
pub async fn decided(message_id: u64) {
    let coll = collection().await;
    if let Ok(Some(r)) = coll.find_one_and_delete(doc! {"message_id": message_id.to_string()}).await {
        crate::activity::events::notify_requests_changed(r.universe_id);
    }
}

pub async fn pending(universe_id: ObjectId) -> mongodb::error::Result<Vec<Request>> {
    collection().await.find(doc! {"universe_id": universe_id}).sort(doc! {"submitted_at": 1}).await?.try_collect().await
}

async fn find(universe_id: ObjectId, id: ObjectId) -> Result<Request, Error> {
    collection().await.find_one(doc! {"_id": id, "universe_id": universe_id}).await?.ok_or_else(|| "character_review__not_found".into())
}

/// Valeur d'une statistique telle que l'écrit un modérateur.
pub fn stat_text(v: &StatValue) -> String {
    match v {
        StatValue::I64(n) => n.to_string(),
        StatValue::F64(n) => n.to_string(),
        StatValue::String(s) => s.clone(),
        StatValue::Bool(b) => b.to_string(),
    }
}

/// Statistiques du personnage : la valeur saisie pour chaque statistique visible (même type que
/// sa base), la base pour les autres (cachées ou non saisies).
pub fn build_stats(stats: &[Stat], values: &HashMap<String, String>) -> Result<Vec<Stat>, &'static str> {
    stats
        .iter()
        .map(|stat| match values.get(&stat.name).filter(|_| !stat.hidden) {
            Some(raw) => {
                let value = cc::parse_stat_value(raw.trim(), &stat.base_value).ok_or("create_character__type_mismatch")?;
                let mut s = stat.clone();
                s.base_value = value;
                Ok(s)
            }
            None => Ok(stat.clone()),
        })
        .collect()
}

/// Surnom du joueur : « Personnage│pseudo », ou le nom seul au-delà de 32 caractères.
pub fn nickname(character: &str, display: &str) -> String {
    let both = format!("{character}│{display}");
    if both.chars().count() > 32 { character.to_string() } else { both }
}

async fn sheet_message(http: &Http, r: &Request) -> Option<Message> {
    let channel = ChannelId::new(r.channel_id.parse().ok()?);
    let message = MessageId::new(r.message_id.parse().ok()?);
    http.get_message(channel, message).await.ok()
}

/// Accepte la fiche : personnage, rôles, surnom, position de départ ; la fiche Discord passe à
/// l'état final. `by` : le modérateur (droits vérifiés par l'appelant).
pub async fn accept(http: &Http, universe_id: ObjectId, id: ObjectId, values: &HashMap<String, String>, place_id: u64, by: u64, locale: &str) -> Result<&'static str, Error> {
    let r = find(universe_id, id).await?;
    let user_id: u64 = r.user_id.parse()?;
    if crate::database::characters::get_character_by_user_id(universe_id, user_id).await?.is_some() {
        decided(r.message_id.parse()?).await;
        return Err("create_character__character_already_existing".into());
    }
    let universe = crate::database::universe::get_universe_by_id(universe_id).await?.ok_or("create_character__no_universe_found")?;
    let stats: Vec<Stat> = universe.get_stats().await?.try_collect().await?;
    let stats = build_stats(&stats, values)?;
    let places = crate::teleport::service::all_places(universe_id).await?;
    let place = places.into_iter().find(|p| p.category_id == place_id).ok_or("create_character__invalid_place_selected")?;
    let guild: u64 = r.server_id.parse()?;
    let server = crate::database::server::get_server_by_id(guild).await?.ok_or("create_character__no_universe_found")?;
    let player_role = server.player_role_id.as_ref().ok_or("accept_character__no_player_role_id")?.id;
    let member = http.get_member(GuildId::new(guild), UserId::new(user_id)).await.map_err(|_| "accept_character__member_not_found")?;

    let character = Character {
        _id: Default::default(),
        user_id,
        universe_id,
        name: r.name.clone(),
        stats,
        description: Some(r.description.clone()).filter(|d| !d.trim().is_empty()),
        image: None,
    };
    character.clone().upsert().await?;

    // Rôles : joueur (et plus spectateur) sur le serveur de la fiche, lieu sur le serveur du lieu.
    let _ = http.add_member_role(GuildId::new(guild), UserId::new(user_id), RoleId::new(player_role), None).await;
    if let Some(spectator) = server.spectator_role_id.as_ref() {
        let _ = http.remove_member_role(GuildId::new(guild), UserId::new(user_id), RoleId::new(spectator.id), None).await;
    }
    let _ = http.add_member_role(GuildId::new(place.server_id), UserId::new(user_id), RoleId::new(place.role), None).await;
    let nick = nickname(&character.name, member.user.display_name());
    if let Err(e) = http.edit_member(GuildId::new(guild), UserId::new(user_id), &EditMember::new().nickname(nick), None).await {
        tracing::warn!(user = user_id, error = %e, "acceptation depuis l'activité : surnom non modifié");
    }

    let group = crate::database::travel::TravelGroup {
        universe_id,
        server_id: place.server_id,
        actual_space_id: place.category_id,
        source_id: Some(place.category_id),
        source_role_id: Some(place.role),
        source_server_id: Some(place.server_id),
        members: vec![user_id],
        ..Default::default()
    };
    group.insert_alone().await?;

    if let Some(message) = sheet_message(http, &r).await {
        let embed = message.embeds.first().cloned().map(CreateEmbed::from).unwrap_or_default();
        let edit = EditMessage::new()
            .components(vec![])
            .embed(embed.color(Color::from_rgb(0, 0, 255)).field(get_by_locale(locale, "create_character__start_place", None, None), place.name.clone(), false));
        if let Err(e) = message.channel_id.edit_message(http, message.id, edit).await {
            tracing::warn!(error = %e, "acceptation depuis l'activité : fiche Discord non mise à jour");
        }
    }
    crate::audit::Audit::new(universe_id, "character.accept")
        .by(by)
        .target("player", user_id, character.name.clone())
        .detail("name", character.name.clone())
        .detail_n("stats", character.stats.iter().filter(|s| !s.hidden).count() as u64)
        .detail("source", "activity")
        .record();
    decided(r.message_id.parse()?).await;
    Ok("character_review__accepted")
}

/// Refuse la fiche avec un motif (facultatif) : elle revient à son auteur.
pub async fn refuse(http: &Http, universe_id: ObjectId, id: ObjectId, reason: &str, by: u64, locale: &str) -> Result<&'static str, Error> {
    let r = find(universe_id, id).await?;
    let user_id: u64 = r.user_id.parse()?;
    let reason: String = reason.trim().chars().take(864).collect();
    if let Some(message) = sheet_message(http, &r).await {
        let tr = |k: &str| get_by_locale(locale, k, None, None);
        let mut embed = CreateEmbed::new()
            .footer(CreateEmbedFooter::new(r.user_id.clone()))
            .title(r.name.clone())
            .field(tr(cc::CHARACTER_DESCRIPTION), r.description.clone(), true)
            .field(tr(cc::CHARACTER_STORY), r.story.clone(), true)
            .field(tr(cc::CHARACTER_SPECIAL_REQUEST), r.special_request.clone(), false)
            .author(CreateEmbedAuthor::new(r.user_name.clone()))
            .color(Color::from_rgb(255, 0, 0));
        if !reason.is_empty() {
            embed = embed.field(tr(cc::CHARACTER_REJECT_REASON), reason.clone(), false);
        }
        let buttons = vec![CreateActionRow::Buttons(vec![
            CreateButton::new(cc::SUBMIT_CHARACTER_BUTTON_CUSTOM_ID).label(tr(cc::SUBMIT_CHARACTER_BUTTON_CUSTOM_ID)).style(ButtonStyle::Success),
            CreateButton::new(cc::MODIFY_CHARACTER_BUTTON_CUSTOM_ID).label(tr(cc::MODIFY_CHARACTER_BUTTON_CUSTOM_ID)).style(ButtonStyle::Primary),
            CreateButton::new(cc::DELETE_CHARACTER_BUTTON_CUSTOM_ID).label(tr(cc::DELETE_CHARACTER_BUTTON_CUSTOM_ID)).style(ButtonStyle::Danger),
        ])];
        if let Err(e) = message.channel_id.edit_message(http, message.id, EditMessage::new().embed(embed).components(buttons)).await {
            tracing::warn!(error = %e, "refus depuis l'activité : fiche Discord non mise à jour");
        }
    }
    crate::audit::Audit::new(universe_id, "character.refuse")
        .by(by)
        .target("player", user_id, r.name.clone())
        .detail("name", r.name.clone())
        .detail("reason", reason.chars().take(200).collect::<String>())
        .detail("source", "activity")
        .record();
    decided(r.message_id.parse()?).await;
    Ok("character_review__refused")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stat(name: &str, base: StatValue, hidden: bool) -> Stat {
        Stat { _id: ObjectId::new(), universe_id: ObjectId::new(), name: name.into(), base_value: base, formula: None, min: None, max: None, modifiers: vec![], hidden }
    }

    #[test]
    fn typed_values_replace_the_base_of_visible_stats_only() {
        let stats = [stat("Force", StatValue::I64(10), false), stat("Chance", StatValue::F64(0.5), false), stat("Secret", StatValue::I64(1), true)];
        let values = HashMap::from([("Force".to_string(), " 14 ".to_string()), ("Secret".to_string(), "99".to_string())]);
        let built = build_stats(&stats, &values).unwrap();
        assert_eq!(built[0].base_value, StatValue::I64(14));
        assert_eq!(built[1].base_value, StatValue::F64(0.5), "not typed: the base");
        assert_eq!(built[2].base_value, StatValue::I64(1), "hidden stats keep their base");
        let bad = HashMap::from([("Force".to_string(), "beaucoup".to_string())]);
        assert_eq!(build_stats(&stats, &bad).unwrap_err(), "create_character__type_mismatch");
    }

    #[test]
    fn values_are_written_plainly() {
        assert_eq!(stat_text(&StatValue::I64(3)), "3");
        assert_eq!(stat_text(&StatValue::F64(1.5)), "1.5");
        assert_eq!(stat_text(&StatValue::Bool(true)), "true");
        assert_eq!(stat_text(&StatValue::String("Elfe".into())), "Elfe");
    }

    #[test]
    #[ignore = "integration test: needs a running MongoDB (MONGODB_* env vars); run with --ignored"]
    fn a_decided_sheet_leaves_the_pending_list() {
        crate::test_support::block_on(async {
            let u = ObjectId::new();
            let message = crate::test_support::random_id();
            let r = Request {
                id: ObjectId::new(), universe_id: u, server_id: "1".into(), channel_id: "2".into(), message_id: message.to_string(),
                user_id: "3".into(), user_name: "bob".into(), name: "Aria".into(), description: "d".into(), story: "s".into(),
                special_request: String::new(), submitted_at: 10,
            };
            collection().await.insert_one(&r).await.unwrap();
            let listed = pending(u).await.unwrap();
            decided(message).await;
            let after = pending(u).await.unwrap();
            crate::erasure::erase_universe(u).await.unwrap();
            assert_eq!(listed.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), vec!["Aria"]);
            assert!(after.is_empty());
        });
    }

    #[test]
    fn the_nickname_fits_discord() {
        assert_eq!(nickname("Aria", "bob"), "Aria│bob");
        let long = "A".repeat(30);
        assert_eq!(nickname(&long, "bob"), long);
    }
}
