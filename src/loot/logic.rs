use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use serenity::all::{Http, UserId, Color, CreateMessage, CreateInteractionResponse, CreateInteractionResponseMessage};
use once_cell::sync::Lazy;
use tokio::sync::Mutex;
use fluent::FluentArgs;
use crate::database::loot::PlayerLoot;
use crate::database::db_client::get_db_client;
use crate::database::inventory::{Inventory, HolderType};
use crate::database::items::get_item_by_name;
use crate::database::universe::get_universe_by_id;
use crate::translation::get_by_locale;
use crate::utility::timer::{self, Timer};
use crate::utility::carousel::{CarouselConfig, CarouselPage, create_carousel_embed, create_carousel_components, paginate_text};

pub static LOOTS: Lazy<Arc<Mutex<Vec<PlayerLoot>>>> = Lazy::new(|| Arc::new(Mutex::new(vec![])));
/// Minuteur unique de la file des loots (voir [`crate::utility::timer`]).
pub static LOOT_TIMER: Lazy<Timer> = Lazy::new(|| Timer::new("loot"));
pub static HTTP_CLIENT: Lazy<Arc<Mutex<Option<Arc<Http>>>>> = Lazy::new(|| Arc::new(Mutex::new(None)));

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// Sépare les loots terminés (`end_timestamp <= now`) de ceux encore en cours.
fn split_finished_loots(loots: Vec<PlayerLoot>, now: u64) -> (Vec<PlayerLoot>, Vec<PlayerLoot>) {
    loots.into_iter().partition(|l| l.end_timestamp <= now)
}

/// Délai avant la fin du loot le plus proche, `None` si la file est vide.
fn next_loot_delay(loots: &[PlayerLoot], now: u64) -> Option<u64> {
    loots.iter().map(|l| l.end_timestamp.saturating_sub(now)).min()
}

fn loot_job() -> timer::Job {
    timer::job(process_due_loots)
}

/// Un univers finalise ses loots un par un, sans jamais retarder ceux des autres (audit n°6, V6).
static TURNS: crate::utility::keyed::Locks<mongodb::bson::oid::ObjectId> = crate::utility::keyed::Locks::new();

/// Confie les loots échus à une tâche par univers et retourne le délai avant le prochain.
async fn process_due_loots() -> Option<u64> {
    let mut loots = LOOTS.lock().await;
    let (finished, pending) = split_finished_loots(std::mem::take(&mut *loots), now_secs());
    *loots = pending;
    let mut by_universe: std::collections::HashMap<_, Vec<PlayerLoot>> = Default::default();
    for loot in finished {
        by_universe.entry(loot.universe_id).or_default().push(loot);
    }
    for (universe_id, due) in by_universe {
        tokio::spawn(async move {
            let _turn = TURNS.lock(universe_id).await;
            finalize_all(due).await;
        });
    }
    next_loot_delay(&loots, now_secs())
}

async fn requeue(loot: PlayerLoot) {
    let delay = loot.end_timestamp.saturating_sub(now_secs());
    LOOTS.lock().await.push(loot);
    LOOT_TIMER.schedule(delay, loot_job());
}

async fn finalize_all(due: Vec<PlayerLoot>) {
    for loot in due {
        match finalize_loot(loot.clone()).await {
            // Règle de fin en panne : remis dans la file.
            Ok(Some(later)) => requeue(later).await,
            Ok(None) => {}
            Err(e) => {
                eprintln!("[loot] cannot finalize a loot: {e:?}");
                // Erreur de la base (passagère) : remis en file un peu plus tard, sans retarder les
                // autres. Les autres refus (déjà livré, recette disparue) ne se répètent pas.
                if e.downcast_ref::<mongodb::error::Error>().is_some() {
                    tokio::spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_secs(timer::RETRY_SECS)).await;
                        requeue(loot).await;
                    });
                }
            }
        }
    }
}

