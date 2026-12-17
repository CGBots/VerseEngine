//! Adminshops et monnaie (`docs/activity/SHOP_SPEC.md`).
//!
//! - `/shop browse`, `buy`, `sell` (joueurs, au lieu du shop) : ce module ;
//! - `/adminshop …` (administrateurs) : [`admin`] ;
//! - règles pures : [`logic`] (prix, alertes d'enrichissement), [`search`] (recherche),
//!   [`filters`] (filtres gardés dans les boutons du carrousel) ;
//! - [`service`] : partagé avec l'activité (`activity::shop_api`).

pub mod admin;
pub mod filters;
pub mod logic;
pub mod search;
pub mod service;

use std::collections::HashMap;

use fluent::FluentArgs;
use futures::TryStreamExt;
use mongodb::bson::oid::ObjectId;
use poise::serenity_prelude as serenity;
use poise::{ChoiceParameter, CreateReply};
use serenity::all::{Colour, ComponentInteraction, CreateInteractionResponse, CreateInteractionResponseMessage};

use crate::database::admin_shops::{self, AdminShop};
use crate::database::items::Item;
use crate::database::server::get_server_by_id;
use crate::database::stats::Stat;
use crate::discord::poise_structs::{Context, Error};
use crate::item::ItemUsage;
use crate::translation::get_by_locale;
use crate::utility::carousel::{create_carousel_components, create_carousel_embed, CarouselConfig, CarouselPage};
use filters::Filters;
use service::{EntryView, Side};

/// Objets par page des carrousels.
pub const PER_PAGE: usize = 6;
/// Préfixe des boutons du carrousel `/shop browse`.
pub const BROWSE_PREFIX: &str = "shop";
const SHOP_COLOR: Colour = Colour::from_rgb(0xd0, 0x63, 0x24);

#[poise::command(slash_command, subcommands("browse", "buy", "sell"), subcommand_required, guild_only, rename = "shop")]
pub async fn shop(_ctx: Context<'_>) -> Result<(), Error> {
    Ok(())
}

// ---------------------------------------------------------------------------
// Outils communs (aussi utilisés par `admin`)
// ---------------------------------------------------------------------------

pub(crate) async fn universe_of(ctx: &Context<'_>) -> Result<ObjectId, Error> {
    let guild_id = ctx.guild_id().ok_or("shop__universe_not_found")?;
    Ok(get_server_by_id(guild_id.get()).await?.ok_or("shop__universe_not_found")?.universe_id)
}

pub(crate) fn locale_of(ctx: &Context<'_>) -> String {
    ctx.locale().unwrap_or("fr").to_string()
}

/// Montant avec le nom de la monnaie (« 12 Écus »).
pub fn money(amount: u64, currency: Option<&Item>) -> String {
    match currency {
        Some(c) => format!("{amount} {}", c.item_name),
        None => amount.to_string(),
    }
}

/// Statistiques visibles des joueurs, triées par nom (rang des filtres).
pub(crate) async fn stats_of(universe_id: ObjectId) -> Result<Vec<Stat>, Error> {
    Ok(crate::database::stats::visible(all_stats_of(universe_id).await?))
}

/// Toutes les statistiques de l'univers, cachées comprises (administrateurs).
pub(crate) async fn all_stats_of(universe_id: ObjectId) -> Result<Vec<Stat>, Error> {
    let universe = crate::database::universe::get_universe_by_id(universe_id).await?.ok_or("shop__universe_not_found")?;
    Ok(filters::sorted_stats(universe.get_stats().await?.try_collect().await?))
}

/// Ligne des filtres actifs, ou vide.
pub(crate) fn filters_line(f: &Filters, stats: &[Stat], locale: &str) -> String {
    let mut parts = Vec::new();
    if let Some(n) = &f.name {
        parts.push(format!("🔎 « {n} »"));
    }
    if let Some(s) = f.stat.and_then(|i| stats.get(i)) {
        parts.push(format!("✨ {}", s.name));
    }
    if let Some(u) = &f.usage {
        parts.push(get_by_locale(locale, u.name(), None, None));
    }
    match (f.min, f.max) {
        (Some(a), Some(b)) => parts.push(format!("{a} – {b}")),
        (Some(a), None) => parts.push(format!("≥ {a}")),
        (None, Some(b)) => parts.push(format!("≤ {b}")),
        (None, None) => {}
    }
    parts.join(" · ")
}

