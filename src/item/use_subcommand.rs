use crate::database::characters::get_character_by_user_id;
use crate::database::inventory::{Inventory, HolderType};
use crate::database::tool::Tool;
use crate::database::universe::get_universe_by_server_id;
use crate::database::db_client::{before_retry, get_db_client, is_transient};
use crate::database::items::{get_item_by_name, get_item_by_id};
use crate::discord::poise_structs::{Context, Error, Data};
use crate::utility::carousel::{CarouselConfig, CarouselPage, create_carousel_embed, create_carousel_components};
use crate::translation::{get, get_by_locale};
use fluent::FluentArgs;
use mongodb::bson::oid::ObjectId;
use serenity::all::{CreateInteractionResponse};
use serenity::json::json;
use std::str::FromStr;

#[poise::command(slash_command, guild_only, rename = "item_use")]
pub async fn item_use(
    ctx: Context<'_>,
    tool_id: Option<String>,
) -> Result<(), Error> {
    let guild_id = ctx.guild_id().unwrap();
    let user_id = ctx.author().id;

    let universe = match get_universe_by_server_id(guild_id.get()).await {
        Ok(Some(u)) => u,
        _ => return Err("use__universe_not_found".into()),
    };

    let character = match get_character_by_user_id(universe.universe_id, user_id.get()).await {
        Ok(Some(c)) => c,
        _ => return Err("use__character_not_found".into()),
    };

    let tool_id = match tool_id {
        Some(id) => match ObjectId::from_str(&id) {
            Ok(oid) => Some(oid),
            Err(_) => return Err("use__invalid_tool_id".into()),
        },
        None => None,
    };

    match tool_id {
        None => {
            // List tools in the current channel
            let channel_id = ctx.channel_id();
            let (embed, components) = create_tool_selection_page(
                0,
                universe.universe_id,
                channel_id.get(),
                ctx.locale().unwrap_or("fr")
            ).await?;

            ctx.send(poise::CreateReply::default()
                .embed(embed)
                .components(components)
                .ephemeral(true)
            ).await?;
        }
        Some(id) => {
            let tool = Tool::get_by_id(universe.universe_id, id).await?.ok_or("use__tool_not_found")?;
            if tool.inventory_size == 0 {
                return Err("use__no_inventory".into());
            }
            // Contrôle à l'ouverture (refait à l'envoi de la fenêtre).
            let access = resolve_access(universe.universe_id, user_id.get(), character._id, &tool).await?;
            if access == ContainerAccess::Steal {
                ctx.send(steal_redirect(ctx.locale().unwrap_or("fr"), id)).await?;
                return Ok(());
            }

            // Open Modal
            if let poise::Context::Application(app_ctx) = ctx {
                execute_use_modal(app_ctx, universe.universe_id, tool, character._id, access).await?;
            } else {
                return Err("use__only_slash_command".into());
            }
        }
    }

    Ok(())
}

