use poise::{async_trait};
#[allow(unused_imports)]
use poise::serenity_prelude::all::{ChannelType, CreateChannel, Context, Guild, Ready};
use poise::serenity_prelude::{EventHandler};
#[cfg(test)] use crate::discord::connect_bot::TEST_PASSED;

#[allow(unused_imports)]
#[cfg(not(test))] use std::ops::Add;

#[allow(unused_imports)]
#[cfg(not(test))] use serenity::all::ActivityData;
use serenity::all::{CreateInteractionResponse, CreateInteractionResponseMessage, Interaction, Member};
use crate::characters::create_character_sub_command::{accept_character, choose_character_place, delete_character, handle_accept_character_modal, handle_character_creation_modal, modify_character, refuse_character, submit_character};
use crate::loot::logic::handle_loot_carousel_interaction;
use crate::characters::inventory_subcommand::handle_inventory_interaction;
use crate::recipe::create_subcommand::{approve_recipe, reject_recipe, modify_recipe_interaction};
use crate::item::create_item_subcommand::{approve_item, reject_item};
#[allow(unused_imports)]
use crate::translation::{apply_translations, tr};
use crate::tr_locale;
use crate::travel::start::{travel_from_handler};
use crate::database::server::get_server_by_id;
use crate::database::travel::SpaceType;
use crate::travel::logic::manage_roles;

/// The `Handler` struct serves as a placeholder or marker in this context.
///
/// This struct may be used to define behavior, facilitate functionality, or act as
/// a component in a larger system. Currently, it doesn't hold any data or
/// implement any methods but can be extended to include specific functionality
/// as required.
///
/// # Examples
///
/// Basic usage:
///
/// ```
/// let handler = Handler;
/// // Additional logic or functionality can be added here
/// ```
///
/// This structure can be customized and expanded as necessary to meet the needs
/// of the application.
pub struct Handler;
/// Ce qu'un arrêt du bot a pu laisser à moitié fait. Chaque étape peut être refaite sans risque.
/// Faux : au moins une est à recommencer.
#[cfg(not(test))]
async fn repair_after_a_stop(http: std::sync::Arc<serenity::all::Http>, bot: u64) -> bool {
    let mut done = true;
    // Tâches de création interrompues par un arrêt (import de carte) : tout est défait (I13).
    if let Err(e) = crate::provisioning::rollback_interrupted_jobs(&http).await {
        eprintln!("[provisioning] cannot roll back interrupted jobs: {e:?}");
        done = false;
    }
    // Routes à rôle → permissions individuelles (Q1, Q7). Idempotent, reprise au démarrage.
    if let Err(e) = crate::roads::migration::migrate_road_roles(&http).await {
        eprintln!("[road migration] failed: {e:?}");
        done = false;
    }
    // Joueurs laissés sans position par l'ancien défaut de `/travel_join` (audit n°6, V2).
    if let Err(e) = crate::travel::repair::place_lost_players(&http, bot).await {
        eprintln!("[travel repair] failed: {e:?}");
        done = false;
    }
    done
}

#[async_trait]
impl EventHandler for Handler {
    /// Le bot rejoint un serveur : les écrans d'import de l'activité relisent la liste.
    async fn guild_create(&self, _ctx: Context, _guild: serenity::all::Guild, is_new: Option<bool>) {
        if is_new == Some(true) {
            crate::activity::events::notify_servers_changed();
        }
    }

    /// Message d'un joueur : son salon `local` (effets d'objets) suit l'endroit où il écrit.
    async fn message(&self, ctx: Context, msg: serenity::all::Message) {
        crate::item::spot::on_message(&ctx, &msg).await;
    }

    /// Salon supprimé à la main : la propriété qui l'utilisait disparaît.
    async fn channel_delete(&self, _ctx: Context, channel: serenity::all::GuildChannel, _messages: Option<Vec<serenity::all::Message>>) {
        if let Err(e) = crate::property::service::on_channel_deleted(channel.id.get()).await {
            tracing::warn!(error = %e, "property: salon supprimé non traité");
        }
    }

