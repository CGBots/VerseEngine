//! `/trade` : échange d'objets entre deux joueurs présents au même lieu
//! (`docs/activity/TRADE_SPEC.md`).
//!
//! - `/trade propose joueur` : message public qui mentionne le destinataire, avec les boutons
//!   **Accepter** / **Refuser** (seul le destinataire peut cliquer ; boutons désactivés quand la
//!   proposition se termine) ;
//! - `/trade accept`, `decline`, `cancel`, `show` ;
//! - `/trade add objet quantite`, `/trade remove objet` : modifient son offre (et annulent donc
//!   les deux validations) ;
//! - `/trade validate` : valide la version **affichée** au joueur (dernier récapitulatif reçu) :
//!   on ne valide jamais une offre qu'on n'a pas vue. Si l'offre a changé depuis, le nouveau
//!   récapitulatif est affiché et il faut valider à nouveau.
//!
//! Réponses éphémères avec un récapitulatif des deux offres. Le partenaire est prévenu par un
//! message court ([`notify`]). La logique est dans [`service`], partagée avec l'activité.

pub mod logic;
pub mod notify;
pub mod service;

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use mongodb::bson::oid::ObjectId;
use once_cell::sync::Lazy;
use poise::serenity_prelude as serenity;
use poise::CreateReply;
use serenity::all::{
    ButtonStyle, Color, ComponentInteractionCollector, CreateActionRow, CreateButton, CreateEmbed, CreateEmbedFooter, CreateInteractionResponse,
    CreateInteractionResponseMessage, CreateMessage, EditMessage, User,
};

use crate::database::inventory::Inventory;
use crate::database::server::get_server_by_id;
use crate::database::trades::{Trade, TradeStatus};
use crate::discord::poise_structs::{Context, Error};
use crate::translation::get_by_locale;
use logic::{Side, PROPOSAL_TTL_SECS};
use service::now_secs;

#[poise::command(
    slash_command,
    subcommands("propose", "accept", "decline", "cancel", "show", "add", "remove", "validate"),
    subcommand_required,
    guild_only,
    rename = "trade"
)]
pub async fn trade(_ctx: Context<'_>) -> Result<(), Error> {
    Ok(())
}

// ---------------------------------------------------------------------------
// Version affichée à chaque joueur (pour `/trade validate`)
// ---------------------------------------------------------------------------

/// Dernière version de chaque échange montrée à chaque joueur par la commande. En mémoire : après
/// un redémarrage, le premier `/trade validate` affiche l'échange au lieu de valider.
static SHOWN: Lazy<Mutex<HashMap<(ObjectId, u64), u64>>> = Lazy::new(Default::default);
const MAX_SHOWN: usize = 10_000;

fn remember_shown(trade: &Trade, user_id: u64) {
    let mut map = SHOWN.lock().unwrap_or_else(|p| p.into_inner());
    if map.len() >= MAX_SHOWN {
        map.clear();
    }
    if trade.status == TradeStatus::Open {
        map.insert((trade._id, user_id), trade.version);
    } else {
        map.remove(&(trade._id, user_id));
    }
}

fn shown_version(trade_id: ObjectId, user_id: u64) -> Option<u64> {
    SHOWN.lock().unwrap_or_else(|p| p.into_inner()).get(&(trade_id, user_id)).copied()
}

// ---------------------------------------------------------------------------
// Outils communs
// ---------------------------------------------------------------------------

async fn universe_of(ctx: &Context<'_>) -> Result<ObjectId, Error> {
    let guild_id = ctx.guild_id().ok_or("trade__server_not_found")?;
    Ok(get_server_by_id(guild_id.get()).await?.ok_or("trade__server_not_found")?.universe_id)
}

fn locale_of(ctx: &Context<'_>) -> String {
    ctx.locale().unwrap_or("fr").to_string()
}

