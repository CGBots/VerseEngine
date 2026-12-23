//! `/item appliquer` (joueur) et `/item action` (administrateur) : objets utilisables sur
//! quelqu'un, sur soi ou sur le lieu (`docs/activity/ITEM_ACTION_SPEC.md`).

use std::str::FromStr;

use fluent::FluentArgs;
use mongodb::bson::oid::ObjectId;
use poise::serenity_prelude as serenity;
use poise::CreateReply;
use serenity::all::{Colour, CreateEmbed, CreateInteractionResponse, CreateInteractionResponseMessage};
use serenity::json::json;

use crate::database::inventory::{HolderType, Inventory};
use crate::database::items::get_items_by_universe;
use crate::discord::poise_structs::{Context, Data, Error};
use crate::item::action::ActionError;
use crate::item::action_service;
use crate::shop::{locale_of, universe_of};
use crate::translation::get_by_locale;
use crate::utility::reply::reply_with_args_and_ephemeral;

fn choices(found: Vec<(String, String)>, partial: &str) -> Vec<serenity::AutocompleteChoice> {
    let needle = partial.trim().to_lowercase();
    let mut found: Vec<(String, String)> = found.into_iter().filter(|(n, _)| n.to_lowercase().contains(&needle)).collect();
    found.sort_by_key(|(n, _)| n.to_lowercase());
    found.into_iter().take(25).map(|(n, id)| serenity::AutocompleteChoice::new(n.chars().take(100).collect::<String>(), id)).collect()
}

/// Objets de l'inventaire du joueur qui s'utilisent sur quelqu'un.
async fn autocomplete_usable(ctx: Context<'_>, partial: &str) -> Vec<serenity::AutocompleteChoice> {
    let Ok(universe_id) = universe_of(&ctx).await else { return vec![] };
    let Ok(Some(ch)) = crate::database::characters::get_character_by_user_id(universe_id, ctx.author().id.get()).await else { return vec![] };
    let (Ok(inventory), Ok(actions), Ok(items)) = (
        Inventory::get_by_holder(universe_id, ch._id, HolderType::Character).await,
        crate::database::item_actions::of_universe(universe_id).await,
        get_items_by_universe(universe_id).await,
    ) else {
        return vec![];
    };
    let found = items
        .into_iter()
        .filter(|i| actions.iter().any(|a| a.item_id == i._id))
        .filter_map(|i| {
            let qty: u64 = inventory.iter().filter(|l| l.item_id == i._id).map(|l| l.quantity).sum();
            (qty > 0).then(|| (format!("{} (x{qty})", i.item_name), i._id.to_hex()))
        })
        .collect();
    choices(found, partial)
}

async fn autocomplete_any_item(ctx: Context<'_>, partial: &str) -> Vec<serenity::AutocompleteChoice> {
    let Ok(universe_id) = universe_of(&ctx).await else { return vec![] };
    let Ok(items) = get_items_by_universe(universe_id).await else { return vec![] };
    choices(items.into_iter().map(|i| (i.item_name, i._id.to_hex())).collect(), partial)
}

/// Utiliser un objet sur quelqu'un au même endroit, sur soi ou sur le lieu.
#[poise::command(slash_command, guild_only, rename = "item_apply")]
pub async fn item_apply(
    ctx: Context<'_>,
    #[autocomplete = "autocomplete_usable"] item: String,
    target: Option<serenity::User>,
    #[channel_types("Text", "News", "Forum")] salon: Option<serenity::GuildChannel>,
) -> Result<(), Error> {
    let universe_id = universe_of(&ctx).await?;
    let Ok(item_id) = ObjectId::from_str(&item) else {
        let _ = reply_with_args_and_ephemeral(ctx, Err("item_action__no_item".into()), None, true).await;
        return Ok(());
    };
    match action_service::use_item(universe_id, ctx.author().id.get(), item_id, target.map(|u| u.id.get()), crate::item::spot::UseSpot { command_channel: Some(ctx.channel_id().get()), salon: salon.map(|c| c.id.get()) }).await {
        Ok(outcome) => {
            let text = action_service::announcement(&outcome, &locale_of(&ctx));
            let colour = if outcome.success { Colour::DARK_GREEN } else { Colour::DARK_RED };
            ctx.send(CreateReply::default().embed(CreateEmbed::new().description(text).colour(colour))).await?;
        }
        Err(e) => {
            let _ = reply_with_args_and_ephemeral(ctx, Err(e), None, true).await;
        }
    }
    Ok(())
}