pub async fn execute_use_modal(
    ctx: poise::ApplicationContext<'_, Data, Error>,
    universe_id: ObjectId,
    tool: Tool,
    character_id: ObjectId,
    access: ContainerAccess,
) -> Result<(), Error> {
    
    // Get tool inventory content
    let tool_inventory = Inventory::get_by_holder(universe_id, tool._id.unwrap(), HolderType::Item).await?;
    let mut current_size: u64 = 0;
    let mut items_list = String::new();
    
    for inv in &tool_inventory {
        if let Ok(Some(item)) = get_item_by_id(universe_id, inv.item_id).await {
            items_list.push_str(&format!("- {} {}\n", item.item_name, inv.quantity));
            current_size += inv.quantity;
        }
    }

    let tool_header = format!("### {} ({} / {})\n", tool.name, current_size, tool.inventory_size);
    let mut tool_content = tool_header.clone();
    
    // Dépôt chez autrui : le contenu reste caché (on ne voit que la place prise).
    if access == ContainerAccess::DepositOnly {
        items_list.clear();
    }
    if items_list.is_empty() {
        tool_content.push_str(&get(poise::Context::Application(ctx), "use__empty_inventory", None, None));
    } else {
        tool_content.push_str(&items_list);
    }

    // Get character inventory content
    let character_inventory_items = Inventory::get_by_holder(universe_id, character_id, HolderType::Character).await?;
    let char_inv_label = get(poise::Context::Application(ctx), "use__modal_character_inventory_label", None, None);
    let char_header = format!("### {}\n", char_inv_label);
    let mut character_inventory = char_header.clone();
    
    for inv in &character_inventory_items {
        if let Ok(Some(item)) = get_item_by_id(universe_id, inv.item_id).await {
            character_inventory.push_str(&format!("- {} {}\n", item.item_name, inv.quantity));
        }
    }
    
    if character_inventory == char_header {
        character_inventory.push_str(&get(poise::Context::Application(ctx), "use__empty_inventory", None, None));
    }

    let title = tool.name.clone();
    let label = get(poise::Context::Application(ctx), "use__modal_label", None, None);
    let _chest_inventory_label = get(poise::Context::Application(ctx), "use__modal_chest_inventory_label", None, None);
    let _character_inventory_label = get(poise::Context::Application(ctx), "use__modal_character_inventory_label", None, None);
    let _instructions_label = get(poise::Context::Application(ctx), "use__modal_instructions_label", None, None);
    let instructions_value = get(poise::Context::Application(ctx), "use__modal_instructions_value", None, None);
    
    let custom_id = format!("{}-{}", ctx.interaction.id, "use_modal");

    let modal_json = json!({
        "type": 9,
        "data": {
            "custom_id": custom_id,
            "title": title,
            "components": [
                {
                    "type": 1,
                    "components": [
                        {
                            "type": 4,
                            "custom_id": "content",
                            "label": label,
                            "style": 2,
                            "placeholder": "> [item_name] [quantité]\n< [item_name] [quantité]",
                            "required": false
                        }
                    ]
                },
                {
                    "type": 10,
                    "content": tool_content,
                },
                {
                    "type": 10,
                    "content": character_inventory,
                },
                {
                    "type": 10,
                    "content": instructions_value,
                }
            ]
        }
    });

    ctx.serenity_context.http.create_interaction_response(ctx.interaction.id, &ctx.interaction.token, &modal_json, vec![]).await?;
    ctx.has_sent_initial_response.store(true, std::sync::atomic::Ordering::SeqCst);

    let response = serenity::collector::ModalInteractionCollector::new(ctx.serenity_context)
        .author_id(ctx.interaction.user.id)
        .filter(move |m| m.data.custom_id == custom_id)
        .timeout(std::time::Duration::from_secs(600))
        .await;

    if let Some(m) = response {
        let content = m.data.components.iter()
            .flat_map(|row| row.components.iter())
            .find_map(|component| {
                if let serenity::all::ActionRowComponent::InputText(it) = component {
                    if it.custom_id == "content" {
                        return Some(it.value.clone().unwrap_or_default());
                    }
                }
                None
            })
            .unwrap_or_default();

        m.create_response(ctx.serenity_context, CreateInteractionResponse::Acknowledge).await?;

        // Process the content
        let result = process_use_with_transaction(universe_id, ctx.interaction.user.id.get(), character_id, tool._id.unwrap_or_default(), content.clone()).await;
        
        if let Err(e) = result {
            ctx.interaction.create_followup(ctx.serenity_context, 
                serenity::all::CreateInteractionResponseFollowup::new()
                    .content(format!("Error: {}", error_text(ctx.interaction.locale.as_str(), &e.to_string())))
                    .ephemeral(true)
            ).await?;
        } else {
            ctx.interaction.create_followup(ctx.serenity_context, 
                serenity::all::CreateInteractionResponseFollowup::new()
                    .content(get(poise::Context::Application(ctx), "use__transfer_success", None, None))
                    .ephemeral(true)
            ).await?;
        }
    }

    Ok(())
}

/// Applique la saisie de la fenêtre dans une transaction, puis écrit le journal. Commun à la
/// commande et au menu : l'accès au contenant y est revérifié (le joueur a pu partir, le
/// contenant changer de propriétaire, depuis l'ouverture de la fenêtre).
pub(crate) async fn process_use_with_transaction(
    universe_id: ObjectId,
    user_id: u64,
    character_id: ObjectId,
    tool_id: ObjectId,
    content: String,
) -> Result<(), Error> {
    let mut session = get_db_client().await.start_session().await?;
    let mut attempt = 1;
    let result = loop {
        session.start_transaction().await?;
        let result = match process_use_transfer_with_session(&mut session, universe_id, user_id, character_id, tool_id, &content).await {
            Ok(done) => crate::trade::service::commit(&mut session).await.map(|_| done).map_err(Error::from),
            Err(e) => {
                let _ = session.abort_transaction().await;
                Err(e)
            }
        };
        match result {
            // Un autre a changé le contenant en même temps : on recommence avec son nouvel état.
            Err(e) if is_transient(&e) && attempt < crate::trade::service::TRANSACTION_ATTEMPTS => {
                before_retry(attempt as u32).await;
                attempt += 1;
            }
            other => break other,
        }
    };

    match result {
        Ok((tool, moves)) => {
            // Journal : ce que le personnage a pris (`in`) ou déposé (`out`) dans le contenant.
            let entry = crate::audit::Audit::new(universe_id, "item.use")
                .by_character(character_id)
                .at_place(tool.category_id)
                .target("container", tool_id.to_hex(), tool.name.clone());
            // Rien n'a bougé (saisie vide) : rien à noter.
            if moves.is_empty() {
                return Ok(());
            }
            moves
                .into_iter()
                .fold(entry, |a, (item_id, delta)| {
                    let dir = if delta > 0 { crate::audit::Dir::In } else { crate::audit::Dir::Out };
                    a.item(item_id, delta.unsigned_abs(), Some(dir))
                })
                .record();
            Ok(())
        }
        Err(e) => Err(e),
    }
}

