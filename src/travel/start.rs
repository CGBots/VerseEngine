use crate::discord::poise_structs::{Context, Error};
use crate::travel::service::{self, Actor, Announce};
use crate::travel::utils::validate_channel;
use poise::CreateReply;
use crate::utility::reply::reply_with_args_and_ephemeral;
use serenity::all as serenity;
use serenity::all::{CreateActionRow, CreateSelectMenuOption, ComponentInteraction};

/// Tente d'extraire un identifiant numérique d'une chaîne (ex: mention de salon ou ID brut).
pub fn parse_channel_id(input: &str) -> Option<u64> {
    if let Ok(id) = input.parse::<u64>() {
        return Some(id);
    }
    if input.starts_with("<#") && input.ends_with('>') {
        if let Ok(id) = input[2..input.len() - 1].parse::<u64>() {
            return Some(id);
        }
    }
    None
}

/// Lieu visé par une saisie du joueur (`/travel_start` et activité) : identifiant, mention, ou nom exact
/// d'un lieu de l'univers.
pub async fn named_destination(guild_id: u64, input: &str) -> Result<u64, Error> {
    if let Some(id) = parse_channel_id(input.trim()) {
        return Ok(id);
    }
    let server = crate::database::server::get_server_by_id(guild_id).await?.ok_or("travel__server_not_found")?;
    let places = crate::teleport::service::all_places(server.universe_id).await?;
    Ok(crate::teleport::service::resolve_place(&places, input).map_err(|_| "travel__place_not_found")?.category_id)
}

/// Destinations que le joueur connaît et peut rejoindre d'ici, comme le menu sans destination. Un lieu
/// caché se trouve en donnant son nom exact ou son identifiant : rien ici n'aide à le deviner.
async fn autocomplete_place(ctx: Context<'_>, partial: &str) -> Vec<serenity::AutocompleteChoice> {
    let Some(guild_id) = ctx.guild_id() else { return vec![] };
    known_places(guild_id.get(), ctx.author().id.get(), partial)
        .await
        .into_iter()
        .take(25)
        .map(|p| serenity::AutocompleteChoice::new(p.name.chars().take(100).collect::<String>(), p.category_id.to_string()))
        .collect()
}

async fn known_places(guild_id: u64, user_id: u64, partial: &str) -> Vec<crate::database::places::Place> {
    let Ok(destinations) = service::destinations(guild_id, user_id).await else { return vec![] };
    let places: Vec<_> = destinations.into_iter().map(|d| d.place).collect();
    crate::teleport::service::matching_places(&places, partial).into_iter().cloned().collect()
}

/// Démarre un voyage vers une destination spécifiée ou propose une liste de destinations possibles.
///
/// La logique est dans [`service::start`], partagée avec l'activité.
///
/// # Arguments
/// * `destination` - Optionnellement, le nom ou la mention d'un lieu vers lequel voyager.
///
/// # Errors
/// Retourne une erreur si le joueur est en train de crafter ou si la destination est invalide.
#[poise::command(slash_command, guild_only, rename = "travel_start")]
pub async fn start(
    ctx: Context<'_>,
    #[autocomplete = "autocomplete_place"] destination: Option<String>,
) -> Result<(), Error> {
    let author_id = ctx.author().id.get();
    validate_channel(&ctx, author_id).await?;
    let guild_id = ctx.guild_id().ok_or("travel__server_not_found")?.get();

    match destination {
        None => travel_without_destination(ctx, guild_id).await,
        Some(dest) => {
            // Identifiant (autocomplétion), mention, ou nom d'un lieu de l'univers.
            let result = match named_destination(guild_id, &dest).await {
                Ok(destination_id) => {
                    let actor = Actor { user_id: author_id, fallback_name: &ctx.author().name, locale: ctx.locale().unwrap_or("fr") };
                    service::start(&ctx.serenity_context().http, guild_id, actor, destination_id, Announce::In(ctx.channel_id())).await
                }
                Err(e) => Err(e),
            };
            // Délai après un essai infructueux : quand il finit (horodatage Discord relatif).
            let mut args = None;
            if matches!(&result, Err(e) if e.to_string() == "travel__attempt_cooldown") {
                if let Some(server) = crate::database::server::get_server_by_id(guild_id).await? {
                    if let Some(until) = service::attempt_cooldown(server.universe_id, author_id, crate::trade::service::now_secs()).await? {
                        let mut a = fluent::FluentArgs::new();
                        a.set("until", format!("<t:{until}:R>"));
                        args = Some(a);
                    }
                }
            }
            let _ = reply_with_args_and_ephemeral(ctx, result, args, true).await;
            Ok(())
        }
    }
}

