//! `/journal` : lecture du journal des opérations (administrateurs seulement, réponse éphémère).
//!
//! Filtres facultatifs : `joueur` (auteur ou cible), `type` (domaine), `depuis` (`1h`, `24h`,
//! `7j`… ; 24 h par défaut), `lieu` (autocomplétion). 15 lignes par page, la plus récente
//! d'abord ; boutons Précédent / Suivant / Exporter (CSV de 5 000 lignes au plus, en message
//! éphémère). Les filtres voyagent dans l'identifiant des boutons ([`View`]) ; les droits sont
//! revérifiés à chaque clic (le message est éphémère, mais un identifiant se rejoue).

use fluent::FluentArgs;
use mongodb::bson::oid::ObjectId;
use poise::serenity_prelude as serenity;
use poise::CreateReply;
use serenity::all::{
    ButtonStyle, Color, ComponentInteraction, CreateActionRow, CreateAttachment, CreateButton, CreateEmbed, CreateEmbedFooter, CreateInteractionResponse,
    CreateInteractionResponseFollowup, CreateInteractionResponseMessage, User,
};

use crate::audit::format::{self, View, ViewAction, DOMAINS, MAX_EXPORT_ROWS, PAGE_SIZE};
use crate::database::audit_log;
use crate::database::server::get_server_by_id;
use crate::discord::poise_structs::{Context, Error};
use crate::translation::get_by_locale;

const BLUE: Color = Color::from_rgb(88, 101, 242);
const RED: Color = Color::from_rgb(237, 66, 69);

/// Domaine choisi par `type:` (même ordre que [`DOMAINS`]). Les noms sont les clés Fluent des
/// choix (traduits par `translation::apply_translations`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, poise::ChoiceParameter)]
pub enum Domain {
    #[name = "Travel"]
    Travel,
    #[name = "Teleport"]
    Teleport,
    #[name = "Trade"]
    Trade,
    #[name = "Theft"]
    Theft,
    #[name = "Craft"]
    Craft,
    #[name = "Farm"]
    Farm,
    #[name = "Item"]
    Item,
    #[name = "Character"]
    Character,
    #[name = "Settings"]
    Settings,
    #[name = "Music"]
    Music,
    #[name = "Map"]
    Map,
    #[name = "Shop"]
    Shop,
    #[name = "Shuttle"]
    Shuttle,
    #[name = "Property"]
    Property,
}

impl Domain {
    /// Indice dans [`DOMAINS`].
    pub fn index(self) -> usize {
        self as usize
    }
}

async fn universe_of_guild(guild_id: Option<u64>) -> Result<ObjectId, Error> {
    let guild_id = guild_id.ok_or("audit__server_not_found")?;
    Ok(get_server_by_id(guild_id).await?.ok_or("audit__server_not_found")?.universe_id)
}

async fn autocomplete_place(ctx: Context<'_>, partial: &str) -> Vec<serenity::AutocompleteChoice> {
    let Ok(universe_id) = universe_of_guild(ctx.guild_id().map(|g| g.get())).await else { return vec![] };
    let Ok(places) = crate::teleport::service::all_places(universe_id).await else { return vec![] };
    crate::teleport::service::matching_places(&places, partial)
        .into_iter()
        .take(25)
        .map(|p| serenity::AutocompleteChoice::new(p.name.chars().take(100).collect::<String>(), p.category_id.to_string()))
        .collect()
}

/// Ligne des filtres en tête de page (neutre : dates de Discord, mentions, emojis).
fn filters_text(view: &View, place_name: Option<&str>) -> String {
    let mut parts = vec![format!("🕒 <t:{}:f> → <t:{}:t>", view.since, view.until)];
    if let Some(a) = view.actor {
        parts.push(format!("👤 <@{a}>"));
    }
    if let Some(d) = view.domain {
        parts.push(format!("🏷 `{}`", DOMAINS[d]));
    }
    if let Some(p) = place_name {
        parts.push(format!("📍 {p}"));
    }
    parts.join(" · ")
}

