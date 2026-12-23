use futures::TryStreamExt;
use crate::database::items::get_item_by_name;
use poise::{CreateReply, ChoiceParameter};
use serenity::all::{Attachment, CreateEmbed, CreateMessage, CreateActionRow, CreateButton, ButtonStyle, Color, ComponentInteraction};
use serenity::prelude::Context as SerenityContext;
use crate::database::server::{get_server_by_id, Server};
use crate::discord::poise_structs::{Context, Error};
use crate::item::{ItemUsage, execute_item_effect_modal};
use crate::item::service::{create_item, ItemFields};
use crate::utility::reply::{reply, reply_with_args, reply_with_args_and_ephemeral};
use crate::utility::loot_table_parser::VALID_NAME_RE;
use fluent::FluentArgs;

pub static APPROVE_ITEM_BUTTON_CUSTOM_ID: &str = "item__approve";
pub static REJECT_ITEM_BUTTON_CUSTOM_ID: &str = "item__reject";

#[poise::command(slash_command, guild_only, rename = "item_create")]
pub async fn create(
    ctx: Context<'_>,
    name: String,
    usage: ItemUsage,
    into_wiki: bool,
    inventory_size: Option<u64>,
    image: Option<Attachment>,
    item_description: Option<String>,
    secret_informations: Option<String>,
    value: Option<u64>,
) -> Result<(), Error> {
    if !VALID_NAME_RE.is_match(&name) {
        let mut args = FluentArgs::new();
        args.set("name", name);
        let _ = reply_with_args(ctx, Err("create_item__invalid_name".into()), Some(args)).await;
        return Ok(());
    }

    let url = match image{
        None => {None}
        Some(image) => {Some(image.url)}
    };

    let guild_id = ctx.guild_id().unwrap();
    let Some(server) = get_server_by_id(guild_id.get()).await? else {return Err("item__server_not_found".into())};
    let universe_id = server.universe_id;

    // Vérifier si l'utilisateur est admin ou a le rôle de joueur
    let is_admin = ctx.author_member().await.map_or(false, |m| m.permissions.map_or(false, |p| p.administrator()));
    let has_player_role = if let Some(player_role) = &server.player_role_id {
        ctx.author().has_role(ctx.serenity_context(), guild_id, player_role.id).await.unwrap_or(false)
    } else {
        false
    };

    if !is_admin && !has_player_role {
        return Err("item__no_permission".into());
    }

    if get_item_by_name(universe_id, &name).await?.is_some() {
        let _ = reply(ctx, Err("create_item__already_exists".into())).await;
        return Ok(());
    }

    let modal_result = if let poise::Context::Application(app_ctx) = ctx {
        execute_item_effect_modal(app_ctx, "".to_string()).await?
    } else {
        None
    };

    let effects_raw = modal_result.map(|m| m.content).unwrap_or_default();

    if is_admin {
        let fields = ItemFields {
            usage: usage.clone(),
            description: item_description.clone(),
            secret: secret_informations,
            image: url.clone(),
            inventory_size: inventory_size.unwrap_or(0),
            effects_raw,
            value: value.unwrap_or(0),
        };
        if fields.value > crate::item::service::MAX_ITEM_VALUE {
            let _ = reply(ctx, Err("item_value__invalid".into())).await;
            return Ok(());
        }
        match create_item(ctx.serenity_context(), universe_id, &name, fields, into_wiki, ctx.locale().unwrap_or("fr")).await {
            Ok((item, embed)) => {
                ctx.send(CreateReply::default().embed(embed)).await?;
                if item.value > 0 && crate::shop::service::currency_of(universe_id).await?.is_none() {
                    let _ = reply_with_args_and_ephemeral(ctx, Ok("shop__no_currency_warning"), None, true).await;
                }
            }
            Err(e) if matches!(e.to_string().as_str(), "create_item__db_error" | "create_item__already_exists") => {
                let _ = reply(ctx, Err(e)).await;
                return Ok(());
            }
            Err(e) => return Err(e),
        }
    } else {
        // Pour les joueurs, on envoie aux logs de l'univers pour validation
        submit_item_for_approval(
            ctx,
            name,
            usage,
            into_wiki,
            inventory_size,
            url,
            item_description,
            secret_informations,
            server,
            effects_raw,
        ).await?;
    }
    
    Ok(())
}

