//! `/adminshop` : gestion des adminshops, de la monnaie et de la valeur des objets
//! (administrateurs, `docs/activity/SHOP_SPEC.md`).

use std::collections::HashMap;

use fluent::FluentArgs;
use mongodb::bson::oid::ObjectId;
use poise::serenity_prelude as serenity;
use poise::{ChoiceParameter, CreateReply};
use serenity::all::{Colour, ComponentInteraction, CreateEmbed, CreateInteractionResponse, CreateInteractionResponseMessage};

use crate::database::admin_shops::{self, AdminShop, ShopEntry};
use crate::database::items::{get_items_by_universe, Item};
use crate::database::server::get_server_by_id;
use crate::discord::poise_structs::{Context, Error};
use crate::item::ItemUsage;
use crate::shop::filters::Filters;
use crate::shop::logic::Arbitrage;
use crate::shop::service::{self, CurrencyChoice};
use crate::shop::{effect_names, filters_from, filters_line, locale_of, money, all_stats_of, universe_of, PER_PAGE};
use crate::translation::get_by_locale;
use crate::utility::carousel::{create_carousel_components, create_carousel_embed, CarouselConfig, CarouselPage};
use crate::utility::reply::reply_with_args_and_ephemeral;

/// Préfixe des boutons du carrousel `/adminshop search`.
pub const SEARCH_PREFIX: &str = "shopadm";
const ADMIN_COLOR: Colour = Colour::from_rgb(0x81, 0x61, 0x70);
const WARN_COLOR: Colour = Colour::from_rgb(0xff, 0x98, 0x00);
/// Alertes listées au plus dans une réponse.
const MAX_ALERTS_SHOWN: usize = 15;

#[poise::command(
    slash_command,
    subcommands("place", "delete", "rename", "add", "remove", "currency", "currency_rename", "value", "alerts", "search"),
    subcommand_required,
    required_permissions = "ADMINISTRATOR",
    guild_only,
    rename = "adminshop"
)]
pub async fn adminshop(_ctx: Context<'_>) -> Result<(), Error> {
    Ok(())
}

// ---------------------------------------------------------------------------
// Autocomplétion
// ---------------------------------------------------------------------------

async fn autocomplete_shop(ctx: Context<'_>, partial: &str) -> Vec<serenity::AutocompleteChoice> {
    let Ok(universe_id) = universe_of(&ctx).await else { return vec![] };
    let (Ok(shops), Ok(places)) = (admin_shops::of_universe(universe_id).await, crate::teleport::service::all_places(universe_id).await) else { return vec![] };
    let names: HashMap<u64, String> = places.into_iter().map(|p| (p.category_id, p.name)).collect();
    let needle = partial.trim().to_lowercase();
    shops
        .into_iter()
        .map(|s| (format!("{} — {}", s.name, names.get(&s.category_id).cloned().unwrap_or_default()), s.id.to_hex()))
        .filter(|(label, _)| label.to_lowercase().contains(&needle))
        .take(25)
        .map(|(label, id)| serenity::AutocompleteChoice::new(label.chars().take(100).collect::<String>(), id))
        .collect()
}

async fn autocomplete_item(ctx: Context<'_>, partial: &str) -> Vec<serenity::AutocompleteChoice> {
    let Ok(universe_id) = universe_of(&ctx).await else { return vec![] };
    let Ok(items) = get_items_by_universe(universe_id).await else { return vec![] };
    let needle = partial.trim().to_lowercase();
    let mut found: Vec<Item> = items.into_iter().filter(|i| i.item_name.to_lowercase().contains(&needle)).collect();
    found.sort_by_key(|i| i.item_name.to_lowercase());
    found
        .into_iter()
        .take(25)
        .map(|i| serenity::AutocompleteChoice::new(format!("{} ({})", i.item_name, i.value).chars().take(100).collect::<String>(), i._id.to_hex()))
        .collect()
}

async fn autocomplete_place(ctx: Context<'_>, partial: &str) -> Vec<serenity::AutocompleteChoice> {
    let Ok(universe_id) = universe_of(&ctx).await else { return vec![] };
    let Ok(places) = crate::teleport::service::all_places(universe_id).await else { return vec![] };
    crate::teleport::service::matching_places(&places, partial)
        .into_iter()
        .take(25)
        .map(|p| serenity::AutocompleteChoice::new(p.name.chars().take(100).collect::<String>(), p.category_id.to_string()))
        .collect()
}