    /// Catégorie renommée à la main : si c'est celle d'un lieu, le bot suit (MAP_EDIT_SPEC.md § 9).
    async fn channel_update(&self, ctx: Context, _old: Option<serenity::all::GuildChannel>, new: serenity::all::GuildChannel) {
        if new.kind == ChannelType::Category {
            let http = ctx.http.clone();
            tokio::spawn(crate::place::rename::on_discord_rename(http, crate::place::rename::RenameSource::Category, new.id.get(), new.name));
        }
    }

    /// Rôle renommé à la main : si c'est celui d'un lieu, le bot suit (MAP_EDIT_SPEC.md § 9).
    /// Un rôle modifié peut aussi changer ses permissions : droits des joueurs revérifiés.
    async fn guild_role_update(&self, ctx: Context, _old: Option<serenity::all::Role>, new: serenity::all::Role) {
        tokio::spawn(crate::activity::events::notify_access_changed(new.guild_id.get(), None));
        tokio::spawn(crate::place::rename::on_discord_rename(ctx.http.clone(), crate::place::rename::RenameSource::Role, new.id.get(), new.name));
    }

    /// Rôle supprimé : droits des joueurs du serveur revérifiés.
    async fn guild_role_delete(&self, _ctx: Context, guild_id: serenity::all::GuildId, _role: serenity::all::RoleId, _data: Option<serenity::all::Role>) {
        tokio::spawn(crate::activity::events::notify_access_changed(guild_id.get(), None));
    }

    /// Serveur modifié (propriétaire changé, par exemple) : droits revérifiés.
    async fn guild_update(&self, _ctx: Context, _old: Option<serenity::all::Guild>, new: serenity::all::PartialGuild) {
        tokio::spawn(crate::activity::events::notify_access_changed(new.id.get(), None));
    }

    /// Rôles d'un membre changés : ses droits sont revérifiés aussitôt (mode admin retiré s'il les perd).
    async fn guild_member_update(&self, _ctx: Context, _old: Option<Member>, _new: Option<Member>, event: serenity::all::GuildMemberUpdateEvent) {
        tokio::spawn(crate::activity::events::notify_access_changed(event.guild_id.get(), Some(event.user.id.get())));
    }

    /// Membre parti ou exclu : sa session d'activité est close à la vérification.
    async fn guild_member_removal(&self, _ctx: Context, guild_id: serenity::all::GuildId, user: serenity::all::User, _data: Option<Member>) {
        tokio::spawn(crate::activity::events::notify_access_changed(guild_id.get(), Some(user.id.get())));
    }

    /// Le bot quitte un serveur (ou en est retiré).
    /// Hors panne (`unavailable`), ses sessions d'activité sont closes, et le serveur est détaché de son univers s'il ne porte plus ni lieu
    /// ni route et n'est pas le dernier (`universe::removal`).
    async fn guild_delete(&self, _ctx: Context, incomplete: serenity::all::UnavailableGuild, _full: Option<serenity::all::Guild>) {
        if !incomplete.unavailable {
            let guild_id = incomplete.id.get();
            tokio::spawn(async move {
                // Avant le détachement : les connexions ouvertes se retrouvent par l'univers du serveur.
                crate::activity::events::close_guild(guild_id).await;
                crate::universe::removal::on_bot_removed(guild_id).await;
            });
        }
        crate::activity::events::notify_servers_changed();
    }

    ///  Handles the `ready` event in an asynchronous context for testing purposes.
    ///
    ///  This function is executed when the bot successfully connects to Discord
    ///  during tests. It logs a message indicating the bot's connection status
    ///  and modifies a shared `TEST_PASSED` Mutex to reflect that the event
    ///  handler has been executed.
    ///
    ///  # Arguments
    ///
    ///  * `self` - The instance of the struct this function is a part of.
    ///  * `_ctx` - The context of the event, which contains data and utilities
    ///             required for the event handling. It is not used in this function.
    ///  * `ready` - The `Ready` struct, which contains information about the
    ///              bot's connection, such as the bot user's details.
    ///
    ///  # Behavior
    ///
    ///  - Prints a message to the console confirming the bot's connection
    ///    and the associated bot user's name.
    ///  - Attempts to acquire a lock on the `TEST_PASSED` Mutex:
    ///       - If successful, it pushes `true` to the front of the linked list
    ///         inside the Mutex.
    ///       - If an error occurs while acquiring the lock, prints the error.
    ///
    ///  # Notes
    ///
    ///  - This function is conditionally compiled and will only be available
    ///    when the `test` configuration is enabled (e.g., during unit/integration tests).
    ///  - Ensure that the `TEST_PASSED` Mutex is properly initialized before use to
    ///    avoid runtime issues.
    ///  - Any errors encountered when locking the Mutex will only be logged to the
    ///    console; they are not propagated further.
    #[cfg(test)]
    async fn ready(&self, _ctx: Context, ready: Ready) {
        println!("{} is connected!", ready.user.name);
        match TEST_PASSED.lock(){
            Ok(mut mutex) => {mutex.push_front(true)}
            Err(e) => {println!("{:?}", e)}
        }
    }