async fn submit_item_for_approval(
    ctx: Context<'_>,
    name: String,
    usage: ItemUsage,
    into_wiki: bool,
    inventory_size: Option<u64>,
    image_url: Option<String>,
    item_description: Option<String>,
    secret_informations: Option<String>,
    server: Server,
    effects_raw: String,
) -> Result<(), Error> {
    use crate::database::universe::get_servers_from_universe;
    use crate::tr_locale;

    let locale = ctx.locale().unwrap_or("fr");

    let buttons = vec![
        CreateActionRow::Buttons(vec![
            CreateButton::new(format!("item:approve:{}", into_wiki)).label(tr_locale!(locale, APPROVE_ITEM_BUTTON_CUSTOM_ID)).style(ButtonStyle::Success),
            CreateButton::new(format!("item:reject:{}", into_wiki)).label(tr_locale!(locale, REJECT_ITEM_BUTTON_CUSTOM_ID)).style(ButtonStyle::Danger),
        ])
    ];

    let mut embed = CreateEmbed::new()
        .title(format!("{} : {}", tr_locale!(locale, "create_item__validation_title"), name))
        .description(item_description.clone().unwrap_or_default())
        .field(tr_locale!(locale, "item_usage_title"), tr_locale!(locale, usage.name()), true)
        .field(tr_locale!(locale, "item_inventory_size"), inventory_size.unwrap_or(0).to_string(), true)
        .field(tr_locale!(locale, "create_item__creator_field"), ctx.author().name.clone(), true)
        .field(tr_locale!(locale, "create_item__into_wiki_field"), if into_wiki { "Oui/Yes" } else { "Non/No" }, true)
        .colour(Color::from_rgb(25, 125, 255));

    if let Some(url) = &image_url {
        embed = embed.thumbnail(url);
    }
    
    if let Some(secret) = &secret_informations {
        embed = embed.field(tr_locale!(locale, "create_item__secret_field"), secret, false);
    }

    if !effects_raw.is_empty() {
        embed = embed.field(tr_locale!(locale, "item_effects_title"), effects_raw, false);
    }

    let servers_cursor = get_servers_from_universe(&server.universe_id).await?;
    let servers = servers_cursor.try_collect::<Vec<Server>>().await?;

    for server in servers {
        if let Some(log_channel_id) = server.log_channel_id {
            let channel_id = serenity::all::ChannelId::new(log_channel_id.id);
            let _ = channel_id.send_message(&ctx, 
                CreateMessage::new()
                    .embed(embed.clone())
                    .components(buttons.clone()),
            ).await;
        }
    }

    reply_with_args_and_ephemeral(ctx, Ok("create_item__submit_success"), None, true).await?;
    Ok(())
}