/// Finalise un farm échu. `Some` : la livraison est remise à plus tard, la récolte est gardée et
/// reportée (à remettre dans la file).
async fn finalize_loot(mut loot: PlayerLoot) -> Result<Option<PlayerLoot>, crate::discord::poise_structs::Error> {
    let is_late = timer::is_late(loot.end_timestamp, now_secs());
    let character = crate::database::characters::get_character_by_user_id(loot.universe_id, loot.user_id).await?
        .ok_or("loot_table__character_not_found")?;
    let mut inventory_ids = Vec::new();
    let mut given: Vec<(String, u64)> = Vec::new();
    // Même butin avec les identifiants, pour le journal.
    let mut given_ids: Vec<(mongodb::bson::oid::ObjectId, String, u64)> = Vec::new();

    let client = get_db_client().await;
    let mut session = client.start_session().await?;
    session.start_transaction().await?;

    let result: Result<(), crate::discord::poise_structs::Error> = async {
        // Production des items
        for (item_name, quantity) in crate::loot::service::count_items(loot.items.iter().cloned()) {
            let known = loot.item_ids.iter().find(|(name, _)| *name == item_name).map(|(_, id)| *id);
            let item = match known {
                Some(id) => crate::database::items::get_item_by_id(loot.universe_id, id).await?,
                None => get_item_by_name(loot.universe_id, &item_name).await?,
            };
            if let Some(item) = item {
                let item_name = item.item_name.clone();
                let inv_id = Inventory::add_item_to_inventory_with_session(
                    &mut session,
                    loot.universe_id,
                    character._id,
                    HolderType::Character,
                    item._id,
                    quantity
                ).await?;
                inventory_ids.push(format!("{}:{}:{}", inv_id.to_hex(), item_name, quantity));
                given.push((item_name.clone(), quantity));
                given_ids.push((item._id, item_name.clone(), quantity));
            }
        }

        // Marquer comme fini et supprimer de la DB
        loot.is_finished = true;
        let removed = loot.remove_with_session(&mut session).await?;
        timer::ensure_claimed(removed.deleted_count)?;
        Ok(())
    }.await;

    match result {
        Ok(_) => {
            crate::trade::service::commit(&mut session).await?;
            given_ids
                .iter()
                .fold(crate::audit::Audit::new(loot.universe_id, "farm.done").by_named(loot.user_id, character.name.clone()).at_position_of(loot.user_id), |a, (id, name, n)| {
                    a.named_item(Some(*id), name.clone(), *n, Some(crate::audit::Dir::In))
                })
                .detail("late", is_late)
                .record();
            // Avant l'évènement : l'activité relit l'état du farm et affiche ce butin.
            crate::activity::farm_results::record(loot.universe_id, loot.user_id, given, chrono::Utc::now().timestamp() as u64);
            crate::activity::events::notify_player(crate::activity::events::EventKind::FarmUpdated, loot.universe_id, loot.user_id);
        }
        Err(e) => {
            session.abort_transaction().await?;
            return Err(e);
        }
    }

    // Notifier l'utilisateur (sauf s'il a l'activité ouverte : elle l'affiche déjà)
    if crate::activity::online::is_online(loot.universe_id, loot.user_id) {
        return Ok(None);
    }
    // Message privé en tâche de fond : les farms suivants n'attendent pas Discord.
    let Some(http) = HTTP_CLIENT.lock().await.clone() else { return Ok(None) };
    tokio::spawn(async move {
        let Ok(Some(universe)) = get_universe_by_id(loot.universe_id).await else { return };
        let locale = "fr"; // Default to fr for DMs for now, or we could try to get it from somewhere
        let Ok((embed, components)) = create_loot_finished_page(
            0,
            &inventory_ids,
            &universe.name,
            &character.name,
            is_late,
            locale,
            Some(loot.universe_id)
        ).await else { return };

        let _ = UserId::new(loot.user_id).direct_message(&http, CreateMessage::new().embed(embed).components(components)).await;
    });

    Ok(None)
}

