//! Création d'objets Discord et de documents pour l'univers, avec journal et retour en arrière
//! complet (décision I13 de `docs/activity/IMPORT_SPEC.md`).
//!
//! Tout ce qui crée des lieux, des routes ou installe un serveur passe par un [`Provisioner`] :
//! les commandes slash (une création à la fois) comme l'import de carte (des centaines). Le
//! `Provisioner` n'a besoin que d'un client HTTP Discord, pas d'un `poise::Context`.
//!
//! - **Journal** : chaque objet créé (rôle, salon, document) est noté dans l'ordre. Pour une
//!   tâche longue, le journal est aussi écrit en base (`provisioning_jobs`) au fur et à mesure :
//!   si le bot s'arrête au milieu, [`rollback_interrupted_jobs`] défait tout au démarrage suivant.
//! - **Retour en arrière** : suppression dans l'ordre inverse (salons avant leur catégorie,
//!   documents avant les objets Discord). Un objet déjà supprimé compte comme un succès.
//! - **Progression** : `tokio::sync::watch`, lue par l'API de l'activité (barre de progression).
//! - **Espacement des rôles** (Q8) : Discord limite à 250 les créations de rôles par serveur sur
//!   environ 6 h ; les créations sont espacées d'au moins [`ROLE_CREATION_INTERVAL`].

pub mod place;
pub mod rename;
pub mod road;
pub mod server_setup;
pub mod universe;

use std::sync::Arc;
use std::time::Duration;

use futures::TryStreamExt;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, to_bson};
use serde::{Deserialize, Serialize};
use serde_with::{serde_as, DisplayFromStr};
use serenity::all::{ChannelId, CreateChannel, EditRole, GuildChannel, GuildId, Http, Permissions, Role, RoleId};
use serenity::builder::Builder;
use tokio::sync::watch;
use tokio::time::Instant;

use crate::database::db_client::get_db_client;
use crate::database::db_namespace::{PLACES_COLLECTION_NAME, PROVISIONING_JOBS_COLLECTION_NAME, ROADS_COLLECTION_NAME, SERVERS_COLLECTION_NAME, STATS_COLLECTION_NAME, UNIVERSES_COLLECTION_NAME, VERSEENGINE_DB_NAME};

/// Collections du monde d'un univers créé par une tâche, supprimées avec lui au retour en arrière.
pub fn universe_world_collections() -> [&'static str; 7] {
    [
        crate::database::db_namespace::ITEM_COLLECTION_NAME,
        crate::database::db_namespace::ITEM_ACTIONS_COLLECTION_NAME,
        crate::database::recipe::RECIPE_COLLECTION_NAME,
        crate::database::db_namespace::LOOT_TABLES_COLLECTION_NAME,
        crate::database::db_namespace::ADMIN_SHOPS_COLLECTION_NAME,
        crate::database::db_namespace::AREAS_COLLECTION_NAME,
        crate::database::db_namespace::UNIVERSE_MAPS_COLLECTION_NAME,
    ]
}

/// Intervalle minimal entre deux créations de rôles (Q8).
pub const ROLE_CREATION_INTERVAL: Duration = Duration::from_millis(1500);

/// Un objet créé, à supprimer en cas de retour en arrière.
#[serde_as]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum Created {
    Role {
        #[serde_as(as = "DisplayFromStr")]
        guild_id: u64,
        #[serde_as(as = "DisplayFromStr")]
        role_id: u64,
    },
    Channel {
        #[serde_as(as = "DisplayFromStr")]
        channel_id: u64,
    },
    PlaceDoc { id: ObjectId },
    RoadDoc { id: ObjectId },
    /// Univers créé : son document, ses serveurs et ses stats.
    UniverseDocs { universe_id: ObjectId },
    /// Serveur rattaché à un univers existant.
    ServerDoc {
        #[serde_as(as = "DisplayFromStr")]
        guild_id: u64,
        /// Univers rejoint par la tâche : détaché depuis puis relié à un autre, le serveur y reste
        /// (audit n°8, F8). Absent des tâches écrites avant.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        universe_id: Option<ObjectId>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    Creating,
    /// Attente imposée par l'espacement des rôles ou par Discord.
    Waiting,
    /// Import : suppression des anciens lieux et routes sur Discord (après le point de non-retour).
    Deleting,
    /// Édition de la carte : renommage des lieux et de leurs routes sur Discord (après le point
    /// de non-retour).
    Renaming,
    RollingBack,
    Done,
    RolledBack,
    /// Certains objets n'ont pas pu être supprimés (listés dans le résultat du retour en arrière).
    RollbackIncomplete,
}