    /// Discord fait attendre le bot (limite de débit) : la bibliothèque attend en silence ; on le
    /// journalise et l'import l'affiche.
    async fn ratelimit(&self, data: serenity::http::RatelimitInfo) {
        crate::provisioning::note_discord_wait(data.timeout, &data.path, data.global);
    }

    #[cfg(not(test))]
    async fn ready(&self, ctx: Context, ready: Ready) {
        println!("{} is connected!", ready.user.name);
        // Discord envoie `ready` à chaque nouvelle identification. Le démarrage ne se fait qu'une
        // fois : refait plus tard, il déferait un import en cours (audit n°6, V7) et arrêterait les
        // voyages (V4).
        static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if STARTED.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        // Files des voyages, crafts, farms, navettes et phases du jour : sans attendre Discord.
        use crate::utility::timer::until_ready;
        until_ready(crate::travel::logic::setup);
        until_ready(crate::craft::logic::setup);
        until_ready(crate::loot::logic::setup);
        until_ready(crate::shuttle::runner::setup);
        until_ready(crate::universe::time::setup_universal_time);
        // Réparations, recommencées tant que la base ou Discord ne répond pas (audit n°7, V7).
        let (http, bot) = (ctx.http.clone(), ready.user.id.get());
        until_ready(move || repair_after_a_stop(http.clone(), bot));
    }