/// Lignes d'une offre, une par objet, puis une par propriété (audit n°5, E2).
async fn offer_text(universe_id: ObjectId, offer: &crate::database::trades::TradeSide, locale: &str) -> String {
    let Ok(views) = service::describe(universe_id, &offer.items).await else { return "?".to_string() };
    let mut lines: Vec<String> = views.iter().map(|v| format!("- {} × {}", v.amount, v.name)).collect();
    for id in &offer.properties {
        let name = match crate::database::properties::get(universe_id, *id).await {
            Ok(Some(p)) => p.name,
            _ => "?".to_string(),
        };
        lines.push(format!("- 🏠 {name}"));
    }
    if lines.is_empty() {
        return get_by_locale(locale, "trade__recap", Some("empty"), None);
    }
    lines.join("\n")
}

/// Récapitulatif d'un échange pour `me` : titre et message de `key`, puis les deux offres et
/// leurs validations.
async fn recap(trade: &Trade, me: u64, key: &str, locale: &str, color: Color) -> CreateEmbed {
    let side = service::my_side(trade, me).unwrap_or(Side::A);
    let (mine, theirs) = (logic::side(trade, side), logic::side(trade, side.other()));
    let partner = service::player_name(trade.universe_id, theirs.user_id).await.unwrap_or_default();
    let my_name = service::player_name(trade.universe_id, me).await.unwrap_or_default();
    let args = notify::args(&my_name, &partner);
    let mark = |validated: bool| get_by_locale(locale, "trade__recap", Some(if validated { "validated" } else { "waiting" }), None);
    let mut embed = CreateEmbed::new()
        .title(get_by_locale(locale, key, Some("title"), Some(&args)))
        .description(get_by_locale(locale, key, Some("message"), Some(&args)))
        .color(color);
    if trade.status == TradeStatus::Open || trade.status == TradeStatus::Done {
        let mine_title = format!("{} — {}", get_by_locale(locale, "trade__recap", Some("mine"), Some(&args)), mark(mine.validated));
        let theirs_title = format!("{} — {}", get_by_locale(locale, "trade__recap", Some("theirs"), Some(&args)), mark(theirs.validated));
        embed = embed.field(mine_title, offer_text(trade.universe_id, mine, locale).await, true).field(theirs_title, offer_text(trade.universe_id, theirs, locale).await, true);
    }
    let mut footer_args = notify::args(&my_name, &partner);
    footer_args.set("version", trade.version);
    footer_args.set("status", trade.status.as_str());
    embed.footer(CreateEmbedFooter::new(get_by_locale(locale, "trade__recap", Some("footer"), Some(&footer_args))))
}

/// Réponse éphémère avec le récapitulatif ; la version affichée est retenue pour `validate`.
async fn send_recap(ctx: &Context<'_>, trade: &Trade, key: &str, color: Color) -> Result<(), Error> {
    let me = ctx.author().id.get();
    let locale = locale_of(ctx);
    let embed = recap(trade, me, key, &locale, color).await;
    ctx.send(CreateReply::default().embed(embed).ephemeral(true)).await?;
    remember_shown(trade, me);
    Ok(())
}

const GREEN: Color = Color::from_rgb(0, 200, 83);
const ORANGE: Color = Color::from_rgb(255, 152, 0);

/// Prévient le partenaire, sans faire attendre la réponse à la commande.
pub(crate) fn tell_partner(ctx: &Context<'_>, trade: &Trade, key: &'static str) {
    let http = ctx.serenity_context().http.clone();
    let (trade, actor, locale) = (trade.clone(), ctx.author().id.get(), locale_of(ctx));
    tokio::spawn(async move { notify::partner(&http, &trade, actor, key, &locale).await });
}

/// Objet désigné par la saisie : identifiant (valeur de l'autocomplétion) ou nom exact parmi
/// `candidates` (`(id, nom)`).
pub(crate) fn resolve_item(candidates: &[(ObjectId, String)], input: &str) -> Result<ObjectId, &'static str> {
    let input = input.trim();
    if let Ok(id) = ObjectId::parse_str(input) {
        if candidates.iter().any(|(c, _)| *c == id) {
            return Ok(id);
        }
    }
    let lower = input.to_lowercase();
    let mut named = candidates.iter().filter(|(_, n)| n.to_lowercase() == lower);
    match (named.next(), named.next()) {
        (Some((id, _)), None) => Ok(*id),
        _ => Err("trade__unknown_item"),
    }
}

