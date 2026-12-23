//! `/steal` (« vol ») : vol d'un joueur présent ou d'un contenant du
//! lieu (`docs/activity/THEFT_SPEC.md`).
//!
//! - `/steal start type:<Joueur | Contenant>` : réponse éphémère avec un menu des joueurs présents
//!   ou un carrousel des contenants non protégés ; le choix lance le vol et la réponse devient le
//!   **panneau du voleur** (attente, puis carrousel du butin : −, +, Tout, Valider, Abandonner) ;
//!   une alerte anonyme est postée dans le salon du lieu avec **Arrêter** et **Fermer les yeux** ;
//! - `/steal show` réaffiche le panneau (un jeton d'interaction expire au bout de 15 min) ;
//! - le butin se choisit et se prend avec les boutons du panneau (carrousel) ; `/steal abort` ;
//! - boutons ([`handle_component`], identifiants dans [`components`]) : **Arrêter** par le voleur
//!   = abandon, par un autre = arrêt (réponse éphémère avec le nom du voleur, pour lui seul, D3) ;
//!   **Fermer les yeux** = consentement de la victime, sans effet pour les autres ;
//!
//! Réponses éphémères. La logique est dans [`service`], partagée avec l'activité.

pub mod components;
pub mod logic;
pub mod notify;
pub mod service;

use std::collections::HashMap;
use std::sync::Mutex;

use fluent::FluentArgs;
use mongodb::bson::oid::ObjectId;
use once_cell::sync::Lazy;
use poise::serenity_prelude as serenity;
use poise::CreateReply;
use serenity::all::{
    ButtonStyle, Color, ComponentInteraction, ComponentInteractionDataKind, CreateActionRow, CreateButton, CreateEmbed, CreateInteractionResponse, CreateInteractionResponseMessage,
    CreateSelectMenu, CreateSelectMenuKind, CreateSelectMenuOption,
};

use crate::database::server::get_server_by_id;
use crate::database::thefts::{Theft, TheftStatus};
use crate::discord::poise_structs::{Context, Error};
use crate::theft::components::{BoxAction, Click, ConsentEffect, LootAction, StopEffect, TargetKind};
use crate::theft::logic::Outcome;
use crate::utility::carousel::{create_carousel_components, create_carousel_embed, CarouselConfig, CarouselPage};
use crate::translation::get_by_locale;
use service::now_secs;

const GREEN: Color = Color::from_rgb(0, 200, 83);
const ORANGE: Color = Color::from_rgb(255, 152, 0);
const RED: Color = Color::from_rgb(255, 0, 0);
const GREY: Color = Color::from_rgb(120, 120, 120);
/// Options d'un menu déroulant Discord, au plus.
const MAX_MENU_OPTIONS: usize = 25;

#[poise::command(slash_command, subcommands("start", "abort", "show"), subcommand_required, guild_only, rename = "steal")]
pub async fn steal(_ctx: Context<'_>) -> Result<(), Error> {
    Ok(())
}

// ---------------------------------------------------------------------------
// Sélection du voleur (boutons du panneau)
// ---------------------------------------------------------------------------

/// Lignes choisies avec les boutons du panneau, par vol et par voleur. En mémoire : après un redémarrage, la
/// sélection est à refaire (le vol, lui, est en base).
static CART: Lazy<Mutex<HashMap<(ObjectId, u64), Vec<(ObjectId, u64)>>>> = Lazy::new(Default::default);
const MAX_CARTS: usize = 10_000;

fn cart(theft_id: ObjectId, user_id: u64) -> Vec<(ObjectId, u64)> {
    CART.lock().unwrap_or_else(|p| p.into_inner()).get(&(theft_id, user_id)).cloned().unwrap_or_default()
}

fn set_cart(theft_id: ObjectId, user_id: u64, lines: Vec<(ObjectId, u64)>) {
    let mut map = CART.lock().unwrap_or_else(|p| p.into_inner());
    if map.len() >= MAX_CARTS {
        map.clear();
    }
    if lines.is_empty() {
        map.remove(&(theft_id, user_id));
    } else {
        map.insert((theft_id, user_id), lines);
    }
}

// ---------------------------------------------------------------------------
// Outils communs
// ---------------------------------------------------------------------------

