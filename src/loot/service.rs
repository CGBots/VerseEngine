//! # Service de farm (fouille) partagé
//!
//! Logique de `/loot search` et `/loot stop`, sans `poise::Context` : la commande slash et l'API
//! de l'activité appellent ces mêmes fonctions. Le tirage (`LootTable::roll`), les temps de
//! recharge, les stocks et l'exclusion avec le voyage et le craft sont donc identiques.
//!
//! Les erreurs sont des clés Fluent (`loot_table__…`).

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use fluent::FluentArgs;
use futures::TryStreamExt;
use mongodb::bson::oid::ObjectId;
use serenity::all::{ChannelId, CreateMessage, Http};

use crate::database::characters::get_character_by_user_id;
use crate::database::db_client::{get_db_client, is_transient};
use crate::database::inventory::{HolderType, Inventory};
use crate::database::items::get_item_by_name;
use crate::database::loot::PlayerLoot;
use crate::database::loot_tables::{get_loot_table_by_channel_id_with_session, LootTable};
use crate::database::places::get_place_by_category_id;
use crate::database::server::get_server_by_id;
use crate::database::travel::{get_group_of_user, SpaceType};
use crate::database::universe::get_servers_from_universe;
use crate::discord::poise_structs::Error;
use crate::loot::logic::{queue_loot, stop_loot};
use crate::loot::Haul;
use crate::occupation::{self, Occupation};
use crate::translation::get_by_locale;

/// Où fouiller : les tables de butin du salon et de sa catégorie.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FarmSpot {
    /// Salon de la commande slash et sa catégorie parente.
    Channel { channel_id: u64, category_id: Option<u64> },
    /// Position du joueur (activité) : dans un lieu, la table de sa catégorie et celle de son
    /// salon central s'il en a un ; sur une route, la table du salon de la route.
    Position,
}

/// Une ligne du butin obtenu immédiatement.
#[derive(Debug, Clone, PartialEq)]
pub enum LootLine {
    Given { item_name: String, quantity: u64, inventory_id: Option<ObjectId> },
    /// Nom présent dans la table mais aucun objet de ce nom dans l'univers.
    UnknownItem { item_name: String, quantity: u64 },
    DatabaseError { item_name: String, quantity: u64, error: String },
}

/// Résultat d'une fouille.
#[derive(Debug, Clone, PartialEq)]
pub enum FarmOutcome {
    /// Fouille à délai : le butin sera livré à `end_timestamp`.
    Started { delay: u64, end_timestamp: u64 },
    /// Fouille instantanée : butin déjà dans l'inventaire.
    Looted(Vec<LootLine>),
    /// Temps de recharge de la zone pas encore écoulé.
    RateLimited { remaining_secs: u64 },
}

/// Secondes de recharge restantes pour un personnage, `None` si la zone peut être fouillée.
pub fn cooldown_remaining(rate_limit: Option<u64>, last_loot: Option<DateTime<Utc>>, now: DateTime<Utc>) -> Option<u64> {
    let limit = rate_limit?;
    let elapsed = now.signed_duration_since(last_loot?).num_seconds().max(0) as u64;
    (elapsed < limit).then(|| limit - elapsed)
}

/// Regroupe les objets trouvés par nom, triés.
pub fn count_items(lines: impl IntoIterator<Item = (String, u64)>) -> BTreeMap<String, u64> {
    let mut counts = BTreeMap::new();
    for (name, n) in lines {
        let total: &mut u64 = counts.entry(name).or_insert(0);
        *total = total.saturating_add(n);
    }
    counts
}

async fn resolve_spot(universe_id: ObjectId, user_id: u64, spot: FarmSpot) -> Result<(Option<u64>, Option<u64>), Error> {
    match spot {
        FarmSpot::Channel { channel_id, category_id } => Ok((Some(channel_id), category_id)),
        FarmSpot::Position => {
            let group = get_group_of_user(universe_id, user_id).await?.ok_or("loot_table__character_not_found")?;
            match group.actual_space_type {
                SpaceType::Road => Ok((Some(group.actual_space_id), None)),
                SpaceType::Place => {
                    let central = get_place_by_category_id(universe_id, group.actual_space_id).await?.and_then(|p| p.central_channel_id);
                    Ok((central, Some(group.actual_space_id)))
                }
            }
        }
    }
}

