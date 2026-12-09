//! `/météo` : la météo du lieu où se trouve le joueur, en réponse privée. Rien n'est plus posté
//! dans les salons (ni avec l'annonce jour/nuit) : la météo ne s'affiche qu'à la demande.

use poise::CreateReply;

use crate::database::universe::get_universe_by_server_id;
use crate::discord::poise_structs::{Context, Error};

#[poise::command(slash_command, guild_only, rename = "weather")]
pub async fn weather(ctx: Context<'_>) -> Result<(), Error> {
    let guild_id = ctx.guild_id().map(|g| g.get()).unwrap_or(0);
    let universe = get_universe_by_server_id(guild_id).await?.ok_or("travel__server_not_found")?;
    let locale = crate::activity::http::normalize_locale(ctx.locale());
    let now = chrono::Utc::now().timestamp().max(0) as u64;
    let group = crate::database::travel::get_group_of_user(universe.universe_id, ctx.author().id.get()).await?;
    let text = describe(&universe, group.as_ref(), now, locale).await.unwrap_or_else(|| crate::translation::get_by_locale(locale, "weather__none", None, None));
    ctx.send(CreateReply::default().content(text).ephemeral(true)).await?;
    Ok(())
}

/// Texte de `/météo` pour un joueur (son groupe, s'il en a un). `None` : pas de météo.
pub async fn describe(universe: &crate::database::universe::Universe, _group: Option<&crate::database::travel::TravelGroup>, now: u64, locale: &str) -> Option<String> {
    super::announcement(universe, now, locale)
}