// ---------------------------------------------------------------------------
// Résolution des saisies
// ---------------------------------------------------------------------------

async fn shop_by_input(universe_id: ObjectId, input: &str) -> Result<AdminShop, Error> {
    let shops = admin_shops::of_universe(universe_id).await?;
    Ok(service::resolve_shop(&shops, input).ok_or("shop__not_found")?.clone())
}

/// Objet désigné par son identifiant (autocomplétion) ou son nom exact.
async fn item_by_input(universe_id: ObjectId, input: &str) -> Result<Option<Item>, Error> {
    let input = input.trim();
    let items = get_items_by_universe(universe_id).await?;
    let by_id = ObjectId::parse_str(input).ok().and_then(|id| items.iter().find(|i| i._id == id));
    let lower = input.to_lowercase();
    Ok(by_id.or_else(|| items.iter().find(|i| i.item_name.to_lowercase() == lower)).cloned())
}

/// Monnaie saisie : un objet existant, sinon un nom d'objet à créer.
async fn currency_choice(universe_id: ObjectId, input: &str) -> Result<CurrencyChoice, Error> {
    Ok(match item_by_input(universe_id, input).await? {
        Some(item) => CurrencyChoice::Existing(item._id),
        None => CurrencyChoice::Named(input.trim().to_string()),
    })
}

/// Lieu saisi, ou celui du salon de la commande (sa catégorie).
async fn place_of_command(ctx: &Context<'_>, universe_id: ObjectId, input: Option<String>) -> Result<u64, Error> {
    let places = crate::teleport::service::all_places(universe_id).await?;
    if let Some(input) = input {
        return Ok(crate::teleport::service::resolve_place(&places, &input)?.category_id);
    }
    let channel = ctx.guild_channel().await.ok_or("shop__place_not_found")?;
    let candidates = [channel.parent_id.map(|p| p.get()), Some(channel.id.get())];
    candidates.into_iter().flatten().find(|id| places.iter().any(|p| p.category_id == *id)).ok_or_else(|| "shop__place_not_found".into())
}

// ---------------------------------------------------------------------------
// Alertes d'enrichissement
// ---------------------------------------------------------------------------

/// Lignes lisibles des alertes (« Pain : acheté 3 Écus à Forge, racheté 5 Écus par Taverne »).
async fn alert_lines(universe_id: ObjectId, alerts: &[Arbitrage], locale: &str) -> Result<Vec<String>, Error> {
    let items = service::items_by_id(universe_id).await?;
    let shops: HashMap<ObjectId, String> = admin_shops::of_universe(universe_id).await?.into_iter().map(|s| (s.id, s.name)).collect();
    let currency = service::currency_of(universe_id).await?;
    Ok(alerts
        .iter()
        .map(|a| {
            let mut args = FluentArgs::new();
            args.set("item", items.get(&a.item_id).map(|i| i.item_name.clone()).unwrap_or_default());
            args.set("buy_shop", shops.get(&a.buy_shop).cloned().unwrap_or_default());
            args.set("buy", money(a.buy_price, currency.as_ref()));
            args.set("sell", money(a.sell_price, currency.as_ref()));
            match a.sell_shop {
                Some(s) => {
                    args.set("sell_shop", shops.get(&s).cloned().unwrap_or_default());
                    get_by_locale(locale, "shop__alert", Some("shop"), Some(&args))
                }
                None => get_by_locale(locale, "shop__alert", Some("value"), Some(&args)),
            }
        })
        .collect())
}

async fn send_alerts(ctx: &Context<'_>, universe_id: ObjectId, alerts: &[Arbitrage]) -> Result<(), Error> {
    if alerts.is_empty() {
        return Ok(());
    }
    let locale = locale_of(ctx);
    let mut lines = alert_lines(universe_id, alerts, &locale).await?;
    let extra = lines.len().saturating_sub(MAX_ALERTS_SHOWN);
    lines.truncate(MAX_ALERTS_SHOWN);
    if extra > 0 {
        lines.push(format!("… +{extra}"));
    }
    let embed = CreateEmbed::new()
        .title(get_by_locale(&locale, "shop__alert", Some("title"), None))
        .description(format!("{}\n\n{}", get_by_locale(&locale, "shop__alert", Some("message"), None), lines.join("\n")))
        .color(WARN_COLOR);
    ctx.send(CreateReply::default().embed(embed).ephemeral(true)).await?;
    Ok(())
}

