//! Sauvegardes automatiques de la base MongoDB, à chaud.
//!
//! Spécification : `docs/activity/BACKUP_SPEC.md`.
//! - [`run_scheduler`] : tâche de fond lancée par `main` (une sauvegarde par heure UTC de la base
//!   sans les fichiers audio, rétention grand-père / père / fils ; une sauvegarde des fichiers
//!   audio par semaine, les 2 dernières gardées).
//! - [`around_import`] : sauvegarde annotée avant / après un import de carte.
//!
//! Désactivées (avec un avertissement) si `BACKUP_DIR` est absent ou inutilisable, ou si
//! `mongodump` est introuvable : le bot fonctionne normalement sans.

pub mod dump;
pub mod naming;
pub mod retention;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use chrono::Utc;
use mongodb::bson::oid::ObjectId;
use tokio::sync::{Mutex, OnceCell};

pub use naming::{Label, Reason};

/// Délai avant la première vérification après le démarrage.
const FIRST_CHECK: Duration = Duration::from_secs(120);
/// Intervalle entre deux vérifications (une sauvegarde est prise si l'heure UTC n'en a pas).
const CHECK_EVERY: Duration = Duration::from_secs(300);
/// Durée maximale d'une sauvegarde par défaut (`BACKUP_TIMEOUT_SECS`).
const DEFAULT_TIMEOUT_SECS: u64 = 1800;
/// Une sauvegarde plus récente que ce délai sert de sauvegarde « avant » d'un import (la
/// sauvegarde « après » de l'import précédent, typiquement) : pas de copie en double.
const BEFORE_IMPORT_REUSE_MINUTES: i64 = 10;

/// Sauvegardes activées : configuration et verrou (une seule sauvegarde à la fois).
struct Backups {
    cfg: dump::Config,
    running: Mutex<()>,
}

static STATE: OnceCell<Option<Backups>> = OnceCell::const_new();

/// Paramètres de connexion lus dans les mêmes variables (et avec les mêmes défauts) que
/// `database::db_client::connect_db`.
pub(crate) fn connection_from_env() -> Option<dump::Connection> {
    let var = |name: &str, default: &str| std::env::var(name).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| default.to_string());
    Some(dump::Connection {
        user: std::env::var("MONGODB_USER").ok()?,
        password: std::env::var("MONGODB_PASSWORD").ok()?,
        host: var("MONGODB_HOST", "127.0.0.1"),
        port: var("MONGODB_PORT", "27017"),
        auth_source: var("MONGODB_AUTH_SOURCE", "admin"),
    })
}

/// Lit la configuration et vérifie dossier et `mongodump`. `None` : sauvegardes désactivées.
async fn init() -> Option<Backups> {
    let Some(dir) = std::env::var_os("BACKUP_DIR").filter(|d| !d.is_empty()).map(PathBuf::from) else {
        tracing::warn!("backup: BACKUP_DIR absent, sauvegardes automatiques désactivées");
        return None;
    };
    let Some(conn) = connection_from_env() else {
        tracing::warn!("backup: MONGODB_USER / MONGODB_PASSWORD absents, sauvegardes désactivées");
        return None;
    };
    if let Err(e) = dump::check_dir(&dir) {
        tracing::warn!(dir = %dir.display(), error = %format!("{e:#}"), "backup: dossier inutilisable, sauvegardes désactivées");
        return None;
    }
    let mongodump = std::env::var("BACKUP_MONGODUMP").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "mongodump".to_string());
    let version = match dump::mongodump_version(&mongodump).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %format!("{e:#}"), "backup: mongodump introuvable, sauvegardes désactivées");
            return None;
        }
    };
    let timeout = std::env::var("BACKUP_TIMEOUT_SECS").ok().and_then(|v| v.parse::<u64>().ok()).filter(|s| *s > 0).unwrap_or(DEFAULT_TIMEOUT_SECS);
    tracing::info!(dir = %dir.display(), %version, timeout_secs = timeout, "backup: sauvegardes automatiques activées");
    Some(Backups { cfg: dump::Config { dir, mongodump, timeout: Duration::from_secs(timeout), conn }, running: Mutex::new(()) })
}

async fn state() -> Option<&'static Backups> {
    STATE.get_or_init(init).await.as_ref()
}

/// Dernières sauvegardes réussies et place restante, pour les sondes.
pub struct Status {
    /// Secondes UNIX du début de la dernière sauvegarde de la base, puis des fichiers audio.
    pub last_base: Option<i64>,
    pub last_music: Option<i64>,
    pub free_bytes: Option<u64>,
}

/// `None` : pas encore initialisées. `Some(None)` : désactivées.
pub async fn status() -> Option<Option<Status>> {
    let Some(b) = STATE.get()? else { return Some(None) };
    let dir = b.cfg.dir.clone();
    let read = tokio::task::spawn_blocking(move || {
        let entries = dump::list(&dir).unwrap_or_default();
        let last = |music: bool| entries.iter().filter(|e| e.reason.is_music() == music).map(|e| e.started_at.timestamp()).max();
        let free = rustix::fs::statvfs(&dir).ok().map(|s| s.f_bavail.saturating_mul(s.f_frsize));
        Status { last_base: last(false), last_music: last(true), free_bytes: free }
    });
    read.await.ok().map(Some)
}