    async fn interaction_create(&self, ctx: Context, interaction: Interaction) {
        // Les commandes sont comptées par poise (`connect_bot`).
        match &interaction {
            Interaction::Component(c) => crate::metrics::counters::component(c.user.id.get(), c.guild_id.map(|g| g.get())),
            Interaction::Modal(m) => crate::metrics::counters::component(m.user.id.get(), m.guild_id.map(|g| g.get())),
            _ => {}
        }
        if let Some(modal) = interaction.as_modal_submit() {
            let modal_data = modal.data.custom_id.as_str();
            // Les autres fenêtres sont attendues par leur commande (collecteur), déjà contrôlée.
            if modal_data != crate::characters::create_character_sub_command::ACCEPT_CHARACTER_MODAL_CUSTOM_ID
                && modal_data != crate::characters::create_character_sub_command::CHARACTER_MODAL_CUSTOM_ID
            {
                return;
            }
            let result = if refused_for_ban(modal.guild_id, modal.user.id.get(), modal_data).await {
                Err("ban__active".into())
            } else if modal_data == crate::characters::create_character_sub_command::ACCEPT_CHARACTER_MODAL_CUSTOM_ID {
                handle_accept_character_modal(ctx.clone(), modal.clone()).await
            } else {
                handle_character_creation_modal(ctx.clone(), modal.clone()).await
            };

            if let Err(e) = result {
                tracing::warn!(modal = modal_data, user = modal.user.id.get(), error = %e, "fenêtre refusée");
                let locale = modal.locale.as_str();
                let content = tr_locale!(locale, &e.to_string());
                let _ = modal.create_response(ctx, CreateInteractionResponse::Message(
                    CreateInteractionResponseMessage::new()
                        .content(content)
                        .ephemeral(true)
                )).await;
            }
            return;
        }

        match interaction.message_component(){
            None => {}
            Some(modal) => {
                let modal_data = modal.data.custom_id.as_str();
                let user_id = modal.user.id.get();
                let result = if refused_for_ban(modal.guild_id, user_id, modal_data).await { Err("ban__active".into()) } else { match modal_data {
                    "create_character__delete_character" => delete_character(ctx.clone(), modal.clone()).await,
                    "create_character__submit_character" => submit_character(ctx.clone(), modal.clone()).await,
                    "create_character__refuse_character" => refuse_character(ctx.clone(), modal.clone()).await,
                    "create_character__accept_character" => accept_character(ctx.clone(), modal.clone()).await,
                    "create_character__modify_character" => modify_character(ctx.clone(), modal.clone()).await,
                    "create_character__choose_place" => choose_character_place(ctx.clone(), modal.clone()).await,
                    "recipe__approve" => approve_recipe(ctx.clone(), modal.clone()).await,
                    "recipe__reject" => reject_recipe(ctx.clone(), modal.clone()).await,
                    "recipe__modify" => modify_recipe_interaction(ctx.clone(), modal.clone()).await,
                    "travel_destination_select" => travel_from_handler(ctx.clone(), modal.clone()).await,
                    _ => {
                        if modal_data.starts_with("item:") {
                            let parts: Vec<&str> = modal_data.split(':').collect();
                            if parts.len() == 3 {
                                // format: item:approve/reject:into_wiki
                                let action = parts[1];
                                let into_wiki = parts[2] == "true";
                                if action == "approve" {
                                    approve_item(ctx.clone(), modal.clone(), into_wiki).await
                                } else {
                                    reject_item(ctx.clone(), modal.clone(), into_wiki).await
                                }
                            } else {
                                return;
                            }
                        } else if modal_data.starts_with("inv:") {
                            let parts: Vec<&str> = modal_data.split(':').collect();
                            if parts.len() == 5 {
                                // format: inv:action:char_id:univ_id:page
                                let char_id = parts[2];
                                let univ_id = parts[3];
                                let page = parts[4].parse::<usize>().unwrap_or(0);
                                match ensure_own_character(char_id, univ_id, user_id).await {
                                    Ok(()) => handle_inventory_interaction(ctx.clone(), modal.clone(), char_id, univ_id, page).await,
                                    Err(e) => Err(e),
                                }
                            } else {
                                return;
                            }
                        } else if modal_data.starts_with("loot_res:") {
                            let parts: Vec<&str> = modal_data.split(':').collect();
                            if parts.len() >= 7 {
                                // format: loot_res:action:univ_name:char_name:is_late:items:page:univ_id
                                let univ_name = parts[2];
                                let char_name = parts[3];
                                let is_late = parts[4] == "true";
                                let items_raw = parts[5];
                                let page = parts[6].parse::<usize>().unwrap_or(0);
                                let univ_id = parts.get(7).copied();
                                handle_loot_carousel_interaction(ctx.clone(), modal.clone(), univ_name, char_name, is_late, items_raw, page, univ_id).await.map(|_| "")
                            } else {
                                return;
                            }
                        } else if modal_data.starts_with("item_lookup:") {
                            let parts: Vec<&str> = modal_data.split(':').collect();
                            if parts.len() == 5 {
                                // format: item_lookup:action:char_id:univ_id:page
                                let action = parts[1];
                                let char_id = parts[2];
                                let univ_id = parts[3];
                                let page = parts[4].parse::<usize>().unwrap_or(0);
                                match ensure_own_character(char_id, univ_id, user_id).await {
                                    Ok(()) => crate::item::lookup_subcommand::handle_lookup_interaction(ctx.clone(), modal.clone(), action, char_id, univ_id, page).await.map(|_| ""),
                                    Err(e) => Err(e),
                                }
                            } else {
                                println!("item_lookup: parts.len() = {}", parts.len());
                                return;
                            }
                        } else if modal_data.starts_with("item_consume:") {
                            let parts: Vec<&str> = modal_data.split(':').collect();
                            if parts.len() == 5 || parts.len() == 6 {
                                // format: item_consume:action:char_id:univ_id[:salon]:page (salon 0 : aucun)
                                let action = parts[1];
                                let char_id = parts[2];
                                let univ_id = parts[3];
                                let salon = if parts.len() == 6 { parts[4].parse::<u64>().ok().filter(|&c| c != 0) } else { None };
                                let page = parts[parts.len() - 1].parse::<usize>().unwrap_or(0);
                                match ensure_own_character(char_id, univ_id, user_id).await {
                                    Ok(()) => crate::item::consume_subcommand::handle_consume_interaction(ctx.clone(), modal.clone(), action, char_id, univ_id, salon, page).await.map(|_| ""),
                                    Err(e) => Err(e),
                                }
                            } else {
                                println!("item_consume: parts.len() = {}", parts.len());
                                return;
                            }
                        } else if modal_data.starts_with("item_place:") {
                            let parts: Vec<&str> = modal_data.split(":").collect();
                            if parts.len() == 6 {
                                // format: item_place:action:char_id:univ_id:immutable:page
                                let action = parts[1];
                                let char_id = parts[2];
                                let univ_id = parts[3];
                                let immutable = parts[4];
                                let page = parts[5].parse::<usize>().unwrap_or(0);
                                match ensure_own_character(char_id, univ_id, user_id).await {
                                    Ok(()) => crate::item::place_subcommand::handle_place_interaction(ctx.clone(), modal.clone(), action, char_id, univ_id, immutable, page).await.map(|_| ""),
                                    Err(e) => Err(e),
                                }
                            } else {
                                println!("item_place: parts.len() = {}", parts.len());
                                return;
                            }
                        } else if modal_data.starts_with("theft:") {
                            // Vol : Arrêter / Fermer les yeux (salon, message privé de la victime ;
                            // anciens S'opposer), menus de `/steal start`, panneau du voleur.
                            // Identifiants dans `theft::components` : valables après un redémarrage.
                            crate::theft::handle_component(&ctx, &modal).await.map(|_| "")
                        } else if modal_data.starts_with("property:") {
                            // Propriétés : Arrêter une effraction, Entrer par effraction, Expulser.
                            crate::property::handle_component(&ctx, &modal).await.map(|_| "")
                        } else if modal_data.starts_with("shop:") {
                            // Carrousel `/shop browse` : filtres dans l'identifiant.
                            crate::shop::handle_browse_component(&ctx, &modal).await.map(|_| "")
                        } else if modal_data.starts_with("shopadm:") {
                            // Carrousel `/adminshop search`.
                            if is_admin(&modal) { crate::shop::admin::handle_search_component(&ctx, &modal).await.map(|_| "") } else { Err("audit__admin_only".into()) }
                        } else if modal_data.starts_with("statadm:") {
                            // Carrousel `/stat liste`.
                            if is_admin(&modal) { crate::stats_admin::command::handle_list_component(&ctx, &modal).await.map(|_| "") } else { Err("audit__admin_only".into()) }
                        } else if modal_data.starts_with("audit:") {
                            // Journal (`/journal`) : pages et export ; filtres dans l'identifiant.
                            crate::audit::command::handle_component(&ctx, &modal).await.map(|_| "")
                        } else if modal_data.starts_with("tool_sel:") {
                            let parts: Vec<&str> = modal_data.split(':').collect();
                            if parts.len() == 5 {
                                // format: tool_sel:action:univ_id:chan_id:page
                                let action = parts[1];
                                let univ_id = parts[2];
                                let chan_id = parts[3];
                                let page = parts[4].parse::<usize>().unwrap_or(0);
                                crate::item::use_subcommand::handle_tool_selection_interaction(ctx.clone(), modal.clone(), action, univ_id, chan_id, page).await.map(|_| "")
                            } else {
                                return;
                            }
                        } else {
                            println!("modal data: {:?}", modal.data);
                            return;
                        }
                    }
                } };

                if let Err(e) = result {
                    let locale = modal.locale.as_str();
                    let content = tr_locale!(locale, &e.to_string());
                    let _ = modal.create_response(ctx, CreateInteractionResponse::Message(
                        CreateInteractionResponseMessage::new()
                            .content(content)
                            .ephemeral(true)
                    )).await;
                }
            }
        }
    }