/// Noms des statistiques sur lesquelles l'objet agit.
pub(crate) fn effect_names(item: &Item, stats: &[Stat]) -> String {
    let names: HashMap<ObjectId, &str> = stats.iter().map(|s| (s._id, s.name.as_str())).collect();
    let mut out: Vec<&str> = item.effects.iter().filter_map(|e| names.get(&e.stat_id).copied()).collect();
    out.dedup();
    out.join(", ")
}

/// Statistiques proposées par l'autocomplétion du filtre « effet ».
pub(crate) async fn autocomplete_stat(ctx: Context<'_>, partial: &str) -> Vec<serenity::AutocompleteChoice> {
    let Ok(universe_id) = universe_of(&ctx).await else { return vec![] };
    let Ok(stats) = stats_of(universe_id).await else { return vec![] };
    let needle = partial.trim().to_lowercase();
    stats
        .into_iter()
        .filter(|s| s.name.to_lowercase().contains(&needle))
        .take(25)
        .map(|s| serenity::AutocompleteChoice::new(s.name.chars().take(100).collect::<String>(), s.name.chars().take(100).collect::<String>()))
        .collect()
}

/// Filtres saisis dans une commande.
pub(crate) fn filters_from(stats: &[Stat], name: Option<String>, effect: Option<String>, usage: Option<ItemUsage>, min: Option<u64>, max: Option<u64>) -> Result<Filters, Error> {
    let stat = match effect {
        Some(e) => Some(Filters::stat_index(stats, &e).ok_or("shop__unknown_stat")?),
        None => None,
    };
    Ok(Filters { usage, min, max, stat, name: name.and_then(|n| filters::clean_name(&n)) })
}

// ---------------------------------------------------------------------------
// Shops du lieu du joueur
// ---------------------------------------------------------------------------

/// Shops du lieu où le joueur est arrêté (`shop__not_at_place` en voyage).
async fn shops_here(universe_id: ObjectId, user_id: u64) -> Result<(u64, Vec<AdminShop>), Error> {
    let place = crate::trade::service::place_of(universe_id, user_id).await?.ok_or("shop__not_at_place")?;
    Ok((place, admin_shops::of_place(universe_id, place).await?))
}

/// Choix « objet — shop » des shops du lieu, valeur `<shop>:<objet>`. `side` : prix montré.
async fn deal_choices(universe_id: ObjectId, user_id: u64, side: Side) -> Result<Vec<(String, String)>, Error> {
    let (_, shops) = shops_here(universe_id, user_id).await?;
    let items = service::items_by_id(universe_id).await?;
    let currency = service::currency_of(universe_id).await?;
    let held: HashMap<ObjectId, u64> = match crate::database::characters::get_character_by_user_id(universe_id, user_id).await? {
        Some(c) => {
            let mut m = HashMap::new();
            for line in crate::database::inventory::Inventory::get_by_character_id(universe_id, c._id).await? {
                *m.entry(line.item_id).or_insert(0) += line.quantity;
            }
            m
        }
        None => HashMap::new(),
    };
    let mut out = Vec::new();
    for shop in &shops {
        for v in service::entry_views(shop, &items) {
            let label = match side {
                Side::Buy => format!("{} — {} ({})", v.item.item_name, shop.name, money(v.buy_price, currency.as_ref())),
                Side::Sell => {
                    let n = held.get(&v.item._id).copied().unwrap_or(0);
                    if n == 0 {
                        continue;
                    }
                    format!("{} ×{} — {} ({})", v.item.item_name, n, shop.name, money(v.sell_price, currency.as_ref()))
                }
            };
            out.push((label, format!("{}:{}", shop.id.to_hex(), v.item._id.to_hex())));
        }
    }
    Ok(out)
}

fn matching_deals(choices: Vec<(String, String)>, partial: &str) -> Vec<serenity::AutocompleteChoice> {
    let needle = partial.trim().to_lowercase();
    choices
        .into_iter()
        .filter(|(label, _)| label.to_lowercase().contains(&needle))
        .take(25)
        .map(|(label, value)| serenity::AutocompleteChoice::new(label.chars().take(100).collect::<String>(), value))
        .collect()
}