/// Page `view.page` du journal : embed et boutons.
async fn render(universe_id: ObjectId, view: &View, locale: &str) -> Result<(CreateEmbed, Vec<CreateActionRow>), Error> {
    let query = view.query(universe_id);
    let total = audit_log::count(&query).await?;
    let pages = format::page_count(total);
    let page = view.page.min(pages - 1);
    let entries = audit_log::find(&query, page * PAGE_SIZE, PAGE_SIZE as i64).await?;
    // Noms à la place des identifiants (joueurs, lieux, routes).
    let http = crate::travel::logic::HTTP_CLIENT.lock().await.clone();
    let names = crate::audit::names::resolve(universe_id, http, &entries).await;
    let entries: Vec<_> = entries.into_iter().map(|e| names.apply(e)).collect();
    let place_name = match view.place {
        Some(id) => crate::database::places::get_place_by_category_id(universe_id, id).await?.map(|p| p.name).or_else(|| Some(id.to_string())),
        None => None,
    };
    let bot = get_by_locale(locale, "audit__view", Some("bot"), None);
    let body = if entries.is_empty() {
        get_by_locale(locale, "audit__view", Some("empty"), None)
    } else {
        entries.iter().map(|e| format::line(e, &bot)).collect::<Vec<_>>().join("\n")
    };
    let mut args = FluentArgs::new();
    args.set("page", page + 1);
    args.set("pages", pages);
    args.set("total", total);
    let embed = CreateEmbed::new()
        .title(get_by_locale(locale, "audit__view", Some("title"), None))
        .description(format!("{}\n\n{body}", filters_text(view, place_name.as_deref())))
        .footer(CreateEmbedFooter::new(get_by_locale(locale, "audit__view", Some("footer"), Some(&args))))
        .color(BLUE);
    let at = |p: u64| View { page: p, ..view.clone() };
    let rows = vec![CreateActionRow::Buttons(vec![
        CreateButton::new(at(page.saturating_sub(1)).custom_id(ViewAction::Page))
            .label(get_by_locale(locale, "audit__view", Some("previous"), None))
            .style(ButtonStyle::Secondary)
            .disabled(page == 0),
        CreateButton::new(at(page + 1).custom_id(ViewAction::Page))
            .label(get_by_locale(locale, "audit__view", Some("next"), None))
            .style(ButtonStyle::Secondary)
            .disabled(page + 1 >= pages),
        CreateButton::new(at(0).custom_id(ViewAction::Export))
            .label(get_by_locale(locale, "audit__view", Some("export"), None))
            .style(ButtonStyle::Primary)
            .disabled(total == 0),
    ])];
    Ok((embed, rows))
}

/// Journal des opérations de l'univers (Admin uniquement).
#[poise::command(slash_command, guild_only, required_permissions = "ADMINISTRATOR", default_member_permissions = "ADMINISTRATOR", rename = "journal")]
pub async fn journal(
    ctx: Context<'_>,
    player: Option<User>,
    kind: Option<Domain>,
    since: Option<String>,
    #[autocomplete = "autocomplete_place"] place: Option<String>,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of_guild(ctx.guild_id().map(|g| g.get())).await?;
    let secs = match since.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => format::parse_since(raw).ok_or("audit__bad_duration")?,
        None => format::DEFAULT_SINCE_SECS,
    };
    let place = match place.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(crate::teleport::service::find_place(universe_id, raw).await?.category_id),
        None => None,
    };
    let now = crate::trade::service::now_secs();
    let view = View { page: 0, actor: player.map(|u| u.id.get()), domain: kind.map(Domain::index), since: now.saturating_sub(secs), until: now, place };
    let locale = ctx.locale().unwrap_or("fr").to_string();
    let (embed, rows) = render(universe_id, &view, &locale).await?;
    ctx.send(CreateReply::default().embed(embed).components(rows).ephemeral(true)).await?;
    Ok(())
}

fn is_admin(click: &ComponentInteraction) -> bool {
    click.member.as_ref().and_then(|m| m.permissions).is_some_and(|p| p.administrator())
}

fn error_embed(locale: &str, key: &str) -> CreateEmbed {
    CreateEmbed::new().title(get_by_locale(locale, key, Some("title"), None)).description(get_by_locale(locale, key, Some("message"), None)).color(RED)
}