// ---------------------------------------------------------------------------
// Qui peut utiliser un contenant (audit n°3, E1)
// ---------------------------------------------------------------------------

/// Règles d'usage direct d'un contenant. Décisions du propriétaire du bot : on les change ici,
/// et seulement ici.
#[derive(Debug, Clone, Copy)]
pub struct ContainerRules {
    /// Un contenant sans propriétaire (posé « immuable ») est commun à tous ceux qui sont sur
    /// place, sauf s'il est protégé.
    pub unowned_is_shared: bool,
    /// Le propriétaire d'un logement et les personnes qu'il autorise utilisent les contenants
    /// posés dans ce logement.
    pub residents_use_property_containers: bool,
    /// On peut déposer (sans rien prendre) dans le contenant d'autrui, protégé ou non.
    pub deposit_in_others: bool,
}

/// Décisions du 15/12/2026 : un contenant sans propriétaire ne s'ouvre que par le vol ; les
/// autorisés d'un logement n'ont pas d'accès direct ; tout joueur sur place peut déposer chez
/// autrui, seul le propriétaire retire.
pub const CONTAINER_RULES: ContainerRules = ContainerRules {
    unowned_is_shared: false,
    residents_use_property_containers: false,
    deposit_in_others: true,
};

/// Ce que le joueur peut faire du contenant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerAccess {
    /// Prendre et déposer.
    Full,
    /// Déposer seulement.
    DepositOnly,
    /// Rien directement : il faut passer par le vol (`/steal`), avec ses délais et ses refus.
    Steal,
}

/// Décision pure : `resident` dit si le joueur réside (propriétaire ou autorisé) dans le logement
/// où est posé le contenant.
pub fn container_access(rules: ContainerRules, tool: &Tool, character_id: ObjectId, resident: bool) -> ContainerAccess {
    match tool.owner_id {
        Some(owner) if owner == character_id => ContainerAccess::Full,
        None if rules.unowned_is_shared && !tool.protected => ContainerAccess::Full,
        _ if resident && rules.residents_use_property_containers => ContainerAccess::Full,
        // Contenant commun protégé : personne ne s'en sert directement.
        None => ContainerAccess::Steal,
        Some(_) if rules.deposit_in_others => ContainerAccess::DepositOnly,
        Some(_) => ContainerAccess::Steal,
    }
}

/// Vérifie que le joueur peut atteindre le contenant (univers du serveur, arrêté dans son lieu,
/// même pièce), puis décide de l'accès.
///
/// # Errors
/// `use__tool_not_found`, `use__container_not_here`.
pub async fn resolve_access(universe_id: ObjectId, user_id: u64, character_id: ObjectId, tool: &Tool) -> Result<ContainerAccess, Error> {
    if tool.universe_id != universe_id {
        return Err("use__tool_not_found".into());
    }
    if crate::trade::service::place_of(universe_id, user_id).await? != Some(tool.category_id) {
        return Err("use__container_not_here".into());
    }
    let room = crate::property::service::room_of_tool(universe_id, tool).await?;
    let here = crate::property::service::position_of(universe_id, user_id).await?;
    if crate::property::logic::check_theft_position(here, room.as_ref().map(|p| p._id)).is_err() {
        return Err("use__container_not_here".into());
    }
    let resident = room.is_some_and(|p| p.owner_id == Some(user_id) || p.authorized.contains(&user_id));
    Ok(container_access(CONTAINER_RULES, tool, character_id, resident))
}

/// Texte d'une erreur : la phrase explicative de la clé si elle en a une, sinon son titre.
fn error_text(locale: &str, key: &str) -> String {
    let message = get_by_locale(locale, key, Some("message"), None);
    if message == key { get_by_locale(locale, key, None, None) } else { message }
}

/// Réponse quand le contenant n'est pas au joueur : l'explication et un bouton qui lance le vol.
fn steal_redirect(locale: &str, tool_id: ObjectId) -> poise::CreateReply {
    poise::CreateReply::default()
        .content(get_by_locale(locale, "use__not_your_container", Some("message"), None))
        .components(vec![steal_button_row(locale, tool_id)])
        .ephemeral(true)
}

fn steal_button_row(locale: &str, tool_id: ObjectId) -> serenity::all::CreateActionRow {
    serenity::all::CreateActionRow::Buttons(vec![serenity::all::CreateButton::new(crate::theft::components::pick_box_id(tool_id, 0))
        .label(get_by_locale(locale, "use__steal_button", None, None))
        .style(serenity::all::ButtonStyle::Danger)])
}

