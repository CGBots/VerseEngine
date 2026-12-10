use serenity::all::{GuildChannel, PermissionOverwrite, PermissionOverwriteType, Permissions, RoleId};

pub static SPACE_TAG: &str = "space";
pub static PLACE_TAG: &str = "place";
pub static ITEM_TAG: &str = "item";
pub static RECIPE_TAG: &str = "recipe";

/// Generates a set of permission overwrites for a "road" category to control access for different user roles.
///
/// # Arguments
/// - `everyone_role_id` - The `RoleId` representing the "everyone" role, which typically includes all users in the server.
/// - `player_role_id` - The `RoleId` representing the "player" role to restrict access for characters.
/// - `spectator_role_id` - The `RoleId` representing the "spectator" role to grant access for spectators.
/// - `moderator_role_id` - The `RoleId` representing the "moderator" role to grant access for moderators.
///
/// # Returns
/// A `Vec<PermissionOverwrite>` containing permission rules:
/// - Denies `VIEW_CHANNEL` for the `player_role_id`.
/// - Denies `VIEW_CHANNEL` for the `everyone_role_id`.
/// - Allows `VIEW_CHANNEL` for the `spectator_role_id`.
/// - Allows `VIEW_CHANNEL` for the `moderator_role_id`.
///
/// # Example
/// ```rust
/// let permissions = get_road_category_permission_set(
///     RoleId(1), 
///     RoleId(2), 
///     RoleId(3), 
///     RoleId(4)
/// );
///
/// // Permissions will now hold a set of permission overwrites as configured.
/// ```
pub fn get_road_category_permission_set(everyone_role_id: RoleId, player_role_id: RoleId, spectator_role_id: RoleId, moderator_role_id: RoleId) -> Vec<PermissionOverwrite> {
    vec![
        PermissionOverwrite {
            allow: Permissions::default(),
            deny: Permissions::VIEW_CHANNEL,
            kind: PermissionOverwriteType::Role(player_role_id)
        },
        PermissionOverwrite {
            allow: Permissions::default(),
            deny: Permissions::VIEW_CHANNEL,
            kind: PermissionOverwriteType::Role(everyone_role_id)
        },
        PermissionOverwrite {
            allow: Permissions::VIEW_CHANNEL,
            deny: Permissions::default(),
            kind: PermissionOverwriteType::Role(spectator_role_id)
        },
        PermissionOverwrite {
            allow: Permissions::VIEW_CHANNEL,
            deny: Permissions::default(),
            kind: PermissionOverwriteType::Role(moderator_role_id)
        }
    ]
}

/// Generates a set of permission overwrites for a specific administrative category in a system.
///
/// This function creates and returns a `Vec` of `PermissionOverwrite` objects
/// that define the permissions for various roles. The permissions configured are primarily related
/// to the ability to view the channel associated with the category.
///
/// # Parameters
/// - `everyone_role_id`: The `RoleId` representing the default "everyone" role.
/// - `spectator_role_id`: The `RoleId` representing the spectator role.
/// - `player_role_id`: The `RoleId` representing the player role.
/// - `moderator_role_id`: The `RoleId` representing the moderator role.
///
/// # Returns
/// A `Vec<PermissionOverwrite>` where each entry configures the `VIEW_CHANNEL` permission as follows:
/// - Deny `VIEW_CHANNEL` permission for `everyone_role_id`, `spectator_role_id`, and `player_role_id`.
/// - Allow `VIEW_CHANNEL` permission for `moderator_role_id`.
///
/// # Example
/// ```rust
/// let permission_overwrites = get_admin_category_permission_set(
///     everyone_role_id,
///     spectator_role_id,
///     player_role_id,
///     moderator_role_id
/// );
/// // `permission_overwrites` will now contain permission configurations for the roles.
/// ```
///
/// # Note
/// This function assumes that the input role IDs are valid and exist in the application's context.
///
/// # Important
/// - Permissions for the "everyone," "spectator," and "player" roles are set to deny `VIEW_CHANNEL`.
/// - Permissions for the "moderator" role are set to allow `VIEW_CHANNEL`.
pub fn get_admin_category_permission_set(everyone_role_id: RoleId, spectator_role_id: RoleId, player_role_id: RoleId, moderator_role_id: RoleId) -> Vec<PermissionOverwrite>{
    vec ! [
        PermissionOverwrite{
            allow: Permissions::default(),
            deny: Permissions::VIEW_CHANNEL,
            kind: PermissionOverwriteType::Role(everyone_role_id)
        },
        PermissionOverwrite{
            allow: Permissions::default(),
            deny: Permissions::VIEW_CHANNEL,
            kind: PermissionOverwriteType::Role(spectator_role_id)
        },
        PermissionOverwrite{
            allow: Permissions::default(),
            deny: Permissions::VIEW_CHANNEL,
            kind: PermissionOverwriteType::Role(player_role_id)
        },
        PermissionOverwrite{
            allow: Permissions::VIEW_CHANNEL,
            deny: Permissions::default(),
            kind: PermissionOverwriteType::Role(moderator_role_id)
        }
    ]
}