/// Dernière attente imposée par Discord (limite de débit) : fin (s, epoch) et route concernée.
/// Notée par `EventHandler::ratelimit` ; l'import l'affiche (« Discord demande d'attendre »).
static DISCORD_WAIT: std::sync::Mutex<Option<(u64, String, Instant)>> = std::sync::Mutex::new(None);

/// Attente de Discord au-delà de laquelle une création est abandonnée (et la tâche défaite) :
/// Discord peut bloquer la création de rôles d'un serveur pendant ~48 h (limite cachée).
pub const MAX_DISCORD_WAIT: Duration = Duration::from_secs(5 * 60);

/// Discord fait attendre le bot (limite de débit) : journalisé, et retenu pour l'affichage.
pub fn note_discord_wait(timeout: Duration, path: &str, global: bool) {
    let until = now_secs() + timeout.as_secs_f64().ceil() as u64;
    if timeout >= Duration::from_secs(2) {
        tracing::warn!(secs = timeout.as_secs_f64(), path, global, "Discord : attente imposée (limite de débit)");
    }
    *DISCORD_WAIT.lock().unwrap_or_else(|p| p.into_inner()) = Some((until, path.to_string(), Instant::now()));
}

/// Secondes d'attente imposée par Discord qui restent, si une attente est en cours.
pub fn discord_wait_remaining() -> Option<u64> {
    let now = now_secs();
    DISCORD_WAIT.lock().unwrap_or_else(|p| p.into_inner()).as_ref().map(|(until, ..)| *until).filter(|u| *u > now).map(|u| u - now)
}

/// Attente imposée par Discord sur une route de ce serveur (`/guilds/{guild}/…`) : secondes restantes.
/// Les limites longues (création de rôles, ~48 h) sont propres à chaque serveur.
pub fn discord_wait_for_guild(guild_id: u64) -> Option<u64> {
    let now = now_secs();
    let needle = format!("/guilds/{guild_id}/");
    let w = DISCORD_WAIT.lock().unwrap_or_else(|p| p.into_inner());
    w.as_ref().filter(|(until, path, _)| *until > now && path.contains(&needle)).map(|(until, ..)| until - now)
}

/// Attente trop longue notée depuis `since` : secondes restantes, s'il y en a une.
fn long_wait_since(since: Instant) -> Option<u64> {
    let now = now_secs();
    let w = DISCORD_WAIT.lock().unwrap_or_else(|p| p.into_inner());
    w.as_ref()
        .filter(|(until, _, noted)| *noted >= since && *until > now && until - now > MAX_DISCORD_WAIT.as_secs())
        .map(|(until, ..)| until - now)
}

