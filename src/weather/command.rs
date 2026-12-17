//! `/météo` : la météo du lieu où se trouve le joueur, en réponse privée. Ailleurs, elle n'est que
//! dans des textes modifiés sur place (message jour/nuit), jamais dans un nouveau message.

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
    // Sans le « -# » (petit texte) du message jour/nuit.
    super::announcement(universe, now, locale).map(|l| l.trim_start_matches("-# ").to_string())
}