async fn validate_transfer_with_session(
    session: &mut mongodb::ClientSession,
    universe_id: ObjectId,
    tool: &Tool,
    character_id: ObjectId,
    content: &str,
) -> Result<(std::collections::HashMap<ObjectId, u64>, std::collections::HashMap<ObjectId, u64>), Error> {
    let lines: Vec<&str> = content.lines().collect();
    
    // 1. Get current inventories with session
    let initial_tool_inv = Inventory::get_by_holder_with_session(session, universe_id, tool._id.unwrap(), HolderType::Item).await?;
    let initial_char_inv = Inventory::get_by_holder_with_session(session, universe_id, character_id, HolderType::Character).await?;

    let mut tool_items = std::collections::HashMap::new();
    for inv in initial_tool_inv {
        tool_items.insert(inv.item_id, inv.quantity);
    }

    let mut char_items = std::collections::HashMap::new();
    for inv in initial_char_inv {
        char_items.insert(inv.item_id, inv.quantity);
    }

    // 2. Parse lines
    for line in lines {
        let line = line.trim();
        if line.is_empty() { continue; }

        let Some(mode) = line.chars().next().filter(|c| matches!(c, '>' | '<')) else { continue };
        let rest = line[1..].trim();
        
        let parts: Vec<&str> = rest.rsplitn(2, ' ').collect();
        let (item_name, quantity) = if parts.len() == 2 {
            let q = parts[0].parse::<u64>().unwrap_or(1);
            (parts[1], q)
        } else {
            (rest, 1)
        };

        let item = get_item_by_name(universe_id, item_name).await?
            .ok_or_else(|| format!("Item not found: {}", item_name))?;

        if mode == '>' {
            // Take from tool, give to character
            let current_q = tool_items.get(&item._id).cloned().unwrap_or(0);
            if current_q < quantity {
                return Err(format!("Not enough {} in tool", item_name).into());
            }
            *tool_items.entry(item._id).or_insert(0) -= quantity;
            *char_items.entry(item._id).or_insert(0) += quantity;
        } else {
            // Give to tool, take from character
            let current_q = char_items.get(&item._id).cloned().unwrap_or(0);
            if current_q < quantity {
                return Err(format!("Not enough {} in character inventory", item_name).into());
            }
            *char_items.entry(item._id).or_insert(0) -= quantity;
            *tool_items.entry(item._id).or_insert(0) += quantity;
        }
    }

    // 3. Verify tool inventory size
    let new_total_size: u64 = tool_items.values().sum();
    if new_total_size > tool.inventory_size {
        return Err(format!("Inventory size exceeded: {}/{}", new_total_size, tool.inventory_size).into());
    }

    Ok((tool_items, char_items))
}

async fn process_use_transfer_with_session(
    session: &mut mongodb::ClientSession,
    universe_id: ObjectId,
    user_id: u64,
    character_id: ObjectId,
    tool_id: ObjectId,
    content: &str,
) -> Result<(Tool, Vec<(ObjectId, i64)>), Error> {
    // Contenant relu dans la transaction : univers, lieu, pièce et propriétaire revérifiés.
    let tool = Tool::claim_with_session(session, universe_id, tool_id)
        .await?
        .ok_or("use__tool_not_found")?;
    let access = resolve_access(universe_id, user_id, character_id, &tool).await?;
    match access {
        ContainerAccess::Full => {}
        ContainerAccess::DepositOnly if content.lines().any(|l| l.trim_start().starts_with('>')) => return Err("use__deposit_only".into()),
        ContainerAccess::DepositOnly => {}
        ContainerAccess::Steal => return Err("use__not_your_container".into()),
    }
    // Pendant un échange ouvert, les objets offerts ne doivent pas quitter l'inventaire.
    crate::trade::service::ensure_character_not_trading(universe_id, character_id)
        .await?;
    crate::theft::service::ensure_character_not_stealing(universe_id, character_id)
        .await?;
    let (tool_items, char_items) = validate_transfer_with_session(session, universe_id, &tool, character_id, content).await?;

    // 4. Apply changes using session
    let initial_tool_inv_map: std::collections::HashMap<_, _> = Inventory::get_by_holder_with_session(session, universe_id, tool._id.unwrap(), HolderType::Item).await?
        .into_iter().map(|i| (i.item_id, i.quantity)).collect();

    for (item_id, &new_q) in &tool_items {
        let old_q = initial_tool_inv_map.get(item_id).cloned().unwrap_or(0);
        if new_q > old_q {
            Inventory::add_item_to_inventory_with_session(session, universe_id, tool._id.unwrap(), HolderType::Item, *item_id, new_q - old_q).await?;
        } else if new_q < old_q {
            Inventory::remove_item_from_holder_with_session(session, universe_id, tool._id.unwrap(), HolderType::Item, *item_id, old_q - new_q).await?;
        }
    }

    let initial_char_inv_map: std::collections::HashMap<_, _> = Inventory::get_by_holder_with_session(session, universe_id, character_id, HolderType::Character).await?
        .into_iter().map(|i| (i.item_id, i.quantity)).collect();

    // Variation de l'inventaire du personnage, pour le journal.
    let mut moves: Vec<(ObjectId, i64)> = Vec::new();
    for (item_id, &new_q) in &char_items {
        let old_q = initial_char_inv_map.get(item_id).cloned().unwrap_or(0);
        if new_q != old_q {
            moves.push((*item_id, new_q as i64 - old_q as i64));
        }
        if new_q > old_q {
            Inventory::add_item_to_inventory_with_session(session, universe_id, character_id, HolderType::Character, *item_id, new_q - old_q).await?;
        } else if new_q < old_q {
            Inventory::remove_item_from_holder_with_session(session, universe_id, character_id, HolderType::Character, *item_id, old_q - new_q).await?;
        }
    }

    Ok((tool, moves))
}