pub async fn create_loot_finished_page(
    page_idx: usize,
    items_data: &[String],
    universe_name: &str,
    character_name: &str,
    is_late: bool,
    locale: &str,
    universe_id: Option<mongodb::bson::oid::ObjectId>,
) -> Result<(serenity::all::CreateEmbed, Vec<serenity::all::CreateActionRow>), crate::discord::poise_structs::Error> {
    let mut items_text = Vec::new();
    
    // Sort items by name for consistent display
    let mut sorted_items = items_data.to_vec();
    sorted_items.sort_by(|a, b| {
        let name_a = a.split(':').nth(1).unwrap_or("");
        let name_b = b.split(':').nth(1).unwrap_or("");
        name_a.cmp(name_b)
    });

    for item_data in sorted_items {
        let parts: Vec<&str> = item_data.split(':').collect();
        if parts.len() == 3 {
            let id = parts[0];
            let item_name = parts[1];
            let quantity = parts[2].parse::<u64>().unwrap_or(1);

            items_text.push(format!("- {}x {} (ID: `{}`)", quantity, item_name, id));
        }
    }

    // Pagination logic
    let items_per_page = 15;
    let empty_msg = get_by_locale(locale, "loot_table__empty_loot", None, None);
    let pages = paginate_text(&items_text, items_per_page, &empty_msg);
    
    let total_pages = pages.len();
    let current_page = page_idx.min(total_pages - 1);

    // Build the page
    let mut args = FluentArgs::new();
    args.set("universe", universe_name);
    args.set("character", character_name);
    
    let mut footer_args = FluentArgs::new();
    footer_args.set("current", current_page + 1);
    footer_args.set("total", total_pages);

    let title = get_by_locale(locale, "loot_table__loot_finished_title", None, None);
    let description_key = if is_late { "loot_table__loot_finished_late_message" } else { "loot_table__loot_finished_message" };
    
    // We want the description to include the items for the current page
    let base_description = get_by_locale(locale, description_key, None, Some(&args));
    let description = format!("{}\n\n{}", base_description, pages[current_page]);

    let carousel_page = CarouselPage {
        title,
        description,
        fields: vec![],
        footer: get_by_locale(locale, "inventory__page_footer", None, Some(&footer_args)),
        color: Color::from_rgb(0, 255, 0),
    };

    let carousel_config = CarouselConfig {
        prefix: "loot_res".to_string(),
        current_page,
        total_pages,
        metadata: vec![
            universe_name.to_string(),
            character_name.to_string(),
            is_late.to_string(),
            items_data.join(","),
            universe_id.map(|id| id.to_hex()).unwrap_or_default()
        ],
    };

    let embed = create_carousel_embed(carousel_page);
    let components = create_carousel_components(carousel_config, locale);

    Ok((embed, components))
}

pub async fn handle_loot_carousel_interaction(
    ctx: serenity::all::Context,
    component: serenity::all::ComponentInteraction,
    universe_name: &str,
    character_name: &str,
    is_late: bool,
    items_data_raw: &str,
    page: usize,
    universe_id_str: Option<&str>,
) -> Result<(), crate::discord::poise_structs::Error> {
    let items_data: Vec<String> = items_data_raw.split(',').map(|s| s.to_string()).collect();
    
    let universe_id = universe_id_str.and_then(|id| mongodb::bson::oid::ObjectId::parse_str(id).ok());

    let (embed, components) = create_loot_finished_page(
        page,
        &items_data,
        universe_name,
        character_name,
        is_late,
        component.locale.as_str(),
        universe_id
    ).await?;

    component.create_response(&ctx, CreateInteractionResponse::UpdateMessage(
        CreateInteractionResponseMessage::new()
            .embed(embed)
            .components(components)
    )).await?;

    Ok(())
}

/// Met en file une fouille **déjà enregistrée** en base (dans la transaction du tirage).
pub async fn queue_loot(http: Arc<Http>, player_loot: PlayerLoot) {
    {
        let mut http_client = HTTP_CLIENT.lock().await;
        if http_client.is_none() {
            *http_client = Some(http);
        }
    }
    LOOTS.lock().await.push(player_loot.clone());
    // Ne repousse jamais un réveil plus proche déjà prévu pour un autre loot.
    LOOT_TIMER.schedule(player_loot.end_timestamp.saturating_sub(now_secs()), loot_job());
    crate::activity::events::notify_player(crate::activity::events::EventKind::FarmUpdated, player_loot.universe_id, player_loot.user_id);
}

