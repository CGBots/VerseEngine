//! `/univers exporter` : envoie le fichier de l'univers en message privé
//! (`docs/activity/EXPORT_SPEC.md`, X14). Le fichier dévoile toute la carte, routes secrètes
//! comprises : réservé aux administrateurs, comme l'envoi de la sauvegarde `.map`.

use crate::database::universe::get_universe_by_server_id;
use crate::discord::poise_structs::{Context, Error};
use crate::utility::reply::reply;

#[poise::command(slash_command, required_permissions = "ADMINISTRATOR", guild_only, rename = "universe_export")]
pub async fn export(ctx: Context<'_>, map_source: Option<bool>) -> Result<(), Error> {
    let Ok(_) = ctx.defer_ephemeral().await else { return Err("reply__reply_failed".into()) };
    let result = _export(&ctx, map_source.unwrap_or(true)).await;
    let Ok(_) = reply(ctx, result).await else { return Err("reply__reply_failed".into()) };
    Ok(())
}

async fn _export(ctx: &Context<'_>, include_map_source: bool) -> Result<&'static str, Error> {
    let guild_id = ctx.guild_id().ok_or("travel__server_not_found")?.get();
    let universe = get_universe_by_server_id(guild_id).await?.ok_or("travel__server_not_found")?;
    let universe_id = universe.universe_id;
    let http = ctx.serenity_context().http.clone();
    let now = chrono::Utc::now().timestamp().max(0) as u64;
    let (file, bytes) = match crate::activity::universe_file_world::export_universe(universe, Some(http.as_ref()), include_map_source, now).await {
        Ok(r) => r,
        Err(e) => {
            tracing::error!(universe = %universe_id, key = e.key, detail = %e.detail, "export d'univers impossible");
            return Err("universe_export__failed".into());
        }
    };
    let locale = crate::activity::http::normalize_locale(ctx.locale());
    match crate::activity::universe_file_api::send_dm(&http, ctx.author().id.get(), &file, bytes, locale).await {
        Ok(key) => {
            crate::audit::Audit::new(universe_id, "universe.export").by(ctx.author().id.get()).detail("how", "command").detail("map_source", include_map_source).record();
            Ok(key)
        }
        Err(()) => Err("universe_export__dm_failed".into()),
    }
}
