use crate::database::characters::{get_character_by_user_id};
use crate::database::inventory::{Inventory, HolderType};
use crate::database::universe::get_universe_by_server_id;
use crate::database::items::{get_item_by_id};
use crate::discord::poise_structs::{Context, Error};
use crate::utility::carousel::{CarouselConfig, CarouselPage, create_carousel_embed, create_carousel_components};
use crate::translation::get_by_locale;
use mongodb::bson::oid::ObjectId;
use serenity::all::{CreateInteractionResponse, CreateInteractionResponseMessage, CreateSelectMenu, CreateSelectMenuKind, CreateSelectMenuOption, CreateActionRow, ComponentInteraction};
use crate::item::ItemUsage;
use std::str::FromStr;

#[poise::command(slash_command, guild_only, rename = "consume")]
pub async fn consume(
    ctx: Context<'_>,
    #[description_localized("fr", "Salon visé par un effet « salon » sans nom (un salon du lieu)")]
    #[description = "Channel for a « salon » effect without a name (a channel of the place)"]
    #[channel_types("Text", "News", "Forum")]
    salon: Option<serenity::all::GuildChannel>,
) -> Result<(), Error> {
    let guild_id = ctx.guild_id().unwrap();
    let user_id = ctx.author().id;

    let universe = match get_universe_by_server_id(guild_id.get()).await {
        Ok(Some(u)) => u,
        _ => return Err("consume__universe_not_found".into()),
    };

    let character = match get_character_by_user_id(universe.universe_id, user_id.get()).await {
        Ok(Some(c)) => c,
        _ => return Err("consume__character_not_found".into()),
    };

    // Voyage, craft ou fouille en cours n'empêchent plus de consommer : la vitesse d'un groupe en
    // route est recalculée aussitôt (`travel::logic::refresh_moving_group`).
    let (embed, components) = create_consume_carousel_page(
        0,
        universe.universe_id,
        character._id,
        salon.map(|c| c.id.get()),
        ctx.locale().unwrap_or("en-US")
    ).await?;

    ctx.send(poise::CreateReply::default()
        .embed(embed)
        .components(components)
        .ephemeral(true)
    ).await?;

    Ok(())
}

pub async fn create_consume_carousel_page(
    page_idx: usize,
    universe_id: ObjectId,
    character_id: ObjectId,
    salon: Option<u64>,
    locale: &str,
) -> Result<(serenity::all::CreateEmbed, Vec<CreateActionRow>), Error> {
    let inventory = Inventory::get_by_holder(universe_id, character_id, HolderType::Character).await?;
    
    let mut consumable_items = Vec::new();
    for inv in inventory {
        if let Ok(Some(item)) = get_item_by_id(inv.item_id).await {
            if matches!(item.item_usage, ItemUsage::Consumable) && inv.quantity > 0 {
                consumable_items.push((item, inv.quantity));
            }
        }
    }

    if consumable_items.is_empty() {
        let embed = serenity::all::CreateEmbed::new()
            .title(get_by_locale(locale, "consume__title", None, None))
            .description(get_by_locale(locale, "consume__empty_inventory", None, None));
        return Ok((embed, vec![]));
    }

    let items_per_page = 5;
    let total_pages = (consumable_items.len() as f64 / items_per_page as f64).ceil() as usize;
    let start_idx = page_idx * items_per_page;
    let end_idx = (start_idx + items_per_page).min(consumable_items.len());
    let page_items = &consumable_items[start_idx..end_idx];

    let mut description = String::new();
    let mut options = Vec::new();

    for (item, qty) in page_items {
        description.push_str(&format!("**{}** (x{}) - ID: `{}`\n", item.item_name, qty, item._id));
        options.push(CreateSelectMenuOption::new(
            format!("{} (x{})", item.item_name, qty),
            item._id.to_hex()
        ));
    }

    let page = CarouselPage {
        title: get_by_locale(locale, "consume__title", None, None),
        description,
        fields: vec![],
        footer: format!("Page {}/{}", page_idx + 1, total_pages),
        color: serenity::all::Colour::BLUE,
    };

    let embed = create_carousel_embed(page);
    let mut components = create_carousel_components(CarouselConfig {
        prefix: "item_consume".to_string(),
        current_page: page_idx,
        total_pages,
        metadata: vec![character_id.to_hex(), universe_id.to_hex(), salon.unwrap_or(0).to_string()],
    }, locale);

    let metadata_str = format!("{}:{}:{}", character_id.to_hex(), universe_id.to_hex(), salon.unwrap_or(0));
    let select_id = format!("{}:select:{}:{}", "item_consume", metadata_str, page_idx);
    let select_menu = CreateSelectMenu::new(select_id, CreateSelectMenuKind::String { options })
        .placeholder(get_by_locale(locale, "consume__select_placeholder", None, None));
    
    components.push(CreateActionRow::SelectMenu(select_menu));

    Ok((embed, components))
}