    async fn guild_member_addition(&self, ctx: Context, new_member: Member) {
        let guild_id = new_member.guild_id.get();
        let user_id = new_member.user.id.get();

        // Récupérer le serveur dans la DB
        let server = match get_server_by_id(guild_id).await {
            Ok(Some(s)) => s,
            _ => return,
        };

        // Un banni qui revient ne retrouve ni ses rôles ni sa position (C2) : la levée les rendra.
        if crate::characters::ban::active(server.universe_id, user_id).is_some() {
            return;
        }

        // Vérifier si un personnage existe pour cette personne
        if let Ok(Some(character)) = server.clone().has_character(user_id).await {
            // 1. Attribuer le rôle de joueur si configuré
            if let Some(player_role) = &server.player_role_id {
                manage_roles(ctx.http.clone(), guild_id, user_id, Some(player_role.id), None).await;
            }

            // 2. Renommer le joueur
            let nickname = if (character.name.to_string() + "│" + new_member.user.display_name()).chars().count() > 32 {
                character.name.to_string()
            } else {
                character.name.to_string() + "│" + new_member.user.display_name()
            };
            
            let _ = ctx.http.edit_member(
                new_member.guild_id,
                new_member.user.id,
                &serenity::all::EditMember::new().nickname(nickname),
                None
            ).await;

            // 3. Vérifier le PlayerMove pour attribuer le rôle du lieu ou de la route
            if let Ok(Some(player_move)) = server.get_player_move(user_id).await {
                match player_move.actual_space_type {
                    SpaceType::Place => {
                        // On vérifie si le lieu actuel est bien sur ce serveur
                        if let Ok(Some(place)) = crate::database::places::get_place_by_category_id(player_move.universe_id, player_move.actual_space_id).await {
                            if place.server_id == guild_id {
                                manage_roles(ctx.http.clone(), guild_id, user_id, Some(place.role), None).await;
                            }
                        }
                    }
                    SpaceType::Road => {
                        // On vérifie si la route actuelle est bien sur ce serveur ou si c'est le road_server_id
                        let road_server_id = player_move.road_server_id.unwrap_or(player_move.server_id);
                        if road_server_id == guild_id {
                            crate::travel::logic::grant_road_access(&ctx.http, player_move.actual_space_id, user_id).await;
                        }
                    }
                }
            }
        }
    }
}
/// Un joueur banni de l'univers du serveur n'utilise aucun bouton, menu ou fenêtre, sauf la
/// suppression de sa fiche (C2). Hors serveur (message privé), le service vérifie lui-même.
async fn refused_for_ban(guild: Option<serenity::all::GuildId>, user_id: u64, custom_id: &str) -> bool {
    let Some(guild) = guild else { return false };
    !crate::characters::ban::open_component(custom_id) && crate::characters::ban::banned_in_guild(guild.get(), user_id).await
}

