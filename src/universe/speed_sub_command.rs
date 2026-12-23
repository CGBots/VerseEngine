//! `/univers vitesse` : vitesse du temps de l'univers, comme « Réglages de l'univers » dans
//! l'activité (mêmes bornes, même entrée du journal, mêmes suites). Le point zéro ne change pas.

use crate::database::universe::{get_universe_by_server_id, set_time_settings, Universe};
use crate::discord::poise_structs::{Context, Error};
use crate::provisioning::universe::TIME_MODIFIER_RANGE;
use crate::utility::reply::reply_with_args;
use chrono::Utc;
use fluent::FluentArgs;

/// Changements de vitesse par univers : deux de suite, puis un toutes les 10 secondes.
static CHANGES: std::sync::LazyLock<crate::activity::ratelimit::RateLimiter> = std::sync::LazyLock::new(|| crate::activity::ratelimit::RateLimiter::new(2, 0.1));

#[poise::command(slash_command, rename = "universe_speed", required_permissions = "ADMINISTRATOR", guild_only)]
pub async fn speed(ctx: Context<'_>, #[min = 1] #[max = 10000] percent: u32) -> Result<(), Error> {
    let guild_id = ctx.guild_id().ok_or("travel__server_not_found")?.get();
    let before = get_universe_by_server_id(guild_id).await?.ok_or("travel__server_not_found")?;
    let after = change_speed(before, percent, ctx.author().id.get()).await?;

    let (origin, phase_secs) = crate::universe::time::universe_time_params(&after).ok_or("universe_time__invalid_modifier")?;
    let (hours, minutes, phase) = crate::universe::time::time_of_day(Utc::now().timestamp().max(0) as u64, origin, phase_secs);
    let mut args = FluentArgs::new();
    args.set("speed", percent.to_string());
    args.set("day", crate::universe::time::day_length_text(phase_secs));
    args.set("time", format!("{hours:02}:{minutes:02}"));
    args.set("phase", crate::translation::get(ctx, phase.get_message_key(), None, None));
    let _ = reply_with_args(ctx, Ok("universe_speed__changed"), Some(args)).await;
    Ok(())
}

/// Enregistre la vitesse (en %) et prévient tout ce qui en dépend. Sans effet si elle est déjà réglée.
async fn change_speed(before: Universe, percent: u32, by: u64) -> Result<Universe, Error> {
    if !TIME_MODIFIER_RANGE.contains(&percent) {
        return Err("universe_speed__invalid".into());
    }
    if percent == before.global_time_modifier {
        return Ok(before);
    }
    // Chaque changement recalcule les voyages en cours : un par tranche de quelques secondes (D4).
    CHANGES.check(&before.universe_id.to_hex()).map_err(|_| "universe_speed__too_fast")?;
    let mut after = before.clone();
    after.global_time_modifier = percent;
    set_time_settings(after.universe_id, percent, after.time_origin_timestamp).await?;
    if let Some(entry) = crate::activity::universe_settings::settings_audit(&before, &after, by) {
        entry.record();
    }
    crate::universe::time::after_time_change(after.universe_id, true);
    crate::activity::events::notify_universe_updated(after.universe_id);
    Ok(after)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mongodb::bson::{doc, oid::ObjectId};

    #[test]
    fn discord_offers_the_same_range_as_the_activity() {
        let p = &speed().parameters[0];
        let mut option = serenity::all::CreateCommandOption::new(serenity::all::CommandOptionType::Integer, "p", "p");
        option = (p.type_setter.unwrap())(option);
        let json = serde_json::to_value(option).unwrap();
        assert_eq!(json["min_value"].as_f64(), Some(*TIME_MODIFIER_RANGE.start() as f64));
        assert_eq!(json["max_value"].as_f64(), Some(*TIME_MODIFIER_RANGE.end() as f64));
    }

    #[tokio::test]
    #[ignore = "integration test: needs a running MongoDB (MONGODB_* env vars); run with --ignored"]
    async fn speed_is_saved_and_time_zero_kept() {
        let id = ObjectId::new();
        let universes = crate::database::db_client::get_db_client().await.database(crate::database::db_namespace::VERSEENGINE_DB_NAME).collection::<mongodb::bson::Document>("universes");
        universes
            .insert_one(doc! {"_id": id, "name": "Speed test", "creator_id": "1", "global_time_modifier": "100", "time_origin_timestamp": "5000", "creation_timestamp": "0"})
            .await
            .unwrap();
        let read = || async { crate::database::universe::get_universe_by_id(id).await.unwrap().unwrap() };
        let refused = change_speed(read().await, 0, 1).await.map(|_| ()).map_err(|e| e.to_string());
        let result = change_speed(read().await, 250, 1).await.map(|u| u.global_time_modifier).map_err(|e| e.to_string());
        let saved = read().await;
        universes.delete_one(doc! {"_id": id}).await.unwrap();
        assert_eq!(refused, Err("universe_speed__invalid".to_string()));
        assert_eq!(result, Ok(250));
        assert_eq!((saved.global_time_modifier, saved.time_origin_timestamp), (250, 5000));
    }
}