pub async fn create_tool_selection_page(
    page_idx: usize,
    universe_id: ObjectId,
    channel_id: u64,
    locale: &str,
) -> Result<(serenity::all::CreateEmbed, Vec<serenity::all::CreateActionRow>), Error> {
    let tools = Tool::get_by_channel_id(universe_id, channel_id).await?;

    if tools.is_empty() {
        let embed = serenity::all::CreateEmbed::new()
            .title(get_by_locale(locale, "use__list_tools", None, None))
            .description(get_by_locale(locale, "use__no_tools_found", Some("message"), None));
        return Ok((embed, vec![]));
    }

    let items_per_page = 5;
    let total_pages = (tools.len() as f64 / items_per_page as f64).ceil() as usize;
    // Page demandée par un vieux bouton : la liste a pu raccourcir depuis.
    let page_idx = page_idx.min(total_pages.saturating_sub(1));
    let start_idx = page_idx * items_per_page;
    let end_idx = (start_idx + items_per_page).min(tools.len());
    let page_tools = &tools[start_idx..end_idx];

    let mut description = String::new();
    let mut options = Vec::new();

    for tool in page_tools {
        let tool_id = tool._id.unwrap();
        description.push_str(&format!("**{}** - ID: `{}`\n", tool.name, tool_id));
        options.push(serenity::all::CreateSelectMenuOption::new(
            format!("{} (ID: {})", tool.name, tool_id),
            tool_id.to_hex()
        ));
    }

    let mut footer_args = FluentArgs::new();
    footer_args.set("current", page_idx + 1);
    footer_args.set("total", total_pages);

    let carousel_page = CarouselPage {
        title: get_by_locale(locale, "use__list_tools", None, None),
        description,
        fields: vec![],
        footer: get_by_locale(locale, "use__list_tools", Some("footer"), Some(&footer_args)),
        color: serenity::all::Colour::ORANGE,
    };

    let carousel_config = CarouselConfig {
        prefix: "tool_sel".to_string(),
        current_page: page_idx,
        total_pages,
        metadata: vec![universe_id.to_hex(), channel_id.to_string()],
    };

    let embed = create_carousel_embed(carousel_page);
    let mut components = create_carousel_components(carousel_config, locale);

    let select_id = format!("{}:select:{}:{}:{}", "tool_sel", universe_id.to_hex(), channel_id, page_idx);
    let select_menu = serenity::all::CreateSelectMenu::new(select_id, serenity::all::CreateSelectMenuKind::String { options })
        .placeholder(get_by_locale(locale, "use__list_tools", Some("select_placeholder"), None));
    
    components.push(serenity::all::CreateActionRow::SelectMenu(select_menu));

    Ok((embed, components))
}

