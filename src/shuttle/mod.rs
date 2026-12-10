//! Navettes (`docs/activity/SHUTTLE_SPEC.md`).
//!
//! - `/shuttle lines|board|alight` (joueurs) et `/adminshuttle create|edit|delete|list`
//!   (administrateurs) : ce module ;
//! - règles pures : [`logic`] (validation, plus court chemin, horaire, position, visibilité) ;
//! - [`service`] : partagé avec l'activité (`activity::shuttle_api`) ;
//! - [`runner`] : minuteur des arrêts et départs, reprise au démarrage du bot.

pub mod logic;
pub mod runner;
pub mod service;

use fluent::FluentArgs;
use mongodb::bson::oid::ObjectId;
use poise::serenity_prelude as serenity;
use poise::CreateReply;
use serenity::all::{Colour, CreateEmbed};

use crate::database::shuttles::{self, LineMode, ShuttleKind};
use crate::database::server::get_server_by_id;
use crate::discord::poise_structs::{Context, Error};
use crate::translation::get_by_locale;
use crate::utility::reply::reply_with_args_and_ephemeral;
use service::LineInput;

const SHUTTLE_COLOR: Colour = Colour::from_rgb(0x2f, 0x8f, 0x9d);

async fn universe_of(ctx: &Context<'_>) -> Result<ObjectId, Error> {
    let guild_id = ctx.guild_id().ok_or("shuttle__universe_not_found")?;
    Ok(get_server_by_id(guild_id.get()).await?.ok_or("shuttle__universe_not_found")?.universe_id)
}

fn locale_of(ctx: &Context<'_>) -> String {
    ctx.locale().unwrap_or("fr").to_string()
}

/// `<t:…:R>` : instant relatif affiché par Discord dans la langue du lecteur.
fn relative(t: i64) -> String {
    format!("<t:{t}:R>")
}

