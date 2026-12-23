//! # Service des objets partagé
//!
//! Création, modification et suppression d'un objet, sans `poise::Context` : `/item create`
//! (administrateur), `/item delete` et l'éditeur d'objets de l'activité (mode admin) appellent
//! ces mêmes fonctions.
//!
//! Les effets s'écrivent dans la syntaxe du modal de `/item create` (« Stat: valeur durée
//! niveau »), analysée par [`EffectParser`] ; l'éditeur relit ceux d'un objet existant avec
//! [`effects_text`].
//!
//! Wiki : un objet ne retient pas ses posts ; ils sont retrouvés par leur titre (le nom de
//! l'objet) dans le forum wiki de chaque serveur de l'univers, comme le faisait `/item delete`.

use std::collections::HashMap;

use fluent::FluentArgs;
use futures::{StreamExt, TryStreamExt};
use mongodb::bson::{doc, oid::ObjectId};
use poise::ChoiceParameter;
use serenity::all::{CacheHttp, ChannelId, Colour, CreateEmbed, CreateForumPost, CreateMessage, EditMessage, GuildChannel, GuildId, MessageId};

use crate::database::characters::Character;
use crate::database::inventory::{HolderType, Inventory};
use crate::database::items::{get_item_by_id, get_item_by_name, Item};
use crate::database::loot_tables::LootTable;
use crate::database::modifiers::{Modifier, ModifierLevel, ModifierType};
use crate::database::recipe::{Recipe, RECIPE_COLLECTION_NAME};
use crate::database::server::Server;
use crate::database::stats::{Stat, StatValue};
use crate::database::universe::{get_servers_from_universe, get_universe_by_id};
use crate::discord::channels::ITEM_TAG;
use crate::discord::poise_structs::Error;
use crate::item::ItemUsage;
use crate::translation::get_by_locale;
use crate::utility::effect_parser::EffectParser;
use crate::utility::loot_table_parser::VALID_NAME_RE;

/// Longueur maximale d'un nom d'objet (titre d'un post de forum : 100 caractères).
pub const MAX_ITEM_NAME: usize = 100;
/// Description : limite d'une description d'embed.
pub const MAX_ITEM_DESCRIPTION: usize = 4000;
/// Informations secrètes et effets : limite d'un champ d'embed.
pub const MAX_ITEM_FIELD: usize = 1024;
pub const MAX_IMAGE_URL: usize = 1000;
pub const MAX_INVENTORY_SIZE: u64 = 10_000;
/// Valeur maximale d'un objet (et d'un prix d'adminshop).
pub const MAX_ITEM_VALUE: u64 = 1_000_000_000;

/// Tout ce qui décrit un objet, sauf son nom.
#[derive(Debug, Clone)]
pub struct ItemFields {
    pub usage: ItemUsage,
    pub description: Option<String>,
    pub secret: Option<String>,
    pub image: Option<String>,
    pub inventory_size: u64,
    /// Effets, syntaxe du modal de `/item create` ; vide : aucun effet.
    pub effects_raw: String,
    /// Valeur en monnaie de l'univers (`docs/activity/SHOP_SPEC.md`).
    pub value: u64,
}

/// Que faire des posts wiki lors d'une modification (l'objet ne retient pas s'il est au wiki).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WikiAction {
    Keep,
    /// Met à jour les posts existants, en crée sur les serveurs qui n'en ont pas.
    Publish,
    Remove,
}

/// Nom d'objet acceptable : même règle que `/item create` (lettres, chiffres, `_`, `-`,
/// espaces), 100 caractères au plus.
pub fn valid_item_name(name: &str) -> bool {
    VALID_NAME_RE.is_match(name) && name.chars().count() <= MAX_ITEM_NAME
}

/// Image d'un objet : une adresse `https`, bornée (commande, activité et import).
pub fn valid_image_url(url: &str) -> bool {
    url.len() <= MAX_IMAGE_URL && url.starts_with("https://") && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Champs bornés (longueurs des embeds Discord) ; l'image doit être une URL `https`.
pub fn validate_fields(f: &ItemFields) -> Result<(), &'static str> {
    let len = |s: &Option<String>| s.as_deref().map_or(0, |s| s.chars().count());
    if len(&f.description) > MAX_ITEM_DESCRIPTION || len(&f.secret) > MAX_ITEM_FIELD || f.effects_raw.chars().count() > MAX_ITEM_FIELD {
        return Err("activity__invalid_request");
    }
    if f.inventory_size > MAX_INVENTORY_SIZE || f.value > MAX_ITEM_VALUE {
        return Err("activity__invalid_request");
    }
    if let Some(url) = &f.image {
        if !valid_image_url(url) {
            return Err("activity__invalid_image_url");
        }
    }
    Ok(())
}

