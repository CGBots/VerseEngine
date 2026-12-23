//! `/property` (« propriete ») et `/adminproperty` (« admin_propriete ») : propriétés privées
//! (`docs/activity/PROPERTY_SPEC.md`).
//!
//! Joueur : `list`, `buy`, `enter` (sans clé : avertissement « violation de propriété » et bouton
//! **Entrer par effraction**), `leave`, `allow` / `revoke` (propriétaire), `expel`, `abort`
//! (renoncer à une effraction), `offer` / `withdraw` (propriété dans l'échange en cours).
//! Admin : `mark` (salon existant), `create` (nouveau salon), `set` (prix, à vendre, temps
//! d'entrée), `reclaim` (reprise, remise en vente), `remove`.
//!
//! Boutons ([`handle_component`], identifiants dans [`notify`]) : **Arrêter** une effraction
//! (salons du lieu, message privé du propriétaire), **Entrer par effraction** (après
//! l'avertissement), **Expulser** (salon de la propriété). Réponses éphémères. La logique est
//! dans [`service`], partagée avec l'activité.

pub mod logic;
pub mod notify;
pub mod service;

use fluent::FluentArgs;
use mongodb::bson::oid::ObjectId;
use poise::serenity_prelude as serenity;
use poise::CreateReply;
use serenity::all::{ButtonStyle, Color, ComponentInteraction, CreateActionRow, CreateButton, CreateEmbed, CreateInteractionResponse, CreateInteractionResponseMessage};

use crate::database::properties::{self, Property};
use crate::discord::poise_structs::{Context, Error};
use crate::property::logic::Entry;
use crate::property::notify::Click;
use crate::shop::{locale_of, money, universe_of};
use crate::translation::get_by_locale;

const GREEN: Color = Color::from_rgb(0, 200, 83);
const ORANGE: Color = Color::from_rgb(255, 152, 0);
const RED: Color = Color::from_rgb(220, 40, 40);

#[poise::command(
    slash_command,
    subcommands("list", "buy", "enter", "leave", "allow", "revoke", "expel", "abort", "offer", "withdraw"),
    subcommand_required,
    guild_only,
    rename = "property"
)]
pub async fn property(_ctx: Context<'_>) -> Result<(), Error> {
    Ok(())
}

#[poise::command(
    slash_command,
    subcommands("admin_mark", "admin_create", "admin_set", "admin_reclaim", "admin_remove"),
    subcommand_required,
    required_permissions = "ADMINISTRATOR",
    guild_only,
    rename = "adminproperty"
)]
pub async fn adminproperty(_ctx: Context<'_>) -> Result<(), Error> {
    Ok(())
}

// ---------------------------------------------------------------------------
// Outils
// ---------------------------------------------------------------------------

fn name_args(name: &str) -> FluentArgs<'static> {
    let mut args = FluentArgs::new();
    args.set("property", name.to_string());
    args
}

fn embed(locale: &str, key: &str, args: Option<&FluentArgs<'_>>, extra: Option<String>, color: Color) -> CreateEmbed {
    let mut description = get_by_locale(locale, key, Some("message"), args);
    if let Some(extra) = extra {
        description = format!("{description}\n\n{extra}");
    }
    CreateEmbed::new().title(get_by_locale(locale, key, Some("title"), args)).description(description).color(color)
}

async fn send(ctx: &Context<'_>, e: CreateEmbed) -> Result<(), Error> {
    ctx.send(CreateReply::default().embed(e).ephemeral(true)).await?;
    Ok(())
}

async fn done(ctx: &Context<'_>, key: &str, name: &str) -> Result<(), Error> {
    let e = embed(&locale_of(ctx), key, Some(&name_args(name)), None, GREEN);
    send(ctx, e).await
}

/// Propriété désignée par l'autocomplétion (identifiant) ou par son nom, parmi `candidates`.
fn resolve<'a>(candidates: &'a [Property], input: &str) -> Option<&'a Property> {
    let input = input.trim();
    ObjectId::parse_str(input)
        .ok()
        .and_then(|id| candidates.iter().find(|p| p._id == id))
        .or_else(|| candidates.iter().find(|p| p.name.to_lowercase() == input.to_lowercase()))
}