pub async fn approve_item(ctx: SerenityContext, component_interaction: ComponentInteraction, into_wiki: bool) -> Result<&'static str, Error> {
    let guild_id = component_interaction.guild_id.ok_or("item__guild_only")?;
    let server = get_server_by_id(guild_id.get()).await?.ok_or("item__server_not_found")?;
    
    let is_moderator = if let Some(member) = &component_interaction.member {
        member.permissions.map_or(false, |p| p.administrator()) || 
        server.moderator_role_id.map_or(false, |r| member.roles.contains(&r.id.into()))
    } else {
        false
    };

    if !is_moderator {
        return Err("item__no_permission".into());
    }

    let embed = component_interaction.message.embeds.first().ok_or("item__no_embed")?;
    let name = embed.title.as_ref().and_then(|t| t.split(" : ").last()).ok_or("item__invalid_embed")?.to_string();
    let description = if embed.description.as_deref().unwrap_or_default().is_empty() { None } else { embed.description.clone() };
    
    let usage_str = embed.fields.iter().find(|f| {
        let name = f.name.to_lowercase();
        name.contains("usage")
    })
        .map(|f| f.value.clone()).ok_or("item__no_usage")?;
    
    // Convertir le nom traduit de l'usage en enum ItemUsage
    let usage = if usage_str.contains("Consumable") || usage_str.contains("Consommable") { ItemUsage::Consumable }
    else if usage_str.contains("Usable") || usage_str.contains("Utilisable") { ItemUsage::Usable }
    else if usage_str.contains("Placeable") || usage_str.contains("Plaçable") { ItemUsage::Placeable }
    else if usage_str.contains("Wearable") || usage_str.contains("Equipable") { ItemUsage::Wearable }
    else { ItemUsage::None };

    let inventory_size = embed.fields.iter().find(|f| f.name.contains("Inventaire") || f.name.contains("Inventory"))
        .and_then(|f| f.value.parse::<u64>().ok()).unwrap_or(0);
    
    let into_wiki = into_wiki;
    
    let image = embed.thumbnail.as_ref().map(|t| t.url.clone());
    
    let secret_informations = embed.fields.iter().find(|f| f.name.contains("Secret"))
        .map(|f| f.value.clone());

    let effects_raw = embed.fields.iter().find(|f| f.name.contains("Effet") || f.name.contains("Effect"))
        .map(|f| f.value.clone()).unwrap_or_default();

    // Même chemin que l'activité : nom et doublons revérifiés au moment d'approuver (deux
    // modérateurs, un double clic ou deux propositions du même nom ne créent qu'un objet).
    let fields = ItemFields {
        usage,
        description,
        secret: secret_informations,
        image,
        inventory_size,
        effects_raw,
        // Objet proposé par un joueur : la valeur reste à l'admin (`/adminshop value`).
        value: 0,
    };
    let _created = create_item(&ctx, server.universe_id, &name, fields, into_wiki, component_interaction.locale.as_str()).await?;

    let mut new_embed = CreateEmbed::from(embed.clone());
    new_embed = new_embed.color(Color::from_rgb(0, 255, 0));
    
    component_interaction.channel_id.edit_message(&ctx, component_interaction.message.id, 
        serenity::all::EditMessage::new().embed(new_embed).components(vec![])
    ).await?;

    component_interaction.create_response(&ctx, serenity::all::CreateInteractionResponse::Acknowledge).await?;

    Ok("create_item__approved")
}

pub async fn reject_item(ctx: SerenityContext, component_interaction: ComponentInteraction, _into_wiki: bool) -> Result<&'static str, Error> {
    let guild_id = component_interaction.guild_id.ok_or("item__guild_only")?;
    let server = get_server_by_id(guild_id.get()).await?.ok_or("item__server_not_found")?;
    
    let is_moderator = if let Some(member) = &component_interaction.member {
        member.permissions.map_or(false, |p| p.administrator()) || 
        server.moderator_role_id.map_or(false, |r| member.roles.contains(&r.id.into()))
    } else {
        false
    };

    if !is_moderator {
        return Err("item__no_permission".into());
    }

    let embed = component_interaction.message.embeds.first().ok_or("item__no_embed")?;
    let mut new_embed = CreateEmbed::from(embed.clone());
    new_embed = new_embed.color(Color::from_rgb(255, 0, 0));
    
    component_interaction.channel_id.edit_message(&ctx, component_interaction.message.id, 
        serenity::all::EditMessage::new().embed(new_embed).components(vec![])
    ).await?;

    component_interaction.create_response(&ctx, serenity::all::CreateInteractionResponse::Acknowledge).await?;

    Ok("create_item__rejected")
}