async fn autocomplete_buy(ctx: Context<'_>, partial: &str) -> Vec<serenity::AutocompleteChoice> {
    let Ok(universe_id) = universe_of(&ctx).await else { return vec![] };
    deal_choices(universe_id, ctx.author().id.get(), Side::Buy).await.map(|c| matching_deals(c, partial)).unwrap_or_default()
}

async fn autocomplete_sell(ctx: Context<'_>, partial: &str) -> Vec<serenity::AutocompleteChoice> {
    let Ok(universe_id) = universe_of(&ctx).await else { return vec![] };
    deal_choices(universe_id, ctx.author().id.get(), Side::Sell).await.map(|c| matching_deals(c, partial)).unwrap_or_default()
}

async fn autocomplete_shop_here(ctx: Context<'_>, partial: &str) -> Vec<serenity::AutocompleteChoice> {
    let Ok(universe_id) = universe_of(&ctx).await else { return vec![] };
    let Ok((_, shops)) = shops_here(universe_id, ctx.author().id.get()).await else { return vec![] };
    let needle = partial.trim().to_lowercase();
    shops.into_iter().filter(|s| s.name_key.contains(&needle)).take(25).map(|s| serenity::AutocompleteChoice::new(s.name, s.id.to_hex())).collect()
}

/// Shop et objet désignés par la saisie : `<shop>:<objet>` (autocomplétion) ou un nom d'objet
/// vendu par un seul shop du lieu.
pub fn resolve_deal(shops: &[AdminShop], items: &HashMap<ObjectId, Item>, input: &str) -> Result<(ObjectId, ObjectId), &'static str> {
    let input = input.trim();
    if let Some((s, i)) = input.split_once(':') {
        if let (Ok(s), Ok(i)) = (ObjectId::parse_str(s), ObjectId::parse_str(i)) {
            if shops.iter().any(|shop| shop.id == s && shop.entry(i).is_some()) {
                return Ok((s, i));
            }
        }
    }
    let lower = input.to_lowercase();
    let mut found = shops.iter().flat_map(|s| s.entries.iter().map(move |e| (s.id, e.item_id))).filter(|(_, i)| items.get(i).is_some_and(|it| it.item_name.to_lowercase() == lower));
    match (found.next(), found.next()) {
        (Some(one), None) => Ok(one),
        (Some(_), Some(_)) => Err("shop__ambiguous_item"),
        _ => Err("shop__not_sold"),
    }
}

// ---------------------------------------------------------------------------
// Carrousel `/shop browse`
// ---------------------------------------------------------------------------