/// Boutons `audit:…` (traités par `discord::handler`). Les erreurs sont répondues ici.
pub async fn handle_component(ctx: &serenity::Context, click: &ComponentInteraction) -> Result<(), Error> {
    let locale = click.locale.clone();
    let ephemeral_error = |key: &str| CreateInteractionResponse::Message(CreateInteractionResponseMessage::new().embed(error_embed(&locale, key)).ephemeral(true));
    if !is_admin(click) {
        click.create_response(&ctx.http, ephemeral_error("audit__admin_only")).await?;
        return Ok(());
    }
    let Some((action, view)) = View::parse(&click.data.custom_id) else {
        click.create_response(&ctx.http, ephemeral_error("audit__error")).await?;
        return Ok(());
    };
    let universe_id = match universe_of_guild(click.guild_id.map(|g| g.get())).await {
        Ok(u) => u,
        Err(_) => {
            click.create_response(&ctx.http, ephemeral_error("audit__server_not_found")).await?;
            return Ok(());
        }
    };
    match action {
        ViewAction::Page => {
            let response = match render(universe_id, &view, &locale).await {
                Ok((embed, rows)) => CreateInteractionResponse::UpdateMessage(CreateInteractionResponseMessage::new().embed(embed).components(rows)),
                Err(e) => {
                    tracing::warn!(error = %e, "audit : page du journal illisible");
                    ephemeral_error("audit__error")
                }
            };
            click.create_response(&ctx.http, response).await?;
        }
        ViewAction::Export => {
            // La lecture de 5 000 lignes peut dépasser les 3 s de Discord : réponse différée.
            click.create_response(&ctx.http, CreateInteractionResponse::Defer(CreateInteractionResponseMessage::new().ephemeral(true))).await?;
            let followup = match export(universe_id, &view, &locale).await {
                Ok(f) => f,
                Err(e) => {
                    tracing::warn!(error = %e, "audit : export du journal impossible");
                    CreateInteractionResponseFollowup::new().embed(error_embed(&locale, "audit__error")).ephemeral(true)
                }
            };
            click.create_followup(&ctx.http, followup).await?;
        }
    }
    Ok(())
}

/// Export CSV du filtre (au plus [`MAX_EXPORT_ROWS`] lignes, les plus récentes).
async fn export(universe_id: ObjectId, view: &View, locale: &str) -> Result<CreateInteractionResponseFollowup, Error> {
    let query = view.query(universe_id);
    let total = audit_log::count(&query).await?;
    let entries = audit_log::find(&query, 0, MAX_EXPORT_ROWS).await?;
    let csv = format::to_csv(&entries);
    let mut args = FluentArgs::new();
    args.set("count", entries.len());
    args.set("total", total);
    let attr = if total > entries.len() as u64 { "truncated" } else { "done" };
    let name = format!("journal-{}-{}.csv", view.since, view.until);
    Ok(CreateInteractionResponseFollowup::new()
        .content(get_by_locale(locale, "audit__export", Some(attr), Some(&args)))
        .add_file(CreateAttachment::bytes(csv.into_bytes(), name))
        .ephemeral(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domains_follow_the_choice_order() {
        let all = [
            Domain::Travel,
            Domain::Teleport,
            Domain::Trade,
            Domain::Theft,
            Domain::Craft,
            Domain::Farm,
            Domain::Item,
            Domain::Character,
            Domain::Settings,
            Domain::Music,
            Domain::Map,
            Domain::Shop,
            Domain::Shuttle,
            Domain::Property,
        ];
        assert_eq!(all.len(), DOMAINS.len());
        for (i, d) in all.iter().enumerate() {
            assert_eq!(d.index(), i);
            assert_eq!(format!("{d:?}").to_lowercase(), DOMAINS[i]);
        }
    }

    #[test]
    fn the_filter_line_lists_what_is_filtered() {
        let v = View { page: 0, actor: Some(4), domain: Some(2), since: 10, until: 20, place: Some(8) };
        assert_eq!(filters_text(&v, Some("Port")), "🕒 <t:10:f> → <t:20:t> · 👤 <@4> · 🏷 `trade` · 📍 Port");
        assert_eq!(filters_text(&View { since: 1, until: 2, ..Default::default() }, None), "🕒 <t:1:f> → <t:2:t>");
    }
}