pub async fn handle_consume_interaction(
    ctx: serenity::all::Context,
    interaction: ComponentInteraction,
    action: &str,
    char_id_hex: &str,
    univ_id_hex: &str,
    salon: Option<u64>,
    page: usize,
) -> Result<(), Error> {
    let char_id = ObjectId::from_str(char_id_hex)?;
    let univ_id = ObjectId::from_str(univ_id_hex)?;
    let locale = interaction.locale.as_str();

    match action {
        "prev" | "next" | "refresh" => {
            let (embed, components) = create_consume_carousel_page(page, univ_id, char_id, salon, locale).await?;
            interaction.create_response(&ctx.http, CreateInteractionResponse::UpdateMessage(
                CreateInteractionResponseMessage::new()
                    .embed(embed)
                    .components(components)
            )).await?;
        }
        "select" => {
            if let serenity::all::ComponentInteractionDataKind::StringSelect { values } = &interaction.data.kind {
                if let Some(item_id_hex) = values.first() {
                    let item_id = ObjectId::from_str(item_id_hex)?;
                    
                    // Consume logic
                    let result = apply_consumption(univ_id, char_id, item_id, interaction.channel_id.get(), salon).await;
                    
                    let embed = match result {
                        Ok(item_name) => {
                            let mut args = fluent::FluentArgs::new();
                            args.set("item_name", item_name);
                            serenity::all::CreateEmbed::new()
                                .title(get_by_locale(locale, "consume__title", None, None))
                                .description(get_by_locale(locale, "consume__success", None, Some(&args)))
                                .color(serenity::all::Color::from_rgb(0, 255, 0))
                        },
                        Err(e) => {
                            let mut args = fluent::FluentArgs::new();
                            // Clé Fluent (`trade__busy`…) traduite ; tout autre texte reste tel quel.
                            args.set("error", get_by_locale(locale, &e.to_string(), None, None));
                            serenity::all::CreateEmbed::new()
                                .title(get_by_locale(locale, "consume__title", None, None))
                                .description(get_by_locale(locale, "consume__error", None, Some(&args)))
                                .color(serenity::all::Color::from_rgb(255, 0, 0))
                        }
                    };

                    interaction.create_response(&ctx.http, CreateInteractionResponse::UpdateMessage(
                        CreateInteractionResponseMessage::new()
                            .embed(embed)
                            .components(vec![])
                    )).await?;
                }
            }
        }
        _ => {}
    }

    Ok(())
}

/// Consomme l'objet comme depuis l'activité (`item::service::consume_item`), avec le salon de la
/// commande pour les effets `local` et le salon choisi pour les effets `salon`.
async fn apply_consumption(univ_id: ObjectId, char_id: ObjectId, item_id: ObjectId, channel_id: u64, salon: Option<u64>) -> Result<String, Error> {
    let character = crate::database::characters::get_character_by_id(char_id).await?.ok_or("consume__character_not_found")?;
    let spot = crate::item::spot::UseSpot { command_channel: Some(channel_id), salon };
    crate::item::service::consume_item(univ_id, character.user_id, item_id, spot).await
}