async fn universe_of(ctx: &Context<'_>) -> Result<ObjectId, Error> {
    let guild_id = ctx.guild_id().ok_or("theft__server_not_found")?;
    Ok(get_server_by_id(guild_id.get()).await?.ok_or("theft__server_not_found")?.universe_id)
}

fn locale_of(ctx: &Context<'_>) -> String {
    ctx.locale().unwrap_or("fr").to_string()
}

fn target_args(target: &str) -> FluentArgs<'static> {
    notify::alert_args(target)
}

/// Lignes `- quantité × nom`.
async fn lines_text(universe_id: ObjectId, lines: &[(ObjectId, u64)], locale: &str) -> String {
    let as_trade: Vec<_> = lines.iter().map(|(item_id, amount)| crate::database::trades::TradeLine { item_id: *item_id, amount: *amount }).collect();
    match crate::trade::service::describe(universe_id, &as_trade).await {
        Ok(views) if !views.is_empty() => views.iter().map(|v| format!("- {} × {}", v.amount, v.name)).collect::<Vec<_>>().join("\n"),
        Ok(_) => get_by_locale(locale, "theft__recap", Some("empty"), None),
        Err(_) => "?".into(),
    }
}

/// Embed simple : titre et message de `key`, plus un texte facultatif. Synchrone : les
/// `FluentArgs` (non `Sync`) ne traversent pas d'`await`.
fn simple_embed(locale: &str, key: &str, args: Option<&FluentArgs<'_>>, extra: Option<String>, color: Color) -> CreateEmbed {
    let mut description = get_by_locale(locale, key, Some("message"), args);
    if let Some(extra) = extra {
        description = format!("{description}\n\n{extra}");
    }
    CreateEmbed::new().title(get_by_locale(locale, key, Some("title"), args)).description(description).color(color)
}

async fn send_embed(ctx: &Context<'_>, embed: CreateEmbed) -> Result<(), Error> {
    ctx.send(CreateReply::default().embed(embed).ephemeral(true)).await?;
    Ok(())
}

/// Contenants non protégés du lieu du joueur.
async fn container_choices(universe_id: ObjectId, user_id: u64) -> Result<Vec<(ObjectId, String)>, Error> {
    Ok(service::targets(universe_id, user_id).await?.containers.into_iter().filter(|(_, _, p)| !p).map(|(id, name, _)| (id, name)).collect())
}

// ---------------------------------------------------------------------------
// /steal
// ---------------------------------------------------------------------------

/// Menu des joueurs présents au lieu (hors soi) : `theft:who`, valeur = identifiant Discord.
async fn who_menu(universe_id: ObjectId, me: u64, locale: &str) -> Result<(CreateEmbed, Vec<CreateActionRow>), Error> {
    let players = service::targets(universe_id, me).await?.players;
    if players.is_empty() {
        return Err("theft__nobody_here".into());
    }
    let mut description = get_by_locale(locale, "theft__choose", Some("player_message"), None);
    if players.len() > MAX_MENU_OPTIONS {
        description.push_str(&format!("\n({} / {})", MAX_MENU_OPTIONS, players.len()));
    }
    let options = players
        .iter()
        .take(MAX_MENU_OPTIONS)
        .map(|(id, name)| CreateSelectMenuOption::new(name.chars().take(100).collect::<String>(), id.to_string()))
        .collect();
    let menu = CreateSelectMenu::new(components::WHO_ID, CreateSelectMenuKind::String { options })
        .placeholder(get_by_locale(locale, "theft__choose", Some("player_placeholder"), None));
    let embed = CreateEmbed::new().title(get_by_locale(locale, "theft__choose", Some("player_title"), None)).description(description).color(ORANGE);
    Ok((embed, vec![CreateActionRow::SelectMenu(menu)]))
}

/// Pied de page « n / total ».
fn page_footer(locale: &str, page: usize, total: usize) -> String {
    let mut args = FluentArgs::new();
    args.set("current", page + 1);
    args.set("total", total);
    get_by_locale(locale, "theft__choose", Some("footer"), Some(&args))
}