/// Affiche un menu de sélection des destinations possibles depuis la position actuelle.
async fn travel_without_destination(ctx: Context<'_>, guild_id: u64) -> Result<(), Error> {
    let destinations = service::destinations(guild_id, ctx.author().id.get()).await?;
    if destinations.is_empty() {
        return Err("travel__no_destination_found".into());
    }

    let options = destinations
        .into_iter()
        .map(|d| CreateSelectMenuOption::new(format!("{} - {:.2}km", d.place.name, d.distance_km), d.place.category_id.to_string()))
        .collect();

    let select_menu = serenity::CreateSelectMenu::new("travel_destination_select", serenity::CreateSelectMenuKind::String { options });
    ctx.send(CreateReply::default()
        .content("Choisissez votre destination :")
        .components(vec![CreateActionRow::SelectMenu(select_menu)])
        .ephemeral(true)
    ).await?;
    Ok(())
}

/// Gère l'interaction provenant du menu de sélection de destination (Select Menu).
pub async fn travel_from_handler(ctx: serenity::Context, interaction: ComponentInteraction) -> Result<&'static str, Error> {
    let guild_id = interaction.guild_id.ok_or("travel__server_not_found")?.get();
    let dest_id = match &interaction.data.kind {
        serenity::ComponentInteractionDataKind::StringSelect { values } => values
            .first()
            .and_then(|v| v.parse::<u64>().ok())
            .ok_or_else(|| Error::from("travel__invalid_destination"))?,
        _ => return Err("travel__invalid_interaction".into()),
    };

    let locale = interaction.locale.as_str();
    let actor = Actor { user_id: interaction.user.id.get(), fallback_name: &interaction.user.name, locale };
    // Comme `/travel start` : depuis le salon de sa position.
    let result = match crate::travel::utils::validate_channel_in(&ctx, guild_id, interaction.channel_id, actor.user_id).await {
        Ok(()) => service::start(&ctx.http, guild_id, actor, dest_id, Announce::In(interaction.channel_id)).await,
        Err(e) => Err(e),
    };

    let content = match &result {
        Ok(key) => crate::tr_locale!(locale, key),
        Err(e) => crate::tr_locale!(locale, &e.to_string()),
    };
    interaction.create_response(&ctx, serenity::CreateInteractionResponse::Message(
        serenity::CreateInteractionResponseMessage::new().content(content).ephemeral(true)
    )).await?;
    result
}

#[cfg(test)]
mod audit8_tests {
    use super::*;
    use crate::item::eco_test_support as eco;
    use crate::test_support::{block_on, random_id};
    use mongodb::bson::oid::ObjectId;

    /// Audit n°8, F20 : les suggestions taisent une route secrète inconnue ; son lieu se trouve par son
    /// nom exact, et se propose une fois la route découverte.
    #[test]
    #[ignore = "needs MongoDB"]
    fn suggestions_keep_secret_roads() {
        block_on(async {
            let (u, guild) = eco::universe().await;
            let user = random_id();
            let (here, seen, hidden, far) = (random_id(), random_id(), random_id(), random_id());
            for (id, name) in [(here, "Ici"), (seen, "Port"), (hidden, "Crypte"), (far, "Loin")] {
                crate::database::places::Place { _id: ObjectId::new(), universe_id: u, server_id: guild, category_id: id, role: 1, name: name.into(), modifiers: vec![], central_channel_id: None, wiki: Default::default() }.insert().await.unwrap();
            }
            eco::player(u, user, here).await;
            let secret = random_id();
            for (road, to, is_secret) in [(random_id(), seen, false), (secret, hidden, true)] {
                service::tests_support_road(u, road, here, to, is_secret).insert().await.unwrap();
            }
            let names = async || {
                let mut n: Vec<String> = known_places(guild, user, "").await.into_iter().map(|p| p.name).collect();
                n.sort();
                n
            };
            assert_eq!(names().await, ["Port"], "neither the secret one nor the one without a road");
            assert!(known_places(guild, user, "cryp").await.is_empty());
            let all = crate::teleport::service::all_places(u).await.unwrap();
            assert_eq!(crate::teleport::service::resolve_place(&all, "crypte").unwrap().category_id, hidden);
            crate::database::known_roads::remember_road(u, &[user], secret).await.unwrap();
            assert_eq!(names().await, ["Crypte", "Port"]);
            crate::erasure::erase_universe(u).await.unwrap();
        });
    }
}