/// Choix d'autocomplétion dont le nom contient la saisie (25 au plus, limite de Discord).
fn matching(candidates: Vec<(ObjectId, String)>, partial: &str) -> Vec<(ObjectId, String)> {
    let needle = partial.trim().to_lowercase();
    candidates.into_iter().filter(|(_, label)| label.to_lowercase().contains(&needle)).take(25).collect()
}

pub(crate) fn matching_choices(candidates: Vec<(ObjectId, String)>, partial: &str) -> Vec<serenity::AutocompleteChoice> {
    matching(candidates, partial)
        .into_iter()
        .map(|(id, label)| serenity::AutocompleteChoice::new(label.chars().take(100).collect::<String>(), id.to_hex()))
        .collect()
}

/// Objets de l'inventaire du joueur : `(id, « nom (×quantité) »)`.
pub(crate) async fn inventory_choices(universe_id: ObjectId, user_id: u64) -> Result<Vec<(ObjectId, String)>, Error> {
    let character = crate::database::characters::get_character_by_user_id(universe_id, user_id).await?.ok_or("trade__no_character")?;
    let inventory = Inventory::get_by_character_id(universe_id, character._id).await?;
    let mut out = Vec::new();
    for line in inventory {
        if let Some(item) = crate::database::items::get_item_by_id(universe_id, line.item_id).await? {
            out.push((item._id, format!("{} (×{})", item.item_name, line.quantity)));
        }
    }
    Ok(out)
}

/// Lignes de sa propre offre : `(id, nom)`.
async fn offer_choices(universe_id: ObjectId, user_id: u64) -> Result<Vec<(ObjectId, String)>, Error> {
    let trade = service::active(universe_id, user_id, now_secs()).await?;
    let side = logic::side_of(&trade, user_id)?;
    Ok(service::describe(universe_id, &logic::side(&trade, side).items).await?.into_iter().map(|v| (v.item_id, v.name)).collect())
}

async fn autocomplete_inventory(ctx: Context<'_>, partial: &str) -> Vec<serenity::AutocompleteChoice> {
    let Ok(universe_id) = universe_of(&ctx).await else { return vec![] };
    inventory_choices(universe_id, ctx.author().id.get()).await.map(|c| matching_choices(c, partial)).unwrap_or_default()
}