/// Carrousel des contenants non protégés du lieu (comme celui de l'inventaire) : une page par
/// contenant, Précédent / Suivant / Actualiser, **Choisir**.
async fn box_page(universe_id: ObjectId, me: u64, page: usize, locale: &str) -> Result<(CreateEmbed, Vec<CreateActionRow>), Error> {
    let boxes = container_choices(universe_id, me).await?;
    if boxes.is_empty() {
        return Err("theft__no_container".into());
    }
    let page = components::clamp_page(page, boxes.len());
    let (tool_id, name) = &boxes[page];
    let embed = create_carousel_embed(CarouselPage {
        title: get_by_locale(locale, "theft__choose", Some("container_title"), None),
        description: format!("**{name}**\n\n{}", get_by_locale(locale, "theft__choose", Some("container_message"), None)),
        fields: vec![],
        footer: page_footer(locale, page, boxes.len()),
        color: ORANGE,
    });
    let mut rows = create_carousel_components(
        CarouselConfig { prefix: components::BOX_PREFIX.to_string(), current_page: page, total_pages: boxes.len(), metadata: vec![universe_id.to_hex()] },
        locale,
    );
    rows.push(CreateActionRow::Buttons(vec![CreateButton::new(components::pick_box_id(*tool_id, page))
        .label(get_by_locale(locale, "theft__choose", Some("pick"), None))
        .style(ButtonStyle::Success)]));
    Ok((embed, rows))
}

/// Tente de voler un joueur présent ou un contenant du lieu.
#[poise::command(slash_command, guild_only, rename = "steal_start")]
pub async fn start(ctx: Context<'_>, #[rename = "type"] kind: TargetKind) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let me = ctx.author().id.get();
    let locale = locale_of(&ctx);
    let (embed, components) = match kind {
        TargetKind::Player => who_menu(universe_id, me, &locale).await?,
        TargetKind::Container => box_page(universe_id, me, 0, &locale).await?,
    };
    ctx.send(CreateReply::default().embed(embed).components(components).ephemeral(true)).await?;
    Ok(())
}

/// Panneau du voleur (éphémère) : pendant le délai, la cible, l'échéance et **Abandonner** ; une
/// fois ouvert, le carrousel du butin (une page par objet volable) avec −, +, Tout, **Valider** et
/// **Abandonner**.
async fn panel(theft: &Theft, me: u64, page: usize, locale: &str) -> (CreateEmbed, Vec<CreateActionRow>) {
    let id = theft._id;
    let target = service::target_name(theft).await;
    let now = now_secs();
    let label = |attr: &str| get_by_locale(locale, "theft__panel", Some(attr), None);
    let refresh = CreateButton::new(components::loot_id(LootAction::Page, id, page))
        .label(get_by_locale(locale, "carousel__refresh_button", None, None))
        .style(ButtonStyle::Secondary);
    let abort = CreateButton::new(components::loot_id(LootAction::Abort, id, page)).label(label("abort")).style(ButtonStyle::Danger);
    let intro = get_by_locale(locale, "theft__recap", Some("message"), Some(&target_args(&target)));
    let title = get_by_locale(locale, "theft__recap", Some("title"), None);

    if logic::phase(theft, now) != Some(TheftStatus::Open) {
        let waiting = {
            let mut times = FluentArgs::new();
            times.set("opens", format!("<t:{}:R>", theft.opens_at));
            get_by_locale(locale, "theft__panel", Some("waiting"), Some(&times))
        };
        let embed = CreateEmbed::new().title(title).description(format!("{intro}\n\n{waiting}")).color(ORANGE);
        return (embed, vec![CreateActionRow::Buttons(vec![refresh, abort])]);
    }

    let loot = match service::loot(theft.universe_id, me, id, now).await {
        Ok(l) => l,
        Err(e) => {
            let embed = simple_embed(locale, &e.to_string(), None, None, RED);
            return (embed, vec![CreateActionRow::Buttons(vec![refresh, abort])]);
        }
    };
    if loot.is_empty() {
        let embed = CreateEmbed::new().title(title).description(format!("{intro}\n\n{}", label("empty_loot"))).color(ORANGE);
        return (embed, vec![CreateActionRow::Buttons(vec![refresh, abort])]);
    }
    let lines = cart(id, me);
    let page = components::clamp_page(page, loot.len());
    let (item_id, available) = loot[page];
    let item = crate::database::items::get_item_by_id(theft.universe_id, item_id).await.ok().flatten();
    let name = item.as_ref().map(|i| i.item_name.clone()).unwrap_or_else(|| "?".into());
    let chosen = lines.iter().find(|(i, _)| *i == item_id).map(|(_, a)| *a).unwrap_or(0);
    let selection = lines_text(theft.universe_id, &lines, locale).await;
    let mut embed = create_carousel_embed(CarouselPage {
        title,
        description: format!("{intro}\n\n### {name}\n{}", label("open")),
        fields: vec![(label("available"), available.to_string(), true), (label("chosen"), chosen.to_string(), true), (label("selection"), selection, false)],
        footer: page_footer(locale, page, loot.len()),
        color: GREEN,
    });
    if let Some(url) = item.and_then(|i| i.image).filter(|u| u.starts_with("http")) {
        embed = embed.thumbnail(url);
    }
    let mut rows = create_carousel_components(
        CarouselConfig { prefix: components::LOOT_PREFIX.to_string(), current_page: page, total_pages: loot.len(), metadata: vec![id.to_hex()] },
        locale,
    );
    rows.push(CreateActionRow::Buttons(vec![
        CreateButton::new(components::loot_id(LootAction::Minus, id, page)).label("−").style(ButtonStyle::Secondary).disabled(chosen == 0),
        CreateButton::new(components::loot_id(LootAction::Plus, id, page)).label("+").style(ButtonStyle::Secondary).disabled(chosen >= available),
        CreateButton::new(components::loot_id(LootAction::All, id, page)).label(label("all")).style(ButtonStyle::Secondary).disabled(chosen >= available),
    ]));
    rows.push(CreateActionRow::Buttons(vec![
        CreateButton::new(components::loot_id(LootAction::Take, id, page)).label(label("take")).style(ButtonStyle::Success).disabled(lines.is_empty()),
        abort,
    ]));
    (embed, rows)
}





