// En test, le point d'entrée n'est pas appelé : le code qu'il atteint seul paraîtrait mort.
#![cfg_attr(test, allow(dead_code))]
mod ping_command;
mod translation;
mod database;
mod discord;
mod bson_modifiers;
mod start_command;
pub mod universe;
mod utility;
mod place;
mod roads;
mod characters;
mod craft;
mod travel;
mod item;
mod loot_table;
mod loot;
mod recipe;
mod activity;
mod provisioning;
mod music;
mod teleport;
mod occupation;
mod trade;
mod theft;
mod audit;
mod shop;
mod dashboard;
mod backup;
mod erasure;
mod personal_data;
mod license;
mod metrics;
mod stats_admin;
mod shuttle;
mod property;
mod weather;
#[cfg(test)]
mod test_support;

use discord::poise_structs::{Context, Data, Error};
use crate::database::db_client::{constraint, init_db_client};
use std::process::ExitCode;
use crate::discord::connect_bot::connect_bot;
use dotenvy::dotenv;

/// Entry point: connects to MongoDB, makes sure the indexes exist, then starts the Discord bot.
///
/// Any startup failure (missing environment variable, unreachable database, bot failure) is
/// reported on stderr and ends the process with a non-zero exit code, instead of panicking.
#[tokio::main(flavor= "multi_thread")]
async fn main() -> ExitCode {
    dotenv().ok();

    if let Err(e) = init_db_client().await {
        eprintln!("Fatal: cannot initialize the database connection: {e:#}");
        return ExitCode::FAILURE;
    }

    // Après la restauration d'une sauvegarde : refait les effacements notés depuis, puis s'arrête
    // sans lancer le bot (docs/activity/BACKUP_SPEC.md, « Restauration et effacements »).
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("reapply-erasures") {
        return match erasure::run_cli(args.get(2).map(String::as_str)).await {
            Ok(summary) => {
                println!("{summary}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("reapply-erasures: {e}");
                ExitCode::FAILURE
            }
        };
    }

    if let Err(e) = constraint().await {
        eprintln!("Fatal: cannot prepare the database: {e:#}");
        return ExitCode::FAILURE;
    }

    // Échanges entre joueurs : index, puis expiration des échanges abandonnés (toutes les minutes).
    tokio::spawn(trade::service::run_sweeper());
    // Bannissements : index, lecture en mémoire, puis levée des bannissements échus (toutes les minutes).
    tokio::spawn(characters::ban::run_sweeper());
    // Vols : index, ouverture après le délai et expiration (toutes les 5 secondes). Les vols sont
    // en base : un vol en attente reprend après un redémarrage.
    tokio::spawn(theft::service::run_sweeper());
    // Journal des opérations : index (dont l'expiration après `AUDIT_RETENTION_DAYS` jours).
    tokio::spawn(audit::ensure_indexes());
    // Vitesse : plus de plafond par défaut (ancien maximum de 999 km/h retiré des univers existants).
    tokio::spawn(database::stats::remove_default_speed_cap());
    // Adminshops : un nom par lieu.
    tokio::spawn(database::admin_shops::ensure_indexes());
    // Tentatives de voyage (routes secrètes) : un délai par joueur.
    tokio::spawn(database::travel_attempts::ensure_indexes());
    // Tableau de bord : monnaie en circulation lue par index (inventaire par objet).
    tokio::spawn(dashboard::ensure_indexes());
    // Inventaire : une seule ligne par porteur et par objet (doublons fusionnés d'abord).
    tokio::spawn(database::inventory::ensure_indexes());
    // Objets : un nom par univers.
    tokio::spawn(database::items::ensure_indexes());
    // Navettes : un nom de ligne par univers, un groupe à bord d'une seule navette.
    tokio::spawn(database::shuttles::ensure_indexes());
    // Sauvegardes à chaud de la base (une par heure sans les fichiers audio, rétention 24 h / 15 j /
    // 1 an ; fichiers audio : une par semaine, 2 gardées), si
    // `BACKUP_DIR` est défini. Voir docs/activity/BACKUP_SPEC.md.
    tokio::spawn(backup::run_scheduler());
    // Propriétés privées : index, fin des délais d'effraction, présences, permissions des salons
    // (en base : une effraction en attente reprend après un redémarrage).
    tokio::spawn(property::service::run_sweeper());

    if connect_bot().await.is_err() {
        eprintln!("Fatal: the Discord bot could not be started.");
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}