fn choices(list: Vec<Property>, partial: &str) -> Vec<serenity::AutocompleteChoice> {
    let needle = partial.trim().to_lowercase();
    list.into_iter()
        .filter(|p| p.name.to_lowercase().contains(&needle))
        .take(25)
        .map(|p| serenity::AutocompleteChoice::new(p.name.chars().take(100).collect::<String>(), p._id.to_hex()))
        .collect()
}

async fn here(ctx: &Context<'_>) -> Result<(ObjectId, Vec<Property>), Error> {
    let universe_id = universe_of(ctx).await?;
    let state = service::state(universe_id, ctx.author().id.get()).await?;
    Ok((universe_id, state.here))
}

async fn autocomplete_here(ctx: Context<'_>, partial: &str) -> Vec<serenity::AutocompleteChoice> {
    here(&ctx).await.map(|(_, l)| choices(l, partial)).unwrap_or_default()
}

async fn autocomplete_for_sale(ctx: Context<'_>, partial: &str) -> Vec<serenity::AutocompleteChoice> {
    here(&ctx).await.map(|(_, l)| choices(l.into_iter().filter(logic::is_for_sale).collect(), partial)).unwrap_or_default()
}

async fn autocomplete_mine(ctx: Context<'_>, partial: &str) -> Vec<serenity::AutocompleteChoice> {
    let Ok(universe_id) = universe_of(&ctx).await else { return vec![] };
    properties::of_owner(universe_id, ctx.author().id.get()).await.map(|l| choices(l, partial)).unwrap_or_default()
}

