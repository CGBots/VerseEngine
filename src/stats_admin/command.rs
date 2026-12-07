//! `/stat` : statistiques de l'univers (administrateurs, `docs/activity/STATS_SPEC.md`).
//! Réponses éphémères ; mêmes règles et même service que l'activité.

use fluent::FluentArgs;
use mongodb::bson::oid::ObjectId;
use poise::serenity_prelude as serenity;
use poise::CreateReply;
use serenity::all::{Colour, ComponentInteraction, CreateEmbed, CreateInteractionResponse, CreateInteractionResponseMessage};

use crate::database::server::get_server_by_id;
use crate::database::stats::Stat;
use crate::discord::poise_structs::{Context, Error};
use crate::stats_admin::logic::{self, display_value, StatKind, StatUses};
use crate::stats_admin::service::{self, DeleteOutcome, StatRow};
use crate::translation::get_by_locale;
use crate::utility::carousel::{create_carousel_components, create_carousel_embed, CarouselConfig, CarouselPage};
use crate::utility::reply::reply_with_args_and_ephemeral;

/// Préfixe des boutons du carrousel `/stat liste`.
pub const LIST_PREFIX: &str = "statadm";
/// Statistiques par page du carrousel.
const PER_PAGE: usize = 8;
const STAT_COLOR: Colour = Colour::from_rgb(0x4f, 0x7c, 0xac);
const WARN_COLOR: Colour = Colour::from_rgb(0xff, 0x98, 0x00);
/// Objets nommés au plus dans un refus de suppression.
const MAX_ITEMS_SHOWN: usize = 15;

#[poise::command(
    slash_command,
    subcommands("list", "create", "edit", "delete", "value"),
    subcommand_required,
    required_permissions = "ADMINISTRATOR",
    guild_only,
    rename = "stat"
)]
pub async fn stat(_ctx: Context<'_>) -> Result<(), Error> {
    Ok(())
}

async fn universe_of(ctx: &Context<'_>) -> Result<ObjectId, Error> {
    let guild_id = ctx.guild_id().ok_or("stat_admin__universe_not_found")?;
    Ok(get_server_by_id(guild_id.get()).await?.ok_or("stat_admin__universe_not_found")?.universe_id)
}

fn locale_of(ctx: &Context<'_>) -> String {
    ctx.locale().unwrap_or("fr").to_string()
}

async fn autocomplete_stat(ctx: Context<'_>, partial: &str) -> Vec<serenity::AutocompleteChoice> {
    let Ok(universe_id) = universe_of(&ctx).await else { return vec![] };
    let Ok(stats) = service::stats_of(universe_id).await else { return vec![] };
    let needle = partial.trim().to_lowercase();
    stats
        .into_iter()
        .filter(|s| s.name.to_lowercase().contains(&needle))
        .take(25)
        .map(|s| serenity::AutocompleteChoice::new(s.name.chars().take(100).collect::<String>(), s._id.to_hex()))
        .collect()
}

async fn stat_by_input(universe_id: ObjectId, input: &str) -> Result<Stat, Error> {
    let stats = service::stats_of(universe_id).await?;
    Ok(service::resolve(&stats, input).ok_or("stat_admin__not_found")?.clone())
}

/// Ligne descriptive : type, base, bornes.
fn summary(stat: &Stat, locale: &str) -> String {
    let kind = StatKind::of(&stat.base_value);
    let mut args = FluentArgs::new();
    args.set("kind", get_by_locale(locale, kind.label_key(), None, None));
    args.set("base", display_value(Some(&stat.base_value)));
    args.set("min", display_value(stat.min.as_ref()));
    args.set("max", display_value(stat.max.as_ref()));
    let line = get_by_locale(locale, "stat_admin__list", Some(if kind.is_numeric() { "line_bounds" } else { "line" }), Some(&args));
    if stat.hidden { format!("{line} · {}", get_by_locale(locale, "stat_admin__list", Some("hidden"), None)) } else { line }
}