/// Page du carrousel d'un shop pour `user_id` (rayon filtré, solde, autres shops du lieu).
pub async fn browse_page(universe_id: ObjectId, user_id: u64, shop: &AdminShop, others: &[AdminShop], f: &Filters, page: usize, locale: &str) -> Result<(serenity::CreateEmbed, Vec<serenity::CreateActionRow>), Error> {
    let stats = stats_of(universe_id).await?;
    let items = service::items_by_id(universe_id).await?;
    let currency = service::currency_of(universe_id).await?;
    let query = f.query(&stats);
    let views: Vec<EntryView> = service::entry_views(shop, &items).into_iter().filter(|v| query.matches(&v.item, v.buy_price)).collect();
    let pages = views.len().div_ceil(PER_PAGE).max(1);
    let page = page.min(pages - 1);

    let balance = match (&currency, crate::database::characters::get_character_by_user_id(universe_id, user_id).await?) {
        (Some(c), Some(ch)) => service::held(universe_id, ch._id, c._id).await?,
        _ => 0,
    };
    let mut args = FluentArgs::new();
    args.set("shop", shop.name.clone());
    args.set("balance", money(balance, currency.as_ref()));
    let mut description = get_by_locale(locale, "shop__browse", Some("balance"), Some(&args));
    let active = filters_line(f, &stats, locale);
    if !active.is_empty() {
        description.push_str(&format!("\n{active}"));
    }
    if views.is_empty() {
        description.push_str(&format!("\n\n{}", get_by_locale(locale, "shop__browse", Some(if shop.entries.is_empty() { "empty" } else { "no_match" }), None)));
    }

    let fields = views
        .iter()
        .skip(page * PER_PAGE)
        .take(PER_PAGE)
        .map(|v| {
            let mut a = FluentArgs::new();
            a.set("buy", money(v.buy_price, currency.as_ref()));
            a.set("sell", money(v.sell_price, currency.as_ref()));
            a.set("stock", v.stock.map(|s| s.to_string()).unwrap_or_else(|| "∞".into()));
            let mut value = get_by_locale(locale, "shop__browse", Some("prices"), Some(&a));
            let effects = effect_names(&v.item, &stats);
            if !effects.is_empty() {
                value.push_str(&format!("\n✨ {effects}"));
            }
            (format!("{} · {}", v.item.item_name, get_by_locale(locale, v.item.item_usage.name(), None, None)), value, false)
        })
        .collect();

    let mut footer_args = FluentArgs::new();
    footer_args.set("page", page + 1);
    footer_args.set("pages", pages);
    let mut footer = get_by_locale(locale, "shop__browse", Some("footer"), Some(&footer_args));
    let other_names: Vec<&str> = others.iter().filter(|o| o.id != shop.id).map(|o| o.name.as_str()).collect();
    if !other_names.is_empty() {
        let mut o = FluentArgs::new();
        o.set("shops", other_names.join(", "));
        footer.push_str(&format!(" · {}", get_by_locale(locale, "shop__browse", Some("others"), Some(&o))));
    }

    let embed = create_carousel_embed(CarouselPage {
        title: get_by_locale(locale, "shop__browse", Some("title"), Some(&args)),
        description,
        fields,
        footer,
        color: SHOP_COLOR,
    });
    let mut metadata = vec![shop.id.to_hex()];
    metadata.extend(f.to_parts());
    let components = create_carousel_components(CarouselConfig { prefix: BROWSE_PREFIX.into(), current_page: page, total_pages: pages, metadata }, locale);
    Ok((embed, components))
}

/// Parcourir le rayon d'un shop du lieu, avec filtres.
#[poise::command(slash_command, guild_only, rename = "shop_browse")]
#[allow(clippy::too_many_arguments)]
pub async fn browse(
    ctx: Context<'_>,
    #[autocomplete = "autocomplete_shop_here"] shop: Option<String>,
    name: Option<String>,
    #[autocomplete = "autocomplete_stat"] effect: Option<String>,
    usage: Option<ItemUsage>,
    min_price: Option<u64>,
    max_price: Option<u64>,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let me = ctx.author().id.get();
    let (_, shops) = shops_here(universe_id, me).await?;
    let chosen = match shop {
        Some(s) => service::resolve_shop(&shops, &s).ok_or("shop__not_found")?,
        None => shops.first().ok_or("shop__none_here")?,
    };
    let stats = stats_of(universe_id).await?;
    let f = filters_from(&stats, name, effect, usage, min_price, max_price)?;
    let (embed, components) = browse_page(universe_id, me, chosen, &shops, &f, 0, &locale_of(&ctx)).await?;
    ctx.send(CreateReply::default().embed(embed).components(components).ephemeral(true)).await?;
    Ok(())
}