/// Table vidée par le tirage : prévient les salons de log de l'univers.
async fn log_emptied_table(http: &Http, universe_id: ObjectId, table_channel_id: u64, locale: &str) -> Result<(), Error> {
    let mut servers = get_servers_from_universe(&universe_id).await?;
    let mut args = FluentArgs::new();
    args.set("channel_id", table_channel_id);
    let content = get_by_locale(locale, "loot_table__deleted_log", None, Some(&args));
    while let Some(server) = servers.try_next().await? {
        if let Some(log) = server.log_channel_id {
            let _ = ChannelId::new(log.id).send_message(http, CreateMessage::new().content(content.clone())).await;
        }
    }
    Ok(())
}

/// Tire une table et met à jour son état (stocks, dernière fouille). Retourne les objets tirés,
/// le délai de la table et la table à réécrire (`None` si rien n'a changé).
fn roll_table(character_key: &str, mut table: LootTable) -> (Haul, u64, Option<LootTable>) {
    let delay = table.delay.unwrap_or(0);
    let (items, updated) = table.roll();
    if table.entries.is_empty() {
        return (items, delay, Some(table));
    }
    if updated || table.rate_limit.is_some() {
        if table.rate_limit.is_some() {
            let mut last = table.last_loot.take().unwrap_or_default();
            last.insert(character_key.to_string(), Utc::now());
            table.last_loot = Some(last);
        }
        return (items, delay, Some(table));
    }
    (items, delay, None)
}

/// Réécrit (ou supprime, si vide) les tables modifiées par le tirage.
async fn save_tables(session: &mut mongodb::ClientSession, tables: &[LootTable]) -> Result<(), Error> {
    for table in tables {
        if table.entries.is_empty() {
            table.delete_with_session(session).await?;
        } else {
            table.save_roll_with_session(session).await?;
        }
    }
    Ok(())
}

/// Ce qu'un tirage a donné, avant d'être livré.
enum Drawn {
    /// Recharge pas encore écoulée : rien n'est écrit.
    RateLimited(u64),
    /// Objets tirés, délai, et salons des tables vidées (à signaler après la validation).
    Items { looted: Haul, delay: u64, emptied: Vec<u64> },
}

async fn table_in_session(session: &mut mongodb::ClientSession, universe_id: ObjectId, id: Option<u64>, key: &'static str) -> Result<Option<LootTable>, Error> {
    let Some(id) = id else { return Ok(None) };
    get_loot_table_by_channel_id_with_session(session, universe_id, id).await.map_err(|e| {
        if e.contains_label(mongodb::error::TRANSIENT_TRANSACTION_ERROR) {
            return Error::from(e);
        }
        eprintln!("Error fetching loot table for universe {universe_id} and channel {id}: {e:?}");
        Error::from(key)
    })
}