/// Generates a vector containing a single permission overwrite for a role in a role-playing 
/// context, restricting the ability to view a channel.
///
/// # Arguments
///
/// * `player_role_id` - The `RoleId` of the player role that the permission overwrite applies to.
///
/// # Returns
///
/// Returns a `Vec<PermissionOverwrite>` containing one element where:
/// - `allow` is set to the default permissions (none explicitly allowed),
/// - `deny` restricts the `VIEW_CHANNEL` permission,
/// - `kind` is set to the specified role identified by `player_role_id`.
///
/// # Example
///
/// ```rust
/// let role_id = RoleId(12345);
/// let permission_set = get_rp_character_permission_set(role_id);
/// assert_eq!(permission_set.len(), 1);
/// assert!(permission_set[0].deny.contains(Permissions::VIEW_CHANNEL));
/// assert!(permission_set[0].allow.is_empty());
/// ```
///
/// This function is commonly used in role-playing systems to dynamically manage channel access
/// for specific roles.
pub fn get_rp_character_permission_set(player_role_id: RoleId) -> Vec<PermissionOverwrite> {
    vec![
        PermissionOverwrite {
            allow: Permissions::default(),
            deny: Permissions::VIEW_CHANNEL,
            kind: PermissionOverwriteType::Role(player_role_id)
        }
    ]
}

pub fn get_universal_time_permission_set(everyone_role_id: RoleId) -> Vec<PermissionOverwrite> {
    vec![
        PermissionOverwrite {
            allow: Permissions::VIEW_CHANNEL | Permissions::READ_MESSAGE_HISTORY,
            deny: Permissions::SEND_MESSAGES,
            kind: PermissionOverwriteType::Role(everyone_role_id),
        },
    ]
}

/// Liste des salons d'un serveur, gardée [`GUILD_CHANNELS_TTL`] : Discord n'accepte que
/// 10 lectures par minute de cette liste, et la création d'un salon partage ce compteur. Les
/// annonces (voyages, navettes, vols, échanges, propriétés) la relisaient à chaque message et
/// bloquaient toute création de salon (02/12/2026).
pub const GUILD_CHANNELS_TTL: std::time::Duration = std::time::Duration::from_secs(30);

type ChannelCache = std::collections::HashMap<u64, (std::time::Instant, std::sync::Arc<Vec<GuildChannel>>)>;

fn channel_cache() -> &'static std::sync::Mutex<ChannelCache> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<ChannelCache>> = std::sync::OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Salons du serveur, depuis le cache s'il a moins de [`GUILD_CHANNELS_TTL`].
pub async fn guild_channels(http: &serenity::all::Http, guild_id: u64) -> serenity::Result<std::sync::Arc<Vec<GuildChannel>>> {
    if let Some((at, list)) = channel_cache().lock().unwrap_or_else(|p| p.into_inner()).get(&guild_id) {
        if at.elapsed() < GUILD_CHANNELS_TTL {
            return Ok(list.clone());
        }
    }
    let list = std::sync::Arc::new(http.get_channels(serenity::all::GuildId::new(guild_id)).await?);
    channel_cache().lock().unwrap_or_else(|p| p.into_inner()).insert(guild_id, (std::time::Instant::now(), list.clone()));
    Ok(list)
}

/// Oublie la liste d'un serveur (salon créé, supprimé ou déplacé par le bot).
pub fn forget_guild_channels(guild_id: u64) {
    channel_cache().lock().unwrap_or_else(|p| p.into_inner()).remove(&guild_id);
}