fn money(amount: u64, currency: Option<&str>) -> String {
    match currency {
        Some(c) => format!("{amount} {c}"),
        None => amount.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Joueurs : /shuttle
// ---------------------------------------------------------------------------

#[poise::command(slash_command, subcommands("lines", "board", "alight"), subcommand_required, guild_only, rename = "shuttle")]
pub async fn shuttle(_ctx: Context<'_>) -> Result<(), Error> {
    Ok(())
}

/// Lignes qui desservent le lieu du joueur.
async fn autocomplete_line_here(ctx: Context<'_>, partial: &str) -> Vec<serenity::AutocompleteChoice> {
    let Ok(universe_id) = universe_of(&ctx).await else { return vec![] };
    let Ok(view) = service::player_view(universe_id, ctx.author().id.get()).await else { return vec![] };
    let needle = partial.trim().to_lowercase();
    view.here
        .into_iter()
        .filter(|l| l.name.to_lowercase().contains(&needle))
        .take(25)
        .map(|l| serenity::AutocompleteChoice::new(l.name.chars().take(100).collect::<String>(), l.id))
        .collect()
}

/// Navettes du lieu : lignes, prochains départs, navettes à quai ; ou la navette où l'on est.
#[poise::command(slash_command, guild_only, rename = "shuttle_lines")]
pub async fn lines(ctx: Context<'_>) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let locale = locale_of(&ctx);
    let view = service::player_view(universe_id, ctx.author().id.get()).await?;
    let tr = |attr: &str, args: Option<&FluentArgs>| get_by_locale(&locale, "shuttle__view", Some(attr), args);
    let mut embed = CreateEmbed::new().title(tr("title", None)).color(SHUTTLE_COLOR);
    if !view.time_running {
        embed = embed.description(tr("time_stopped", None));
    }
    if let Some(ride) = &view.ride {
        let mut a = FluentArgs::new();
        a.set("line", ride.line_name.clone());
        let mut text = tr("aboard", Some(&a));
        if let Some(v) = &ride.vehicle {
            let mut b = FluentArgs::new();
            b.set("next", v.next_stop_name.clone().unwrap_or_default());
            b.set("terminus", v.terminus_name.clone());
            b.set("arrival", v.next_stop_at.map(relative).unwrap_or_default());
            match (&v.place_name, v.departs_at, v.next_stop_at) {
                (Some(place), Some(d), _) => {
                    b.set("place", place.clone());
                    b.set("when", relative(d));
                    text.push_str(&format!("\n{}", tr("aboard_stop", Some(&b))));
                }
                (_, _, Some(_)) => {
                    text.push_str(&format!("\n{}", tr("aboard_road", Some(&b))));
                }
                _ => {}
            }
        }
        embed = embed.field(tr("ride", None), text, false);
    }
    if view.place_id.is_some() && view.here.is_empty() && view.ride.is_none() {
        embed = embed.description(tr("none_here", None));
    }
    if view.place_id.is_none() && view.ride.is_none() {
        embed = embed.description(tr("not_at_place", None));
    }
    for line in view.here.iter().take(20) {
        let mut lines_text = vec![line.stops.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(" → ")];
        let mut a = FluentArgs::new();
        a.set("fare", money(line.fare, view.currency.as_deref()));
        a.set("capacity", line.capacity);
        lines_text.push(tr("fare", Some(&a)));
        for v in &line.at_stop {
            let mut b = FluentArgs::new();
            b.set("next", v.next_stop_name.clone().unwrap_or_default());
            b.set("when", v.departs_at.map(relative).unwrap_or_default());
            b.set("free", v.capacity.saturating_sub(v.riders));
            lines_text.push(tr("at_stop", Some(&b)));
        }
        if !line.next.is_empty() {
            let next = line.next.iter().map(|d| format!("{} (→ {}, {})", d.time, d.next_stop_name, relative(d.departs_at))).collect::<Vec<_>>().join("\n");
            lines_text.push(next);
        }
        let kind = ShuttleKind::parse(line.kind).unwrap_or_default();
        embed = embed.field(format!("{} {}", kind.emoji(), line.name), lines_text.join("\n").chars().take(1024).collect::<String>(), false);
    }
    ctx.send(CreateReply::default().embed(embed).ephemeral(true)).await?;
    Ok(())
}

/// Monter (avec son groupe) dans une navette à quai au lieu où l'on est.
#[poise::command(slash_command, guild_only, rename = "shuttle_board")]
pub async fn board(ctx: Context<'_>, #[autocomplete = "autocomplete_line_here"] line: String) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let lines = shuttles::lines_of_universe(universe_id).await?;
    let chosen = service::resolve_line(&lines, &line).ok_or("shuttle__line_not_found")?;
    let done = service::board(universe_id, ctx.author().id.get(), chosen.id, None).await?;
    let mut args = FluentArgs::new();
    args.set("line", done.line.name.clone());
    args.set("next", done.next_stop.clone());
    args.set("when", relative(done.departs_at));
    args.set("total", money(done.total, done.currency.as_deref()));
    reply_with_args_and_ephemeral(ctx, Ok("shuttle__boarded"), Some(args), true).await?;
    Ok(())
}

/// Descendre (avec son groupe) à l'arrêt où se trouve la navette.
#[poise::command(slash_command, guild_only, rename = "shuttle_alight")]
pub async fn alight(ctx: Context<'_>) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let done = service::alight(universe_id, ctx.author().id.get()).await?;
    let mut args = FluentArgs::new();
    args.set("line", done.line.name.clone());
    args.set("place", done.place.clone());
    reply_with_args_and_ephemeral(ctx, Ok("shuttle__alighted"), Some(args), true).await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Administrateurs : /adminshuttle
// ---------------------------------------------------------------------------

#[poise::command(slash_command, subcommands("create", "edit", "delete", "list"), subcommand_required, required_permissions = "ADMINISTRATOR", guild_only, rename = "adminshuttle")]
pub async fn adminshuttle(_ctx: Context<'_>) -> Result<(), Error> {
    Ok(())
}

async fn autocomplete_line(ctx: Context<'_>, partial: &str) -> Vec<serenity::AutocompleteChoice> {
    let Ok(universe_id) = universe_of(&ctx).await else { return vec![] };
    let Ok(lines) = shuttles::lines_of_universe(universe_id).await else { return vec![] };
    let needle = partial.trim().to_lowercase();
    lines
        .into_iter()
        .filter(|l| l.name_key.contains(&needle))
        .take(25)
        .map(|l| serenity::AutocompleteChoice::new(l.name.chars().take(100).collect::<String>(), l.id.to_hex()))
        .collect()
}

fn to_u32(v: u64) -> u32 {
    v.min(u32::MAX as u64) as u32
}

/// Arguments de la réponse d'une ligne créée ou modifiée.
fn line_args(line: &crate::database::shuttles::ShuttleLine) -> FluentArgs<'static> {
    let mut args = FluentArgs::new();
    args.set("line", line.name.clone());
    args.set("departures", line.departures.iter().map(|m| logic::format_time(*m)).collect::<Vec<_>>().join(", "));
    args.set("count", line.stops.len());
    args
}

/// Créer une ligne de navette (arrêts séparés par des virgules, heures de départ de l'univers).
#[poise::command(slash_command, guild_only, rename = "adminshuttle_create")]
#[allow(clippy::too_many_arguments)]
pub async fn create(
    ctx: Context<'_>,
    name: String,
    stops: String,
    departures: String,
    speed: f64,
    mode: Option<LineMode>,
    kind: Option<ShuttleKind>,
    dwell: Option<u64>,
    capacity: Option<u64>,
    fare: Option<u64>,
    avoid_secret: Option<bool>,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let input = LineInput {
        name,
        kind: kind.unwrap_or_default(),
        mode: mode.unwrap_or_default(),
        stops: service::resolve_stops(universe_id, &stops).await?,
        departures: logic::parse_departures(&departures)?,
        dwell_minutes: to_u32(dwell.unwrap_or(5)),
        speed_kmh: speed,
        capacity: to_u32(capacity.unwrap_or(10)),
        fare: fare.unwrap_or(0),
        avoid_secret: avoid_secret.unwrap_or(false),
        enabled: true,
    };
    let line = service::create_line(universe_id, ctx.author().id.get(), input).await?;
    reply_with_args_and_ephemeral(ctx, Ok("shuttle__created"), Some(line_args(&line)), true).await?;
    Ok(())
}

/// Modifier une ligne (seulement les options données).
#[poise::command(slash_command, guild_only, rename = "adminshuttle_edit")]
#[allow(clippy::too_many_arguments)]
pub async fn edit(
    ctx: Context<'_>,
    #[autocomplete = "autocomplete_line"] line: String,
    name: Option<String>,
    stops: Option<String>,
    departures: Option<String>,
    speed: Option<f64>,
    mode: Option<LineMode>,
    kind: Option<ShuttleKind>,
    dwell: Option<u64>,
    capacity: Option<u64>,
    fare: Option<u64>,
    avoid_secret: Option<bool>,
    enabled: Option<bool>,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let lines = shuttles::lines_of_universe(universe_id).await?;
    let current = service::resolve_line(&lines, &line).ok_or("shuttle__line_not_found")?;
    let mut input = LineInput::of(current);
    if let Some(n) = name {
        input.name = n;
    }
    if let Some(s) = stops {
        input.stops = service::resolve_stops(universe_id, &s).await?;
    }
    if let Some(d) = departures {
        input.departures = logic::parse_departures(&d)?;
    }
    if let Some(s) = speed {
        input.speed_kmh = s;
    }
    if let Some(m) = mode {
        input.mode = m;
    }
    if let Some(k) = kind {
        input.kind = k;
    }
    if let Some(d) = dwell {
        input.dwell_minutes = to_u32(d);
    }
    if let Some(c) = capacity {
        input.capacity = to_u32(c);
    }
    if let Some(f) = fare {
        input.fare = f;
    }
    if let Some(a) = avoid_secret {
        input.avoid_secret = a;
    }
    if let Some(e) = enabled {
        input.enabled = e;
    }
    let saved = service::update_line(universe_id, ctx.author().id.get(), current.id, input).await?;
    reply_with_args_and_ephemeral(ctx, Ok("shuttle__saved"), Some(line_args(&saved)), true).await?;
    Ok(())
}

/// Supprimer une ligne (les groupes à bord descendent là où ils sont).
#[poise::command(slash_command, guild_only, rename = "adminshuttle_delete")]
pub async fn delete(ctx: Context<'_>, #[autocomplete = "autocomplete_line"] line: String) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let lines = shuttles::lines_of_universe(universe_id).await?;
    let current = service::resolve_line(&lines, &line).ok_or("shuttle__line_not_found")?;
    let (deleted, evicted) = service::delete_line(universe_id, ctx.author().id.get(), current.id).await?;
    let mut args = FluentArgs::new();
    args.set("line", deleted.name);
    args.set("count", evicted);
    reply_with_args_and_ephemeral(ctx, Ok("shuttle__deleted"), Some(args), true).await?;
    Ok(())
}

/// Lister les lignes de l'univers.
#[poise::command(slash_command, guild_only, rename = "adminshuttle_list")]
pub async fn list(ctx: Context<'_>) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let locale = locale_of(&ctx);
    let view = service::admin_view(universe_id).await?;
    let tr = |attr: &str, args: Option<&FluentArgs>| get_by_locale(&locale, "shuttle__view", Some(attr), args);
    let mut embed = CreateEmbed::new().title(tr("admin_title", None)).color(SHUTTLE_COLOR);
    if view.lines.is_empty() {
        embed = embed.description(tr("no_line", None));
    }
    for line in view.lines.iter().take(25) {
        let mut a = FluentArgs::new();
        a.set("departures", line.departure_times.join(", "));
        a.set("speed", line.speed_kmh);
        a.set("dwell", line.dwell_minutes);
        a.set("fare", money(line.fare, view.currency.as_deref()));
        a.set("capacity", line.capacity);
        a.set("riders", line.riders);
        let mut text = format!("{}\n{}", line.stops.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(" → "), tr("admin_line", Some(&a)));
        if let Some(key) = line.broken {
            text.push_str(&format!("\n⚠️ {}", get_by_locale(&locale, key, None, None)));
        }
        if line.avoid_secret {
            text.push_str(&format!("\n{}", tr("avoid_secret", None)));
        }
        if !line.enabled {
            text.push_str(&format!("\n{}", tr("disabled", None)));
        }
        let kind = ShuttleKind::parse(line.kind).unwrap_or_default();
        embed = embed.field(format!("{} {}", kind.emoji(), line.name), text.chars().take(1024).collect::<String>(), false);
    }
    ctx.send(CreateReply::default().embed(embed).ephemeral(true)).await?;
    Ok(())
}