pub async fn handle_tool_selection_interaction(
    ctx: serenity::all::Context,
    component: serenity::all::ComponentInteraction,
    action: &str,
    universe_id_hex: &str,
    channel_id_str: &str,
    page: usize,
) -> Result<(), Error> {
    let universe_id = ObjectId::from_str(universe_id_hex).map_err(|_| "Invalid universe ID")?;
    let channel_id = channel_id_str.parse::<u64>().map_err(|_| "Invalid channel ID")?;
    let locale = component.locale.as_str();

    match action {
        "prev" | "next" | "refresh" => {
            // La liste ne montre que les objets de l'univers du serveur où l'on clique.
            let guild_id = component.guild_id.ok_or("item__guild_only")?;
            let universe = get_universe_by_server_id(guild_id.get()).await?.ok_or("use__universe_not_found")?;
            if universe.universe_id != universe_id {
                return Err("use__universe_not_found".into());
            }
            let (embed, components) = create_tool_selection_page(page, universe_id, channel_id, locale).await?;
            component.create_response(&ctx.http, serenity::all::CreateInteractionResponse::UpdateMessage(
                serenity::all::CreateInteractionResponseMessage::new()
                    .embed(embed)
                    .components(components)
            )).await?;
        }
        "select" => {
            if let serenity::all::ComponentInteractionDataKind::StringSelect { values } = &component.data.kind {
                if let Some(tool_id_hex) = values.first() {
                    let tool_id = ObjectId::from_str(tool_id_hex)?;

                    // Univers et personnage du serveur où l'on clique, jamais ceux du menu.
                    let guild_id = component.guild_id.ok_or("item__guild_only")?;
                    let user_id = component.user.id;
                    let universe = get_universe_by_server_id(guild_id.get()).await?
                        .ok_or("use__universe_not_found")?;
                    let character = crate::database::characters::get_character_by_user_id(universe.universe_id, user_id.get()).await?
                        .ok_or("use__character_not_found")?;

                    let tool = Tool::get_by_id(universe.universe_id, tool_id).await?.ok_or("use__tool_not_found")?;
                    if tool.inventory_size == 0 {
                        return Err("use__no_inventory".into());
                    }
                    // Contrôle à l'ouverture (refait à l'envoi de la fenêtre).
                    let access = resolve_access(universe.universe_id, user_id.get(), character._id, &tool).await?;
                    if access == ContainerAccess::Steal {
                        component.create_response(&ctx.http, serenity::all::CreateInteractionResponse::Message(
                            serenity::all::CreateInteractionResponseMessage::new()
                                .content(get_by_locale(locale, "use__not_your_container", Some("message"), None))
                                .components(vec![steal_button_row(locale, tool_id)])
                                .ephemeral(true)
                        )).await?;
                        return Ok(());
                    }

                    // On envoie le modal
                    // Attention: on doit utiliser l'interaction originale pour envoyer le modal
                    execute_use_modal_from_interaction(&ctx, component, universe.universe_id, tool, character._id, access).await?;
                }
            }
        }
        _ => {}
    }

    Ok(())
}