/// Relit et tire les tables du salon et de la catégorie **dans la transaction**, puis écrit leur
/// nouvel état. Deux fouilles simultanées lisent la même table : la seconde à écrire entre en
/// conflit d'écriture, recommence et voit le stock baissé.
async fn draw_tables(
    session: &mut mongodb::ClientSession,
    universe_id: ObjectId,
    character_key: &str,
    (channel_id, category_id): (Option<u64>, Option<u64>),
    now: DateTime<Utc>,
) -> Result<Drawn, Error> {
    let channel_table = table_in_session(session, universe_id, channel_id, "loot_table__error_fetching_channel_table").await?;
    let category_table = table_in_session(session, universe_id, category_id, "loot_table__error_fetching_category_table").await?;
    let channel_drawn = channel_table.is_some();

    let mut looted = Vec::new();
    let mut delay = 0;
    let mut to_save = Vec::new();
    if let Some(table) = channel_table {
        let last = table.last_loot.as_ref().and_then(|l| l.get(character_key)).copied();
        if let Some(remaining_secs) = cooldown_remaining(table.rate_limit, last, now) {
            return Ok(Drawn::RateLimited(remaining_secs));
        }
        let (items, d, changed) = roll_table(character_key, table);
        delay = delay.max(d);
        looted.extend(items);
        to_save.extend(changed);
    }
    // La recharge d'une table ne se contourne jamais (décision du 23/12/2026) : une catégorie en
    // recharge n'est pas tirée, même si le salon a donné quelque chose, et la sienne ne repart pas.
    // La fouille n'est refusée que si aucune table n'a pu être tirée : un salon tiré sans succès
    // est une fouille vide, et sa recharge compte.
    if let Some(table) = category_table {
        let last = table.last_loot.as_ref().and_then(|l| l.get(character_key)).copied();
        match cooldown_remaining(table.rate_limit, last, now) {
            Some(remaining_secs) if !channel_drawn => return Ok(Drawn::RateLimited(remaining_secs)),
            Some(_) => {}
            None => {
                let (items, d, changed) = roll_table(character_key, table);
                delay = delay.max(d);
                looted.extend(items);
                to_save.extend(changed);
            }
        }
    }
    save_tables(session, &to_save).await?;
    let emptied = to_save.iter().filter(|t| t.entries.is_empty()).map(|t| t.channel_id).collect();
    Ok(Drawn::Items { looted, delay, emptied })
}

/// Fouille tirée, avant validation : résultat, salons des tables vidées, objets donnés (pour le
/// journal), farm à délai à mettre en file.
type Settled = (FarmOutcome, Vec<u64>, Vec<(ObjectId, String, u64)>, Option<PlayerLoot>);