/// Lignes des usages d'une statistique (vide s'il n'y en a pas).
fn uses_lines(uses: &StatUses, locale: &str) -> Vec<String> {
    let mut lines = vec![];
    if !uses.items.is_empty() {
        let mut shown: Vec<String> = uses.items.iter().take(MAX_ITEMS_SHOWN).cloned().collect();
        if uses.items.len() > MAX_ITEMS_SHOWN {
            shown.push(format!("… +{}", uses.items.len() - MAX_ITEMS_SHOWN));
        }
        let mut a = FluentArgs::new();
        a.set("items", shown.join(", "));
        lines.push(get_by_locale(locale, "stat_admin__uses", Some("items"), Some(&a)));
    }
    let m = &uses.modifiers;
    if m.total() > 0 {
        let mut a = FluentArgs::new();
        a.set("characters", m.characters);
        a.set("places", m.places);
        a.set("areas", m.areas);
        a.set("roads", m.roads);
        a.set("stats", m.stats);
        lines.push(get_by_locale(locale, "stat_admin__uses", Some("modifiers"), Some(&a)));
    }
    if uses.character_values > 0 {
        let mut a = FluentArgs::new();
        a.set("count", uses.character_values);
        lines.push(get_by_locale(locale, "stat_admin__uses", Some("character_values"), Some(&a)));
    }
    lines
}

// ---------------------------------------------------------------------------
// Liste (carrousel)
// ---------------------------------------------------------------------------

pub async fn list_page(universe_id: ObjectId, page: usize, locale: &str) -> Result<(CreateEmbed, Vec<serenity::CreateActionRow>), Error> {
    let rows: Vec<StatRow> = service::list(universe_id).await?;
    let pages = rows.len().div_ceil(PER_PAGE).max(1);
    let page = page.min(pages - 1);
    let fields = rows
        .iter()
        .skip(page * PER_PAGE)
        .take(PER_PAGE)
        .map(|r| {
            let mut value = summary(&r.stat, locale);
            if let Some(f) = &r.stat.formula {
                let mut a = FluentArgs::new();
                a.set("formula", f.clone());
                value.push_str(&format!("\n{}", get_by_locale(locale, "stat_admin__list", Some("formula"), Some(&a))));
            }
            for line in uses_lines(&r.uses, locale) {
                value.push_str(&format!("\n{line}"));
            }
            let name = if logic::is_speed(&r.stat.name) { format!("🔒 {}", r.stat.name) } else { r.stat.name.clone() };
            (name, value, false)
        })
        .collect();
    let mut footer = FluentArgs::new();
    footer.set("page", page + 1);
    footer.set("pages", pages);
    footer.set("count", rows.len());
    let description = if rows.is_empty() { get_by_locale(locale, "stat_admin__list", Some("empty"), None) } else { get_by_locale(locale, "stat_admin__list", Some("help"), None) };
    let embed = create_carousel_embed(CarouselPage {
        title: get_by_locale(locale, "stat_admin__list", Some("title"), None),
        description,
        fields,
        footer: get_by_locale(locale, "stat_admin__list", Some("footer"), Some(&footer)),
        color: STAT_COLOR,
    });
    let components = create_carousel_components(CarouselConfig { prefix: LIST_PREFIX.into(), current_page: page, total_pages: pages, metadata: vec![] }, locale);
    Ok((embed, components))
}

/// Lister les statistiques de l'univers.
#[poise::command(slash_command, guild_only, rename = "stat_list")]
pub async fn list(ctx: Context<'_>) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let (embed, components) = list_page(universe_id, 0, &locale_of(&ctx)).await?;
    ctx.send(CreateReply::default().embed(embed).components(components).ephemeral(true)).await?;
    Ok(())
}