async fn autocomplete_all(ctx: Context<'_>, partial: &str) -> Vec<serenity::AutocompleteChoice> {
    let Ok(universe_id) = universe_of(&ctx).await else { return vec![] };
    properties::of_universe(universe_id).await.map(|l| choices(l, partial)).unwrap_or_default()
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

async fn mine_by_input(universe_id: ObjectId, user: u64, input: &str) -> Result<Property, Error> {
    let list = properties::of_owner(universe_id, user).await?;
    Ok(resolve(&list, input).ok_or("property__not_owner")?.clone())
}

/// Ligne d'une propriété : nom, propriétaire ou prix.
async fn describe(p: &Property, currency: Option<&crate::database::items::Item>, locale: &str) -> String {
    let mut args = name_args(&p.name);
    let key = match (p.owner_id, p.price) {
        (Some(owner), _) => {
            args.set("owner", service::player_name(p.universe_id, owner).await.unwrap_or_default());
            "owned"
        }
        (None, Some(price)) => {
            args.set("price", money(price, currency));
            "for_sale"
        }
        (None, None) => "unlisted",
    };
    get_by_locale(locale, "property__line", Some(key), Some(&args))
}

// ---------------------------------------------------------------------------
// Joueur
// ---------------------------------------------------------------------------

/// Propriétés du lieu où vous êtes, et les vôtres.
#[poise::command(slash_command, guild_only, rename = "property_list")]
pub async fn list(ctx: Context<'_>) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let locale = locale_of(&ctx);
    let me = ctx.author().id.get();
    let state = service::state(universe_id, me).await?;
    let currency = crate::shop::service::currency_of(universe_id).await?;
    let mut lines = Vec::new();
    for p in &state.here {
        lines.push(describe(p, currency.as_ref(), &locale).await);
    }
    if lines.is_empty() {
        lines.push(get_by_locale(&locale, "property__line", Some("none_here"), None));
    }
    let mut mine = Vec::new();
    for p in &state.mine {
        let mut args = name_args(&p.name);
        let names: Vec<String> = futures::future::join_all(p.authorized.iter().map(|u| service::player_name(universe_id, *u))).await.into_iter().filter_map(Result::ok).collect();
        args.set("authorized", if names.is_empty() { "—".to_string() } else { names.join(", ") });
        mine.push(get_by_locale(&locale, "property__line", Some("mine"), Some(&args)));
    }
    let mut extra = lines.join("\n");
    if !mine.is_empty() {
        extra = format!("{extra}\n\n**{}**\n{}", get_by_locale(&locale, "property__line", Some("mine_title"), None), mine.join("\n"));
    }
    if let Some(pr) = &state.presence {
        if let Ok(p) = service::get(universe_id, pr.property_id).await {
            extra = format!("{extra}\n\n{}", get_by_locale(&locale, "property__line", Some("inside"), Some(&name_args(&p.name))));
        }
    }
    send(&ctx, embed(&locale, "property__list", None, Some(extra), GREEN)).await
}

/// Acheter une propriété à vendre du lieu.
#[poise::command(slash_command, guild_only, rename = "property_buy")]
pub async fn buy(ctx: Context<'_>, #[autocomplete = "autocomplete_for_sale"] property: String) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let (universe_id, list) = here(&ctx).await?;
    let p = resolve(&list, &property).ok_or("property__not_found")?;
    let bought = service::buy(universe_id, ctx.author().id.get(), p._id, None).await?;
    done(&ctx, "property__bought", &bought.name).await
}

/// Entrer dans une propriété du lieu.
#[poise::command(slash_command, guild_only, rename = "property_enter")]
pub async fn enter(ctx: Context<'_>, #[autocomplete = "autocomplete_here"] property: String) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let (universe_id, list) = here(&ctx).await?;
    let p = resolve(&list, &property).ok_or("property__not_found")?.clone();
    let locale = locale_of(&ctx);
    match service::enter(universe_id, ctx.author().id.get(), p._id).await? {
        Entry::Resident => done(&ctx, "property__entered", &p.name).await,
        Entry::Trespass => {
            // Avertissement : rien n'est fait tant que le joueur ne confirme pas.
            let button = CreateButton::new(notify::intrude_id(p._id)).label(get_by_locale(&locale, "property__button", Some("intrude"), None)).style(ButtonStyle::Danger);
            let e = embed(&locale, "property__trespass", Some(&name_args(&p.name)), None, RED);
            ctx.send(CreateReply::default().embed(e).components(vec![CreateActionRow::Buttons(vec![button])]).ephemeral(true)).await?;
            Ok(())
        }
    }
}

/// Sortir de la propriété où vous êtes.
#[poise::command(slash_command, guild_only, rename = "property_leave")]
pub async fn leave(ctx: Context<'_>) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    service::leave(universe_id, ctx.author().id.get()).await?;
    done(&ctx, "property__left", "").await
}

/// Autoriser un joueur dans une de vos propriétés.
#[poise::command(slash_command, guild_only, rename = "property_allow")]
pub async fn allow(ctx: Context<'_>, #[autocomplete = "autocomplete_mine"] property: String, player: serenity::User) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let me = ctx.author().id.get();
    let p = mine_by_input(universe_id, me, &property).await?;
    service::toggle_authorized(universe_id, me, p._id, player.id.get(), true).await?;
    done(&ctx, "property__authorized_saved", &p.name).await
}

/// Retirer l'autorisation d'un joueur.
#[poise::command(slash_command, guild_only, rename = "property_revoke")]
pub async fn revoke(ctx: Context<'_>, #[autocomplete = "autocomplete_mine"] property: String, player: serenity::User) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let me = ctx.author().id.get();
    let p = mine_by_input(universe_id, me, &property).await?;
    service::toggle_authorized(universe_id, me, p._id, player.id.get(), false).await?;
    done(&ctx, "property__authorized_saved", &p.name).await
}

/// Expulser quelqu'un de la propriété où vous êtes.
#[poise::command(slash_command, guild_only, rename = "property_expel")]
pub async fn expel(ctx: Context<'_>, player: serenity::User) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let me = ctx.author().id.get();
    // Commande tapée dans le salon de la propriété : on y est.
    let channel = ctx.channel_id().get();
    let (id, from_channel) = match properties::by_channel(universe_id, channel).await? {
        Some(p) => (p._id, true),
        None => (properties::presence_of(universe_id, me).await?.ok_or("property__not_inside")?.property_id, false),
    };
    service::expel(universe_id, me, id, player.id.get(), from_channel).await?;
    let p = service::get(universe_id, id).await?;
    done(&ctx, "property__expelled", &p.name).await
}

/// Renoncer à votre effraction en cours.
#[poise::command(slash_command, guild_only, rename = "property_abort")]
pub async fn abort(ctx: Context<'_>) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    service::abort(universe_id, ctx.author().id.get()).await?;
    done(&ctx, "property__intrusion_aborted", "").await
}

/// Propriétés de l'échange ouvert : ajoute ou retire `id`.
async fn change_offer(ctx: &Context<'_>, property: &str, add: bool) -> Result<(), Error> {
    let universe_id = universe_of(ctx).await?;
    let me = ctx.author().id.get();
    let p = mine_by_input(universe_id, me, property).await?;
    let trade = crate::trade::service::active(universe_id, me, service::now_secs()).await?;
    let side = crate::trade::logic::side_of(&trade, me)?;
    let mut ids = crate::trade::logic::side(&trade, side).properties.clone();
    if add {
        if !ids.contains(&p._id) {
            ids.push(p._id);
        }
    } else {
        ids.retain(|x| *x != p._id);
    }
    let trade = crate::trade::service::set_property_offer(universe_id, me, trade._id, ids, trade.version, service::now_secs()).await?;
    crate::trade::tell_partner(ctx, &trade, "trade__offer_updated");
    done(ctx, if add { "property__offered" } else { "property__withdrawn" }, &p.name).await
}

/// Mettre une de vos propriétés dans l'échange en cours.
#[poise::command(slash_command, guild_only, rename = "property_offer")]
pub async fn offer(ctx: Context<'_>, #[autocomplete = "autocomplete_mine"] property: String) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    change_offer(&ctx, &property, true).await
}

/// Retirer une propriété de l'échange en cours.
#[poise::command(slash_command, guild_only, rename = "property_withdraw")]
pub async fn withdraw(ctx: Context<'_>, #[autocomplete = "autocomplete_mine"] property: String) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    change_offer(&ctx, &property, false).await
}

// ---------------------------------------------------------------------------
// Administration
// ---------------------------------------------------------------------------

async fn admin_target(ctx: &Context<'_>, input: &str) -> Result<(ObjectId, Property), Error> {
    let universe_id = universe_of(ctx).await?;
    let list = properties::of_universe(universe_id).await?;
    Ok((universe_id, resolve(&list, input).ok_or("property__not_found")?.clone()))
}

/// Faire d'un salon existant d'un lieu une propriété (à vendre si un prix est donné).
#[poise::command(slash_command, guild_only, rename = "adminproperty_mark")]
pub async fn admin_mark(ctx: Context<'_>, channel: serenity::GuildChannel, price: Option<u64>, entry_secs: Option<u64>, name: Option<String>) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let http = ctx.serenity_context().http.clone();
    let p = service::mark_channel(&http, universe_id, ctx.author().id.get(), channel.id.get(), name.as_deref(), price, entry_secs.unwrap_or(0)).await?;
    done(&ctx, "property__created", &p.name).await
}

/// Créer un salon privé dans un lieu (celui du salon par défaut) et en faire une propriété.
#[poise::command(slash_command, guild_only, rename = "adminproperty_create")]
pub async fn admin_create(ctx: Context<'_>, name: String, #[autocomplete = "autocomplete_place"] place: Option<String>, price: Option<u64>, entry_secs: Option<u64>) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let places = crate::teleport::service::all_places(universe_id).await?;
    let place_id = match place {
        Some(input) => crate::teleport::service::resolve_place(&places, &input)?.category_id,
        None => {
            let channel = ctx.guild_channel().await.ok_or("property__place_not_found")?;
            [channel.parent_id.map(|p| p.get()), Some(channel.id.get())].into_iter().flatten().find(|id| places.iter().any(|p| p.category_id == *id)).ok_or("property__place_not_found")?
        }
    };
    let http = ctx.serenity_context().http.clone();
    let p = service::create_with_channel(&http, universe_id, ctx.author().id.get(), place_id, &name, price, entry_secs.unwrap_or(0)).await?;
    done(&ctx, "property__created", &p.name).await
}

/// Régler le prix, la mise en vente ou le temps d'entrée.
#[poise::command(slash_command, guild_only, rename = "adminproperty_set")]
pub async fn admin_set(ctx: Context<'_>, #[autocomplete = "autocomplete_all"] property: String, price: Option<u64>, for_sale: Option<bool>, entry_secs: Option<u64>) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let (universe_id, p) = admin_target(&ctx, &property).await?;
    let price = match (for_sale, price) {
        (Some(false), _) => Some(None),
        (_, Some(price)) => Some(Some(price)),
        (Some(true), None) => Some(Some(p.price.ok_or("property__price_required")?)),
        (None, None) => None,
    };
    let after = service::update(universe_id, ctx.author().id.get(), p._id, price, entry_secs).await?;
    done(&ctx, "property__saved", &after.name).await
}

/// L'univers reprend la propriété (et la remet en vente, à ce prix ou à son dernier prix).
#[poise::command(slash_command, guild_only, rename = "adminproperty_reclaim")]
pub async fn admin_reclaim(ctx: Context<'_>, #[autocomplete = "autocomplete_all"] property: String, price: Option<u64>) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let (universe_id, p) = admin_target(&ctx, &property).await?;
    let after = service::reclaim(universe_id, Some(ctx.author().id.get()), p._id, price, "admin").await?;
    done(&ctx, "property__reclaimed", &after.name).await
}

/// Le salon redevient un salon ordinaire du lieu.
#[poise::command(slash_command, guild_only, rename = "adminproperty_remove")]
pub async fn admin_remove(ctx: Context<'_>, #[autocomplete = "autocomplete_all"] property: String) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let (universe_id, p) = admin_target(&ctx, &property).await?;
    let gone = service::remove(universe_id, ctx.author().id.get(), p._id).await?;
    done(&ctx, "property__removed", &gone.name).await
}

// ---------------------------------------------------------------------------
// Boutons
// ---------------------------------------------------------------------------

/// Boutons `property:…` : valables après un redémarrage (tout est dans l'identifiant).
pub async fn handle_component(ctx: &serenity::Context, click: &ComponentInteraction) -> Result<(), Error> {
    let locale = click.locale.clone();
    let reply = match notify::parse_click(&click.data.custom_id) {
        Some(parsed) => run_click(click, parsed, &locale).await.unwrap_or_else(|e| embed(&locale, &e.to_string(), None, None, RED)),
        None => embed(&locale, "property__not_found", None, None, RED),
    };
    let response = CreateInteractionResponse::Message(CreateInteractionResponseMessage::new().embed(reply).ephemeral(true));
    click.create_response(&ctx.http, response).await?;
    Ok(())
}

async fn run_click(click: &ComponentInteraction, parsed: Click, locale: &str) -> Result<CreateEmbed, Error> {
    let me = click.user.id.get();
    let now = service::now_secs();
    match parsed {
        // Arrêter : l'intrus renonce ; un autre l'arrête et, seul, apprend son nom.
        Click::Stop(id) => {
            let i = properties::get_intrusion_any(id).await?.ok_or("property__intrusion_not_found")?;
            if i.intruder_id == me {
                service::abort(i.universe_id, me).await?;
                return Ok(embed(locale, "property__intrusion_aborted", None, None, ORANGE));
            }
            let intruder = service::stop(i.universe_id, me, id, now).await?;
            let mut args = FluentArgs::new();
            args.set("intruder", intruder);
            Ok(embed(locale, "property__stopped", Some(&args), None, GREEN))
        }
        Click::Intrude(id) => {
            let p = properties::get_any(id).await?.ok_or("property__not_found")?;
            let i = service::intrude(p.universe_id, me, id, now).await?;
            let mut args = name_args(&p.name);
            args.set("until", format!("<t:{}:R>", i.ends_at));
            Ok(embed(locale, "property__intrusion_started", Some(&args), None, ORANGE))
        }
        Click::Expel(id, target) => {
            let p = properties::get_any(id).await?.ok_or("property__not_found")?;
            let from_channel = click.channel_id.get() == p.channel_id;
            service::expel(p.universe_id, me, id, target, from_channel).await?;
            Ok(embed(locale, "property__expelled", Some(&name_args(&p.name)), None, GREEN))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_property_is_found_by_id_or_name() {
        let p = |name: &str| Property {
            _id: ObjectId::new(),
            universe_id: ObjectId::new(),
            place_id: 1,
            server_id: 1,
            channel_id: 2,
            name: name.into(),
            owner_id: None,
            price: None,
            authorized: vec![],
            entry_secs: 0,
            created_by: 0,
            created_at: 0,
            acquired_at: None,
        };
        let list = vec![p("Maison"), p("Manoir")];
        assert_eq!(resolve(&list, &list[1]._id.to_hex()).unwrap().name, "Manoir");
        assert_eq!(resolve(&list, " maison ").unwrap().name, "Maison");
        assert!(resolve(&list, "Tour").is_none());
    }
}
