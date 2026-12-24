//! Contenu de `/metrics`, lu au moment de la demande.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use futures::TryStreamExt;
use mongodb::bson::{doc, oid::ObjectId, Document};
use serenity::all::{Cache, ConnectionStage, ShardManager};

use super::text::{Labels, Page};
use super::{counters, edition, system};
use crate::activity::http::AppState;
use crate::database::db_client::get_db_client;
use crate::database::db_namespace::*;

/// Durée de vie des comptes lus dans la base : des demandes rapprochées ne la chargent pas.
pub const DB_TTL: Duration = Duration::from_secs(30);
/// Attente maximale de la base, puis d'une file du bot : une panne se voit, elle ne bloque pas la page.
const DB_WAIT: Duration = Duration::from_secs(4);
const QUEUE_WAIT: Duration = Duration::from_millis(500);
/// Au-delà de ce retard, une opération échue n'a pas été traitée par son minuteur.
const LATE_SECS: u64 = 2 * crate::utility::timer::RETRY_SECS;

pub static STARTED: LazyLock<f64> = LazyLock::new(|| SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64()));
static ACTIVITY: OnceLock<AppState> = OnceLock::new();
static DISCORD: OnceLock<(Arc<Cache>, Arc<ShardManager>)> = OnceLock::new();

/// L'activité démarre : ses sessions, ses connexions et ses limites sont lues ici.
pub fn activity_started(state: &AppState) {
    let _ = ACTIVITY.set(state.clone());
}

/// Le bot est connecté : ses serveurs et sa connexion à Discord sont lus ici.
pub fn discord_ready(cache: Arc<Cache>, shards: Arc<ShardManager>) {
    let _ = DISCORD.set((cache, shards));
}

pub async fn page() -> String {
    let mut p = Page::default();
    p.gauges("ve_build_info", "Version du bot (toujours 1).", &[(&[("version", env!("CARGO_PKG_VERSION")), ("edition", edition::NAME)], 1.0)]);
    p.gauge("process_start_time_seconds", "Démarrage du bot (secondes UNIX).", *STARTED);
    let db = database(&mut p).await;
    players(&mut p, db.as_deref());
    operations(&mut p, db.as_deref()).await;
    discord(&mut p).await;
    activity(&mut p);
    counters::write(&mut p);
    edition::write(&mut p);
    backups(&mut p).await;
    runtime(&mut p);
    system::write(&mut p);
    p.finish()
}

// --- Base de données -----------------------------------------------------------------------------

