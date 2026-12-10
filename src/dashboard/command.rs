//! `/dashboard` (`/tableau_de_bord` en français) : tableau de bord de l'univers,
//! **administrateurs seulement**, réponse éphémère. Trois embeds dans un seul message (pas de
//! boutons à rejouer) : vue d'ensemble, classements, exploration par joueur.
//! Voir `docs/activity/DASHBOARD_SPEC.md`.

use fluent::FluentArgs;
use poise::CreateReply;
use serenity::all::{Color, CreateEmbed, CreateEmbedFooter};

use super::logic::{Dashboard, Period};
use crate::database::server::get_server_by_id;
use crate::discord::poise_structs::{Context, Error};
use crate::translation::get_by_locale;

const COLOR: Color = Color::from_rgb(0xd0, 0x63, 0x24);
/// Limite Discord d'un champ d'embed.
const FIELD_MAX: usize = 1024;
/// Limite Discord d'une description d'embed (marge gardée).
const DESCRIPTION_MAX: usize = 4000;
/// Joueurs listés dans l'embed d'exploration.
const EXPLORERS_SHOWN: usize = 15;

/// Période choisie (`period:`). Les noms sont les clés Fluent des choix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, poise::ChoiceParameter)]
pub enum PeriodChoice {
    #[name = "DashboardDay"]
    Day,
    #[name = "DashboardWeek"]
    Week,
    #[name = "DashboardMonth"]
    Month,
    #[name = "DashboardAll"]
    All,
}

impl From<PeriodChoice> for Period {
    fn from(p: PeriodChoice) -> Self {
        match p {
            PeriodChoice::Day => Period::Day,
            PeriodChoice::Week => Period::Week,
            PeriodChoice::Month => Period::Month,
            PeriodChoice::All => Period::All,
        }
    }
}