/// Boutons du carrousel : `shop:<action>:<shop>:<5 filtres>:<page>`.
pub async fn handle_browse_component(ctx: &serenity::Context, interaction: &ComponentInteraction) -> Result<(), Error> {
    let parts: Vec<&str> = interaction.data.custom_id.split(':').collect();
    let [_, _, shop_id, rest @ ..] = parts.as_slice() else { return Ok(()) };
    let (Some(page), Some(filter_parts)) = (rest.last().and_then(|p| p.parse::<usize>().ok()), rest.get(..rest.len().saturating_sub(1))) else { return Ok(()) };
    let locale = interaction.locale.clone();
    let guild = interaction.guild_id.ok_or("shop__universe_not_found")?;
    let universe_id = get_server_by_id(guild.get()).await?.ok_or("shop__universe_not_found")?.universe_id;
    let me = interaction.user.id.get();
    let (_, shops) = shops_here(universe_id, me).await?;
    let shop_id = ObjectId::parse_str(shop_id).map_err(|_| "shop__not_found")?;
    let shop = shops.iter().find(|s| s.id == shop_id).ok_or("shop__not_here")?;
    let f = Filters::from_parts(filter_parts);
    let (embed, components) = browse_page(universe_id, me, shop, &shops, &f, page, &locale).await?;
    interaction
        .create_response(ctx, CreateInteractionResponse::UpdateMessage(CreateInteractionResponseMessage::new().embed(embed).components(components)))
        .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Achat et rachat
// ---------------------------------------------------------------------------

async fn run_deal(ctx: Context<'_>, item: String, quantity: Option<u64>, side: Side) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let me = ctx.author().id.get();
    let (_, shops) = shops_here(universe_id, me).await?;
    let items = service::items_by_id(universe_id).await?;
    let (shop_id, item_id) = resolve_deal(&shops, &items, &item)?;
    let deal = service::deal(universe_id, me, shop_id, item_id, quantity.unwrap_or(1), None, side).await?;
    let shop_name = shops.iter().find(|s| s.id == shop_id).map(|s| s.name.clone()).unwrap_or_default();
    let mut args = FluentArgs::new();
    args.set("quantity", deal.quantity);
    args.set("item", deal.item.item_name.clone());
    args.set("shop", shop_name);
    args.set("total", money(deal.total, Some(&deal.currency)));
    args.set("balance", money(deal.balance, Some(&deal.currency)));
    let key = if side == Side::Buy { "shop__bought" } else { "shop__sold" };
    crate::utility::reply::reply_with_args_and_ephemeral(ctx, Ok(key), Some(args), true).await?;
    Ok(())
}

/// Acheter un objet à un shop du lieu.
#[poise::command(slash_command, guild_only, rename = "shop_buy")]
pub async fn buy(ctx: Context<'_>, #[autocomplete = "autocomplete_buy"] item: String, quantity: Option<u64>) -> Result<(), Error> {
    run_deal(ctx, item, quantity, Side::Buy).await
}

/// Revendre un objet à un shop du lieu.
#[poise::command(slash_command, guild_only, rename = "shop_sell")]
pub async fn sell(ctx: Context<'_>, #[autocomplete = "autocomplete_sell"] item: String, quantity: Option<u64>) -> Result<(), Error> {
    run_deal(ctx, item, quantity, Side::Sell).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::admin_shops::ShopEntry;

    fn item(name: &str) -> Item {
        Item {
            _id: ObjectId::new(),
            universe_id: ObjectId::new(),
            item_name: name.into(),
            item_usage: ItemUsage::None,
            effects: vec![],
            description: None,
            secret_informations: None,
            image: None,
            wiki_post_id: None,
            inventory_id: None,
            inventory_size: 0,
            value: 0,
        }
    }

    fn shop(items: &[&Item]) -> AdminShop {
        AdminShop {
            id: ObjectId::new(),
            universe_id: ObjectId::new(),
            category_id: 1,
            name: "S".into(),
            name_key: "s".into(),
            created_by: 1,
            created_at: 0,
            entries: items.iter().map(|i| ShopEntry { item_id: i._id, buy_price: None, sell_price: None, stock: None }).collect(),
        }
    }

    #[test]
    fn deals_are_resolved_by_choice_or_unique_name() {
        let (pain, epee) = (item("Pain"), item("Épée"));
        let (a, b) = (shop(&[&pain, &epee]), shop(&[&pain]));
        let items: HashMap<ObjectId, Item> = [pain.clone(), epee.clone()].into_iter().map(|i| (i._id, i)).collect();
        let shops = vec![a.clone(), b.clone()];
        assert_eq!(resolve_deal(&shops, &items, &format!("{}:{}", b.id.to_hex(), pain._id.to_hex())), Ok((b.id, pain._id)));
        assert_eq!(resolve_deal(&shops, &items, "épée"), Ok((a.id, epee._id)));
        assert_eq!(resolve_deal(&shops, &items, "pain"), Err("shop__ambiguous_item"));
        assert_eq!(resolve_deal(&shops, &items, "Bouclier"), Err("shop__not_sold"));
        // Un shop d'ailleurs ne peut pas être désigné.
        let elsewhere = shop(&[&pain]);
        assert_eq!(resolve_deal(&shops, &items, &format!("{}:{}", elsewhere.id.to_hex(), pain._id.to_hex())), Err("shop__not_sold"));
    }

    #[test]
    fn amounts_show_the_currency_name() {
        assert_eq!(money(12, Some(&item("Écus"))), "12 Écus");
        assert_eq!(money(3, None), "3");
    }
}