pub async fn stop_loot(universe_id: mongodb::bson::oid::ObjectId, user_id: u64) -> Result<Option<PlayerLoot>, crate::discord::poise_structs::Error> {
    let mut removed_loot = None;
    {
        let mut loots = LOOTS.lock().await;
        if let Some(pos) = loots.iter().position(|l| l.user_id == user_id && l.universe_id == universe_id) {
            removed_loot = Some(loots.remove(pos));
        }
    }

    if let Some(loot) = &removed_loot {
        let _ = loot.remove().await;
    } else {
        if let Ok(Some(loot)) = PlayerLoot::get_by_user_id(universe_id, user_id).await {
            let _ = loot.remove().await;
            removed_loot = Some(loot);
        }
    }
    if let Some(loot) = &removed_loot {
        crate::activity::events::notify_player(crate::activity::events::EventKind::FarmUpdated, universe_id, user_id);
        // Le butin tiré est perdu : seul son volume est noté.
        crate::audit::Audit::new(universe_id, "farm.stop").by(user_id).at_position_of(user_id).detail_n("lost_items", loot.items.iter().map(|(_, n)| n).sum::<u64>()).record();
    }

    Ok(removed_loot)
}

/// Recharge la file des loots depuis la base. Appelé à chaque `ready` Discord, donc aussi après
/// une reconnexion : l'ancien minuteur est arrêté, le traitement éventuellement en cours se termine
/// d'abord, et chaque loot n'est finalisé qu'une fois.
pub async fn setup() -> bool {
    LOOT_TIMER.stop();
    let _exclusive = LOOT_TIMER.exclusive().await;
    // Gardé jusqu'au remplacement de la file : un loot lancé pendant la relecture n'est pas perdu.
    let mut loots = LOOTS.lock().await;

    let all = match PlayerLoot::get_all_active().await {
        Ok(all) => all,
        Err(e) => {
            eprintln!("Impossible d'initialiser la file de loot : {:?}", e);
            // On reprend la file en mémoire telle quelle plutôt que de tout arrêter.
            LOOT_TIMER.restart(next_loot_delay(&loots, now_secs()), loot_job());
            return false;
        }
    };

    // Ceux terminés pendant que le bot était éteint sont échus : le minuteur les finalise tout de
    // suite, univers par univers, comme les autres.
    *loots = all;
    LOOT_TIMER.restart(next_loot_delay(&loots, now_secs()), loot_job());
    println!("File de loot initialisée ({} loot(s) en attente).", loots.len());
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use mongodb::bson::oid::ObjectId;

    fn loot_ending_at(end: u64) -> PlayerLoot {
        PlayerLoot {
            _id: None,
            universe_id: ObjectId::new(),
            user_id: end,
            server_id: 1,
            items: vec![], item_ids: vec![],
            start_timestamp: 0,
            end_timestamp: end,
            is_finished: false,
        }
    }

    #[test]
    fn finished_loots_are_separated_from_pending_ones() {
        let (finished, pending) = split_finished_loots(vec![loot_ending_at(10), loot_ending_at(20), loot_ending_at(30)], 20);
        assert_eq!(finished.iter().map(|l| l.end_timestamp).collect::<Vec<_>>(), vec![10, 20]);
        assert_eq!(pending.iter().map(|l| l.end_timestamp).collect::<Vec<_>>(), vec![30]);
    }

    #[test]
    fn the_next_wake_up_targets_the_earliest_loot() {
        // L'ordre d'ajout ne compte pas : un loot ajouté après mais plus court passe devant.
        let loots = [loot_ending_at(500), loot_ending_at(150), loot_ending_at(300)];
        assert_eq!(next_loot_delay(&loots, 100), Some(50));
    }

    #[test]
    fn an_overdue_loot_wakes_up_immediately() {
        assert_eq!(next_loot_delay(&[loot_ending_at(90)], 100), Some(0));
    }

    #[test]
    fn no_loot_means_no_wake_up() {
        assert_eq!(next_loot_delay(&[], 100), None);
    }
}