/// Abandonne son vol.
#[poise::command(slash_command, guild_only, rename = "steal_abort")]
pub async fn abort(ctx: Context<'_>) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let me = ctx.author().id.get();
    let theft = service::active(universe_id, me, now_secs()).await?;
    service::abort(universe_id, me, theft._id, now_secs()).await?;
    set_cart(theft._id, me, vec![]);
    let target = service::target_name(&theft).await;
    let embed = simple_embed(&locale_of(&ctx), "theft__aborted", Some(&target_args(&target)), None, ORANGE);
    send_embed(&ctx, embed).await
}

/// Affiche son vol en cours, ou les vols en cours dans son lieu (sans les voleurs).
#[poise::command(slash_command, guild_only, rename = "steal_show")]
pub async fn show(ctx: Context<'_>) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let me = ctx.author().id.get();
    let state = service::state(universe_id, me, now_secs()).await?;
    if let Some(theft) = &state.mine {
        let (embed, components) = panel(theft, me, 0, &locale_of(&ctx)).await;
        ctx.send(CreateReply::default().embed(embed).components(components).ephemeral(true)).await?;
        return Ok(());
    }
    if state.alerts.is_empty() {
        return Err("theft__not_found".into());
    }
    let mut lines = Vec::new();
    for t in &state.alerts {
        lines.push(format!("- {}", notify::alert_content(&locale_of(&ctx), &service::target_name(t).await)));
    }
    let embed = simple_embed(&locale_of(&ctx), "theft__alerts", None, Some(lines.join("\n")), ORANGE);
    send_embed(&ctx, embed).await
}

/// Univers d'un clic : celui du serveur, ou (message privé de la victime) celui du vol.
async fn click_universe(click: &ComponentInteraction, id: ObjectId) -> Result<ObjectId, Error> {
    match click.guild_id {
        Some(g) => Ok(get_server_by_id(g.get()).await?.ok_or("theft__server_not_found")?.universe_id),
        None => Ok(crate::database::thefts::get_any(id).await?.ok_or("theft__not_found")?.universe_id),
    }
}