/// Prend une sauvegarde puis applique la rétention. Le verrou doit être tenu par l'appelant.
async fn backup_and_prune(b: &Backups, reason: Reason, label: &Label, scope: &dump::Scope) -> bool {
    let started = Instant::now();
    let ok = match dump::take(&b.cfg, reason, label, scope).await {
        Ok(meta) => {
            tracing::info!(
                archive = %meta.archive,
                reason = reason.as_str(),
                size_bytes = meta.size_bytes,
                size_mib = format!("{:.1}", meta.size_bytes as f64 / 1_048_576.0),
                duration_ms = meta.duration_ms,
                universe = meta.universe_id.as_deref().unwrap_or("-"),
                "backup: sauvegarde terminée"
            );
            true
        }
        Err(e) => {
            tracing::warn!(reason = reason.as_str(), duration_ms = started.elapsed().as_millis() as u64, error = %format!("{e:#}"), "backup: sauvegarde échouée");
            false
        }
    };
    let dir = b.cfg.dir.clone();
    let pruned = tokio::task::spawn_blocking(move || dump::prune(&dir, Utc::now(), &retention::Policy::default())).await;
    match pruned {
        Ok(Ok(deleted)) if !deleted.is_empty() => tracing::info!(count = deleted.len(), archives = ?deleted, "backup: anciennes sauvegardes supprimées"),
        Ok(Ok(_)) => {}
        Ok(Err(e)) => tracing::warn!(error = %format!("{e:#}"), "backup: rétention impossible"),
        Err(e) => tracing::warn!(error = %e, "backup: rétention interrompue"),
    }
    ok
}

/// Tâche de fond : une sauvegarde par heure UTC (sautée si une sauvegarde est déjà en cours).
pub async fn run_scheduler() {
    tokio::time::sleep(FIRST_CHECK).await;
    let Some(b) = state().await else { return };
    let mut tick = tokio::time::interval(CHECK_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let Ok(_guard) = b.running.try_lock() else {
            tracing::info!("backup: une sauvegarde est déjà en cours, passage sauté");
            continue;
        };
        let dir = b.cfg.dir.clone();
        let existing = match tokio::task::spawn_blocking(move || dump::list(&dir)).await {
            Ok(Ok(e)) => e,
            Ok(Err(e)) => {
                tracing::warn!(error = %format!("{e:#}"), "backup: lecture du dossier impossible");
                continue;
            }
            Err(_) => continue,
        };
        if !retention::has_backup_this_hour(&existing, Utc::now()) {
            backup_and_prune(b, Reason::Scheduled, &Label::default(), &dump::Scope::regular()).await;
        }
        if retention::music_due(&existing, Utc::now(), &retention::Policy::default()) {
            backup_music(b).await;
        }
    }
}

/// Sauvegarde hebdomadaire des fichiers audio (bucket GridFS des musiques) seuls. Le verrou doit
/// être tenu par l'appelant. Rien à faire si le bucket n'existe pas (aucune musique envoyée).
async fn backup_music(b: &Backups) {
    let db = crate::database::db_client::get_db_client().await.database(crate::database::db_namespace::VERSEENGINE_DB_NAME);
    let existing = match db.list_collection_names().await {
        Ok(names) => names,
        Err(e) => {
            tracing::warn!(error = %e, "backup: liste des collections impossible, sauvegarde des musiques reportée");
            return;
        }
    };
    if !dump::music_collections().iter().any(|c| existing.contains(c)) {
        return;
    }
    backup_and_prune(b, Reason::Music, &Label::default(), &dump::Scope::music(&existing)).await;
}

/// Sauvegarde annotée autour d'un import de carte (`before_import` / `after_import`).
///
/// Attend la fin d'une sauvegarde en cours, puis prend la sienne ; « avant » : rien si une
/// sauvegarde a moins de [`BEFORE_IMPORT_REUSE_MINUTES`] minutes. Ne renvoie jamais d'erreur :
/// un échec est journalisé et l'import continue. Sans effet si les sauvegardes sont désactivées.
pub async fn around_import(reason: Reason, universe_id: Option<ObjectId>, universe_name: Option<String>, user_id: u64) {
    let Some(b) = state().await else { return };
    let _guard = b.running.lock().await;
    if matches!(reason, Reason::BeforeImport | Reason::BeforeMapEdit) {
        let dir = b.cfg.dir.clone();
        let recent = tokio::task::spawn_blocking(move || dump::list(&dir)).await.ok().and_then(Result::ok).is_some_and(|existing| {
            retention::recent_backup(&existing, Utc::now(), chrono::Duration::minutes(BEFORE_IMPORT_REUSE_MINUTES))
        });
        if recent {
            tracing::info!(reason = reason.as_str(), "backup: sauvegarde récente réutilisée, pas de nouvelle copie");
            return;
        }
    }
    let label = Label { universe_id: universe_id.map(|id| id.to_hex()), universe_name, user_id: Some(user_id) };
    backup_and_prune(b, reason, &label, &dump::Scope::regular()).await;
}