pub async fn execute_use_modal_from_interaction(
    ctx: &serenity::all::Context,
    interaction: serenity::all::ComponentInteraction,
    universe_id: ObjectId,
    tool: Tool,
    character_id: ObjectId,
    access: ContainerAccess,
) -> Result<(), Error> {
    let locale = interaction.locale.as_str();
    
    // Get tool inventory content
    let tool_inventory = Inventory::get_by_holder(universe_id, tool._id.unwrap(), HolderType::Item).await?;
    let mut current_size: u64 = 0;
    let mut items_list = String::new();
    
    for inv in &tool_inventory {
        if let Ok(Some(item)) = get_item_by_id(universe_id, inv.item_id).await {
            items_list.push_str(&format!("- {} {}\n", item.item_name, inv.quantity));
            current_size += inv.quantity;
        }
    }

    let tool_header = format!("### {} ({} / {})\n", tool.name, current_size, tool.inventory_size);
    let mut tool_content = tool_header.clone();
    
    // Dépôt chez autrui : le contenu reste caché (on ne voit que la place prise).
    if access == ContainerAccess::DepositOnly {
        items_list.clear();
    }
    if items_list.is_empty() {
        tool_content.push_str(&get_by_locale(locale, "use__empty_inventory", None, None));
    } else {
        tool_content.push_str(&items_list);
    }

    // Get character inventory content
    let character_inventory_items = Inventory::get_by_holder(universe_id, character_id, HolderType::Character).await?;
    let char_inv_label = get_by_locale(locale, "use__modal_character_inventory_label", None, None);
    let char_header = format!("### {}\n", char_inv_label);
    let mut character_inventory = char_header.clone();
    
    for inv in &character_inventory_items {
        if let Ok(Some(item)) = get_item_by_id(universe_id, inv.item_id).await {
            character_inventory.push_str(&format!("- {} {}\n", item.item_name, inv.quantity));
        }
    }
    
    if character_inventory == char_header {
        character_inventory.push_str(&get_by_locale(locale, "use__empty_inventory", None, None));
    }

    let title = tool.name.clone();
    let label = get_by_locale(locale, "use__modal_label", None, None);
    let instructions_value = get_by_locale(locale, "use__modal_instructions_value", None, None);
    
    let custom_id = format!("{}-{}", interaction.id, "use_modal");

    let modal_json = json!({
        "type": 9,
        "data": {
            "custom_id": custom_id,
            "title": title,
            "components": [
                {
                    "type": 1,
                    "components": [
                        {
                            "type": 4,
                            "custom_id": "content",
                            "label": label,
                            "style": 2,
                            "placeholder": "> [item_name] [quantité]\n< [item_name] [quantité]",
                            "required": false
                        }
                    ]
                },
                {
                    "type": 10,
                    "content": tool_content,
                },
                {
                    "type": 10,
                    "content": character_inventory,
                },
                {
                    "type": 10,
                    "content": instructions_value,
                }
            ]
        }
    });

    ctx.http.create_interaction_response(interaction.id, &interaction.token, &modal_json, vec![]).await?;

    let response = serenity::collector::ModalInteractionCollector::new(ctx)
        .author_id(interaction.user.id)
        .filter(move |m| m.data.custom_id == custom_id)
        .timeout(std::time::Duration::from_secs(600))
        .await;

    if let Some(m) = response {
        let content = m.data.components.iter()
            .flat_map(|row| row.components.iter())
            .find_map(|component| {
                if let serenity::all::ActionRowComponent::InputText(it) = component {
                    if it.custom_id == "content" {
                        return Some(it.value.clone().unwrap_or_default());
                    }
                }
                None
            })
            .unwrap_or_default();

        m.create_response(ctx, CreateInteractionResponse::Acknowledge).await?;

        // Même traitement que la commande : accès revérifié, journal écrit.
        let result = process_use_with_transaction(universe_id, interaction.user.id.get(), character_id, tool._id.unwrap_or_default(), content).await;
        let text = match result {
            Ok(()) => get_by_locale(locale, "use__transfer_success", None, None),
            Err(e) => format!("Error: {}", error_text(locale, &e.to_string())),
        };
        interaction.create_followup(ctx,
            serenity::all::CreateInteractionResponseFollowup::new()
                .content(text)
                .ephemeral(true)
        ).await?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::eco_test_support::{chest, has, item, move_to, player, universe};
    use crate::test_support::{block_on, random_id};

    fn tool(owner: Option<ObjectId>, protected: bool) -> Tool {
        Tool { _id: Some(ObjectId::new()), universe_id: ObjectId::new(), server_id: 1, owner_id: owner, category_id: 5, channel_id: 6, area_id: None,
            original_item: ObjectId::new(), name: "Coffre".into(), chained: None, inventory_id: Some(ObjectId::new()), inventory_size: 10, protected }
    }

    #[test]
    fn only_the_owner_takes_others_may_deposit() {
        let (me, other) = (ObjectId::new(), ObjectId::new());
        let r = CONTAINER_RULES;
        assert_eq!(container_access(r, &tool(Some(me), false), me, false), ContainerAccess::Full);
        assert_eq!(container_access(r, &tool(Some(me), true), me, false), ContainerAccess::Full, "protégé : son propriétaire s'en sert");
        assert_eq!(container_access(r, &tool(Some(other), false), me, false), ContainerAccess::DepositOnly);
        assert_eq!(container_access(r, &tool(Some(other), true), me, false), ContainerAccess::DepositOnly);
        assert_eq!(container_access(r, &tool(Some(other), false), me, true), ContainerAccess::DepositOnly, "autorisé du logement : pas d'accès direct");
        assert_eq!(container_access(r, &tool(None, false), me, false), ContainerAccess::Steal, "sans propriétaire : seulement par le vol");
        assert_eq!(container_access(r, &tool(None, true), me, true), ContainerAccess::Steal);
    }

    #[test]
    fn the_other_settings_are_honoured() {
        let (me, other) = (ObjectId::new(), ObjectId::new());
        let open = ContainerRules { unowned_is_shared: true, residents_use_property_containers: true, deposit_in_others: false };
        assert_eq!(container_access(open, &tool(None, false), me, false), ContainerAccess::Full);
        assert_eq!(container_access(open, &tool(None, true), me, false), ContainerAccess::Steal, "commun mais protégé");
        assert_eq!(container_access(open, &tool(Some(other), true), me, true), ContainerAccess::Full);
        assert_eq!(container_access(open, &tool(Some(other), false), me, false), ContainerAccess::Steal);
    }

    /// Ce que font les deux fenêtres de `/item use` à l'envoi.
    async fn submit(u: ObjectId, user: u64, ch: ObjectId, t: &Tool, text: &str) -> Result<(), String> {
        process_use_with_transaction(u, user, ch, t._id.unwrap(), text.into()).await.map_err(|e| e.to_string())
    }

    /// E1 (audit n°3) : le coffre d'autrui ne se vide ni à distance, ni depuis un autre univers,
    /// ni sur place ; on peut y déposer ; le propriétaire seul prend.
    #[test]
    #[ignore = "needs MongoDB"]
    fn containers_are_reached_only_on_the_spot_and_emptied_by_their_owner() {
        block_on(async {
            let ((a, _), (b, _)) = (universe().await, universe().await);
            let (here, far) = (random_id() >> 8, random_id() >> 8);
            let gold = item(b, "Or").await;
            let (owner_user, other_user, foreign_user) = (random_id(), random_id(), random_id());
            let owner = player(b, owner_user, here).await;
            let other = player(b, other_user, far).await;
            let foreign = player(a, foreign_user, here).await;
            let c = chest(b, here, Some(owner), true).await;
            let common = chest(b, here, None, false).await;
            let cid = c._id.unwrap();
            Inventory::add_item_to_inventory(b, cid, HolderType::Item, gold, 50).await.unwrap();
            Inventory::add_item_to_inventory(b, common._id.unwrap(), HolderType::Item, gold, 5).await.unwrap();
            Inventory::add_item_to_inventory(b, other, HolderType::Character, gold, 3).await.unwrap();

            // À distance : refusé (avant : accepté).
            assert_eq!(submit(b, other_user, other, &c, "> Or 20").await.unwrap_err(), "use__container_not_here");
            // Personnage d'un autre univers : le coffre n'existe pas pour lui.
            assert_eq!(submit(a, foreign_user, foreign, &c, "> Or 30").await.unwrap_err(), "use__tool_not_found");
            // Sur place, coffre d'autrui : prendre est refusé, déposer est accepté.
            move_to(b, other_user, here).await;
            assert_eq!(submit(b, other_user, other, &c, "> Or 20").await.unwrap_err(), "use__deposit_only");
            submit(b, other_user, other, &c, "< Or 3").await.unwrap();
            // Coffre sans propriétaire : seulement par le vol.
            assert_eq!(submit(b, other_user, other, &common, "> Or 5").await.unwrap_err(), "use__not_your_container");
            assert_eq!(submit(b, other_user, other, &common, "< Or 1").await.unwrap_err(), "use__not_your_container");
            // Le propriétaire, sur place, prend.
            submit(b, owner_user, owner, &c, "> Or 10").await.unwrap();
            // Parti ailleurs : plus rien.
            move_to(b, owner_user, far).await;
            assert_eq!(submit(b, owner_user, owner, &c, "> Or 1").await.unwrap_err(), "use__container_not_here");

            assert_eq!(has(b, cid, HolderType::Item, gold).await, 43);
            assert_eq!(has(b, owner, HolderType::Character, gold).await, 10);
            assert_eq!(has(b, other, HolderType::Character, gold).await, 0);
            assert_eq!(has(b, common._id.unwrap(), HolderType::Item, gold).await, 5);
        });
    }

    /// Audit n°5, E7 : deux dépôts simultanés ne dépassent pas la place. Une ligne sans signe ne fait rien paniquer.
    #[test]
    #[ignore = "needs MongoDB"]
    fn simultaneous_container_changes_do_not_ignore_each_other() {
        block_on(async {
            crate::database::inventory::ensure_indexes().await;
            for _ in 0..15 {
                let (u, _) = universe().await;
                let place = random_id() >> 8;
                let (gold, gem) = (item(u, "Or").await, item(u, "Gemme").await);
                let (owner_user, guest_user) = (random_id(), random_id());
                let (owner, guest) = (player(u, owner_user, place).await, player(u, guest_user, place).await);
                let c = chest(u, place, Some(owner), false).await;
                Inventory::add_item_to_inventory(u, guest, HolderType::Character, gold, 60).await.unwrap();
                submit(u, guest_user, guest, &c, "é 5").await.unwrap();
                Inventory::add_item_to_inventory(u, owner, HolderType::Character, gem, 60).await.unwrap();
                let (a, b) = tokio::join!(submit(u, owner_user, owner, &c, "< Gemme 60"), submit(u, guest_user, guest, &c, "< Or 60"));
                assert!(a.is_ok() != b.is_ok(), "only one fits: {a:?} {b:?}");
            }
        });
    }

    /// E5 (audit n°3) : deux premiers dépôts simultanés du même objet dans un contenant ne coupent
    /// plus la pile en deux lignes (index unique) ; rien n'est perdu ni créé.
    #[test]
    #[ignore = "needs MongoDB"]
    fn simultaneous_first_deposits_keep_a_single_line() {
        block_on(async {
            crate::database::inventory::ensure_indexes().await;
            for _ in 0..20 {
                let (u, _) = universe().await;
                let place = random_id() >> 8;
                let gold = item(u, "Or").await;
                let owner = player(u, random_id(), place).await;
                let c = chest(u, place, Some(owner), false).await;
                let mut players = vec![];
                for _ in 0..2 {
                    let user = random_id();
                    let ch = player(u, user, place).await;
                    Inventory::add_item_to_inventory(u, ch, HolderType::Character, gold, 3).await.unwrap();
                    players.push((user, ch));
                }
                let runs = players.into_iter().map(|(user, ch)| {
                    let c = c.clone();
                    tokio::spawn(async move { submit(u, user, ch, &c, "< Or 3").await })
                });
                futures::future::join_all(runs).await;
                let lines = Inventory::get_by_holder(u, c._id.unwrap(), HolderType::Item).await.unwrap();
                assert!(lines.iter().filter(|l| l.item_id == gold).count() <= 1, "pile coupée : {lines:?}");
                assert_eq!(crate::item::eco_test_support::total(u, gold).await, 6);
            }
        });
    }
}