/// Univers du serveur d'un clic (menus de `/steal start`, toujours dans un serveur).
async fn guild_universe(click: &ComponentInteraction) -> Result<ObjectId, Error> {
    let guild = click.guild_id.ok_or("theft__server_not_found")?;
    Ok(get_server_by_id(guild.get()).await?.ok_or("theft__server_not_found")?.universe_id)
}

/// Réponse à un clic.
enum Reply {
    /// Nouveau message éphémère, pour celui qui a cliqué seulement.
    Ephemeral(CreateEmbed),
    /// Le message cliqué (éphémère du voleur) est remplacé.
    Update(CreateEmbed, Vec<CreateActionRow>),
}

/// Embed d'erreur : titre et message de la clé `theft__…` ; autre erreur : message générique.
fn error_embed(locale: &str, error: &str) -> CreateEmbed {
    if error.starts_with("theft__") || error == "ban__active" {
        simple_embed(locale, error, None, None, RED)
    } else {
        tracing::warn!(error, "theft: clic refusé");
        simple_embed(locale, "theft__error", None, None, RED)
    }
}

/// Composants du vol (`theft:…`), traités par `discord::handler` : valables après un redémarrage
/// et dans les messages privés. Les erreurs sont répondues ici (embed éphémère).
pub async fn handle_component(ctx: &serenity::Context, click: &ComponentInteraction) -> Result<(), Error> {
    let locale = click.locale.clone();
    let reply = match components::parse(&click.data.custom_id) {
        Some(parsed) => run_click(click, parsed, &locale).await.unwrap_or_else(|e| Reply::Ephemeral(error_embed(&locale, &e.to_string()))),
        None => Reply::Ephemeral(error_embed(&locale, "theft__not_found")),
    };
    let response = match reply {
        Reply::Ephemeral(embed) => CreateInteractionResponse::Message(CreateInteractionResponseMessage::new().embed(embed).ephemeral(true)),
        Reply::Update(embed, rows) => CreateInteractionResponse::UpdateMessage(CreateInteractionResponseMessage::new().embed(embed).components(rows)),
    };
    click.create_response(&ctx.http, response).await?;
    Ok(())
}

async fn run_click(click: &ComponentInteraction, parsed: Click, locale: &str) -> Result<Reply, Error> {
    let me = click.user.id.get();
    let now = now_secs();
    // En message privé, le gestionnaire ne sait pas de quel univers il s'agit (audit n°8, F18).
    let universe = match &parsed {
        Click::Stop { theft, .. } | Click::Consent(theft) | Click::Loot { theft, .. } => click_universe(click, *theft).await?,
        _ => guild_universe(click).await?,
    };
    if crate::characters::ban::active(universe, me).is_some() {
        return Err("ban__active".into());
    }
    match parsed {
        // Arrêter (ou ancien S'opposer) : le voleur abandonne ; un autre l'arrête et, seul, apprend
        // son nom (D3). Le voleur arrêté est prévenu en privé (`notify::tell_thief`).
        Click::Stop { theft: id, .. } => {
            let universe_id = click_universe(click, id).await?;
            let theft = crate::database::thefts::get(universe_id, id).await?.ok_or("theft__not_found")?;
            match components::stop_effect(theft.thief_id, me) {
                StopEffect::Abort => {
                    service::abort(universe_id, me, id, now).await?;
                    set_cart(id, me, vec![]);
                    let target = service::target_name(&theft).await;
                    Ok(Reply::Ephemeral(simple_embed(locale, "theft__aborted", Some(&target_args(&target)), None, ORANGE)))
                }
                StopEffect::Oppose => {
                    let thief = service::oppose(universe_id, me, id, now).await?;
                    let mut args = FluentArgs::new();
                    args.set("thief", thief);
                    Ok(Reply::Ephemeral(simple_embed(locale, "theft__stopped", Some(&args), None, GREEN)))
                }
            }
        }
        // Fermer les yeux : consentement de la victime ; pour tout autre, rien (jamais une erreur).
        Click::Consent(id) => {
            let universe_id = click_universe(click, id).await?;
            let theft = crate::database::thefts::get(universe_id, id).await?.ok_or("theft__not_found")?;
            match components::consent_effect(&theft.target, me) {
                ConsentEffect::Consent => {
                    service::ignore(universe_id, me, id, now).await?;
                    Ok(Reply::Ephemeral(simple_embed(locale, "theft__consented", None, None, ORANGE)))
                }
                ConsentEffect::NotForYou => Ok(Reply::Ephemeral(simple_embed(locale, "theft__not_for_you", None, None, GREY))),
            }
        }
        Click::Who => {
            let value = match &click.data.kind {
                ComponentInteractionDataKind::StringSelect { values } => values.first().cloned().unwrap_or_default(),
                _ => String::new(),
            };
            let target = components::target_of(TargetKind::Player, &value).ok_or("theft__target_not_found")?;
            start_from_click(click, target, locale).await
        }
        Click::Box { action: BoxAction::Page, page } => {
            let universe_id = guild_universe(click).await?;
            let (embed, rows) = box_page(universe_id, me, page, locale).await?;
            Ok(Reply::Update(embed, rows))
        }
        Click::Box { action: BoxAction::Pick(tool_id), .. } => start_from_click(click, crate::database::thefts::TheftTarget::Container { tool_id }, locale).await,
        Click::Loot { action, theft: id, page } => loot_click(click, action, id, page, locale).await,
    }
}