/// « Ligne 3 : … » : faute d'un texte d'action, traduite.
pub fn line_error(locale: &str, e: &ActionError) -> String {
    let mut args = FluentArgs::new();
    args.set("detail", e.detail.clone());
    let reason = get_by_locale(locale, e.key, None, Some(&args));
    let mut args = FluentArgs::new();
    args.set("line", e.line as u64);
    args.set("error", reason);
    get_by_locale(locale, "item_action__line_error", Some("message"), Some(&args))
}

/// Régler (ou retirer) l'action d'un objet : un texte, une ligne par réglage ou effet.
#[poise::command(slash_command, guild_only, required_permissions = "ADMINISTRATOR", rename = "item_action")]
pub async fn item_action(ctx: Context<'_>, #[autocomplete = "autocomplete_any_item"] item: String) -> Result<(), Error> {
    let universe_id = universe_of(&ctx).await?;
    let locale = locale_of(&ctx);
    let found = match ObjectId::from_str(&item) {
        Ok(id) => crate::database::items::get_item_by_id(universe_id, id).await?.filter(|i| i.universe_id == universe_id),
        Err(_) => crate::database::items::get_item_by_name(universe_id, &item).await?,
    };
    let Some(item) = found else {
        let _ = reply_with_args_and_ephemeral(ctx, Err("item_action__no_item".into()), None, true).await;
        return Ok(());
    };
    let poise::Context::Application(app) = ctx else { return Ok(()) };
    let current = {
        let stats: Vec<crate::database::stats::Stat> = match crate::database::universe::get_universe_by_id(universe_id).await? {
            Some(u) => futures::TryStreamExt::try_collect(u.get_stats().await?).await?,
            None => vec![],
        };
        action_service::text_of(crate::database::item_actions::get(item._id).await?.as_ref(), &stats)
    };
    let Some((modal, text)) = text_modal(app, &get_by_locale(&locale, "item_action__modal_title", None, None), &current).await? else { return Ok(()) };
    let answer = match action_service::check_text(universe_id, item._id, &text).await? {
        Err(e) => CreateEmbed::new().title(item.item_name.clone()).description(line_error(&locale, &e)).colour(Colour::RED),
        Ok(action) => {
            let enabled = action.is_some();
            action_service::save(universe_id, item._id, &item.item_name, action, ctx.author().id.get()).await?;
            let mut args = FluentArgs::new();
            args.set("item", item.item_name.clone());
            let key = if enabled { "item_action__saved" } else { "item_action__removed" };
            CreateEmbed::new().description(get_by_locale(&locale, key, None, Some(&args))).colour(Colour::DARK_GREEN)
        }
    };
    modal
        .create_response(ctx.serenity_context(), CreateInteractionResponse::Message(CreateInteractionResponseMessage::new().embed(answer).ephemeral(true)))
        .await?;
    Ok(())
}

/// Modale d'un seul grand champ texte, préremplie ; renvoie l'interaction (à laquelle répondre)
/// et le texte saisi. Aucune réponse en 10 minutes : `None`.
async fn text_modal(ctx: poise::ApplicationContext<'_, Data, Error>, title: &str, value: &str) -> Result<Option<(serenity::ModalInteraction, String)>, Error> {
    let custom_id = format!("{}-item_action_modal", ctx.interaction.id);
    let label = get_by_locale(ctx.locale().unwrap_or("fr"), "item_action__modal_field", None, None);
    let modal = json!({
        "type": 9,
        "data": {
            "custom_id": custom_id,
            "title": title.chars().take(45).collect::<String>(),
            "components": [{
                "type": 1,
                "components": [{
                    "type": 4,
                    "custom_id": "content",
                    "label": label.chars().take(45).collect::<String>(),
                    "style": 2,
                    "value": value,
                    "max_length": crate::item::action::MAX_ACTION_TEXT,
                    "required": false
                }]
            }]
        }
    });
    ctx.serenity_context.http.create_interaction_response(ctx.interaction.id, &ctx.interaction.token, &modal, vec![]).await?;
    ctx.has_sent_initial_response.store(true, std::sync::atomic::Ordering::SeqCst);
    let id = custom_id.clone();
    let Some(m) = serenity::collector::ModalInteractionCollector::new(ctx.serenity_context)
        .author_id(ctx.interaction.user.id)
        .filter(move |m| m.data.custom_id == id)
        .timeout(std::time::Duration::from_secs(600))
        .await
    else {
        return Ok(None);
    };
    let text = m
        .data
        .components
        .iter()
        .flat_map(|row| row.components.iter())
        .find_map(|c| match c {
            serenity::ActionRowComponent::InputText(it) if it.custom_id == "content" => it.value.clone(),
            _ => None,
        })
        .unwrap_or_default();
    Ok(Some((m, text)))
}