async fn warn_no_currency(ctx: &Context<'_>) -> Result<(), Error> {
    reply_with_args_and_ephemeral(*ctx, Ok("shop__no_currency_warning"), None, true).await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Sous-commandes
// ---------------------------------------------------------------------------

/// Placer un adminshop dans un lieu (celui du salon par défaut).
#[poise::command(slash_command, guild_only, rename = "adminshop_place")]
pub async fn place(
    ctx: Context<'_>,
    name: String,
    #[autocomplete = "autocomplete_place"] place: Option<String>,
    #[autocomplete = "autocomplete_item"] currency: Option<String>,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let category_id = place_of_command(&ctx, universe_id, place).await?;
    let choice = match currency {
        Some(c) => Some(currency_choice(universe_id, &c).await?),
        None => None,
    };
    let http = ctx.serenity_context().http.clone();
    let shop = service::create_shop(&http, universe_id, category_id, &name, ctx.author().id.get(), choice, &locale_of(&ctx)).await?;
    let mut args = FluentArgs::new();
    args.set("shop", shop.name);
    args.set("currency", service::currency_of(universe_id).await?.map(|c| c.item_name).unwrap_or_default());
    reply_with_args_and_ephemeral(ctx, Ok("shop__created"), Some(args), true).await?;
    Ok(())
}

/// Supprimer un adminshop.
#[poise::command(slash_command, guild_only, rename = "adminshop_delete")]
pub async fn delete(ctx: Context<'_>, #[autocomplete = "autocomplete_shop"] shop: String) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let target = shop_by_input(universe_id, &shop).await?;
    let deleted = service::delete_shop(universe_id, ctx.author().id.get(), target.id).await?;
    let mut args = FluentArgs::new();
    args.set("shop", deleted.name);
    reply_with_args_and_ephemeral(ctx, Ok("shop__deleted"), Some(args), true).await?;
    Ok(())
}

/// Renommer un adminshop.
#[poise::command(slash_command, guild_only, rename = "adminshop_rename")]
pub async fn rename(ctx: Context<'_>, #[autocomplete = "autocomplete_shop"] shop: String, name: String) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let target = shop_by_input(universe_id, &shop).await?;
    let renamed = service::rename_shop(universe_id, ctx.author().id.get(), target.id, &name).await?;
    let mut args = FluentArgs::new();
    args.set("shop", renamed.name);
    reply_with_args_and_ephemeral(ctx, Ok("shop__renamed"), Some(args), true).await?;
    Ok(())
}

/// Mettre un objet en rayon, ou modifier ses prix et son stock.
///
/// Un prix omis suit la valeur de l'objet ; un stock omis est illimité.
#[poise::command(slash_command, guild_only, rename = "adminshop_add")]
pub async fn add(
    ctx: Context<'_>,
    #[autocomplete = "autocomplete_shop"] shop: String,
    #[autocomplete = "autocomplete_item"] item: String,
    buy_price: Option<u64>,
    sell_price: Option<u64>,
    stock: Option<u64>,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let target = shop_by_input(universe_id, &shop).await?;
    let item = item_by_input(universe_id, &item).await?.ok_or("shop__item_not_found")?;
    let alerts = service::set_entry(universe_id, ctx.author().id.get(), target.id, ShopEntry { item_id: item._id, buy_price, sell_price, stock }).await?;
    let currency = service::currency_of(universe_id).await?;
    let mut args = FluentArgs::new();
    args.set("shop", target.name);
    args.set("item", item.item_name.clone());
    args.set("buy", money(buy_price.unwrap_or(item.value), currency.as_ref()));
    args.set("sell", money(sell_price.unwrap_or(item.value), currency.as_ref()));
    args.set("stock", stock.map(|s| s.to_string()).unwrap_or_else(|| "∞".into()));
    reply_with_args_and_ephemeral(ctx, Ok("shop__entry_saved"), Some(args), true).await?;
    send_alerts(&ctx, universe_id, &alerts).await
}

/// Retirer un objet du rayon.
#[poise::command(slash_command, guild_only, rename = "adminshop_remove")]
pub async fn remove(ctx: Context<'_>, #[autocomplete = "autocomplete_shop"] shop: String, #[autocomplete = "autocomplete_item"] item: String) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let target = shop_by_input(universe_id, &shop).await?;
    let item = item_by_input(universe_id, &item).await?.ok_or("shop__item_not_found")?;
    service::remove_entry(universe_id, ctx.author().id.get(), target.id, item._id).await?;
    let mut args = FluentArgs::new();
    args.set("shop", target.name);
    args.set("item", item.item_name);
    reply_with_args_and_ephemeral(ctx, Ok("shop__entry_removed"), Some(args), true).await?;
    Ok(())
}

/// Définir la monnaie de l'univers : un objet existant, ou un nom (l'objet est créé).
#[poise::command(slash_command, guild_only, rename = "adminshop_currency")]
pub async fn currency(ctx: Context<'_>, #[autocomplete = "autocomplete_item"] item: String) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let choice = currency_choice(universe_id, &item).await?;
    let http = ctx.serenity_context().http.clone();
    let set = service::set_currency(&http, universe_id, ctx.author().id.get(), choice, &locale_of(&ctx)).await?;
    let mut args = FluentArgs::new();
    args.set("currency", set.item_name);
    reply_with_args_and_ephemeral(ctx, Ok("shop__currency_set"), Some(args), true).await?;
    Ok(())
}

/// Renommer la monnaie (l'objet, ses tables de loot et ses posts wiki).
#[poise::command(slash_command, guild_only, rename = "adminshop_currency_rename")]
pub async fn currency_rename(ctx: Context<'_>, name: String) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let http = ctx.serenity_context().http.clone();
    let renamed = service::rename_currency(&http, universe_id, ctx.author().id.get(), &name).await?;
    let mut args = FluentArgs::new();
    args.set("currency", renamed.item_name);
    reply_with_args_and_ephemeral(ctx, Ok("shop__currency_set"), Some(args), true).await?;
    Ok(())
}

/// Régler la valeur d'un objet (prix par défaut dans les adminshops).
#[poise::command(slash_command, guild_only, rename = "adminshop_value")]
pub async fn value(ctx: Context<'_>, #[autocomplete = "autocomplete_item"] item: String, value: u64) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let target = item_by_input(universe_id, &item).await?.ok_or("shop__item_not_found")?;
    let (saved, no_currency) = service::set_value(universe_id, ctx.author().id.get(), target._id, value).await?;
    let mut args = FluentArgs::new();
    args.set("item", saved.item_name.clone());
    args.set("value", money(saved.value, service::currency_of(universe_id).await?.as_ref()));
    reply_with_args_and_ephemeral(ctx, Ok("shop__value_saved"), Some(args), true).await?;
    if no_currency {
        warn_no_currency(&ctx).await?;
    }
    let alerts: Vec<Arbitrage> = service::arbitrage_of_universe(universe_id).await?.into_iter().filter(|a| a.item_id == saved._id).collect();
    send_alerts(&ctx, universe_id, &alerts).await
}

/// Lister les alertes d'enrichissement de l'univers.
#[poise::command(slash_command, guild_only, rename = "adminshop_alerts")]
pub async fn alerts(ctx: Context<'_>) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let all = service::arbitrage_of_universe(universe_id).await?;
    if all.is_empty() {
        reply_with_args_and_ephemeral(ctx, Ok("shop__no_alert"), None, true).await?;
        return Ok(());
    }
    send_alerts(&ctx, universe_id, &all).await
}

// ---------------------------------------------------------------------------
// Recherche d'objets (carrousel)
// ---------------------------------------------------------------------------

/// Page du carrousel de recherche dans tous les objets de l'univers (valeur, usage, effets,
/// shops qui les vendent).
pub async fn search_page(universe_id: ObjectId, f: &Filters, page: usize, locale: &str) -> Result<(CreateEmbed, Vec<serenity::CreateActionRow>), Error> {
    let stats = all_stats_of(universe_id).await?;
    let currency = service::currency_of(universe_id).await?;
    let shops = admin_shops::of_universe(universe_id).await?;
    let query = f.query(&stats);
    let mut items: Vec<Item> = get_items_by_universe(universe_id).await?.into_iter().filter(|i| query.matches(i, i.value)).collect();
    items.sort_by_key(|i| i.item_name.to_lowercase());
    let pages = items.len().div_ceil(PER_PAGE).max(1);
    let page = page.min(pages - 1);

    let mut description = filters_line(f, &stats, locale);
    if let Some(c) = &currency {
        let mut a = FluentArgs::new();
        a.set("currency", c.item_name.clone());
        description = format!("{}\n{description}", get_by_locale(locale, "shop__search", Some("currency"), Some(&a)));
    } else {
        description = format!("{}\n{description}", get_by_locale(locale, "shop__search", Some("no_currency"), None));
    }
    if items.is_empty() {
        description.push_str(&format!("\n\n{}", get_by_locale(locale, "shop__search", Some("empty"), None)));
    }
    let fields = items
        .iter()
        .skip(page * PER_PAGE)
        .take(PER_PAGE)
        .map(|i| {
            let mut value = format!("💰 {}", money(i.value, currency.as_ref()));
            let effects = effect_names(i, &stats);
            if !effects.is_empty() {
                value.push_str(&format!("\n✨ {effects}"));
            }
            let sold_in: Vec<&str> = shops.iter().filter(|s| s.entry(i._id).is_some()).map(|s| s.name.as_str()).collect();
            if !sold_in.is_empty() {
                value.push_str(&format!("\n🏪 {}", sold_in.join(", ")));
            }
            (format!("{} · {}", i.item_name, get_by_locale(locale, i.item_usage.name(), None, None)), value, false)
        })
        .collect();
    let mut footer_args = FluentArgs::new();
    footer_args.set("page", page + 1);
    footer_args.set("pages", pages);
    footer_args.set("count", items.len());
    let embed = create_carousel_embed(CarouselPage {
        title: get_by_locale(locale, "shop__search", Some("title"), None),
        description,
        fields,
        footer: get_by_locale(locale, "shop__search", Some("footer"), Some(&footer_args)),
        color: ADMIN_COLOR,
    });
    let components = create_carousel_components(CarouselConfig { prefix: SEARCH_PREFIX.into(), current_page: page, total_pages: pages, metadata: f.to_parts() }, locale);
    Ok((embed, components))
}

/// Chercher des objets par nom, effet, usage et valeur.
#[poise::command(slash_command, guild_only, rename = "adminshop_search")]
pub async fn search(
    ctx: Context<'_>,
    name: Option<String>,
    #[autocomplete = "crate::shop::autocomplete_stat"] effect: Option<String>,
    usage: Option<ItemUsage>,
    min_value: Option<u64>,
    max_value: Option<u64>,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let stats = all_stats_of(universe_id).await?;
    let f = filters_from(&stats, name, effect, usage, min_value, max_value)?;
    let (embed, components) = search_page(universe_id, &f, 0, &locale_of(&ctx)).await?;
    ctx.send(CreateReply::default().embed(embed).components(components).ephemeral(true)).await?;
    Ok(())
}

/// Boutons du carrousel de recherche : `shopadm:<action>:<5 filtres>:<page>`. La réponse est
/// éphémère : seul l'administrateur qui a lancé la recherche voit les boutons.
pub async fn handle_search_component(ctx: &serenity::Context, interaction: &ComponentInteraction) -> Result<(), Error> {
    let parts: Vec<&str> = interaction.data.custom_id.split(':').collect();
    let [_, _, rest @ ..] = parts.as_slice() else { return Ok(()) };
    let (Some(page), Some(filter_parts)) = (rest.last().and_then(|p| p.parse::<usize>().ok()), rest.get(..rest.len().saturating_sub(1))) else { return Ok(()) };
    let guild = interaction.guild_id.ok_or("shop__universe_not_found")?;
    let universe_id = get_server_by_id(guild.get()).await?.ok_or("shop__universe_not_found")?.universe_id;
    let (embed, components) = search_page(universe_id, &Filters::from_parts(filter_parts), page, &interaction.locale).await?;
    interaction
        .create_response(ctx, CreateInteractionResponse::UpdateMessage(CreateInteractionResponseMessage::new().embed(embed).components(components)))
        .await?;
    Ok(())
}
