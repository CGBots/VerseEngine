pub mod create_universe_sub_command;
pub mod add_server_sub_command;
pub mod export_sub_command;
pub mod setup;
pub mod time;
pub mod time_sub_command;
pub mod speed_sub_command;
pub mod removal;

use crate::universe::setup::setup_sub_command::setup;
use crate::universe::add_server_sub_command::add_server;
use crate::discord::poise_structs::{Context, Error};
use crate::universe::create_universe_sub_command::create_universe;
use crate::universe::time_sub_command::time;
use crate::universe::speed_sub_command::speed;
use crate::universe::export_sub_command::export;
use crate::universe::removal::{delete_universe, remove_server};

/// Handles the `/universe` slash command with multiple subcommands.
///
/// This command acts as a namespace for related subcommands that perform
/// various operations. By design, a subcommand is required when invoking this
/// command.
///
/// ### Subcommands:
/// - **create_universe**: Command to create a new universe.
/// - **add_server**: Command to add a server to an existing universe.
/// - **setup**: Command to configure or set up the universe.
/// - **time**: Display current universe time.
/// - **speed**: Set how fast universe time goes.
/// - **remove_server** / **delete_universe**: `removal`.
///
/// ### Parameters:
/// - `ctx`: The command context, which provides access to Discord interaction data
///   and utilities for responding to the user.
///
/// ### Returns:
/// - Ok(()) if the command executes successfully.
///
/// ### Errors:
/// - This function itself does not produce any errors, but the subcommands it delegates
///   to may return errors as appropriate.
///
/// ### Notes:
/// - This command requires specifying one of the listed subcommands as it does not
///   have a default action.
#[poise::command(slash_command, subcommands("create_universe", "add_server", "remove_server", "setup", "time", "speed", "export", "delete_universe"), subcommand_required, rename = "universe")]
pub async fn universe(_ctx: Context<'_>) -> Result<(), Error>{
    Ok(())
}