struct Counts {
    universes: u64,
    characters: u64,
    /// Univers de chaque serveur relié.
    servers: HashMap<u64, ObjectId>,
    /// Opérations en cours qui ne vivent qu'en base.
    operations: Vec<(&'static str, u64)>,
}

async fn count(kind: &'static str, collection: &str, filter: Document) -> mongodb::error::Result<(&'static str, u64)> {
    let coll = get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<Document>(collection);
    Ok((kind, coll.count_documents(filter).await?))
}

async fn read_counts() -> mongodb::error::Result<Counts> {
    let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
    let (universes, characters) = (db.collection::<Document>(UNIVERSES_COLLECTION_NAME), db.collection::<Document>(CHARACTERS_COLLECTION_NAME));
    let servers = async {
        let mut cursor = db.collection::<Document>(SERVERS_COLLECTION_NAME).find(doc! {}).projection(doc! {"server_id": 1, "universe_id": 1}).await?;
        let mut out = HashMap::new();
        while let Some(d) = cursor.try_next().await? {
            if let (Some(id), Ok(u)) = (d.get_str("server_id").ok().and_then(|s| s.parse().ok()), d.get_object_id("universe_id")) {
                out.insert(id, u);
            }
        }
        Ok(out)
    };
    let mut kinds = vec![
        ("trade", TRADES_COLLECTION_NAME, doc! {"active": true, "status": {"$in": ["pending", "open"]}}),
        ("theft", THEFTS_COLLECTION_NAME, doc! {"status": {"$in": ["waiting", "open"]}}),
        ("intrusion", PROPERTY_INTRUSIONS_COLLECTION_NAME, doc! {}),
        ("shuttle", SHUTTLE_RIDES_COLLECTION_NAME, doc! {}),
        ("provisioning", PROVISIONING_JOBS_COLLECTION_NAME, doc! {"status": "Running"}),
    ];
    kinds.extend(edition::operations());
    let operations = futures::future::try_join_all(kinds.into_iter().map(|(kind, coll, filter)| count(kind, coll, filter)));
    let (universes, characters, servers, operations) =
        tokio::try_join!(async { universes.estimated_document_count().await }, async { characters.estimated_document_count().await }, servers, operations)?;
    Ok(Counts { universes, characters, servers, operations })
}

async fn database(p: &mut Page) -> Option<Arc<Counts>> {
    static LAST: LazyLock<tokio::sync::Mutex<Option<(Instant, Arc<Counts>)>>> = LazyLock::new(Default::default);
    let asked = Instant::now();
    let ping = tokio::time::timeout(DB_WAIT, async { get_db_client().await.database("admin").run_command(doc! {"ping": 1}).await }).await;
    let up = matches!(ping, Ok(Ok(_)));
    p.gauge("ve_database_up", "1 si MongoDB répond au bot.", f64::from(up));
    if !up {
        return None;
    }
    p.gauge("ve_database_ping_seconds", "Durée d'un aller-retour avec MongoDB.", asked.elapsed().as_secs_f64());
    let mut last = LAST.lock().await;
    if let Some((_, counts)) = last.as_ref().filter(|(at, _)| at.elapsed() < DB_TTL) {
        return Some(counts.clone());
    }
    match tokio::time::timeout(DB_WAIT, read_counts()).await {
        Ok(Ok(counts)) => {
            let counts = Arc::new(counts);
            *last = Some((Instant::now(), counts.clone()));
            Some(counts)
        }
        Ok(Err(e)) => {
            tracing::warn!(error = %e, "sondes : comptes non lus dans la base");
            None
        }
        Err(_) => {
            tracing::warn!("sondes : la base met trop de temps à compter");
            None
        }
    }
}

// --- Joueurs, univers, serveurs ------------------------------------------------------------------

fn by_window(p: &mut Page, name: &str, help: &str, counts: [usize; 3]) {
    let labels = counters::WINDOWS.map(|(w, _)| [("window", w)]);
    let values: Vec<(Labels, f64)> = labels.iter().zip(counts).map(|(l, n)| (l.as_slice(), n as f64)).collect();
    p.gauges(name, help, &values);
}

fn active_universes(guilds: &[u64], servers: &HashMap<u64, ObjectId>) -> usize {
    guilds.iter().filter_map(|g| servers.get(g)).collect::<HashSet<_>>().len()
}

fn players(p: &mut Page, db: Option<&Counts>) {
    by_window(p, "ve_active_players", "Joueurs qui ont agi (commande, bouton, activité) dans la fenêtre.", counters::active_players());
    let guilds = counters::active_guilds();
    by_window(p, "ve_active_servers", "Serveurs où un joueur a agi dans la fenêtre.", guilds.each_ref().map(Vec::len));
    let mut servers: Vec<(Labels, f64)> = vec![];
    if let Some((cache, _)) = DISCORD.get() {
        servers.push((&[("state", "installed")], cache.guild_count() as f64));
    }
    if let Some(db) = db {
        by_window(p, "ve_active_universes", "Univers où un joueur a agi dans la fenêtre.", guilds.map(|g| active_universes(&g, &db.servers)));
        p.gauge("ve_universes", "Univers créés.", db.universes as f64);
        p.gauge("ve_characters", "Personnages créés.", db.characters as f64);
        servers.push((&[("state", "linked")], db.servers.len() as f64));
    }
    p.gauges("ve_servers", "Serveurs Discord : installed (le bot y est), linked (reliés à un univers).", &servers);
}

// --- Opérations en cours -------------------------------------------------------------------------

/// Éléments d'une file et combien sont en retard. `None` si la file reste prise : elle est bloquée.
async fn queue<T>(items: &tokio::sync::Mutex<Vec<T>>, due: impl Fn(&T) -> Option<u64>) -> Option<(u64, u64)> {
    let now = crate::activity::http::now_secs();
    let items = tokio::time::timeout(QUEUE_WAIT, items.lock()).await.ok()?;
    let late = items.iter().filter(|i| due(i).is_some_and(|at| at.saturating_add(LATE_SECS) < now)).count();
    Some((items.len() as u64, late as u64))
}

async fn operations(p: &mut Page, db: Option<&Counts>) {
    let (moves, crafts, loots) = tokio::join!(
        queue(&crate::travel::logic::MOVES, |m| m.step_end_timestamp),
        queue(&crate::craft::logic::CRAFTS, |c| Some(c.end_timestamp)),
        queue(&crate::loot::logic::LOOTS, |l| Some(l.end_timestamp)),
    );
    let queues = [("travel", moves), ("craft", crafts), ("search", loots)];
    let mut running: Vec<([(&str, &str); 1], f64)> = queues.iter().filter_map(|(k, q)| Some(([("kind", *k)], q.as_ref()?.0 as f64))).collect();
    running.extend(db.into_iter().flat_map(|db| &db.operations).map(|(k, n)| ([("kind", *k)], *n as f64)));
    let late: Vec<_> = queues.iter().filter_map(|(k, q)| Some(([("kind", *k)], q.as_ref()?.1 as f64))).collect();
    let stuck: Vec<_> = queues.iter().map(|(k, q)| ([("kind", *k)], f64::from(q.is_none()))).collect();
    for (name, help, values) in [
        ("ve_operations", "Opérations de jeu en cours, par sorte (voyages : un par groupe).", &running),
        ("ve_operations_overdue", "Opérations échues depuis plus de 2 minutes et pas encore terminées.", &late),
        ("ve_queue_blocked", "1 si la file n'a pas pu être lue en une demi-seconde.", &stuck),
    ] {
        let values: Vec<(Labels, f64)> = values.iter().map(|(l, v)| (l.as_slice(), *v)).collect();
        p.gauges(name, help, &values);
    }
}

// --- Discord -------------------------------------------------------------------------------------

async fn discord(p: &mut Page) {
    let Some((_, shards)) = DISCORD.get() else {
        p.gauge("ve_discord_connected", "1 si le bot est connecté à Discord.", 0.0);
        return;
    };
    let Ok(runners) = tokio::time::timeout(QUEUE_WAIT, shards.runners.lock()).await else { return };
    let connected = !runners.is_empty() && runners.values().all(|r| r.stage == ConnectionStage::Connected);
    p.gauge("ve_discord_connected", "1 si le bot est connecté à Discord.", f64::from(connected));
    if let Some(latency) = runners.values().filter_map(|r| r.latency).max() {
        p.gauge("ve_discord_latency_seconds", "Aller-retour avec Discord (battement de cœur).", latency.as_secs_f64());
    }
}

// --- Activité ------------------------------------------------------------------------------------

fn activity(p: &mut Page) {
    let Some(state) = ACTIVITY.get() else { return };
    let (players, universes) = crate::activity::online::counts();
    p.gauge("ve_activity_players", "Joueurs qui ont l'activité ouverte.", players as f64);
    p.gauge("ve_activity_universes", "Univers où l'activité est ouverte.", universes as f64);
    p.gauge("ve_activity_connections", "Connexions temps réel ouvertes (un joueur peut en avoir plusieurs).", state.hub.connections() as f64);
    p.gauge("ve_activity_sessions", "Sessions d'activité valides.", state.sessions.count() as f64);
    p.gauge("ve_activity_sessions_max", "Sessions d'activité gardées au plus avant le ménage.", crate::activity::session::MAX_SESSIONS as f64);
    let limiters = [("auth", &state.auth_limiter), ("auth_source", &state.auth_source_limiter), ("auth_global", &state.auth_global_limiter), ("api", &state.api_limiter), ("write", &state.write_limiter)];
    let labels = limiters.map(|(name, l)| ([("limiter", name)], l.refused() as f64));
    let values: Vec<(Labels, f64)> = labels.iter().map(|(l, v)| (l.as_slice(), *v)).collect();
    p.counters("ve_ratelimit_refused_total", "Requêtes refusées par une limite de débit.", &values);
    let heavy = crate::activity::heavy::load();
    p.gauge("ve_heavy_running", "Calculs d'import en cours.", heavy.running as f64);
    p.gauge("ve_heavy_slots", "Calculs d'import possibles en même temps.", heavy.slots as f64);
    p.counters(
        "ve_heavy_failed_total",
        "Calculs d'import refusés : busy (pas de place à temps), too_heavy (budget dépassé).",
        &[(&[("reason", "busy")], heavy.busy as f64), (&[("reason", "too_heavy")], heavy.too_heavy as f64)],
    );
}

// --- Sauvegardes, exécuteur ----------------------------------------------------------------------

async fn backups(p: &mut Page) {
    let Some(status) = crate::backup::status().await else { return };
    p.gauge("ve_backup_enabled", "1 si les sauvegardes automatiques sont actives.", f64::from(status.is_some()));
    let Some(s) = status else { return };
    let last: Vec<(Labels, f64)> = [(&[("kind", "base")] as Labels, s.last_base), (&[("kind", "music")], s.last_music)].into_iter().filter_map(|(l, at)| Some((l, at? as f64))).collect();
    p.gauges("ve_backup_last_success_timestamp_seconds", "Début de la dernière sauvegarde réussie (secondes UNIX).", &last);
    if let Some(free) = s.free_bytes {
        p.gauge("ve_backup_disk_free_bytes", "Place libre sur le disque des sauvegardes.", free as f64);
    }
}

fn runtime(p: &mut Page) {
    let m = tokio::runtime::Handle::current().metrics();
    p.gauge("ve_tasks", "Tâches vivantes du bot.", m.num_alive_tasks() as f64);
    p.gauge("ve_tasks_waiting", "Tâches prêtes qui attendent un fil d'exécution : durablement haut, le bot est saturé.", m.global_queue_depth() as f64);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_servers_of_a_universe_count_as_one() {
        let (a, b) = (ObjectId::new(), ObjectId::new());
        let servers = HashMap::from([(1, a), (2, a), (3, b)]);
        assert_eq!(active_universes(&[1, 2, 99], &servers), 1);
        assert_eq!(active_universes(&[1, 3], &servers), 2);
    }

    #[tokio::test]
    async fn a_queue_tells_what_is_late_and_when_it_is_blocked() {
        let now = crate::activity::http::now_secs();
        let items = tokio::sync::Mutex::new(vec![Some(now + 50), Some(now), Some(now - LATE_SECS - 10), None]);
        assert_eq!(queue(&items, |i| *i).await, Some((4, 1)));
        let _held = items.lock().await;
        assert_eq!(queue(&items, |i| *i).await, None);
    }
}