/// Fouille la zone. Équivaut à `/loot search`.
///
/// # Errors
/// `loot_table__no_loot_found`, et les refus d'occupation ([`occupation::Busy::check`]).
pub async fn start(http: &Arc<Http>, guild_id: u64, user_id: u64, locale: &str, spot: FarmSpot) -> Result<FarmOutcome, Error> {
    let server = get_server_by_id(guild_id).await?.ok_or("loot_table__server_not_found")?;
    let universe_id = server.universe_id;

    // Vérification puis écriture sans qu'un autre départ du même joueur s'intercale.
    let _lock = occupation::lock(universe_id, user_id).await;
    occupation::ensure_free(universe_id, user_id, Occupation::Farm).await?;
    let character = get_character_by_user_id(universe_id, user_id).await?.ok_or("loot_table__character_not_found")?;
    let character_key = character._id.to_string();
    let (channel_id, category_id) = resolve_spot(universe_id, user_id, spot).await?;
    let now = Utc::now();
    let client = get_db_client().await;
    let mut session = client.start_session().await?;
    for attempt in 1..=crate::trade::service::TRANSACTION_ATTEMPTS {
        session.start_transaction().await?;
        let result: Result<Settled, Error> = async {
            let (looted, total_delay, emptied) = match draw_tables(&mut session, universe_id, &character_key, (channel_id, category_id), now).await? {
                Drawn::RateLimited(remaining_secs) => return Ok((FarmOutcome::RateLimited { remaining_secs }, vec![], vec![], None)),
                Drawn::Items { looted, delay, emptied } => (looted, delay, emptied),
            };
            // Rien trouvé : validé quand même, la recharge compte (audit n°5, E5).
            if looted.is_empty() {
                return Ok((FarmOutcome::Looted(vec![]), emptied, vec![], None));
            }
            if total_delay > 0 {
                let start = crate::craft::logic::now_secs();
                let items: crate::loot::Haul = count_items(looted).into_iter().collect();
                let mut item_ids = Vec::with_capacity(items.len());
                for (name, _) in &items {
                    item_ids.extend(get_item_by_name(universe_id, name).await?.map(|i| (name.clone(), i._id)));
                }
                let player_loot = PlayerLoot {
                    _id: None,
                    universe_id,
                    user_id,
                    server_id: guild_id,
                    items,
                    item_ids,
                    start_timestamp: start,
                    end_timestamp: start.saturating_add(total_delay),
                    is_finished: false,
                };
                player_loot.upsert_with_session(&mut session).await?;
                let outcome = FarmOutcome::Started { delay: total_delay, end_timestamp: player_loot.end_timestamp };
                return Ok((outcome, emptied, vec![], Some(player_loot)));
            }
            // Objets réellement donnés, pour le journal.
            let mut given: Vec<(ObjectId, String, u64)> = Vec::new();
            let mut lines = Vec::new();
            for (item_name, quantity) in count_items(looted) {
                match get_item_by_name(universe_id, &item_name).await {
                    Ok(Some(item)) => {
                        let inventory_id = match Inventory::add_item_to_inventory_with_session(&mut session, universe_id, character._id, HolderType::Character, item._id, quantity).await {
                            Ok(id) => Some(id),
                            // Conflit : toute la fouille recommence.
                            Err(e) if e.contains_label(mongodb::error::TRANSIENT_TRANSACTION_ERROR) => return Err(e.into()),
                            Err(e) => {
                                eprintln!("Error adding item to inventory for character {}: {e:?}", character._id);
                                None
                            }
                        };
                        given.push((item._id, item_name.clone(), quantity));
                        lines.push(LootLine::Given { item_name, quantity, inventory_id });
                    }
                    Ok(None) => lines.push(LootLine::UnknownItem { item_name, quantity }),
                    Err(e) => {
                        eprintln!("Error fetching item '{item_name}' for universe {universe_id}: {e:?}");
                        lines.push(LootLine::DatabaseError { item_name, quantity, error: e.to_string() });
                    }
                }
            }
            Ok((FarmOutcome::Looted(lines), emptied, given, None))
        }
        .await;

        let (outcome, emptied, given, queued) = match result {
            Ok(done) => done,
            Err(e) => {
                let _ = session.abort_transaction().await;
                if is_transient(&e) && attempt < crate::trade::service::TRANSACTION_ATTEMPTS {
                    tokio::time::sleep(std::time::Duration::from_millis(20 * attempt as u64)).await;
                    continue;
                }
                return Err(e);
            }
        };
        if let FarmOutcome::RateLimited { .. } = outcome {
            let _ = session.abort_transaction().await;
            return Ok(outcome);
        }
        match crate::trade::service::commit(&mut session).await {
            Ok(()) => {}
            Err(e) if e.contains_label(mongodb::error::TRANSIENT_TRANSACTION_ERROR) && attempt < crate::trade::service::TRANSACTION_ATTEMPTS => {
                tokio::time::sleep(std::time::Duration::from_millis(20 * attempt as u64)).await;
                continue;
            }
            Err(e) => return Err(e.into()),
        }

        if matches!(&outcome, FarmOutcome::Looted(lines) if lines.is_empty()) {
            return Err("loot_table__no_loot_found".into());
        }

        // Validé : file d'attente, journal, puis seulement les messages Discord.
        match &outcome {
            FarmOutcome::Started { delay, .. } => {
                if let Some(player_loot) = queued {
                    queue_loot(http.clone(), player_loot).await;
                }
                crate::audit::Audit::new(universe_id, "farm.start")
                    .by_named(user_id, character.name.clone())
                    .at_position_of(user_id)
                    .detail_n("delay_secs", *delay)
                    .record();
            }
            _ => {
                given
                    .iter()
                    .fold(crate::audit::Audit::new(universe_id, "farm.done").by_named(user_id, character.name.clone()).at_position_of(user_id), |a, (id, name, n)| {
                        a.named_item(Some(*id), name.clone(), *n, Some(crate::audit::Dir::In))
                    })
                    .detail("instant", true)
                    .record();
            }
        }
        for channel in emptied {
            if let Err(e) = log_emptied_table(http, universe_id, channel, locale).await {
                eprintln!("Error logging the emptied loot table {channel}: {e:?}");
            }
        }
        return Ok(outcome);
    }
    Err("loot_table__no_loot_found".into())
}

