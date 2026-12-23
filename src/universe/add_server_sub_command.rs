use std::str::FromStr;
use mongodb::bson::oid::ObjectId;
use crate::discord::poise_structs::{Context, Error};
use crate::tr;
use crate::database::universe::{get_universe_by_server_id, Universe};
use poise::CreateReply;
use poise::serenity_prelude::ComponentInteractionCollector;
use serenity::all::CreateSelectMenu;
use serenity::all::CreateSelectMenuKind;
use serenity::all::CreateSelectMenuOption;
use serenity::all::{ComponentInteractionDataKind, CreateActionRow, MessageId, UserId};
use crate::provisioning::universe::add_server as add_server_service;
use crate::provisioning::Provisioner;
use crate::universe::setup::setup_sub_command::SetupType;
use crate::utility::reply::reply;

#[poise::command(slash_command, required_permissions = "ADMINISTRATOR", guild_only, rename = "universe_add_server")]
pub async fn add_server(
    ctx: Context<'_>,
    setup_type: SetupType
) -> Result<(), Error> {
    let Ok(_) = ctx.defer().await else { return Err("reply__reply_failed".into()) };
    let result = _add_server(&ctx, setup_type).await;
    let Ok(_) = reply(ctx, result).await else { return Err("reply__reply_failed".into()) };
    Ok(())
}

pub async fn _add_server(ctx: &Context<'_>, setup_type: SetupType) -> Result<&'static str, Error>{
    if check_server_in_universe(ctx.guild_id().unwrap().get()).await.is_ok() {
        return Ok("add_server_to_universe__already_bind");
    }

    let universes: Vec<Universe> = Universe::get_creator_universes(ctx.author().id.get()).await;

    if universes.is_empty() {
        return Err("add_server_to_universe__universes_unavailable".into());
    }

    let mut options = vec![];
    for universe in &universes {
        options.push(CreateSelectMenuOption::new(
            universe.name.clone(),
            universe.universe_id.to_string().clone(),
        ))
    }

    let action_row = CreateActionRow::SelectMenu(CreateSelectMenu::new(
        "selected_universe",
        CreateSelectMenuKind::String { options },
    ));

    let Ok(message) = ctx
        .send(
            CreateReply::default()
                .content(tr!(*ctx, "choose_universe"))
                .components(vec![action_row])
                .ephemeral(true),
        )
        .await else { return Err("reply__reply_failed".into()) };

    let serenity_context = ctx.serenity_context();
    // Un seul processus écoute tous les serveurs : seul le clic de l'auteur, sur ce message, compte.
    let (author_id, message_id) = (ctx.author().id, message.message().await?.id);

    while let Some(mci) = ComponentInteractionCollector::new(serenity_context)
        .timeout(std::time::Duration::from_secs(120))
        .filter(move |mci| is_expected_click(&mci.data.custom_id, mci.user.id, mci.message.id, author_id, message_id))
        .await
    {
        if let ComponentInteractionDataKind::StringSelect { values } = &mci.data.kind {
            if let Some(selected) = values.get(0) {
                let _ = message.delete(*ctx).await;

                // Seul un univers proposé (donc créé par l'auteur) est accepté.
                let universe_id = offered_universe(universes.iter().map(|u| u.universe_id), selected).ok_or("add_server_to_universe__universes_unavailable")?;
                let locale = ctx.locale().unwrap_or("fr").to_string();
                let mut provisioner = Provisioner::new(ctx.serenity_context().http.clone());
                match add_server_service(&mut provisioner, universe_id, ctx.guild_id().unwrap().get(), Some(author_id.get()), setup_type, &locale).await {
                    Ok(_) => provisioner.finish().await,
                    Err(e) if e.left_over.is_empty() && !e.key.starts_with("setup") && !e.key.starts_with("partial_setup") => return Err(e.key.into()),
                    Err(_) => return Err("setup_server__failed".into()),
                }

                return Ok("add_server_to_universe__guild_linked");
            }
        }
    };

    Ok("")
}

/// Clic attendu par le menu : bon identifiant, auteur de la commande, message du menu.
pub fn is_expected_click(custom_id: &str, user: UserId, message: MessageId, author: UserId, menu: MessageId) -> bool {
    custom_id == "selected_universe" && user == author && message == menu
}

/// Univers choisi, s'il fait partie de ceux proposés.
pub fn offered_universe(mut offered: impl Iterator<Item = ObjectId>, selected: &str) -> Option<ObjectId> {
    let id = ObjectId::from_str(selected).ok()?;
    offered.any(|u| u == id).then_some(id)
}

/// Asynchronously checks if a specific guild (server) is associated with a universe.
///
/// This function attempts to retrieve a `Universe` object that corresponds to the provided
/// `guild_id`. If the server is associated with a universe, the function returns the universe;
/// otherwise, an error message is returned indicating that no universe is bound to the server.
///
/// # Arguments
///
/// * `guild_id` - The unique identifier (`u64`) of the guild (server) to check.
///
/// # Returns
///
/// * `Ok(Universe)` - If the guild is successfully found in the universe.
/// * `Err(String)` - If no universe is associated with the given `guild_id`, includes an
///   error message detailing the guild's ID.
///
/// # Errors
///
/// This function will return an error string if:
/// - The guild is not bound to any existing universe.
/// - Retrieving the universe encounters a failure.
///
/// # Examples
///
/// ```
/// let guild_id = 123456789;
/// match check_server_in_universe(guild_id).await {
///     Ok(universe) => println!("Found universe: {:?}", universe),
///     Err(error) => println!("Error: {}", error),
/// }
/// ```
///
/// Note: This function relies on the `Universe::get_universe_by_server_id` method to fetch
/// universe details asynchronously.
pub async fn check_server_in_universe(guild_id: u64) -> Result<Universe, String>{
    if let Ok(cursor) = get_universe_by_server_id(guild_id).await {
        if let Some(universe) = cursor{
            return Ok(universe);
        }
    }
    Err(format!("Guild {} not bind to any existing universe", guild_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Le clic d'un autre joueur, ou sur un autre message, ne répond pas au menu (C1).
    #[test]
    fn only_the_author_click_on_the_menu_counts() {
        let (author, other) = (UserId::new(1), UserId::new(2));
        let (menu, other_menu) = (MessageId::new(10), MessageId::new(11));
        assert!(is_expected_click("selected_universe", author, menu, author, menu));
        assert!(!is_expected_click("selected_universe", other, menu, author, menu));
        assert!(!is_expected_click("selected_universe", author, other_menu, author, menu));
        assert!(!is_expected_click("selected_universe", other, other_menu, author, menu));
        assert!(!is_expected_click("other", author, menu, author, menu));
    }

    #[test]
    fn only_an_offered_universe_is_accepted() {
        let (mine, theirs) = (ObjectId::new(), ObjectId::new());
        assert_eq!(offered_universe([mine].into_iter(), &mine.to_hex()), Some(mine));
        assert_eq!(offered_universe([mine].into_iter(), &theirs.to_hex()), None);
        assert_eq!(offered_universe([mine].into_iter(), "not an id"), None);
    }
}