/// Boutons du carrousel : `statadm:<action>::<page>` (réponse éphémère, administrateur seul).
pub async fn handle_list_component(ctx: &serenity::Context, interaction: &ComponentInteraction) -> Result<(), Error> {
    let page = interaction.data.custom_id.rsplit(':').next().and_then(|p| p.parse::<usize>().ok()).unwrap_or(0);
    let guild = interaction.guild_id.ok_or("stat_admin__universe_not_found")?;
    let universe_id = get_server_by_id(guild.get()).await?.ok_or("stat_admin__universe_not_found")?.universe_id;
    let (embed, components) = list_page(universe_id, page, &interaction.locale).await?;
    interaction
        .create_response(ctx, CreateInteractionResponse::UpdateMessage(CreateInteractionResponseMessage::new().embed(embed).components(components)))
        .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Création, modification, suppression
// ---------------------------------------------------------------------------

fn saved_args(stat: &Stat, locale: &str) -> FluentArgs<'static> {
    let mut args = FluentArgs::new();
    args.set("stat", stat.name.clone());
    args.set("summary", summary(stat, locale));
    args
}

/// Créer une statistique.
#[poise::command(slash_command, guild_only, rename = "stat_create")]
pub async fn create(ctx: Context<'_>, name: String, kind: StatKind, base: String, min: Option<String>, max: Option<String>, hidden: Option<bool>) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let draft = logic::StatDraft {
        name: name.trim().to_string(),
        kind,
        base: logic::value_from_text(kind, &base)?,
        min: min.as_deref().map(|m| logic::bound_from_text(kind, m)).transpose()?.flatten(),
        max: max.as_deref().map(|m| logic::bound_from_text(kind, m)).transpose()?.flatten(),
        hidden,
    };
    let stat = service::create(universe_id, ctx.author().id.get(), draft).await?;
    reply_with_args_and_ephemeral(ctx, Ok("stat_admin__created"), Some(saved_args(&stat, &locale_of(&ctx))), true).await?;
    Ok(())
}

/// Modifier une statistique : une option absente reste inchangée ; `-` retire une borne.
#[poise::command(slash_command, guild_only, rename = "stat_edit")]
pub async fn edit(
    ctx: Context<'_>,
    #[autocomplete = "autocomplete_stat"] stat: String,
    name: Option<String>,
    kind: Option<StatKind>,
    base: Option<String>,
    min: Option<String>,
    max: Option<String>,
    hidden: Option<bool>,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let current = stat_by_input(universe_id, &stat).await?;
    let draft = logic::StatDraft { hidden, ..logic::edit_draft(&current, name.as_deref(), kind, base.as_deref(), min.as_deref(), max.as_deref())? };
    let saved = service::update(universe_id, ctx.author().id.get(), current._id, draft).await?;
    let locale = locale_of(&ctx);
    reply_with_args_and_ephemeral(ctx, Ok("stat_admin__saved"), Some(saved_args(&saved.stat, &locale)), true).await?;
    if let Some(impact) = saved.impact.as_ref().filter(|i| !i.keep.is_empty()) {
        let embed = CreateEmbed::new()
            .title(get_by_locale(&locale, "stat_admin__impact", Some("title"), None))
            .description(impact_text(impact, &locale))
            .color(WARN_COLOR);
        ctx.send(CreateReply::default().embed(embed).ephemeral(true)).await?;
    }
    Ok(())
}

/// Personnages qui gardent leur propre valeur (15 au plus, puis « … et N autres ») et nombre de
/// ceux qui suivent la nouvelle base. Aucune valeur n'a été modifiée.
pub fn impact_text(impact: &logic::BaseImpact, locale: &str) -> String {
    let (shown, rest) = logic::truncated(&impact.keep, MAX_ITEMS_SHOWN);
    let mut lines: Vec<String> = shown
        .iter()
        .map(|o| {
            let mut a = FluentArgs::new();
            a.set("name", o.name.clone());
            a.set("value", display_value(Some(&o.value)));
            get_by_locale(locale, "stat_admin__impact", Some(if o.clamped { "line_clamped" } else { "line" }), Some(&a))
        })
        .collect();
    if rest > 0 {
        let mut a = FluentArgs::new();
        a.set("count", rest);
        lines.push(get_by_locale(locale, "stat_admin__impact", Some("more"), Some(&a)));
    }
    let mut a = FluentArgs::new();
    a.set("keep", impact.keep.len());
    a.set("follow", impact.follow);
    format!("{}\n{}", get_by_locale(locale, "stat_admin__impact", Some("message"), Some(&a)), lines.join("\n"))
}