/// Arrête la fouille en cours (le butin tiré est perdu, comme `/loot stop`).
///
/// # Errors
/// `loot_table__not_in_loot`.
pub async fn stop(guild_id: u64, user_id: u64) -> Result<PlayerLoot, Error> {
    let server = get_server_by_id(guild_id).await?.ok_or("loot_table__server_not_found")?;
    stop_loot(server.universe_id, user_id).await?.ok_or_else(|| Error::from("loot_table__not_in_loot"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cooldown_counts_down_from_the_last_search() {
        let now = Utc::now();
        let ten_ago = now - chrono::Duration::seconds(10);
        assert_eq!(cooldown_remaining(Some(60), Some(ten_ago), now), Some(50));
        assert_eq!(cooldown_remaining(Some(10), Some(ten_ago), now), None, "elapsed exactly");
        assert_eq!(cooldown_remaining(Some(5), Some(ten_ago), now), None);
    }

    #[test]
    fn no_cooldown_without_limit_or_previous_search() {
        let now = Utc::now();
        assert_eq!(cooldown_remaining(None, Some(now), now), None);
        assert_eq!(cooldown_remaining(Some(60), None, now), None);
    }

    #[test]
    fn a_last_search_in_the_future_keeps_the_full_cooldown() {
        // Horloge décalée : jamais de soustraction négative.
        let now = Utc::now();
        assert_eq!(cooldown_remaining(Some(60), Some(now + chrono::Duration::seconds(30)), now), Some(60));
    }

    #[test]
    fn rolled_names_are_counted_and_sorted() {
        let names = [("b", 1), ("a", 1), ("b", 2)].map(|(n, q)| (n.to_string(), q));
        assert_eq!(count_items(names).into_iter().collect::<Vec<_>>(), vec![("a".to_string(), 1), ("b".to_string(), 3)]);
    }
}

#[cfg(test)]
mod audit3_tests {
    use super::*;
    use crate::database::db_namespace::SERVERS_COLLECTION_NAME;
    use crate::database::loot_tables::{LootTableEntry, LootTableItem};
    use crate::item::eco_test_support::{db, fake_discord, item, player, total, universe};
    use crate::test_support::{block_on, random_id};
    use mongodb::bson::{doc, Document};

    /// E2 (audit n°3) : une relique en un exemplaire, fouillée par 4 joueurs à quelques
    /// millisecondes d'écart, avec un salon de log (Discord lent) : elle ne sort qu'une fois.
    #[test]
    #[ignore = "needs MongoDB"]
    fn a_limited_stock_is_never_duplicated() {
        block_on(async {
            let http = fake_discord(200).await;
            for round in 0..5u64 {
                let (u, guild) = universe().await;
                db().await
                    .collection::<Document>(SERVERS_COLLECTION_NAME)
                    .update_one(doc! {"universe_id": u}, doc! {"$set": {"log_channel_id": mongodb::bson::to_bson(&crate::database::server::Id::from(77u64)).unwrap()}})
                    .await
                    .unwrap();
                let place = random_id() >> 8;
                let relic = item(u, "Relique").await;
                LootTable {
                    _id: None,
                    universe_id: u,
                    channel_id: place,
                    entries: vec![LootTableEntry::Item(LootTableItem { name: "Relique".into(), probability: 100.0, min: 1, max: 1, stock: Some(1), secret: false })],
                    raw_text: String::new(),
                    rate_limit: None,
                    delay: None,
                    last_loot: None,
                }
                .save_or_update()
                .await
                .unwrap();
                let mut users = vec![];
                for _ in 0..4 {
                    let id = random_id();
                    player(u, id, place).await;
                    users.push(id);
                }
                let runs = users.into_iter().enumerate().map(|(i, user)| {
                    let http = http.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_millis(i as u64 * (round + 1) * 15)).await;
                        start(&http, guild, user, "fr", FarmSpot::Position).await.map(|_| ()).map_err(|e| e.to_string())
                    })
                });
                let results = futures::future::join_all(runs).await;
                assert_eq!(total(u, relic).await, 1, "tour {round} : {results:?}");
                assert_eq!(results.iter().filter(|r| r.as_ref().unwrap().is_ok()).count(), 1, "{results:?}");
            }
        });
    }

    /// Audit n°5, E5 : une fouille sans trouvaille déclenche la recharge.
    #[test]
    #[ignore = "needs MongoDB"]
    fn an_empty_search_starts_the_cooldown() {
        block_on(async {
            let http = fake_discord(0).await;
            let (u, guild) = universe().await;
            let (user, place) = (random_id(), random_id());
            player(u, user, place).await;
            LootTable {
                _id: None,
                universe_id: u,
                channel_id: place,
                entries: vec![LootTableEntry::Item(LootTableItem { name: "Relique".into(), probability: 1e-9, min: 1, max: 1, stock: None, secret: false })],
                raw_text: String::new(),
                rate_limit: Some(86_400),
                delay: None,
                last_loot: None,
            }
            .save_or_update()
            .await
            .unwrap();
            assert_eq!(start(&http, guild, user, "fr", FarmSpot::Position).await.unwrap_err().to_string(), "loot_table__no_loot_found");
            assert!(matches!(start(&http, guild, user, "fr", FarmSpot::Position).await.unwrap(), FarmOutcome::RateLimited { .. }));
        });
    }

    async fn table(u: ObjectId, channel_id: u64, name: &str, probability: f64, rate_limit: Option<u64>, delay: Option<u64>) {
        let entries = vec![LootTableEntry::Item(LootTableItem { name: name.into(), probability, min: 1, max: 1, stock: None, secret: false })];
        LootTable { _id: None, universe_id: u, channel_id, entries, raw_text: String::new(), rate_limit, delay, last_loot: None }.save_or_update().await.unwrap();
    }

    /// Décision du 23/12/2026 : la recharge d'une table ne se contourne jamais, même si l'autre
    /// table de la fouille a donné quelque chose.
    #[test]
    #[ignore = "needs MongoDB"]
    fn no_table_skips_its_cooldown() {
        block_on(async {
            let http = fake_discord(0).await;
            const DAY: Option<u64> = Some(86_400);
            let spot = || FarmSpot::Channel { channel_id: 6, category_id: Some(5) };

            // Le salon donne toujours, la catégorie une fois par jour.
            let (u, guild) = universe().await;
            let user = random_id();
            player(u, user, 5).await;
            let (relic, stone) = (item(u, "Relique").await, item(u, "Caillou").await);
            table(u, 5, "Relique", 100.0, DAY, None).await;
            table(u, 6, "Caillou", 100.0, None, None).await;
            for _ in 0..10 {
                start(&http, guild, user, "fr", spot()).await.unwrap();
            }
            assert_eq!((total(u, relic).await, total(u, stone).await), (1, 10));

            // Catégorie seule : refusée pendant sa recharge.
            let elsewhere = FarmSpot::Channel { channel_id: 7, category_id: Some(5) };
            assert!(matches!(start(&http, guild, user, "fr", elsewhere).await.unwrap(), FarmOutcome::RateLimited { .. }));

            // Salon à recharge qui ne donne rien, catégorie en recharge : la fouille vide compte.
            table(u, 6, "Caillou", 1e-9, DAY, None).await;
            assert_eq!(start(&http, guild, user, "fr", spot()).await.unwrap_err().to_string(), "loot_table__no_loot_found");
            assert!(matches!(start(&http, guild, user, "fr", spot()).await.unwrap(), FarmOutcome::RateLimited { .. }));
        });
    }

    /// Audit n°6, E5 : un objet renommé pendant une fouille à délai est quand même livré.
    #[test]
    #[ignore = "needs MongoDB"]
    fn an_item_renamed_during_a_search_is_delivered() {
        block_on(async {
            let http = fake_discord(0).await;
            let (u, guild) = universe().await;
            let user = random_id();
            player(u, user, 5).await;
            let gem = item(u, "Gemme").await;
            table(u, 5, "Gemme", 100.0, None, Some(1)).await;
            assert!(matches!(start(&http, guild, user, "fr", FarmSpot::Position).await.unwrap(), FarmOutcome::Started { .. }));
            db().await.collection::<Document>(crate::database::db_namespace::ITEM_COLLECTION_NAME).update_one(doc! {"_id": gem}, doc! {"$set": {"item_name": "Rubis"}}).await.unwrap();
            for _ in 0..80 {
                if total(u, gem).await > 0 {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            assert_eq!(total(u, gem).await, 1);
        });
    }
}