/// Le choix d'une cible lance le vol ; la réponse éphémère devient le panneau du voleur.
async fn start_from_click(click: &ComponentInteraction, target: crate::database::thefts::TheftTarget, locale: &str) -> Result<Reply, Error> {
    let universe_id = guild_universe(click).await?;
    let me = click.user.id.get();
    let theft = service::start(universe_id, me, target, now_secs()).await?;
    let (embed, rows) = panel(&theft, me, 0, locale).await;
    Ok(Reply::Update(embed, rows))
}

/// Boutons du panneau du voleur (lui seul).
async fn loot_click(click: &ComponentInteraction, action: LootAction, id: ObjectId, page: usize, locale: &str) -> Result<Reply, Error> {
    let universe_id = click_universe(click, id).await?;
    let me = click.user.id.get();
    let now = now_secs();
    let Some(theft) = crate::database::thefts::get(universe_id, id).await? else {
        // Vol terminé : le panneau le dit et perd ses boutons.
        let key = match service::last_of(universe_id, me, now) {
            Some((Outcome::Failed, _)) => "theft__failed",
            _ => "theft__not_found",
        };
        return Ok(Reply::Update(simple_embed(locale, key, None, None, ORANGE), vec![]));
    };
    components::check_panel_user(theft.thief_id, me)?;
    match action {
        LootAction::Page => {}
        LootAction::Minus | LootAction::Plus | LootAction::All => {
            let loot = service::loot(universe_id, me, id, now).await?;
            if !loot.is_empty() {
                let (item, available) = loot[components::clamp_page(page, loot.len())];
                let lines = components::adjust(&cart(id, me), item, available, action)?;
                set_cart(id, me, lines);
            }
        }
        LootAction::Take => {
            let lines = cart(id, me);
            match service::take(universe_id, me, id, lines.clone(), now).await {
                Ok(()) => {
                    set_cart(id, me, vec![]);
                    let target = service::target_name(&theft).await;
                    let taken = lines_text(universe_id, &lines, locale).await;
                    return Ok(Reply::Update(simple_embed(locale, "theft__done", Some(&target_args(&target)), Some(taken), GREEN), vec![]));
                }
                Err(e) if e.to_string() == "theft__items_missing" || e.to_string() == "theft__not_enough" => {
                    // Le contenu a changé : la sélection est à refaire.
                    set_cart(id, me, vec![]);
                    return Err(e);
                }
                Err(e) => return Err(e),
            }
        }
        LootAction::Abort => {
            service::abort(universe_id, me, id, now).await?;
            set_cart(id, me, vec![]);
            let target = service::target_name(&theft).await;
            return Ok(Reply::Update(simple_embed(locale, "theft__aborted", Some(&target_args(&target)), None, ORANGE), vec![]));
        }
    }
    let (embed, rows) = panel(&theft, me, page, locale).await;
    Ok(Reply::Update(embed, rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_selection_is_kept_per_theft_and_thief() {
        let (t, x) = (ObjectId::new(), ObjectId::new());
        set_cart(t, 1, vec![(x, 2)]);
        assert_eq!(cart(t, 1), vec![(x, 2)]);
        assert!(cart(t, 2).is_empty());
        set_cart(t, 1, vec![]);
        assert!(cart(t, 1).is_empty());
    }

    /// Texte du fichier de traduction d'une langue.
    fn ftl(locale: &str) -> String {
        std::fs::read_to_string(format!("translations/{locale}.ftl")).unwrap()
    }

    /// Message Fluent `key` (lignes jusqu'au message suivant).
    fn entry(ftl: &str, key: &str) -> String {
        let mut lines = ftl.lines().skip_while(|l| !l.starts_with(&format!("{key} =")));
        let first = lines.next().unwrap_or_default().to_string();
        std::iter::once(first).chain(lines.take_while(|l| l.starts_with(' ') || l.is_empty()).map(str::to_string)).collect::<Vec<_>>().join("\n")
    }

    /// Chaque clé `theft__*` du code, chaque réglage du vol et chaque nom de (sous-)commande existe
    /// dans les deux langues.
    #[test]
    fn every_theft_key_is_translated() {
        let re = regex::Regex::new(r#""(theft__[a-z_]+|activity__universe_settings_bad_theft[a-z_]*)""#).unwrap();
        let mut keys = std::collections::BTreeSet::new();
        for path in [
            "src/theft/mod.rs",
            "src/theft/logic.rs",
            "src/theft/service.rs",
            "src/theft/notify.rs",
            "src/theft/components.rs",
            "src/activity/theft_api.rs",
            "src/activity/universe_settings.rs",
            "src/occupation.rs",
            "src/trade/logic.rs",
            "src/item/protect_subcommand.rs",
        ] {
            let src = std::fs::read_to_string(path).unwrap();
            keys.extend(re.captures_iter(&src).map(|c| c[1].to_string()));
        }
        assert!(keys.len() > 30, "{keys:?}");
        let commands = ["steal", "steal_start", "steal_abort", "steal_show", "item_protect"];
        for locale in ["fr", "en-US"] {
            let text = ftl(locale);
            for k in keys.iter().map(String::as_str).chain(commands) {
                assert!(text.lines().any(|l| l.starts_with(&format!("{k} ="))), "{k} missing for {locale}");
            }
        }
    }

    /// D3 : ce que voient les témoins (alerte du salon, bouton) ne peut pas nommer le voleur : le
    /// texte ne reçoit que la cible, et les traductions n'utilisent aucune autre variable.
    #[test]
    fn the_channel_alert_never_names_the_thief() {
        let args = notify::alert_args("Bob");
        assert_eq!(args.iter().map(|(k, _)| k.to_string()).collect::<Vec<_>>(), vec!["target"]);
        for locale in ["fr", "en-US"] {
            let text = ftl(locale);
            for key in ["theft__alert", "theft__button", "theft__alerts"] {
                let e = entry(&text, key);
                assert!(!e.is_empty(), "{key} {locale}");
                let vars: Vec<&str> = e.match_indices("{ $").map(|(i, _)| e[i + 3..].split(' ').next().unwrap()).collect();
                assert!(vars.iter().all(|v| *v == "target"), "{key} {locale}: {vars:?}");
            }
            // L'opposant, lui, apprend le nom.
            assert!(entry(&text, "theft__stopped").contains("{ $thief }"), "{locale}");
            // Message privé de la victime : le lieu et l'heure, jamais le voleur.
            let e = entry(&text, "theft__victim");
            let vars: Vec<&str> = e.match_indices("{ $").map(|(i, _)| e[i + 3..].split(' ').next().unwrap()).collect();
            assert!(!vars.is_empty() && vars.iter().all(|v| *v == "place" || *v == "until"), "theft__victim {locale}: {vars:?}");
        }
        // Réglage « mentionner la victime » : seule la victime est mentionnée, jamais le voleur.
        assert_eq!(notify::alert_target("Bob", Some(42), true).0, "<@42>");
        assert_eq!(notify::alert_target("Bob", Some(42), false).0, "Bob");
        assert_eq!(notify::alert_target("Coffre", None, true).0, "Coffre", "a container has nobody to ping");
        let content = notify::alert_content("fr", "Bob");
        assert!(!content.contains("Voleur") && !content.contains("<@"), "{content}");
    }
}