pub fn level_word(level: &ModifierLevel) -> String {
    match level {
        ModifierLevel::Player => "joueur".into(),
        ModifierLevel::Place => "lieu".into(),
        ModifierLevel::Area => "local".into(),
        ModifierLevel::Universe => "univers".into(),
        ModifierLevel::NamedPlace { place, remote } => format!("lieu \"{place}\"{}", if *remote { " distance" } else { "" }),
        ModifierLevel::Salon { place, name, remote } => {
            let target = match (place, name) {
                (Some(p), Some(n)) => format!(" \"{p}/{n}\""),
                (None, Some(n)) => format!(" \"{n}\""),
                _ => String::new(),
            };
            format!("salon{target}{}", if *remote { " distance" } else { "" })
        }
    }
}

fn number(v: &StatValue) -> String {
    match v {
        StatValue::I64(i) => i.to_string(),
        StatValue::F64(f) => f.to_string(),
        StatValue::String(s) => s.clone(),
        StatValue::Bool(b) => b.to_string(),
    }
}

/// Effets d'un objet réécrits dans la syntaxe de [`EffectParser`] : relus tels quels, ils
/// redonnent les mêmes modificateurs. La durée (`end_timestamp`, en secondes pour un objet) est
/// écrite en secondes.
pub fn effects_text(effects: &[Modifier], stats: &[Stat]) -> String {
    let names: HashMap<ObjectId, &str> = stats.iter().map(|s| (s._id, s.name.as_str())).collect();
    effects
        .iter()
        .map(|m| {
            let value = number(&m.value);
            let value = match m.modifier_type {
                ModifierType::Set => match &m.value {
                    StatValue::Bool(b) => (if *b { "vrai" } else { "faux" }).to_string(),
                    StatValue::String(t) => format!("=\"{t}\""),
                    _ => format!("={value}"),
                },
                ModifierType::Multiplier => format!("x{value}"),
                ModifierType::Flats => format!("{value} flat"),
                // Un nombre négatif se lit seul ; « +-2 » serait lu aussi, mais moins lisible.
                ModifierType::Base if value.starts_with('-') => value,
                ModifierType::Base => format!("+{value}"),
            };
            let duration = m.end_timestamp.map(|d| format!(" {d}s")).unwrap_or_default();
            let stat = names.get(&m.stat_id).copied().unwrap_or("?");
            format!("{stat}: {value}{duration} {}", level_word(&m.level))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Embed d'un objet (réponse de `/item create`, post wiki).
pub fn item_embed(name: &str, f: &ItemFields, action: Option<&str>, locale: &str) -> CreateEmbed {
    let mut embed = CreateEmbed::new()
        .title(name)
        .description(f.description.clone().unwrap_or_default())
        .field(get_by_locale(locale, "item_usage_title", None, None), get_by_locale(locale, f.usage.name(), None, None), true)
        .field(get_by_locale(locale, "item_inventory_size", None, None), f.inventory_size.to_string(), true)
        .colour(Colour::from_rgb(25, 125, 255))
        .thumbnail(f.image.clone().unwrap_or_default());
    if !f.effects_raw.is_empty() {
        embed = embed.field(get_by_locale(locale, "item_effects_title", None, None), f.effects_raw.clone(), false);
    }
    if let Some(action) = action {
        embed = embed.field(get_by_locale(locale, "item_action_title", None, None), action_field(action), false);
    }
    embed
}

/// Texte d'une action dans un champ d'embed (1 024 caractères au plus).
pub fn action_field(text: &str) -> String {
    let body: String = text.chars().take(1000).collect();
    let cut = if body.len() < text.len() { "\n…" } else { "" };
    format!("```\n{body}{cut}\n```")
}

/// Action « utilisable sur quelqu'un » telle que les joueurs peuvent la voir : sans les effets sur
/// les stats cachées, ni condition ou chance qui en citent une.
pub fn public_action(a: &crate::item::action::ItemAction, stats: &[crate::database::stats::Stat]) -> String {
    let hidden: Vec<&crate::database::stats::Stat> = stats.iter().filter(|s| s.hidden).collect();
    let mut a = a.clone();
    a.effects.retain(|e| !hidden.iter().any(|s| s._id == e.stat_id));
    a.fail_effects.retain(|e| !hidden.iter().any(|s| s._id == e.stat_id));
    let cites_hidden = |f: &Option<String>| f.as_ref().is_some_and(|t| hidden.iter().any(|s| t.contains(&s.name)));
    if cites_hidden(&a.condition) {
        a.condition = None;
    }
    if cites_hidden(&a.chance) {
        a.chance = None;
    }
    crate::item::action::action_text(&a, stats)
}

/// Action publique d'un objet, s'il en a une.
pub async fn public_action_text(universe_id: ObjectId, item_id: ObjectId) -> Option<String> {
    let action = crate::database::item_actions::get(item_id).await.ok()??;
    let stats = crate::stats_admin::service::stats_of(universe_id).await.ok()?;
    Some(public_action(&action, &stats))
}

/// Ce que le wiki et la réponse publique montrent : sans les effets sur les statistiques cachées.
async fn public_fields(universe_id: ObjectId, fields: &ItemFields, effects: &[Modifier]) -> Result<ItemFields, Error> {
    let stats = crate::stats_admin::service::stats_of(universe_id).await?;
    let shown = crate::database::stats::visible_modifiers(effects, &stats);
    let mut out = fields.clone();
    if shown.len() != effects.len() {
        out.effects_raw = effects_text(&shown, &stats);
    }
    Ok(out)
}

async fn parse_effects(universe_id: ObjectId, raw: &str) -> Result<Vec<Modifier>, Error> {
    if raw.trim().is_empty() {
        return Ok(vec![]);
    }
    EffectParser::parse(raw, universe_id, universe_id).await.map_err(|e| Error::from(e.to_string()))
}

async fn universe_servers(universe_id: ObjectId) -> Result<Vec<Server>, Error> {
    Ok(get_servers_from_universe(&universe_id).await.map_err(|_| "item_db_error")?.try_collect().await.map_err(|_| "item_db_error")?)
}

/// Forum wiki d'un serveur, s'il en a un.
async fn wiki_forum(ctx: &impl CacheHttp, server: &Server) -> Option<GuildChannel> {
    let id = server.rp_wiki_channel_id.as_ref()?.id;
    ctx.http().get_channel(id.into()).await.ok()?.guild()
}

/// Ajoute au forum l'étiquette « Objet » si elle manque, et la renvoie.
async fn item_tag(ctx: &impl CacheHttp, channel: &mut GuildChannel) -> Option<serenity::all::ForumTagId> {
    let find = |c: &GuildChannel| c.available_tags.iter().find(|tag| tag.name.to_lowercase() == ITEM_TAG.to_lowercase() || tag.name == "Objet").map(|t| t.id);
    if let Some(t) = find(channel) {
        return Some(t);
    }
    let mut tags: Vec<serenity::all::CreateForumTag> =
        channel.available_tags.iter().map(|tag| serenity::all::CreateForumTag::new(tag.name.clone()).moderated(tag.moderated)).collect();
    tags.push(serenity::all::CreateForumTag::new("Objet"));
    if let Ok(updated) = channel.id.edit(ctx, serenity::all::EditChannel::new().available_tags(tags)).await {
        *channel = updated;
    }
    find(channel)
}

async fn create_post(ctx: &impl CacheHttp, channel: &mut GuildChannel, name: &str, embed: &CreateEmbed) -> Result<(), Error> {
    let mut post = CreateForumPost::new(name, CreateMessage::new().embed(embed.clone()));
    if let Some(tag_id) = item_tag(ctx, channel).await {
        post = post.add_applied_tag(tag_id);
    }
    channel.create_forum_post(ctx, post).await?;
    Ok(())
}

/// Posts du forum wiki `forum` (serveur `guild_id`) dont le titre est `name`, actifs ou archivés.
/// Seuls les fils de ce forum sont retenus : un fil homonyme d'un autre salon n'est pas un post.
async fn item_posts(ctx: &impl CacheHttp, guild_id: u64, forum: &GuildChannel, name: &str) -> Vec<GuildChannel> {
    let mut found = Vec::new();
    if let Ok(threads) = GuildId::new(guild_id).get_active_threads(ctx.http()).await {
        found.extend(threads.threads.into_iter().filter(|t| t.parent_id == Some(forum.id) && t.name() == name));
    }
    if let Ok(threads) = forum.id.get_archived_public_threads(ctx.http(), None, None).await {
        found.extend(threads.threads.into_iter().filter(|t| t.name() == name));
    }
    found
}

/// Crée un objet (administrateur). Renvoie l'objet et son embed (réponse de la commande slash).
pub async fn create_item(ctx: &impl CacheHttp, universe_id: ObjectId, name: &str, fields: ItemFields, into_wiki: bool, locale: &str) -> Result<(Item, CreateEmbed), Error> {
    if !valid_item_name(name) {
        return Err("create_item__invalid_name".into());
    }
    if get_item_by_name(universe_id, name).await?.is_some() {
        return Err("create_item__already_exists".into());
    }
    let effects = parse_effects(universe_id, &fields.effects_raw).await?;
    let item = Item {
        _id: ObjectId::new(),
        universe_id,
        item_name: name.to_string(),
        item_usage: fields.usage.clone(),
        effects,
        description: fields.description.clone(),
        image: fields.image.clone(),
        wiki_post_id: None,
        secret_informations: fields.secret.clone(),
        inventory_id: None,
        inventory_size: fields.inventory_size,
        value: fields.value,
    };
    item.clone().save().await.map_err(|e| if crate::database::trades::is_duplicate_key(&e) { "create_item__already_exists" } else { "create_item__db_error" })?;

    let embed = item_embed(name, &public_fields(universe_id, &fields, &item.effects).await?, None, locale);
    if into_wiki {
        for server in universe_servers(universe_id).await? {
            let Some(mut channel) = wiki_forum(ctx, &server).await else { continue };
            create_post(ctx, &mut channel, name, &embed).await?;
        }
    }
    Ok((item, embed))
}

/// Modifie un objet existant (éditeur de l'activité). Le nom ne change pas : les tables de loot
/// et les posts wiki désignent l'objet par son nom.
pub async fn update_item(ctx: &impl CacheHttp, universe_id: ObjectId, item_id: ObjectId, fields: ItemFields, wiki: WikiAction, locale: &str) -> Result<Item, Error> {
    let mut item = get_item_by_id(universe_id, item_id).await?.filter(|i| i.universe_id == universe_id).ok_or("item__not_found")?;
    item.effects = parse_effects(universe_id, &fields.effects_raw).await?;
    item.item_usage = fields.usage.clone();
    item.description = fields.description.clone();
    item.secret_informations = fields.secret.clone();
    item.image = fields.image.clone();
    item.inventory_size = fields.inventory_size;
    item.value = fields.value;
    // Seuls les champs édités sont écrits (jamais le nom, ni le document entier).
    let set = mongodb::bson::doc! {
        "effects": mongodb::bson::to_bson(&item.effects)?,
        "item_usage": mongodb::bson::to_bson(&item.item_usage)?,
        "description": &item.description,
        "secret_informations": &item.secret_informations,
        "image": &item.image,
        "inventory_size": item.inventory_size as i64,
        "value": item.value as i64,
    };
    if !Item::set_fields(universe_id, item._id, mongodb::bson::Document::new(), set).await? {
        return Err("item__not_found".into());
    }

    if wiki != WikiAction::Keep {
        let action = public_action_text(universe_id, item._id).await;
        let embed = item_embed(&item.item_name, &public_fields(universe_id, &fields, &item.effects).await?, action.as_deref(), locale);
        for server in universe_servers(universe_id).await? {
            let Some(mut forum) = wiki_forum(ctx, &server).await else { continue };
            let posts = item_posts(ctx, server.server_id, &forum, &item.item_name).await;
            match wiki {
                WikiAction::Remove => {
                    for post in posts {
                        let _ = post.delete(ctx.http()).await;
                    }
                }
                _ if posts.is_empty() => create_post(ctx, &mut forum, &item.item_name, &embed).await?,
                _ => {
                    // Le premier message d'un post de forum a l'identifiant du fil.
                    for post in posts {
                        let _ = ChannelId::new(post.id.get()).edit_message(ctx, MessageId::new(post.id.get()), EditMessage::new().embed(embed.clone())).await;
                    }
                }
            }
        }
    }
    Ok(item)
}

/// Renomme un objet : son nom, les tables de loot qui le citent (entrées et texte) et le titre
/// de ses posts wiki. Sert au renommage de la monnaie (`docs/activity/SHOP_SPEC.md`).
pub async fn rename_item(ctx: &impl CacheHttp, universe_id: ObjectId, item_id: ObjectId, new_name: &str) -> Result<Item, Error> {
    let new_name = new_name.trim();
    if !valid_item_name(new_name) {
        return Err("create_item__invalid_name".into());
    }
    let mut item = get_item_by_id(universe_id, item_id).await?.filter(|i| i.universe_id == universe_id).ok_or("item__not_found")?;
    if item.item_name == new_name {
        return Ok(item);
    }
    if get_item_by_name(universe_id, new_name).await?.is_some() {
        return Err("create_item__already_exists".into());
    }
    let old_name = std::mem::replace(&mut item.item_name, new_name.to_string());
    // Le nom seulement, s'il n'a pas changé entre-temps.
    if !Item::set_fields(universe_id, item._id, mongodb::bson::doc! {"item_name": &old_name}, mongodb::bson::doc! {"item_name": new_name}).await? {
        return Err("item__not_found".into());
    }

    // Entrées et texte seulement (pas les dernières fouilles), si les entrées n'ont pas bougé
    // depuis la lecture ; sinon on relit et on recommence.
    for table in crate::database::loot_tables::get_by_universe(universe_id).await? {
        crate::database::loot_tables::rename_in_table(universe_id, table.channel_id, &old_name, new_name).await?;
    }
    for server in universe_servers(universe_id).await? {
        let Some(forum) = wiki_forum(ctx, &server).await else { continue };
        for post in item_posts(ctx, server.server_id, &forum, &old_name).await {
            let _ = post.id.edit_thread(ctx.http(), serenity::all::EditThread::new().name(new_name)).await;
        }
    }
    Ok(item)
}

/// Objet supprimé et recettes qui l'utilisaient (conservées, mais incomplètes).
#[derive(Debug)]
pub struct DeletedItem {
    pub name: String,
    pub affected_recipes: Vec<String>,
}

/// Supprime un objet : base (objet, inventaires, tables de loot) dans une transaction, puis
/// message privé aux personnages qui le possédaient et suppression des posts wiki.
/// `locale` : langue des messages privés (celle de l'administrateur, comme `/item delete`).
pub async fn delete_item(ctx: &impl CacheHttp, universe_id: ObjectId, name: &str, locale: &str) -> Result<DeletedItem, Error> {
    let universe = get_universe_by_id(universe_id).await?.ok_or("item_delete__universe_not_found")?;
    let universe_name = universe.name.clone();

    // 1. Récupérer l'item
    let item = get_item_by_name(universe_id, name).await?.ok_or("item_delete__not_found")?;
    let item_id = item._id;
    // La monnaie ne se supprime pas (SHOP_SPEC) : on peut seulement en désigner une autre.
    if universe.currency_item_id == Some(item_id) {
        return Err("shop__currency_not_deletable".into());
    }

    // 1.1 Identifier les recettes affectées (mais ne pas les supprimer)
    let db_client = crate::database::db_client::get_db_client().await;
    let recipes_col = db_client.database(crate::database::db_namespace::VERSEENGINE_DB_NAME).collection::<Recipe>(RECIPE_COLLECTION_NAME);
    let filter = doc! {
        "universe_id": universe_id,
        "$or": [
            {"ingredients": {"$elemMatch": {"1": item_id}}},
            {"result": {"$elemMatch": {"1": item_id}}},
            {"tools_needed": item_id}
        ]
    };
    let affected_recipes: Vec<String> = recipes_col.find(filter).await?.map_ok(|r| r.recipe_name).try_collect().await?;

    // 2. Identifier les propriétaires pour les notifier (seulement les personnages)
    let holders = Inventory::get_all_holders_by_item_id(universe_id, item_id).await?;
    let character_holders: Vec<ObjectId> =
        holders.into_iter().filter(|h| matches!(h.holder.holder_type, HolderType::Character)).map(|h| h.holder.holder_id).collect();
    let characters: Vec<Character> = if character_holders.is_empty() {
        vec![]
    } else {
        db_client
            .database(crate::database::db_namespace::VERSEENGINE_DB_NAME)
            .collection::<Character>(crate::database::db_namespace::CHARACTERS_COLLECTION_NAME)
            .find(doc! {"_id": {"$in": character_holders}})
            .await?
            .try_collect()
            .await?
    };

    let servers = universe_servers(universe_id).await.unwrap_or_default();

    // 3. Supprimer de l'inventaire et de la base de données (transaction)
    let mut session = db_client.start_session().await?;
    session.start_transaction().await?;
    let delete_item_res = Item::delete_with_session(universe_id, name, &mut session).await;
    let remove_inv_res = Inventory::remove_all_by_item_id_with_session(&mut session, universe_id, item_id).await;
    let remove_loot_res = LootTable::remove_item_from_all_tables_with_session(universe_id, name, &mut session).await;

    if delete_item_res.is_err() || remove_inv_res.is_err() || remove_loot_res.is_err() {
        session.abort_transaction().await?;
        // Échec critique : signalé dans le salon de log de chaque serveur de l'univers.
        let error_msg = format!("CRITICAL ERROR during item deletion: item='{}', universe='{}' (ID: {}). Database state may be inconsistent.", name, universe_name, universe_id);
        log::error!("{}", error_msg);
        let message = CreateMessage::new().content(format!("⚠️ **ERREUR CRITIQUE**\n{}", error_msg)).allowed_mentions(serenity::all::CreateAllowedMentions::new());
        for server in &servers {
            if let Some(log_channel_id) = &server.log_channel_id {
                let _ = ChannelId::new(log_channel_id.id).send_message(ctx, message.clone()).await;
            }
        }
        return Err("item_delete__critical_error".into());
    }
    crate::trade::service::commit(&mut session).await?;
    if let Err(e) = crate::database::item_actions::set(universe_id, item_id, None).await {
        tracing::warn!(error = %e, "objet supprimé : action non retirée");
    }
    // Retiré des rayons des adminshops (hors transaction : un rayon qui le citerait encore
    // l'ignore, l'objet étant introuvable).
    if let Err(e) = crate::database::admin_shops::remove_item_everywhere(universe_id, item_id).await {
        tracing::warn!(error = %e, "objet supprimé : rayons des adminshops non nettoyés");
    }

    // 4. Messages privés, avec une concurrence limitée (limites de débit de Discord).
    let http = ctx.http();
    futures::stream::iter(characters)
        .for_each_concurrent(10, |character| {
            let (item_name, universe_name) = (item.item_name.clone(), universe_name.clone());
            async move {
                let mut args = FluentArgs::new();
                args.set("item_name", item_name);
                args.set("character_name", character.name.clone());
                args.set("universe_name", universe_name);
                let embed = CreateEmbed::new()
                    .title(get_by_locale(locale, "item_delete__notification_title", None, None))
                    .description(get_by_locale(locale, "item_delete__notification", None, Some(&args)))
                    .colour(Colour::RED);
                if let Ok(dm_channel) = serenity::all::UserId::new(character.user_id).create_dm_channel(http).await {
                    let _ = dm_channel.send_message(http, CreateMessage::new().embed(embed)).await;
                }
            }
        })
        .await;

    // 5. Supprimer les posts wiki
    for server in &servers {
        let Some(forum) = wiki_forum(ctx, server).await else { continue };
        for post in item_posts(ctx, server.server_id, &forum, name).await {
            let _ = post.delete(ctx.http()).await;
        }
    }

    Ok(DeletedItem { name: item.item_name, affected_recipes })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields() -> ItemFields {
        ItemFields { usage: ItemUsage::None, description: None, secret: None, image: None, inventory_size: 0, effects_raw: String::new(), value: 0 }
    }

    #[test]
    fn item_names_follow_the_slash_command_rule() {
        assert!(valid_item_name("Epee de fer"));
        assert!(valid_item_name("potion_2-b"));
        assert!(!valid_item_name("Épée"), "même règle que /item create");
        assert!(!valid_item_name(""));
        assert!(!valid_item_name("a:b"));
        assert!(!valid_item_name(&"a".repeat(MAX_ITEM_NAME + 1)));
    }

    #[test]
    fn fields_are_bounded() {
        assert!(validate_fields(&fields()).is_ok());
        assert!(validate_fields(&ItemFields { description: Some("d".repeat(MAX_ITEM_DESCRIPTION + 1)), ..fields() }).is_err());
        assert!(validate_fields(&ItemFields { secret: Some("s".repeat(MAX_ITEM_FIELD + 1)), ..fields() }).is_err());
        assert!(validate_fields(&ItemFields { effects_raw: "e".repeat(MAX_ITEM_FIELD + 1), ..fields() }).is_err());
        assert!(validate_fields(&ItemFields { inventory_size: MAX_INVENTORY_SIZE + 1, ..fields() }).is_err());
    }

    #[test]
    fn the_image_must_be_an_https_url() {
        let with = |u: &str| validate_fields(&ItemFields { image: Some(u.into()), ..fields() });
        assert!(with("https://cdn.discordapp.com/a.png").is_ok());
        assert_eq!(with("http://x/a.png").unwrap_err(), "activity__invalid_image_url");
        assert_eq!(with("javascript:alert(1)").unwrap_err(), "activity__invalid_image_url");
        assert_eq!(with("https://x/a b.png").unwrap_err(), "activity__invalid_image_url");
    }

    #[test]
    fn effects_are_written_back_in_the_parser_syntax() {
        let stat = |name: &str| Stat {
            _id: ObjectId::new(),
            universe_id: ObjectId::new(),
            name: name.into(),
            base_value: StatValue::F64(1.0),
            formula: None,
            min: None,
            max: None,
            modifiers: vec![],
            hidden: false,
        };
        let (force, speed) = (stat("Force"), stat("Vitesse"));
        let m = |stat: &Stat, value: f64, t: ModifierType, end: Option<u64>, level: ModifierLevel| Modifier { stat_id: stat._id, value: StatValue::F64(value), modifier_type: t, end_timestamp: end, source: ObjectId::new(), level };
        let effects = [
            m(&force, 5.0, ModifierType::Base, Some(600), ModifierLevel::Player),
            m(&speed, 1.2, ModifierType::Multiplier, None, ModifierLevel::Place),
            m(&force, -2.0, ModifierType::Base, None, ModifierLevel::Universe),
            m(&force, 10.0, ModifierType::Flats, None, ModifierLevel::Area),
            m(&force, 1.0, ModifierType::Base, None, ModifierLevel::Salon { place: None, name: None, remote: false }),
            m(&force, 1.0, ModifierType::Base, None, ModifierLevel::Salon { place: Some("Carca".into()), name: Some("la forge".into()), remote: true }),
            m(&force, 1.0, ModifierType::Base, None, ModifierLevel::NamedPlace { place: "Carca".into(), remote: false }),
        ];
        assert_eq!(
            effects_text(&effects, &[force.clone(), speed]),
            "Force: +5 600s joueur\nVitesse: x1.2 lieu\nForce: -2 univers\nForce: 10 flat local\nForce: +1 salon\nForce: +1 salon \"Carca/la forge\" distance\nForce: +1 lieu \"Carca\""
        );
    }
}

/// Consomme un objet de l'inventaire du joueur et applique ses effets tout de suite.
///
/// Effets « joueur » sur le personnage ; « lieu », « local » et « salon » sur le lieu, le salon
/// ou la route où se trouve son groupe (`spot.rs`). Si le joueur voyage, la vitesse de son groupe
/// est recalculée aussitôt (`travel::logic::refresh_moving_group`). Craft et fouille ne dépendent
/// pas des statistiques : rien à recalculer. Renvoie le nom de l'objet.
pub async fn consume_item(universe_id: ObjectId, user_id: u64, item_id: ObjectId, spot: crate::item::spot::UseSpot) -> Result<String, Error> {
    use crate::database::inventory::{HolderType, Inventory};
    use crate::database::modifiers::ModifierLevel;
    use crate::item::ItemUsage;

    let mut character = crate::database::characters::get_character_by_user_id(universe_id, user_id).await?.ok_or("consume__character_not_found")?;
    // Pendant un échange ouvert, les objets offerts ne doivent pas disparaître.
    crate::trade::service::ensure_not_trading(universe_id, user_id).await?;
    crate::theft::service::ensure_not_stealing(universe_id, user_id).await?;
    let item = crate::database::items::get_item_by_id(universe_id, item_id).await?.filter(|i| i.universe_id == universe_id).ok_or("consume__item_not_found")?;
    if !matches!(item.item_usage, ItemUsage::Consumable) {
        return Err("consume__not_consumable".into());
    }

    // Position du joueur : effets de lieu, de salon ou de route (`spot.rs`).
    let mut position = crate::item::spot::Position::locate(universe_id, user_id, spot).await?;

    crate::stats_admin::service::add_effect_copies(&mut character, &item.effects).await?;
    let now = chrono::Utc::now().timestamp() as u64;
    let mut stats_changed = false;
    // Effets sur la fiche, ajoutés à la fiche relue dans la transaction.
    let mut sheet_mods: Vec<(crate::database::stats::Stat, crate::database::modifiers::Modifier)> = Vec::new();
    // Effets sur tout l'univers : ajoutés à la statistique elle-même (comme une action d'objet).
    let mut universe_mods: Vec<crate::database::modifiers::Modifier> = Vec::new();
    for modifier in &item.effects {
        let mut m = modifier.clone();
        m.source = item_id;
        // Durée de l'effet → fin absolue.
        if let Some(duration_secs) = m.end_timestamp {
            m.end_timestamp = Some(now + duration_secs);
        }
        match m.level {
            ModifierLevel::Player => {
                if let Some(stat) = character.stats.iter().find(|s| s._id == m.stat_id) {
                    sheet_mods.push((crate::database::stats::Stat { modifiers: vec![], ..stat.clone() }, m));
                    stats_changed = true;
                }
            }
            ModifierLevel::Place | ModifierLevel::Area | ModifierLevel::NamedPlace { .. } | ModifierLevel::Salon { .. } => {
                let level = m.level.clone();
                if position.push(&level, m).await? {
                    stats_changed = true;
                }
            }
            ModifierLevel::Universe => universe_mods.push(m),
        }
    }

    let client = crate::database::db_client::get_db_client().await;
    let mut session = client.start_session().await?;
    let mut attempt = 1;
    loop {
        session.start_transaction().await?;
        let written: Result<(), Error> = async {
            if !Inventory::remove_item_from_holder_with_session(&mut session, universe_id, character._id, HolderType::Character, item_id, 1).await? {
                return Err("consume__item_not_found".into());
            }
            let changed = crate::database::characters::Character::change_with_session(&mut session, character._id, |c| {
                for (stat, m) in &sheet_mods {
                    crate::item::action_service::sheet_stat(c, stat).modifiers.push(m.clone());
                }
            });
            if !changed.await? {
                return Err("consume__character_not_found".into());
            }
            position.save(&mut session).await?;
            let stats = client.database(crate::database::db_namespace::VERSEENGINE_DB_NAME).collection::<mongodb::bson::Document>(crate::database::db_namespace::STATS_COLLECTION_NAME);
            for m in &universe_mods {
                let found = stats
                    .update_one(mongodb::bson::doc! {"_id": m.stat_id, "universe_id": universe_id}, mongodb::bson::doc! {"$push": {"modifiers": mongodb::bson::to_bson(m)?}})
                    .session(&mut session)
                    .await?;
                if found.matched_count == 0 {
                    return Err("consume__item_not_found".into());
                }
            }
            Ok(())
        }
        .await;
        let written = match written {
            Ok(()) => crate::trade::service::commit(&mut session).await.map_err(Error::from),
            Err(e) => {
                let _ = session.abort_transaction().await;
                Err(e)
            }
        };
        match written {
            Ok(()) => break,
            Err(e) if crate::database::db_client::is_transient(&e) && attempt < crate::trade::service::TRANSACTION_ATTEMPTS => {
                crate::database::db_client::before_retry(attempt as u32).await;
                attempt += 1;
            }
            Err(e) => return Err(e),
        }
    }

    crate::audit::Audit::new(universe_id, "item.consume")
        .by(user_id)
        .at_position_of(user_id)
        .named_item(Some(item_id), item.item_name.clone(), 1, Some(crate::audit::Dir::Out))
        .detail_n("effects", item.effects.len() as u64)
        .record();

    // Vitesse du groupe en route : recalculée maintenant, pas au prochain changement prévu.
    if stats_changed {
        if let Err(e) = crate::travel::logic::refresh_moving_group(universe_id, user_id).await {
            tracing::warn!(user = user_id, error = %e, "objet consommé : vitesse du groupe non recalculée");
        }
    }
    if !universe_mods.is_empty() {
        crate::travel::logic::refresh_moving_groups_of(universe_id).await;
    }
    Ok(item.item_name)
}

#[cfg(test)]
mod audit3_tests {
    use super::*;
    use crate::item::eco_test_support::{fake_discord, universe};
    use crate::test_support::block_on;

    /// E6 (audit n°3) : deux approbations simultanées de la même proposition ne créent qu'un objet.
    #[test]
    #[ignore = "needs MongoDB"]
    fn two_approvals_create_a_single_item() {
        block_on(async {
            crate::database::items::ensure_indexes().await;
            let http = fake_discord(0).await;
            let (u, _) = universe().await;
            let fields = ItemFields { usage: ItemUsage::None, description: None, secret: None, image: None, inventory_size: 0, effects_raw: String::new(), value: 0 };
            let runs = (0..4).map(|_| {
                let (http, fields) = (http.clone(), fields.clone());
                tokio::spawn(async move { create_item(&*http, u, "Relique", fields, false, "fr").await.map(|_| ()).map_err(|e| e.to_string()) })
            });
            let results = futures::future::join_all(runs).await;
            let items = crate::database::items::get_items_by_universe(u).await.unwrap();
            assert_eq!(items.iter().filter(|i| i.item_name == "Relique").count(), 1, "{results:?}");
            assert!(results.iter().flatten().filter(|r| r.is_err()).all(|r| r.as_ref().unwrap_err() == "create_item__already_exists"), "{results:?}");
        });
    }
}