/// Requête Discord abandonnée si Discord impose une attente plus longue que `MAX_DISCORD_WAIT`
/// (la bibliothèque attendrait en silence, jusqu'à 48 h). `Err(secondes restantes)`.
async fn within_discord_limits<T>(request: impl std::future::Future<Output = serenity::Result<T>>) -> Result<serenity::Result<T>, u64> {
    let started = Instant::now();
    tokio::pin!(request);
    loop {
        tokio::select! {
            r = &mut request => return Ok(r),
            _ = tokio::time::sleep(Duration::from_secs(1)) => {
                if let Some(left) = long_wait_since(started) {
                    return Err(left);
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    pub phase: Phase,
    pub done: u32,
    pub total: u32,
}

impl Default for Progress {
    fn default() -> Self {
        Self { phase: Phase::Creating, done: 0, total: 0 }
    }
}

/// Erreur d'une création : la clé Fluent à montrer, et ce qui n'a pas pu être défait.
#[derive(Debug)]
pub struct ProvisionError {
    pub key: &'static str,
    pub left_over: Vec<Created>,
}

/// Délai à attendre avant la prochaine création de rôle.
pub fn role_pacing_delay(last: Option<Instant>, now: Instant, interval: Duration) -> Duration {
    match last {
        Some(t) => interval.saturating_sub(now.saturating_duration_since(t)),
        None => Duration::ZERO,
    }
}

const DISCORD_UNKNOWN_CHANNEL: isize = 10003;
const DISCORD_UNKNOWN_ROLE: isize = 10011;

fn discord_code(error: &serenity::Error) -> Option<isize> {
    match error {
        serenity::Error::Http(serenity::http::HttpError::UnsuccessfulRequest(r)) => Some(r.error.code),
        _ => None,
    }
}

/// Crée des objets en les notant dans un journal. Voir le module.
pub struct Provisioner {
    http: Arc<Http>,
    created: Vec<Created>,
    progress: watch::Sender<Progress>,
    role_interval: Duration,
    last_role: Option<Instant>,
    job_id: Option<ObjectId>,
    /// Création abandonnée : Discord imposait une attente trop longue (secondes restantes).
    discord_blocked: Option<u64>,
}

impl Provisioner {
    /// Création courte (commande slash) : journal en mémoire seulement.
    pub fn new(http: Arc<Http>) -> Self {
        let (progress, _) = watch::channel(Progress::default());
        Self { http, created: vec![], progress, role_interval: ROLE_CREATION_INTERVAL, last_role: None, job_id: None, discord_blocked: None }
    }

    /// Tâche longue (import) : le journal est aussi écrit en base, sous `kind` et `universe_id`.
    pub async fn with_job(http: Arc<Http>, kind: &str, universe_id: Option<ObjectId>, total: u32) -> mongodb::error::Result<Self> {
        let mut p = Self::new(http);
        let id = ObjectId::new();
        // Avant l'écriture en base : une tâche vivante n'est jamais prise pour une interrompue.
        started_here().insert(id);
        jobs().await
            .insert_one(Job { _id: id, kind: kind.into(), universe_id, status: JobStatus::Running, created: vec![], to_delete: vec![], updated_at: now_secs() })
            .await?;
        p.job_id = Some(id);
        p.set_total(total);
        Ok(p)
    }

    pub fn http(&self) -> &Arc<Http> {
        &self.http
    }

    pub fn job_id(&self) -> Option<ObjectId> {
        self.job_id
    }

    #[cfg(test)] // seulement utilisé par les tests
    pub fn created(&self) -> &[Created] {
        &self.created
    }

    pub fn subscribe(&self) -> watch::Receiver<Progress> {
        self.progress.subscribe()
    }

    #[cfg(test)]
    pub fn set_role_interval(&mut self, interval: Duration) {
        self.role_interval = interval;
    }

    /// Discord a bloqué une création (attente trop longue) : secondes d'attente restantes.
    pub fn discord_blocked(&self) -> Option<u64> {
        self.discord_blocked
    }

    pub fn set_total(&self, total: u32) {
        self.progress.send_modify(|p| p.total = total);
    }

    /// Étape en cours (affichée sous la barre).
    pub fn set_phase(&self, phase: Phase) {
        self.progress.send_modify(|p| p.phase = phase);
    }

    /// Étapes faites jusqu'ici.
    pub fn done_steps(&self) -> u32 {
        self.progress.borrow().done
    }

    /// Une étape de la tâche est terminée (barre de progression).
    pub fn step_done(&self) {
        self.progress.send_modify(|p| p.done += 1);
    }

    async fn record(&mut self, created: Created) {
        if let Some(id) = self.job_id {
            if let Ok(entry) = to_bson(&created) {
                if let Err(e) = jobs().await
                    .update_one(doc! {"_id": id}, doc! {"$push": {"created": entry}, "$set": {"updated_at": now_secs() as i64}})
                    .await
                {
                    eprintln!("[provisioning] job {id}: cannot save the journal entry: {e:?}");
                }
            }
        }
        self.created.push(created);
    }

    /// Note un document inséré (lieu, route) pour pouvoir le supprimer au retour en arrière.
    pub async fn record_doc(&mut self, created: Created) {
        self.record(created).await;
    }

    /// Crée un rôle, en respectant l'espacement des créations de rôles.
    /// `permissions` absent : permissions par défaut de Discord (comme `/place_create_place`).
    pub async fn create_role(&mut self, guild_id: u64, name: &str, permissions: Option<Permissions>) -> serenity::Result<Role> {
        let wait = role_pacing_delay(self.last_role, Instant::now(), self.role_interval);
        if !wait.is_zero() {
            self.progress.send_modify(|p| p.phase = Phase::Waiting);
            tokio::time::sleep(wait).await;
            self.progress.send_modify(|p| p.phase = Phase::Creating);
        }
        let mut role = EditRole::new().name(name).audit_log_reason("VerseEngine");
        if let Some(permissions) = permissions {
            role = role.permissions(permissions);
        }
        let result = match within_discord_limits(role.execute(self.http.as_ref(), (GuildId::new(guild_id), None))).await {
            Ok(r) => r,
            Err(left) => {
                self.discord_blocked = Some(left);
                return Err(serenity::Error::Other("discord_rate_limited"));
            }
        };
        self.last_role = Some(Instant::now());
        let role = result?;
        self.record(Created::Role { guild_id, role_id: role.id.get() }).await;
        Ok(role)
    }

    /// Crée un salon (catégorie comprise).
    pub async fn create_channel(&mut self, guild_id: u64, channel: CreateChannel<'_>) -> serenity::Result<GuildChannel> {
        let channel = match within_discord_limits(channel.audit_log_reason("VerseEngine").execute(self.http.as_ref(), GuildId::new(guild_id))).await {
            Ok(r) => r?,
            Err(left) => {
                self.discord_blocked = Some(left);
                return Err(serenity::Error::Other("discord_rate_limited"));
            }
        };
        self.record(Created::Channel { channel_id: channel.id.get() }).await;
        Ok(channel)
    }

    /// Clôt la tâche dans la transaction qui la termine : à partir de là, un arrêt du bot ne défait
    /// plus ce qui a été créé (les suppressions et renommages qui suivent ne s'annulent pas).
    ///
    /// `to_delete` : salons et rôles à supprimer ensuite de Discord. Notés dans la tâche, ils le
    /// sont au démarrage suivant si le bot s'arrête avant (audit n°7, V7).
    pub async fn finish_with_session(&self, session: &mut mongodb::ClientSession, to_delete: &[Created]) -> mongodb::error::Result<()> {
        if let Some(id) = self.job_id {
            jobs().await.update_one(doc! {"_id": id}, doc! {"$set": {"status": "Done", "created": [], "to_delete": to_bson(to_delete)?, "updated_at": now_secs() as i64}}).session(session).await?;
        }
        Ok(())
    }

    /// La tâche a réussi : le journal n'est plus nécessaire.
    pub async fn finish(&mut self) {
        self.progress.send_modify(|p| {
            p.phase = Phase::Done;
            p.done = p.total.max(p.done);
        });
        if let Some(id) = self.job_id {
            let _ = jobs().await.update_one(doc! {"_id": id}, doc! {"$unset": {"to_delete": ""}, "$set": {"status": "Done", "updated_at": now_secs() as i64}}).await;
        }
        self.created.clear();
    }

    /// Supprime tout ce qui a été créé, dans l'ordre inverse. Retourne ce qui n'a pas pu l'être.
    pub async fn rollback(&mut self) -> Vec<Created> {
        let created = std::mem::take(&mut self.created);
        let left = rollback_entries(&self.http, &created, Some(&self.progress)).await;
        if let Some(id) = self.job_id {
            let status = if left.is_empty() { "RolledBack" } else { "RollbackIncomplete" };
            let _ = jobs().await.update_one(doc! {"_id": id}, doc! {"$set": {"status": status, "updated_at": now_secs() as i64}}).await;
        }
        left
    }

    /// Retour en arrière puis erreur `key` (raccourci pour les services).
    pub async fn fail(&mut self, key: &'static str) -> ProvisionError {
        let left_over = self.rollback().await;
        ProvisionError { key, left_over }
    }
}

/// Supprime `created` dans l'ordre inverse. Retourne ce qui n'a pas pu être supprimé.
async fn rollback_entries(http: &Http, created: &[Created], progress: Option<&watch::Sender<Progress>>) -> Vec<Created> {
    if let Some(p) = progress {
        p.send_modify(|p| {
            p.phase = Phase::RollingBack;
            p.done = 0;
            p.total = created.len() as u32;
        });
    }
    let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
    let mut left = vec![];
    for entry in created.iter().rev() {
        let ok = match entry {
            Created::PlaceDoc { id } => db.collection::<mongodb::bson::Document>(PLACES_COLLECTION_NAME).delete_one(doc! {"_id": id}).await.is_ok(),
            Created::RoadDoc { id } => db.collection::<mongodb::bson::Document>(ROADS_COLLECTION_NAME).delete_one(doc! {"_id": id}).await.is_ok(),
            Created::UniverseDocs { universe_id } => {
                let u = db.collection::<mongodb::bson::Document>(UNIVERSES_COLLECTION_NAME).delete_one(doc! {"_id": universe_id}).await.is_ok();
                let s = db.collection::<mongodb::bson::Document>(SERVERS_COLLECTION_NAME).delete_many(doc! {"universe_id": universe_id}).await.is_ok();
                let st = db.collection::<mongodb::bson::Document>(STATS_COLLECTION_NAME).delete_many(doc! {"universe_id": universe_id}).await.is_ok();
                // Monde d'un fichier d'univers (EXPORT_SPEC.md) ou carte, écrits dans la
                // transaction finale : présents seulement si le bot s'est arrêté juste après.
                let mut world = true;
                for coll in universe_world_collections() {
                    world &= db.collection::<mongodb::bson::Document>(coll).delete_many(doc! {"universe_id": universe_id}).await.is_ok();
                }
                u && s && st && world
            }
            Created::ServerDoc { guild_id, universe_id } => {
                let mut mine = doc! {"server_id": guild_id.to_string()};
                if let Some(u) = universe_id {
                    mine.insert("universe_id", u);
                }
                db.collection::<mongodb::bson::Document>(SERVERS_COLLECTION_NAME).delete_one(mine).await.is_ok()
            }
            Created::Channel { channel_id } => match ChannelId::new(*channel_id).delete(http).await {
                Ok(_) => true,
                Err(e) => discord_code(&e) == Some(DISCORD_UNKNOWN_CHANNEL),
            },
            Created::Role { guild_id, role_id } => match http.delete_role(GuildId::new(*guild_id), RoleId::new(*role_id), Some("VerseEngine: rollback")).await {
                Ok(()) => true,
                Err(e) => discord_code(&e) == Some(DISCORD_UNKNOWN_ROLE),
            },
        };
        if !ok {
            eprintln!("[provisioning] rollback: cannot delete {entry:?}");
            left.push(entry.clone());
        }
        if let Some(p) = progress {
            p.send_modify(|p| p.done += 1);
        }
    }
    if let Some(p) = progress {
        p.send_modify(|p| p.phase = if left.is_empty() { Phase::RolledBack } else { Phase::RollbackIncomplete });
    }
    left
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobStatus {
    Running,
    Done,
    RolledBack,
    RollbackIncomplete,
}

/// Tâche longue enregistrée en base, avec son journal.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    #[serde(rename = "_id")]
    pub _id: ObjectId,
    pub kind: String,
    pub universe_id: Option<ObjectId>,
    pub status: JobStatus,
    pub created: Vec<Created>,
    /// Tâche réussie : objets Discord encore à supprimer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub to_delete: Vec<Created>,
    pub updated_at: u64,
}

async fn jobs() -> mongodb::Collection<Job> {
    get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<Job>(PROVISIONING_JOBS_COLLECTION_NAME)
}

fn now_secs() -> u64 {
    chrono::Utc::now().timestamp() as u64
}

/// Tâches commencées par ce processus.
fn started_here() -> std::sync::MutexGuard<'static, std::collections::HashSet<ObjectId>> {
    static IDS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<ObjectId>>> = std::sync::LazyLock::new(Default::default);
    IDS.lock().unwrap_or_else(|p| p.into_inner())
}

/// Défait les tâches interrompues par un arrêt du bot (statut `Running`). Celles que ce processus a
/// commencées sont vivantes : on n'y touche pas.
pub async fn rollback_interrupted_jobs(http: &Http) -> mongodb::error::Result<usize> {
    let alive: Vec<ObjectId> = started_here().iter().copied().collect();
    finish_interrupted_deletions_where(http, doc! {"_id": {"$nin": &alive}}).await?;
    rollback_interrupted_jobs_where(http, doc! {"_id": {"$nin": alive}}).await
}

/// Finit les suppressions Discord des tâches réussies juste avant un arrêt du bot. Une suppression
/// refusée est abandonnée, comme pendant l'import : elle est écrite au journal du bot.
async fn finish_interrupted_deletions_where(http: &Http, filter: mongodb::bson::Document) -> mongodb::error::Result<()> {
    let mut f = doc! {"status": "Done", "to_delete.0": {"$exists": true}};
    f.extend(filter);
    let stopped: Vec<Job> = jobs().await.find(f).await?.try_collect().await?;
    for job in &stopped {
        let left = rollback_entries(http, &job.to_delete, None).await;
        println!("[provisioning] job {} ({}): deletions finished, {} left on Discord", job._id, job.kind, left.len());
        jobs().await.update_one(doc! {"_id": job._id}, doc! {"$unset": {"to_delete": ""}, "$set": {"updated_at": now_secs() as i64}}).await?;
    }
    Ok(())
}

/// Comme [`rollback_interrupted_jobs`], limité aux tâches qui vérifient `filter` (tests).
pub async fn rollback_interrupted_jobs_where(http: &Http, filter: mongodb::bson::Document) -> mongodb::error::Result<usize> {
    let mut f = doc! {"status": "Running"};
    f.extend(filter);
    let interrupted: Vec<Job> = jobs().await.find(f).await?.try_collect().await?;
    for job in &interrupted {
        let left = rollback_entries(http, &job.created, None).await;
        let status = if left.is_empty() { "RolledBack" } else { "RollbackIncomplete" };
        println!("[provisioning] interrupted job {} ({}) rolled back: {status}", job._id, job.kind);
        jobs().await.update_one(doc! {"_id": job._id}, doc! {"$set": {"status": status, "updated_at": now_secs() as i64}}).await?;
    }
    Ok(interrupted.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_role_is_not_delayed() {
        let now = Instant::now();
        assert_eq!(role_pacing_delay(None, now, Duration::from_secs(2)), Duration::ZERO);
    }

    #[test]
    fn roles_are_spaced() {
        let start = Instant::now();
        let later = start + Duration::from_millis(500);
        assert_eq!(role_pacing_delay(Some(start), later, Duration::from_secs(2)), Duration::from_millis(1500));
        let much_later = start + Duration::from_secs(3);
        assert_eq!(role_pacing_delay(Some(start), much_later, Duration::from_secs(2)), Duration::ZERO);
    }

    #[test]
    fn journal_entries_round_trip_through_bson() {
        let entries = vec![
            Created::Role { guild_id: u64::MAX, role_id: 1 },
            Created::Channel { channel_id: 2 },
            Created::PlaceDoc { id: ObjectId::new() },
        ];
        for e in entries {
            let b = to_bson(&e).unwrap();
            let back: Created = mongodb::bson::from_bson(b).unwrap();
            assert_eq!(back, e);
        }
    }

    /// Tests contre l'API REST Discord et MongoDB. Serveur : `VERSEENGINE_TEST_GUILD_ID`.
    mod discord_integration {
        use super::super::place::provision_place;
        use super::super::road::provision_road;
        use super::*;
        use crate::test_support::{block_on, discord_http, required_env_u64};
        use serenity::all::PermissionOverwriteType;

        /// Seule la réponse « salon inconnu » de Discord prouve qu'il a disparu.
        async fn exists_channel(http: &Http, id: u64) -> bool {
            match http.get_channel(ChannelId::new(id)).await {
                Ok(_) => true,
                Err(e) if discord_code(&e) == Some(DISCORD_UNKNOWN_CHANNEL) => false,
                Err(e) => panic!("channel {id}: {e:?}"),
            }
        }

        /// Exécute `test` avec un nom de lieu unique, puis supprime du serveur de test ce qui porte
        /// encore ce nom, même si le test échoue en route (audit n°10, H2). Un test qui passe ne doit
        /// rien laisser : un reste est une erreur.
        async fn with_place_name<F: std::future::Future<Output = ()>>(prefix: &str, test: impl FnOnce(Arc<Http>, u64, String) -> F) {
            use futures::FutureExt;
            // MongoDB d'abord : sans base, rien ne doit être créé sur Discord.
            let _ = get_db_client().await;
            let http = discord_http();
            let guild = required_env_u64("VERSEENGINE_TEST_GUILD_ID");
            let name = format!("{prefix}-{}", crate::test_support::random_id());
            let result = std::panic::AssertUnwindSafe(test(http.clone(), guild, name.clone())).catch_unwind().await;

            let channels = http.get_channels(GuildId::new(guild)).await.expect("the channels of the test server");
            let categories: Vec<ChannelId> = channels.iter().filter(|c| c.name == name).map(|c| c.id).collect();
            // Les salons d'une catégorie avant elle.
            let inside = channels.iter().filter(|c| c.parent_id.is_some_and(|p| categories.contains(&p))).map(|c| c.id);
            let mut left = vec![];
            for id in inside.chain(categories.iter().copied()) {
                left.push(format!("channel {id}: deleted {}", id.delete(&http).await.is_ok()));
            }
            for role in http.get_guild_roles(GuildId::new(guild)).await.expect("the roles of the test server").iter().filter(|r| r.name == name) {
                left.push(format!("role {}: deleted {}", role.id, http.delete_role(GuildId::new(guild), role.id, None).await.is_ok()));
            }
            if !left.is_empty() {
                eprintln!("{name}: left on Discord by the test: {left:?}");
            }
            if let Err(panic) = result {
                std::panic::resume_unwind(panic);
            }
            assert!(left.is_empty(), "the rollback left something on Discord: {left:?}");
        }

        async fn exists_role(http: &Http, guild: u64, id: u64) -> bool {
            http.get_guild_roles(GuildId::new(guild)).await.unwrap().iter().any(|r| r.id.get() == id)
        }

        async fn place_doc_exists(id: ObjectId) -> bool {
            get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<mongodb::bson::Document>(PLACES_COLLECTION_NAME)
                .find_one(doc! {"_id": id}).await.unwrap().is_some()
        }

        /// Un lieu complet est créé (rôle, catégorie visible du seul rôle, salon générique
        /// synchronisé), puis une route vers une catégorie invalide échoue : **tout** est défait,
        /// lieu compris (I13).
        #[test]
        #[ignore = "integration test: needs MongoDB, DISCORD_TOKEN and VERSEENGINE_TEST_GUILD_ID; run with --ignored"]
        fn a_failure_rolls_back_everything_created_so_far() {
            block_on(with_place_name("test-provisioning", async |http, guild, name| {
                let mut p = Provisioner::new(http.clone());
                p.set_role_interval(Duration::from_millis(200));
                let universe_id = ObjectId::new();

                let place = provision_place(&mut p, universe_id, guild, &name, "fr").await.expect("the place is created");
                let central = place.central_channel_id.unwrap();
                let c = http.get_channel(ChannelId::new(central)).await.unwrap().guild().unwrap();
                assert_eq!(c.name, "place-centrale");
                assert_eq!(c.parent_id.map(|x| x.get()), Some(place.category_id));
                let cat = http.get_channel(ChannelId::new(place.category_id)).await.unwrap().guild().unwrap();
                let mut a: Vec<_> = c.permission_overwrites.iter().map(|o| (format!("{:?}", o.kind), o.allow.bits(), o.deny.bits())).collect();
                let mut b: Vec<_> = cat.permission_overwrites.iter().map(|o| (format!("{:?}", o.kind), o.allow.bits(), o.deny.bits())).collect();
                a.sort();
                b.sort();
                assert_eq!(a, b, "the central channel is synced with its category");
                assert!(cat.permission_overwrites.iter().any(|o| o.kind == PermissionOverwriteType::Role(RoleId::new(place.role))));
                assert!(place_doc_exists(place._id).await);
                assert_eq!(p.created().len(), 4, "role, category, channel, document");

                // Catégorie invalide : le salon de la route ne peut pas être créé.
                let err = provision_road(&mut p, guild, central, &place, &place, 3, false, false).await.expect_err("an invalid category");
                assert_eq!(err.key, "create_road__create_channel_failed");
                assert!(err.left_over.is_empty(), "everything is deleted: {:?}", err.left_over);
                assert!(!exists_channel(&http, central).await);
                assert!(!exists_channel(&http, place.category_id).await);
                assert!(!exists_role(&http, guild, place.role).await);
                assert!(!place_doc_exists(place._id).await);
            }));
        }

        /// Une tâche longue interrompue (le bot s'arrête avant la fin) est défaite au démarrage
        /// suivant grâce à son journal en base.
        #[test]
        #[ignore = "integration test: needs MongoDB, DISCORD_TOKEN and VERSEENGINE_TEST_GUILD_ID; run with --ignored"]
        fn an_interrupted_job_is_rolled_back_at_startup() {
            block_on(with_place_name("test-interrupted", async |http, guild, name| {
                let universe_id = ObjectId::new();
                let mut p = Provisioner::with_job(http.clone(), "test", Some(universe_id), 1).await.unwrap();
                let job = p.job_id().unwrap();
                let place = provision_place(&mut p, universe_id, guild, &name, "en-US").await.unwrap();
                assert_eq!(http.get_channel(ChannelId::new(place.central_channel_id.unwrap())).await.unwrap().guild().unwrap().name, "central-square");
                drop(p); // arrêt brutal : ni finish, ni rollback

                let stored = jobs().await.find_one(doc! {"_id": job}).await.unwrap().unwrap();
                assert_eq!(stored.status, JobStatus::Running);
                assert_eq!(stored.created.len(), 4);

                let n = rollback_interrupted_jobs_where(&http, doc! {"_id": job}).await.unwrap();
                assert_eq!(n, 1);
                assert!(!exists_channel(&http, place.category_id).await);
                assert!(!exists_role(&http, guild, place.role).await);
                assert!(!place_doc_exists(place._id).await);
                let stored = jobs().await.find_one(doc! {"_id": job}).await.unwrap().unwrap();
                assert_eq!(stored.status, JobStatus::RolledBack);
                jobs().await.delete_one(doc! {"_id": job}).await.unwrap();
            }));
        }

        /// Progression : chaque étape est comptée, puis le retour en arrière a sa propre
        /// progression (I13).
        #[test]
        #[ignore = "integration test: needs MongoDB, DISCORD_TOKEN and VERSEENGINE_TEST_GUILD_ID; run with --ignored"]
        fn progress_is_reported_while_creating_and_rolling_back() {
            block_on(with_place_name("test-progress", async |http, guild, name| {
                let mut p = Provisioner::new(http.clone());
                let rx = p.subscribe();
                p.set_total(1);
                let place = provision_place(&mut p, ObjectId::new(), guild, &name, "fr").await.unwrap();
                p.step_done();
                assert_eq!((rx.borrow().done, rx.borrow().total), (1, 1));
                let left = p.rollback().await;
                assert!(left.is_empty());
                let last = rx.borrow().clone();
                assert_eq!(last, Progress { phase: Phase::RolledBack, done: 4, total: 4 });
                assert!(!exists_channel(&http, place.category_id).await);
            }));
        }
    }
}

#[cfg(test)]
mod audit7_tests {
    use super::*;
    use crate::item::eco_test_support::fake_discord;
    use crate::test_support::{block_on, random_id};

    /// Audit n°7, V7 : le bot s'arrête entre la fin d'un import et ses suppressions sur Discord ; elles
    /// sont faites au démarrage suivant, et ce qui a été créé reste.
    #[test]
    #[ignore = "needs MongoDB"]
    fn deletions_left_by_a_stop_are_finished_at_startup() {
        block_on(async {
            let http = fake_discord(0).await;
            let p = Provisioner::with_job(http.clone(), "test", None, 1).await.unwrap();
            let job = p.job_id().unwrap();
            let mut session = get_db_client().await.start_session().await.unwrap();
            session.start_transaction().await.unwrap();
            p.finish_with_session(&mut session, &[Created::Channel { channel_id: random_id() }]).await.unwrap();
            crate::trade::service::commit(&mut session).await.unwrap();
            drop(p); // arrêt brutal
            let stored = async || jobs().await.find_one(doc! {"_id": job}).await.unwrap().unwrap();
            assert_eq!((stored().await.to_delete.len(), stored().await.created.len()), (1, 0));
            assert_eq!(rollback_interrupted_jobs_where(&http, doc! {"_id": job}).await.unwrap(), 0, "a finished job is not undone");
            finish_interrupted_deletions_where(&http, doc! {"_id": job}).await.unwrap();
            assert_eq!((stored().await.to_delete.len(), stored().await.status), (0, JobStatus::Done));
            jobs().await.delete_one(doc! {"_id": job}).await.unwrap();
        });
    }

    /// Audit n°8, F8 : annuler le rattachement d'un serveur ne le retire pas d'un autre univers.
    #[test]
    #[ignore = "needs MongoDB"]
    fn undoing_a_job_leaves_a_server_linked_elsewhere() {
        block_on(async {
            let http = fake_discord(0).await;
            let (u, guild) = crate::item::eco_test_support::universe().await;
            let linked = async || crate::database::server::get_server_by_id(guild).await.unwrap().is_some();
            assert!(linked().await);
            assert!(rollback_entries(&http, &[Created::ServerDoc { guild_id: guild, universe_id: Some(ObjectId::new()) }], None).await.is_empty());
            assert!(linked().await, "another universe has it now");
            assert!(rollback_entries(&http, &[Created::ServerDoc { guild_id: guild, universe_id: Some(u) }], None).await.is_empty());
            assert!(!linked().await);
            crate::erasure::erase_universe(u).await.unwrap();
        });
    }
}
