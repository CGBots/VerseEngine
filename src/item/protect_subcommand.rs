//! `/item protect contenant protege` : un admin protège (ou non) un contenant du vol
//! (`docs/activity/THEFT_SPEC.md`). Même règle que l'interrupteur « Protégé » de la fiche du lieu
//! (`theft::service::set_container_protected`).

use fluent::FluentArgs;
use mongodb::bson::oid::ObjectId;
use poise::serenity_prelude as serenity;

use crate::database::server::get_server_by_id;
use crate::database::tool::Tool;
use crate::discord::poise_structs::{Context, Error};
use crate::utility::reply::reply_with_args;

async fn universe_of(ctx: &Context<'_>) -> Result<ObjectId, Error> {
    let guild_id = ctx.guild_id().ok_or("theft__server_not_found")?;
    Ok(get_server_by_id(guild_id.get()).await?.ok_or("theft__server_not_found")?.universe_id)
}

/// Contenants de l'univers : `(id, « nom — lieu »)` (le lieu n'est lu que pour les 25 retenus).
async fn container_choices(universe_id: ObjectId, partial: &str) -> Result<Vec<(ObjectId, String)>, Error> {
    let needle = partial.trim().to_lowercase();
    let mut out = Vec::new();
    for tool in Tool::get_containers(universe_id).await? {
        let Some(id) = tool._id else { continue };
        let place = crate::database::places::get_place_by_category_id(universe_id, tool.category_id).await?.map(|p| p.name).unwrap_or_default();
        let lock = if tool.protected { " 🔒" } else { "" };
        let label = format!("{} — {place}{lock}", tool.name);
        if label.to_lowercase().contains(&needle) || id.to_hex() == partial.trim() {
            out.push((id, label));
        }
        if out.len() >= 25 {
            break;
        }
    }
    Ok(out)
}

async fn autocomplete_container(ctx: Context<'_>, partial: &str) -> Vec<serenity::AutocompleteChoice> {
    let Ok(universe_id) = universe_of(&ctx).await else { return vec![] };
    container_choices(universe_id, partial).await.map(|c| crate::trade::matching_choices(c, "")).unwrap_or_default()
}

/// Protège (ou non) un contenant du vol (Admin uniquement).
#[poise::command(slash_command, guild_only, required_permissions = "ADMINISTRATOR", rename = "item_protect")]
pub async fn item_protect(ctx: Context<'_>, #[autocomplete = "autocomplete_container"] container: String, protected: bool) -> Result<(), Error> {
    ctx.defer_ephemeral().await?;
    let universe_id = universe_of(&ctx).await?;
    let tool_id = ObjectId::parse_str(container.trim()).map_err(|_| "theft__target_not_found")?;
    let tool = crate::theft::service::set_container_protected(universe_id, ctx.author().id.get(), tool_id, protected).await?;
    let mut args = FluentArgs::new();
    args.set("name", tool.name);
    let key = if protected { "theft__container_protected" } else { "theft__container_unprotected" };
    reply_with_args(ctx, Ok(key), Some(args)).await?;
    Ok(())
}