/// Tableau de bord de l'univers (Admin uniquement).
#[poise::command(slash_command, guild_only, required_permissions = "ADMINISTRATOR", default_member_permissions = "ADMINISTRATOR", rename = "dashboard")]
pub async fn dashboard(ctx: Context<'_>, period: Option<PeriodChoice>) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let guild_id = ctx.guild_id().map(|g| g.get()).ok_or("dashboard__server_not_found")?;
    let universe_id = get_server_by_id(guild_id).await?.ok_or("dashboard__server_not_found")?.universe_id;
    let period = period.map(Period::from).unwrap_or_default();
    let board = super::build(universe_id, period, crate::trade::service::now_secs()).await?;
    let locale = ctx.locale().unwrap_or("fr").to_string();
    let mut reply = CreateReply::default().ephemeral(true);
    for embed in embeds(&board, &locale) {
        reply = reply.embed(embed);
    }
    ctx.send(reply).await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Mise en forme (pure)
// ---------------------------------------------------------------------------

/// Pourcentage affiché : `33.3`, `100` (pas de `.0`).
pub fn pct(v: f64) -> String {
    if v.fract() == 0.0 {
        format!("{v:.0}")
    } else {
        format!("{v:.1}")
    }
}

/// Barre de 10 cases pour un pourcentage (`▰▰▰▱▱▱▱▱▱▱`).
pub fn bar(percent: f64) -> String {
    let full = ((percent.clamp(0.0, 100.0) / 10.0).round()) as usize;
    format!("{}{}", "▰".repeat(full), "▱".repeat(10 - full))
}

/// Lignes jointes sans dépasser `max` caractères (les dernières sont coupées, « … » ajouté).
pub fn join_limited(lines: &[String], max: usize) -> String {
    let mut out = String::new();
    for line in lines {
        let extra = line.chars().count() + usize::from(!out.is_empty());
        if out.chars().count() + extra > max.saturating_sub(2) {
            out.push_str("\n…");
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(line);
    }
    out
}

/// Nom sans mise en forme Markdown (un nom de joueur pourrait casser l'embed).
fn plain(name: &str) -> String {
    name.chars().filter(|c| !matches!(c, '*' | '_' | '`' | '~' | '|' | '>')).take(60).collect()
}

fn t(locale: &str, attr: &str, args: Option<&FluentArgs>) -> String {
    get_by_locale(locale, "dashboard__view", Some(attr), args)
}

fn field_or_empty(locale: &str, lines: Vec<String>) -> String {
    if lines.is_empty() {
        t(locale, "empty", None)
    } else {
        join_limited(&lines, FIELD_MAX)
    }
}

/// Les trois embeds de la réponse.
pub fn embeds(d: &Dashboard, locale: &str) -> Vec<CreateEmbed> {
    let mut a = FluentArgs::new();
    let period = t(locale, &format!("period_{}", d.period.as_str()), None);
    a.set("period", period);
    let since = match d.since {
        Some(since) => {
            let mut s = FluentArgs::new();
            s.set("since", format!("<t:{since}:R>"));
            t(locale, "since", Some(&s))
        }
        None => {
            let mut s = FluentArgs::new();
            s.set("days", d.retention_days);
            t(locale, "all_log", Some(&s))
        }
    };

    // 1. Vue d'ensemble.
    let currency = match &d.currency {
        Some(c) => {
            let mut s = FluentArgs::new();
            s.set("name", plain(&c.name));
            s.set("total", c.total);
            s.set("characters", c.in_characters);
            s.set("containers", c.in_containers);
            t(locale, "currency_value", Some(&s))
        }
        None => t(locale, "no_currency", None),
    };
    let mut s = FluentArgs::new();
    s.set("active", d.activity.active);
    s.set("characters", d.activity.characters);
    s.set("percent", pct(d.activity.percent));
    let active = t(locale, "active_value", Some(&s));
    let e = &d.exploration;
    let mut s = FluentArgs::new();
    s.set("percent", pct(e.percent));
    s.set("bar", bar(e.percent));
    s.set("discovered", e.discovered);
    s.set("discoverable", e.discoverable);
    s.set("places", e.places);
    s.set("found", e.secret_found);
    s.set("secrets", e.secret_roads);
    let exploration = t(locale, "exploration_value", Some(&s));
    let holders: Vec<String> = d.currency.iter().flat_map(|c| c.holders.iter()).enumerate().map(|(i, h)| format!("`{}.` {} — **{}**", i + 1, plain(&h.name), h.amount)).collect();
    let mut overview = CreateEmbed::new()
        .title(t(locale, "title", Some(&a)))
        .description(since)
        .color(COLOR)
        .field(t(locale, "currency", None), currency, false)
        .field(t(locale, "active", None), active, true)
        .field(t(locale, "exploration", None), exploration, true);
    if d.currency.is_some() {
        overview = overview.field(t(locale, "holders", None), field_or_empty(locale, holders), false);
    }

    // 2. Classements.
    let traded = d
        .traded
        .iter()
        .enumerate()
        .map(|(i, it)| {
            let mut s = FluentArgs::new();
            s.set("rank", i + 1);
            s.set("name", plain(&it.name));
            s.set("quantity", it.quantity);
            s.set("operations", it.operations);
            t(locale, "traded_line", Some(&s))
        })
        .collect();
    let places = d
        .places
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let mut s = FluentArgs::new();
            s.set("rank", i + 1);
            s.set("name", plain(&p.name));
            s.set("arrivals", p.arrivals);
            s.set("travellers", p.travellers);
            t(locale, "places_line", Some(&s))
        })
        .collect();
    let players = d
        .activity
        .top
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let mut s = FluentArgs::new();
            s.set("rank", i + 1);
            s.set("name", plain(&p.name));
            s.set("operations", p.operations);
            t(locale, "players_line", Some(&s))
        })
        .collect();
    let rankings = CreateEmbed::new()
        .title(t(locale, "rankings", Some(&a)))
        .color(COLOR)
        .field(t(locale, "traded", None), field_or_empty(locale, traded), false)
        .field(t(locale, "places", None), field_or_empty(locale, places), false)
        .field(t(locale, "top_players", None), field_or_empty(locale, players), false);

    // 3. Exploration par joueur (admins seulement : jamais montré aux joueurs).
    let lines: Vec<String> = e
        .players
        .iter()
        .take(EXPLORERS_SHOWN)
        .map(|p| format!("{} `{:>5}%` {}{}", bar(p.percent), pct(p.percent), plain(&p.name), if p.completed { " 🏁" } else { "" }))
        .collect();
    let mut explorers = CreateEmbed::new().title(t(locale, "explorers", None)).color(COLOR).description(if lines.is_empty() { t(locale, "empty", None) } else { join_limited(&lines, DESCRIPTION_MAX) });
    let hidden = e.players.len().saturating_sub(EXPLORERS_SHOWN);
    let mut s = FluentArgs::new();
    s.set("more", hidden);
    let footer = if hidden > 0 { t(locale, "explorers_more", Some(&s)) } else { t(locale, "explorers_footer", None) };
    explorers = explorers.footer(CreateEmbedFooter::new(footer));

    vec![overview, rankings, explorers]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentages_and_bars_are_compact() {
        assert_eq!(pct(100.0), "100");
        assert_eq!(pct(33.3), "33.3");
        assert_eq!(bar(0.0), "▱▱▱▱▱▱▱▱▱▱");
        assert_eq!(bar(46.0), "▰▰▰▰▰▱▱▱▱▱");
        assert_eq!(bar(250.0).chars().count(), 10);
    }

    #[test]
    fn long_lists_are_cut_under_the_discord_limit() {
        let lines: Vec<String> = (0..200).map(|i| format!("ligne numéro {i}")).collect();
        let text = join_limited(&lines, FIELD_MAX);
        assert!(text.chars().count() <= FIELD_MAX);
        assert!(text.ends_with('…'));
        assert_eq!(join_limited(&["a".into(), "b".into()], 100), "a\nb");
    }

    #[test]
    fn names_cannot_break_the_markdown() {
        assert_eq!(plain("**Bob**_`x`"), "Bobx");
    }

    #[test]
    fn choices_map_to_periods() {
        assert_eq!(Period::from(PeriodChoice::All), Period::All);
        assert_eq!(Period::from(PeriodChoice::Day).as_str(), "24h");
    }
}