/// Supprimer une statistique ; refusée si elle est utilisée, sauf avec `force`.
#[poise::command(slash_command, guild_only, rename = "stat_delete")]
pub async fn delete(ctx: Context<'_>, #[autocomplete = "autocomplete_stat"] stat: String, force: Option<bool>) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let target = stat_by_input(universe_id, &stat).await?;
    let locale = locale_of(&ctx);
    match service::delete(universe_id, ctx.author().id.get(), target._id, force.unwrap_or(false)).await? {
        DeleteOutcome::Deleted { name, cleaned } => {
            let mut args = FluentArgs::new();
            args.set("stat", name);
            args.set("items", cleaned.items);
            args.set("modifiers", cleaned.modifier_holders);
            args.set("characters", cleaned.character_values);
            reply_with_args_and_ephemeral(ctx, Ok("stat_admin__deleted"), Some(args), true).await?;
        }
        DeleteOutcome::InUse(uses) => {
            let mut args = FluentArgs::new();
            args.set("stat", target.name.clone());
            let embed = CreateEmbed::new()
                .title(get_by_locale(&locale, "stat_admin__in_use", Some("title"), None))
                .description(format!("{}\n\n{}", get_by_locale(&locale, "stat_admin__in_use", Some("message"), Some(&args)), uses_lines(&uses, &locale).join("\n")))
                .color(WARN_COLOR);
            ctx.send(CreateReply::default().embed(embed).ephemeral(true)).await?;
        }
    }
    Ok(())
}

/// Voir ou régler la valeur d'une statistique cachée pour un joueur.
#[poise::command(slash_command, guild_only, rename = "stat_value")]
pub async fn value(ctx: Context<'_>, #[autocomplete = "autocomplete_hidden"] stat: String, player: serenity::User, value: Option<String>) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let target = stat_by_input(universe_id, &stat).await?;
    if !target.hidden {
        return Err("stat_admin__not_hidden".into());
    }
    let user_id = player.id.get();
    if let Some(v) = &value {
        let parsed = logic::value_from_text(StatKind::of(&target.base_value), v)?;
        service::set_value(universe_id, ctx.author().id.get(), target._id, user_id, parsed).await?;
    }
    let current = service::values_of(&target).await?.into_iter().find(|v| v.user_id == user_id).ok_or("resolve_stat__character_not_found")?;
    let mut args = FluentArgs::new();
    args.set("stat", target.name.clone());
    args.set("name", current.name.clone());
    args.set("value", display_value(Some(&current.value)));
    // Effets en cours compris (numériques : la résolution n'a pas de sens pour un texte).
    let resolved = if StatKind::of(&target.base_value).is_numeric() {
        let space = crate::database::travel::get_group_of_user(universe_id, user_id).await?.map_or(0, |g| g.actual_space_id);
        target.resolve(space, user_id).await?.0
    } else {
        current.value
    };
    args.set("final", display_value(Some(&resolved)));
    reply_with_args_and_ephemeral(ctx, Ok("stat_admin__value"), Some(args), true).await?;
    Ok(())
}

async fn autocomplete_hidden(ctx: Context<'_>, partial: &str) -> Vec<serenity::AutocompleteChoice> {
    let Ok(universe_id) = universe_of(&ctx).await else { return vec![] };
    let Ok(stats) = service::stats_of(universe_id).await else { return vec![] };
    let needle = partial.trim().to_lowercase();
    stats
        .into_iter()
        .filter(|s| s.hidden && s.name.to_lowercase().contains(&needle))
        .take(25)
        .map(|s| serenity::AutocompleteChoice::new(s.name.chars().take(100).collect::<String>(), s._id.to_hex()))
        .collect()
}