async fn autocomplete_offer(ctx: Context<'_>, partial: &str) -> Vec<serenity::AutocompleteChoice> {
    let Ok(universe_id) = universe_of(&ctx).await else { return vec![] };
    offer_choices(universe_id, ctx.author().id.get()).await.map(|c| matching_choices(c, partial)).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Sous-commandes
// ---------------------------------------------------------------------------

/// Propose un échange à un joueur présent au même lieu.
#[poise::command(slash_command, guild_only, rename = "trade_propose")]
pub async fn propose(ctx: Context<'_>, player: User) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let me = ctx.author().id.get();
    let trade = service::propose(universe_id, me, player.id.get(), now_secs()).await?;

    // Message public : mentionne le destinataire, boutons Accepter / Refuser.
    let locale = locale_of(&ctx);
    let from = service::player_name(universe_id, me).await?;
    let to = format!("<@{}>", player.id.get());
    let content = get_by_locale(&locale, "trade__proposed", Some("public"), Some(&notify::args(&from, &to)));
    let message = CreateMessage::new().allowed_mentions(crate::utility::people_only()).content(content).components(proposal_buttons(&trade, &locale, false));
    match ctx.channel_id().send_message(ctx.http(), message).await {
        Ok(message) => watch_proposal(ctx.serenity_context().clone(), message, trade.clone(), locale.clone()),
        // Salon fermé au bot : l'avis passe par le salon du lieu ou un message privé.
        Err(_) => tell_partner(&ctx, &trade, "trade__proposed"),
    }
    send_recap(&ctx, &trade, "trade__proposed", GREEN).await
}

fn proposal_buttons(trade: &Trade, locale: &str, disabled: bool) -> Vec<CreateActionRow> {
    let id = trade._id.to_hex();
    vec![CreateActionRow::Buttons(vec![
        CreateButton::new(format!("trade:accept:{id}"))
            .label(get_by_locale(locale, "trade__button", Some("accept"), None))
            .style(ButtonStyle::Success)
            .disabled(disabled),
        CreateButton::new(format!("trade:decline:{id}"))
            .label(get_by_locale(locale, "trade__button", Some("decline"), None))
            .style(ButtonStyle::Danger)
            .disabled(disabled),
    ])]
}

/// Suit les clics sur les boutons d'une proposition jusqu'à sa fin (réponse, annulation,
/// expiration), puis désactive les boutons. Les boutons ne vivent que dans ce processus : après
/// un redémarrage, ils ne répondent plus (`/trade accept` reste possible).
fn watch_proposal(ctx: serenity::Context, mut message: serenity::Message, trade: Trade, locale: String) {
    tokio::spawn(async move {
        let (universe_id, trade_id) = (trade.universe_id, trade._id);
        let (accept_id, decline_id) = (format!("trade:accept:{}", trade_id.to_hex()), format!("trade:decline:{}", trade_id.to_hex()));
        let deadline = Instant::now() + Duration::from_secs(PROPOSAL_TTL_SECS + 5);
        while Instant::now() < deadline {
            match crate::database::trades::get(universe_id, trade_id).await {
                Ok(Some(t)) if t.status == TradeStatus::Pending && !logic::is_overdue(&t, now_secs()) => {}
                _ => break,
            }
            let Some(click) = ComponentInteractionCollector::new(&ctx).message_id(message.id).timeout(Duration::from_secs(5)).await else { continue };
            let user = click.user.id.get();
            let click_locale = click.locale.clone();
            let (result, key) = match click.data.custom_id.as_str() {
                id if id == accept_id => (service::accept(universe_id, user, trade_id, now_secs()).await, "trade__accepted"),
                id if id == decline_id => (service::decline(universe_id, user, trade_id, now_secs()).await, "trade__declined"),
                _ => continue,
            };
            let finished = result.is_ok();
            let embed = match &result {
                Ok(t) => recap(t, user, key, &click_locale, GREEN).await,
                Err(e) => CreateEmbed::new()
                    .title(get_by_locale(&click_locale, &e.to_string(), Some("title"), None))
                    .description(get_by_locale(&click_locale, &e.to_string(), Some("message"), None))
                    .color(Color::from_rgb(255, 0, 0)),
            };
            let reply = CreateInteractionResponseMessage::new().embed(embed).ephemeral(true);
            if let Err(e) = click.create_response(&ctx.http, CreateInteractionResponse::Message(reply)).await {
                eprintln!("[trade] cannot answer the button click: {e:?}");
            }
            if let Ok(t) = &result {
                remember_shown(t, user);
                notify::partner(&ctx.http, t, user, key, &click_locale).await;
            }
            if finished {
                break;
            }
        }
        if let Err(e) = message.edit(&ctx.http, EditMessage::new().components(proposal_buttons(&trade, &locale, true))).await {
            eprintln!("[trade] cannot disable the proposal buttons: {e:?}");
        }
    });
}

/// Accepte la proposition reçue.
#[poise::command(slash_command, guild_only, rename = "trade_accept")]
pub async fn accept(ctx: Context<'_>) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let me = ctx.author().id.get();
    let received = service::state(universe_id, me, now_secs()).await?.invitations.into_iter().next().ok_or("trade__not_found")?;
    let trade = service::accept(universe_id, me, received._id, now_secs()).await?;
    tell_partner(&ctx, &trade, "trade__accepted");
    send_recap(&ctx, &trade, "trade__accepted", GREEN).await
}

/// Refuse la proposition reçue.
#[poise::command(slash_command, guild_only, rename = "trade_decline")]
pub async fn decline(ctx: Context<'_>) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let me = ctx.author().id.get();
    let received = service::state(universe_id, me, now_secs()).await?.invitations.into_iter().next().ok_or("trade__not_found")?;
    let trade = service::decline(universe_id, me, received._id, now_secs()).await?;
    tell_partner(&ctx, &trade, "trade__declined");
    send_recap(&ctx, &trade, "trade__declined", ORANGE).await
}

/// Annule son échange (proposé, reçu ou ouvert).
#[poise::command(slash_command, guild_only, rename = "trade_cancel")]
pub async fn cancel(ctx: Context<'_>) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let me = ctx.author().id.get();
    let active = service::active(universe_id, me, now_secs()).await?;
    let trade = service::cancel(universe_id, me, active._id, now_secs()).await?;
    tell_partner(&ctx, &trade, "trade__cancelled");
    send_recap(&ctx, &trade, "trade__cancelled", ORANGE).await
}

/// Affiche son échange en cours.
#[poise::command(slash_command, guild_only, rename = "trade_show")]
pub async fn show(ctx: Context<'_>) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let trade = service::active(universe_id, ctx.author().id.get(), now_secs()).await?;
    send_recap(&ctx, &trade, "trade__recap", GREEN).await
}

/// Remplace son offre par `change(offre actuelle)`. La version est celle qu'on vient de lire : sa
/// propre offre ne dépend pas de ce que le partenaire a montré. Un changement concurrent de
/// l'autre joueur (`trade__stale`) est réessayé une fois.
async fn change_offer(
    ctx: &Context<'_>,
    universe_id: ObjectId,
    change: impl Fn(&[crate::database::trades::TradeLine]) -> Vec<crate::database::trades::TradeLine>,
) -> Result<Trade, Error> {
    let me = ctx.author().id.get();
    let mut attempt = 0;
    loop {
        let trade = service::active(universe_id, me, now_secs()).await?;
        let side = logic::side_of(&trade, me)?;
        let lines = change(&logic::side(&trade, side).items);
        match service::set_offer(universe_id, me, trade._id, lines, trade.version, now_secs()).await {
            Err(e) if e.to_string() == "trade__stale" && attempt == 0 => attempt += 1,
            other => return other,
        }
    }
}

/// Ajoute un objet de son inventaire à son offre.
#[poise::command(slash_command, guild_only, rename = "trade_add")]
pub async fn add(
    ctx: Context<'_>,
    #[autocomplete = "autocomplete_inventory"] item: String,
    #[min = 1]
    #[max = 1000000000]
    quantity: u64,
) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let me = ctx.author().id.get();
    let candidates: Vec<(ObjectId, String)> = inventory_choices(universe_id, me)
        .await?
        .into_iter()
        .map(|(id, label)| (id, label.rsplit_once(" (×").map(|(n, _)| n.to_string()).unwrap_or(label)))
        .collect();
    let item_id = resolve_item(&candidates, &item)?;
    let trade = change_offer(&ctx, universe_id, |lines| logic::add_line(lines, item_id, quantity)).await?;
    tell_partner(&ctx, &trade, "trade__offer_updated");
    send_recap(&ctx, &trade, "trade__offer_updated", GREEN).await
}

