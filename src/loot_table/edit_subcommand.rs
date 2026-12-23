use serenity::all::{ChannelId, RoleId, Channel};
use crate::database::loot_tables::get_loot_table_by_channel_id;
use crate::loot_table::service::{check_entries, save_table};
use crate::database::places::get_place_by_category_id;
use crate::database::road::get_road_by_channel_id;
use crate::database::server::get_server_by_id;
use crate::discord::poise_structs::{Context, Error};
use crate::loot_table::execute_loot_table_modal;
use crate::utility::loot_table_parser::LootTableParser;
use crate::utility::reply::reply;

/// Administrateur du serveur, ou modérateur de l'univers.
fn may_edit(moderator_role: Option<u64>, permissions: Option<serenity::all::Permissions>, roles: &[RoleId]) -> bool {
    permissions.is_some_and(|p| p.administrator()) || moderator_role.is_some_and(|r| roles.contains(&RoleId::new(r)))
}

#[poise::command(slash_command, guild_only, rename = "loot_table_edit")]
pub async fn edit(
    ctx: Context<'_>,
    channel_id: ChannelId,
    rate_limit: Option<u64>,
    delay: Option<u64>,
) -> Result<(), Error> {
    let guild_id = ctx.guild_id().unwrap();
    let server = get_server_by_id(guild_id.get()).await?.ok_or("loot_table__server_not_found")?;

    let member = ctx.author_member().await.ok_or("loot_table__no_permission")?;
    if !may_edit(server.moderator_role_id.map(|r| r.id), member.permissions, &member.roles) {
        return Err("loot_table__no_permission".into());
    }

    let channel_id_u64 = channel_id.get();

    // Déterminer le type de cible: lieu (catégorie), route (canal) ou salon d'un lieu
    let mut is_valid_target = false;

    // 1. Est-ce une catégorie de lieu ?
    if get_place_by_category_id(server.universe_id, channel_id_u64).await?.is_some() {
        is_valid_target = true;
    }

    // 2. Est-ce un canal de route ?
    else if get_road_by_channel_id(server.universe_id, channel_id_u64).await?.is_some() {
        is_valid_target = true;
    }

    // 3. Est-ce un salon dans une catégorie de lieu ?
    else {
        if let Ok(Channel::Guild(guild_channel)) = ctx.serenity_context().http.get_channel(channel_id).await {
            if let Some(parent_id) = guild_channel.parent_id {
                if get_place_by_category_id(server.universe_id, parent_id.get()).await?.is_some() {
                    is_valid_target = true;
                }
            }
        }
    }

    if !is_valid_target {
        return Err("loot_table__target_not_found".into());
    }

    let existing_lt = get_loot_table_by_channel_id(server.universe_id, channel_id_u64).await?;
    let default_content = existing_lt.as_ref().map(|lt| lt.raw_text.clone()).unwrap_or_default();
    let existing_delay = existing_lt.as_ref().and_then(|lt| lt.delay);
    let existing_rate_limit = existing_lt.as_ref().and_then(|lt| lt.rate_limit);

    let delay = delay.or(existing_delay);
    let rate_limit = rate_limit.or(existing_rate_limit);

    let modal_result = match ctx {
        poise::Context::Application(app_ctx) => {
            execute_loot_table_modal(app_ctx, default_content).await?
        }
        _ => return Err("loot_table__slash_only".into()),
    };

    if let Some(modal_data) = modal_result {
        // Le formulaire a pu rester ouvert longtemps : droits relus à l'envoi (audit n°5).
        let guild = ctx.http().get_guild(guild_id).await?;
        let now = ctx.http().get_member(guild_id, ctx.author().id).await?;
        let rights = guild.roles.values().filter(|r| r.id.get() == guild_id.get() || now.roles.contains(&r.id)).fold(serenity::all::Permissions::empty(), |p, r| p | r.permissions);
        let owner = guild.owner_id == ctx.author().id;
        if (!owner && !may_edit(server.moderator_role_id.map(|r| r.id), Some(rights), &now.roles)) || crate::characters::ban::active(server.universe_id, ctx.author().id.get()).is_some() {
            return Err("loot_table__no_permission".into());
        }
        let entries = LootTableParser::parse(&modal_data.content, server.universe_id).await;
        match entries {
            Ok(entries) => {
                // Mêmes bornes que l'éditeur de l'activité (audit n°5, E1).
                if let Err(invalid) = check_entries(&entries, rate_limit, delay) {
                    let text = crate::translation::get(ctx, crate::activity::place_admin::rule_key(invalid.rule), None, None);
                    ctx.send(poise::CreateReply::default().content(text).ephemeral(true)).await?;
                    return Ok(());
                }
                // Même enregistrement que l'éditeur de l'activité (dernières fouilles conservées).
                save_table(server.universe_id, channel_id_u64, entries, modal_data.content, rate_limit, delay).await?;

                let _ = reply(ctx, Ok("loot_table__success")).await;
            }
            Err(e) => {
                if e.starts_with("loot_table__invalid_min_max:") {
                    let parts: Vec<&str> = e.strip_prefix("loot_table__invalid_min_max:").unwrap().split('|').collect();
                    if parts.len() == 2 {
                        let mut args = fluent::FluentArgs::new();
                        args.set("min", parts[0].to_string());
                        args.set("max", parts[1].to_string());
                        let _ = crate::utility::reply::reply_with_args(ctx, Err("loot_table__invalid_min_max".into()), Some(args)).await;
                        return Ok(());
                    }
                } else if e.starts_with("loot_table__invalid_item_name:") {
                    if let Some(name) = e.strip_prefix("loot_table__invalid_item_name:") {
                        let mut args = fluent::FluentArgs::new();
                        args.set("name", name.to_string());
                        let _ = crate::utility::reply::reply_with_args(ctx, Err("loot_table__invalid_item_name".into()), Some(args)).await;
                        return Ok(());
                    }
                }
                let _ = reply(ctx, Err(e.into())).await;
            }
        }
    }

    Ok(())
}