/// Administrateur du serveur, revérifié au clic (carrousels d'admin).
fn is_admin(click: &serenity::all::ComponentInteraction) -> bool {
    click.member.as_ref().and_then(|m| m.permissions).is_some_and(|p| p.administrator())
}

/// Personnage et univers lus dans l'identifiant d'un bouton : seulement ceux de l'auteur du clic.
async fn ensure_own_character(char_id: &str, univ_id: &str, user_id: u64) -> Result<(), crate::discord::poise_structs::Error> {
    let (Ok(char_id), Ok(univ_id)) = (mongodb::bson::oid::ObjectId::parse_str(char_id), mongodb::bson::oid::ObjectId::parse_str(univ_id)) else {
        return Err("create_character__not_owner".into());
    };
    let character = crate::database::characters::get_character_by_id(char_id).await?;
    if character.is_some_and(|c| owns(&c, user_id, univ_id)) { Ok(()) } else { Err("create_character__not_owner".into()) }
}

/// Le personnage appartient à `user_id`, dans l'univers `universe_id`.
pub fn owns(character: &crate::database::characters::Character, user_id: u64, universe_id: mongodb::bson::oid::ObjectId) -> bool {
    character.user_id == user_id && character.universe_id == universe_id
}

#[cfg(test)]
mod tests {
    use super::*;
    use mongodb::bson::oid::ObjectId;

    /// Le personnage d'un autre joueur, ou d'un autre univers, n'est pas pris d'un identifiant.
    #[test]
    fn a_button_acts_on_the_clicker_character_only() {
        let u = ObjectId::new();
        let c = crate::database::characters::Character { _id: ObjectId::new(), user_id: 7, universe_id: u, name: "Aldric".into(), stats: vec![], description: None, image: None };
        assert!(owns(&c, 7, u));
        assert!(!owns(&c, 8, u), "another player");
        assert!(!owns(&c, 7, ObjectId::new()), "another universe");
    }
}