/// Retire un objet de son offre.
#[poise::command(slash_command, guild_only, rename = "trade_remove")]
pub async fn remove(ctx: Context<'_>, #[autocomplete = "autocomplete_offer"] item: String) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let me = ctx.author().id.get();
    let item_id = resolve_item(&offer_choices(universe_id, me).await?, &item)?;
    let trade = change_offer(&ctx, universe_id, |lines| logic::remove_line(lines, item_id)).await?;
    tell_partner(&ctx, &trade, "trade__offer_updated");
    send_recap(&ctx, &trade, "trade__offer_updated", GREEN).await
}

/// Valide l'échange tel qu'il a été affiché en dernier.
#[poise::command(slash_command, guild_only, rename = "trade_validate")]
pub async fn validate(ctx: Context<'_>) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let me = ctx.author().id.get();
    let trade = service::active(universe_id, me, now_secs()).await?;
    // Jamais affiché (ou affiché avant un changement) : version impossible, donc `trade__stale`.
    let version = shown_version(trade._id, me).unwrap_or(u64::MAX);
    match service::validate(universe_id, me, trade._id, version, now_secs()).await {
        Ok(v) => {
            let key = if v.executed { "trade__done" } else { "trade__validated" };
            tell_partner(&ctx, &v.trade, key);
            send_recap(&ctx, &v.trade, key, GREEN).await
        }
        // L'offre a changé : on montre la version courante, à valider de nouveau.
        Err(e) if e.to_string() == "trade__stale" => {
            let current = service::active(universe_id, me, now_secs()).await?;
            send_recap(&ctx, &current, "trade__stale", ORANGE).await
        }
        Err(e) if e.to_string() == "trade__items_missing" => {
            let current = service::active(universe_id, me, now_secs()).await?;
            send_recap(&ctx, &current, "trade__items_missing", Color::from_rgb(255, 0, 0)).await
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_item_is_designated_by_its_id_or_its_exact_name() {
        let (x, y) = (ObjectId::new(), ObjectId::new());
        let items = vec![(x, "Épée".to_string()), (y, "Pain".to_string())];
        assert_eq!(resolve_item(&items, &x.to_hex()), Ok(x));
        assert_eq!(resolve_item(&items, " pain "), Ok(y));
        assert_eq!(resolve_item(&items, "Pai"), Err("trade__unknown_item"));
        assert_eq!(resolve_item(&items, &ObjectId::new().to_hex()), Err("trade__unknown_item"), "not one of mine");
        let twins = vec![(x, "Pain".to_string()), (y, "pain".to_string())];
        assert_eq!(resolve_item(&twins, "pain"), Err("trade__unknown_item"), "ambiguous");
    }

    #[test]
    fn choices_filter_by_name_and_carry_the_id() {
        let (x, y) = (ObjectId::new(), ObjectId::new());
        let choices = matching(vec![(x, "Épée (×1)".into()), (y, "Pain (×5)".into())], "pa");
        assert_eq!(choices, vec![(y, "Pain (×5)".to_string())]);
        let many: Vec<_> = (0..40).map(|i| (ObjectId::new(), format!("item {i}"))).collect();
        assert_eq!(matching_choices(many, "").len(), 25);
    }

    /// Chaque clé `trade__*` du code et chaque nom de (sous-)commande existe dans les deux langues.
    #[test]
    fn every_trade_key_is_translated() {
        let re = regex::Regex::new(r#""(trade__[a-z_]+)""#).unwrap();
        let mut keys = std::collections::BTreeSet::new();
        for path in ["src/trade/mod.rs", "src/trade/logic.rs", "src/trade/service.rs", "src/trade/notify.rs", "src/activity/trade_api.rs", "src/occupation.rs"] {
            let src = std::fs::read_to_string(path).unwrap();
            keys.extend(re.captures_iter(&src).map(|c| c[1].to_string()));
        }
        assert!(keys.len() > 25);
        let commands = ["trade", "trade_propose", "trade_accept", "trade_decline", "trade_cancel", "trade_show", "trade_add", "trade_remove", "trade_validate"];
        for locale in ["fr", "en-US"] {
            let ftl = std::fs::read_to_string(format!("translations/{locale}.ftl")).unwrap();
            for k in keys.iter().map(String::as_str).chain(commands) {
                assert!(ftl.lines().any(|l| l.starts_with(&format!("{k} ="))), "{k} missing for {locale}");
            }
        }
    }

    #[test]
    fn only_the_open_version_shown_is_remembered() {
        let mut t = logic::tests::open_trade();
        t.version = 4;
        remember_shown(&t, 1);
        assert_eq!(shown_version(t._id, 1), Some(4));
        assert_eq!(shown_version(t._id, 2), None, "per player");
        t.status = TradeStatus::Done;
        remember_shown(&t, 1);
        assert_eq!(shown_version(t._id, 1), None);
    }
}
