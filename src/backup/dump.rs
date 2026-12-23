//! Appel de `mongodump` et gestion des fichiers du dossier de sauvegarde (IO).
//!
//! Le mot de passe ne passe jamais sur la ligne de commande : il est écrit dans un fichier YAML
//! temporaire en `0600`, passé par `--config` et supprimé dès la fin (voir
//! `docs/activity/BACKUP_SPEC.md`, « Sécurité »).

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Context as _, anyhow, bail};
use chrono::{DateTime, Utc};

use super::naming::{self, Label, Metadata, Reason};
use super::retention::{self, Entry, Policy};

/// Collections des fichiers audio (bucket GridFS des musiques) : exclues des sauvegardes
/// régulières, seules dans la sauvegarde des musiques.
pub fn music_collections() -> [String; 2] {
    let bucket = crate::database::music::BUCKET;
    [format!("{bucket}.files"), format!("{bucket}.chunks")]
}

/// Ce que copie une sauvegarde : la base du jeu, sauf les collections `exclude`.
#[derive(Debug, Clone, PartialEq)]
pub struct Scope {
    pub db: String,
    pub exclude: Vec<String>,
}

impl Scope {
    /// Sauvegarde régulière : toute la base du jeu sauf les fichiers audio.
    pub fn regular() -> Self {
        Scope { db: crate::database::db_namespace::VERSEENGINE_DB_NAME.to_string(), exclude: music_collections().to_vec() }
    }

    /// Sauvegarde des musiques : toutes les collections de `existing` sauf les fichiers audio
    /// sont exclues.
    pub fn music(existing: &[String]) -> Self {
        let music = music_collections();
        let mut exclude: Vec<String> = existing.iter().filter(|c| !music.contains(c)).cloned().collect();
        exclude.sort();
        Scope { db: crate::database::db_namespace::VERSEENGINE_DB_NAME.to_string(), exclude }
    }

    fn args(&self) -> Vec<String> {
        let mut args = vec!["--db".to_string(), self.db.clone()];
        for c in &self.exclude {
            args.push("--excludeCollection".to_string());
            args.push(c.clone());
        }
        args
    }

    /// Commande écrite dans les métadonnées (sans paramètre de connexion).
    pub fn command(&self) -> String {
        format!("mongodump {} --archive --gzip", self.args().join(" "))
    }
}

/// Âge au-delà duquel un fichier `.partial` (sauvegarde interrompue) est supprimé.
const STALE_PARTIAL: Duration = Duration::from_secs(6 * 3600);

/// Paramètres de connexion à MongoDB (mêmes variables que `database::db_client`).
#[derive(Clone)]
pub struct Connection {
    pub user: String,
    pub password: String,
    pub host: String,
    pub port: String,
    pub auth_source: String,
}

impl std::fmt::Debug for Connection {
    /// Le mot de passe n'apparaît jamais, même dans un `{:?}`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connection")
            .field("user", &self.user)
            .field("password", &"***")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("auth_source", &self.auth_source)
            .finish()
    }
}

/// Configuration complète des sauvegardes.
#[derive(Debug, Clone)]
pub struct Config {
    pub dir: PathBuf,
    pub mongodump: String,
    pub timeout: Duration,
    pub conn: Connection,
}

/// Fichier temporaire contenant un secret : supprimé quand la valeur est abandonnée (fin normale,
/// erreur ou délai dépassé).
struct SecretFile(PathBuf);

impl SecretFile {
    fn create(content: &str) -> anyhow::Result<Self> {
        let path = std::env::temp_dir().join(format!("verseengine-mongodump-{}.yaml", uuid::Uuid::new_v4()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .with_context(|| format!("cannot create the temporary mongodump config in {}", std::env::temp_dir().display()))?;
        let guard = SecretFile(path);
        file.write_all(content.as_bytes()).context("cannot write the temporary mongodump config")?;
        Ok(guard)
    }
}

impl Drop for SecretFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Crée le dossier (`0700`) si besoin et vérifie qu'on peut y écrire.
pub fn check_dir(dir: &Path) -> anyhow::Result<()> {
    if !dir.exists() {
        fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    let probe = dir.join(format!(".verseengine-write-test-{}", uuid::Uuid::new_v4()));
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&probe)
        .with_context(|| format!("{} is not writable", dir.display()))?;
    let _ = fs::remove_file(&probe);
    Ok(())
}

/// Version de `mongodump` (première ligne de `--version`) : vérifie qu'il est installé.
pub async fn mongodump_version(bin: &str) -> anyhow::Result<String> {
    let out = tokio::process::Command::new(bin)
        .arg("--version")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(Duration::from_secs(30), out)
        .await
        .map_err(|_| anyhow!("`{bin} --version` timed out"))?
        .with_context(|| format!("cannot run `{bin}`"))?;
    if !out.status.success() {
        bail!("`{bin} --version` failed ({})", out.status);
    }
    Ok(String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or_default().trim().to_string())
}

/// Dernières lignes (au plus `max` octets) d'une sortie d'erreur, pour les journaux.
fn tail(bytes: &[u8], max: usize) -> String {
    let s = String::from_utf8_lossy(bytes);
    let s = s.trim();
    if s.len() <= max {
        return s.to_string();
    }
    let mut start = s.len() - max;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    format!("…{}", &s[start..])
}

/// Écrit `content` dans `path` de façon atomique (fichier temporaire puis renommage), en `0600`.
fn write_atomically(path: &Path, content: &[u8]) -> anyhow::Result<()> {
    let tmp = path.with_extension("json.tmp");
    let mut file = OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    file.write_all(content)?;
    file.sync_all()?;
    fs::rename(&tmp, path)?;
    Ok(())
}

/// Prend une sauvegarde complète dans `cfg.dir` et écrit ses métadonnées.
///
/// L'appelant garantit qu'une seule sauvegarde tourne à la fois.
pub async fn take(cfg: &Config, reason: Reason, label: &Label, scope: &Scope) -> anyhow::Result<Metadata> {
    // Nom unique (à la seconde) : on attend la seconde suivante en cas de collision.
    let (started_at, archive_name, partial) = loop {
        let now = Utc::now();
        let name = naming::archive_name(now, reason);
        let partial = cfg.dir.join(format!("{name}{}", naming::PARTIAL_SUFFIX));
        if !cfg.dir.join(&name).exists() && !partial.exists() {
            break (now, name, partial);
        }
        tokio::time::sleep(Duration::from_millis(1100)).await;
    };
    // Créée d'avance en `0600` : mongodump l'ouvre et la remplit sans changer ses droits.
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&partial)
        .with_context(|| format!("cannot create {}", partial.display()))?;

    let duration = match run_mongodump(cfg, &partial, scope).await {
        Ok(d) => d,
        Err(e) => {
            let _ = fs::remove_file(&partial);
            return Err(e);
        }
    };

    let final_path = cfg.dir.join(&archive_name);
    fs::rename(&partial, &final_path).with_context(|| format!("cannot rename {}", partial.display()))?;
    let size_bytes = fs::metadata(&final_path).map(|m| m.len()).unwrap_or(0);
    let finished_at = Utc::now();
    let meta = Metadata {
        format: 1,
        archive: archive_name.clone(),
        reason,
        started_at: started_at.with_nanosecond_zero(),
        finished_at: finished_at.with_nanosecond_zero(),
        duration_ms: duration.as_millis() as u64,
        size_bytes,
        command: scope.command(),
        universe_id: label.universe_id.clone(),
        universe_name: label.universe_name.clone(),
        user_id: label.user_id.map(|u| u.to_string()),
    };
    let meta_name = naming::meta_name_for(&archive_name).expect("archive names end with the archive extension");
    let json = serde_json::to_vec_pretty(&meta)?;
    write_atomically(&cfg.dir.join(meta_name), &json).context("cannot write the backup metadata")?;
    Ok(meta)
}

trait NoNanos {
    fn with_nanosecond_zero(self) -> Self;
}

impl NoNanos for DateTime<Utc> {
    fn with_nanosecond_zero(self) -> Self {
        use chrono::Timelike as _;
        self.with_nanosecond(0).unwrap_or(self)
    }
}

/// Lance `mongodump` vers `archive`. Renvoie la durée de la copie.
async fn run_mongodump(cfg: &Config, archive: &Path, scope: &Scope) -> anyhow::Result<Duration> {
    let c = &cfg.conn;
    let secret = SecretFile::create(&format!("password: {}\n", naming::yaml_double_quoted(&c.password)))?;
    let started = Instant::now();
    let child = tokio::process::Command::new(&cfg.mongodump)
        .arg("--host")
        .arg(&c.host)
        .arg("--port")
        .arg(&c.port)
        .arg("--username")
        .arg(&c.user)
        .arg("--authenticationDatabase")
        .arg(&c.auth_source)
        .arg("--config")
        .arg(&secret.0)
        .args(scope.args())
        .arg(format!("--archive={}", archive.display()))
        .arg("--gzip")
        // Le processus fils n'hérite d'aucun secret du bot (jeton Discord, MONGODB_PASSWORD…).
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("cannot start `{}`", cfg.mongodump))?;
    // Délai dépassé : la future est abandonnée, `kill_on_drop` arrête mongodump.
    let out = tokio::time::timeout(cfg.timeout, child.wait_with_output())
        .await
        .map_err(|_| anyhow!("mongodump timed out after {} s", cfg.timeout.as_secs()))?
        .context("mongodump did not finish")?;
    drop(secret);
    if !out.status.success() {
        bail!("mongodump failed ({}): {}", out.status, tail(&out.stderr, 1500));
    }
    Ok(started.elapsed())
}

/// Sauvegardes présentes dans `dir` (archives complètes au format attendu uniquement).
pub fn list(dir: &Path) -> anyhow::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for item in fs::read_dir(dir).with_context(|| format!("cannot list {}", dir.display()))? {
        let item = item?;
        let Some(name) = item.file_name().to_str().map(str::to_string) else { continue };
        if let Some((started_at, reason)) = naming::parse_archive_name(&name) {
            // Univers d'une sauvegarde annotée : dans ses métadonnées (plafond par univers).
            let universe = if reason.is_labeled() {
                naming::meta_name_for(&name)
                    .and_then(|m| fs::read(dir.join(m)).ok())
                    .and_then(|b| serde_json::from_slice::<naming::Metadata>(&b).ok())
                    .and_then(|m| m.universe_id)
            } else {
                None
            };
            entries.push(Entry { name, started_at, reason, universe });
        }
    }
    Ok(entries)
}

/// Applique la rétention : supprime les archives (et leurs métadonnées) devenues inutiles, et
/// les fichiers temporaires abandonnés. Renvoie les archives supprimées.
pub fn prune(dir: &Path, now: DateTime<Utc>, policy: &Policy) -> anyhow::Result<Vec<String>> {
    let entries = list(dir)?;
    let mut deleted = Vec::new();
    for name in retention::to_delete(&entries, now, policy) {
        match fs::remove_file(dir.join(&name)) {
            Ok(()) => {
                if let Some(meta) = naming::meta_name_for(&name) {
                    let _ = fs::remove_file(dir.join(meta));
                }
                deleted.push(name);
            }
            Err(e) => tracing::warn!(archive = %name, error = %e, "backup: suppression impossible"),
        }
    }
    // Restes d'une sauvegarde interrompue (arrêt brutal du bot pendant la copie).
    for item in fs::read_dir(dir)?.flatten() {
        let Some(name) = item.file_name().to_str().map(str::to_string) else { continue };
        let temporary = name.ends_with(naming::PARTIAL_SUFFIX) || name.ends_with(".json.tmp");
        if !name.starts_with(naming::PREFIX) || !temporary {
            continue;
        }
        let old = item.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > STALE_PARTIAL);
        if old && fs::remove_file(item.path()).is_ok() {
            tracing::info!(file = %name, "backup: fichier temporaire abandonné supprimé");
        }
    }
    Ok(deleted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration as ChronoDuration, TimeZone};

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("verseengine-backup-test-{tag}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_connection_debug_output_hides_the_password() {
        let c = Connection { user: "u".into(), password: "s3cr3t".into(), host: "h".into(), port: "1".into(), auth_source: "admin".into() };
        let shown = format!("{c:?}");
        assert!(!shown.contains("s3cr3t"));
        assert!(shown.contains("***"));
    }

    #[test]
    fn the_secret_file_is_private_and_removed_on_drop() {
        let secret = SecretFile::create("password: \"x\"\n").unwrap();
        let path = secret.0.clone();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        drop(secret);
        assert!(!path.exists());
    }

    #[test]
    fn check_dir_creates_a_private_directory() {
        let parent = temp_dir("check");
        let dir = parent.join("nested/backups");
        check_dir(&dir).unwrap();
        assert!(dir.is_dir());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0, "the probe file is removed");
        assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        fs::remove_dir_all(parent).unwrap();
    }

    #[test]
    fn prune_deletes_archives_with_their_metadata_and_ignores_foreign_files() {
        let dir = temp_dir("prune");
        let now = Utc.with_ymd_and_hms(2026, 12, 20, 12, 0, 0).unwrap();
        let old = now - ChronoDuration::days(10) + ChronoDuration::hours(3); // pas la 1re du jour
        let day_keeper = now - ChronoDuration::days(10);
        for t in [old, day_keeper, now] {
            let name = naming::archive_name(t, Reason::Scheduled);
            fs::write(dir.join(&name), b"x").unwrap();
            fs::write(dir.join(naming::meta_name_for(&name).unwrap()), b"{}").unwrap();
        }
        fs::write(dir.join("notes.txt"), b"keep me").unwrap();
        // Partielle récente : gardée (peut être une sauvegarde en cours).
        let partial = format!("{}{}", naming::archive_name(now, Reason::BeforeImport), naming::PARTIAL_SUFFIX);
        fs::write(dir.join(&partial), b"x").unwrap();

        let deleted = prune(&dir, now, &Policy::default()).unwrap();
        let old_name = naming::archive_name(old, Reason::Scheduled);
        assert_eq!(deleted, vec![old_name.clone()]);
        assert!(!dir.join(&old_name).exists());
        assert!(!dir.join(naming::meta_name_for(&old_name).unwrap()).exists());
        assert!(dir.join("notes.txt").exists());
        assert!(dir.join(&partial).exists());
        assert_eq!(list(&dir).unwrap().len(), 2);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn stderr_tails_are_bounded_and_utf8_safe() {
        assert_eq!(tail(b"  short \n", 100), "short");
        let long = "é".repeat(1000);
        let t = tail(long.as_bytes(), 11);
        assert!(t.starts_with('…'));
        assert!(t.len() <= 11 + '…'.len_utf8() + 1);
    }

    /// Sauvegardes réelles de la base de test (régulière puis musiques), relues par
    /// `mongorestore --dryRun` puis restaurées dans des bases jetables (supprimées ensuite) pour
    /// vérifier leur contenu. Variables `MONGODB_*` requises ; `mongodump`/`mongorestore` dans le
    /// PATH.
    #[test]
    #[ignore = "integration test: needs a running MongoDB replica set and mongodump; run with --ignored"]
    fn a_real_backup_is_restorable() {
        crate::test_support::block_on(async {
            let dir = temp_dir("real");
            let cfg = Config { dir: dir.clone(), mongodump: "mongodump".into(), timeout: Duration::from_secs(600), conn: super::super::connection_from_env().expect("MONGODB_* variables") };
            check_dir(&cfg.dir).unwrap();
            let live_db = crate::database::db_namespace::VERSEENGINE_DB_NAME;
            let music = music_collections();
            let live = collections(live_db).await;
            let suffix = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
            let rename = |target: &str| [format!("{live_db}.*"), format!("{target}.*")];

            // 1. Régulière : tout sauf les fichiers audio.
            let label = Label { universe_id: Some("000000000000000000000000".into()), universe_name: Some("Test « univers »".into()), user_id: Some(42) };
            let meta = take(&cfg, Reason::BeforeImport, &label, &Scope::regular()).await.expect("backup");
            assert!(meta.size_bytes > 0);
            assert!(meta.command.contains("--excludeCollection music_files.chunks"), "{}", meta.command);
            let archive = dir.join(&meta.archive);
            assert_eq!(fs::metadata(&archive).unwrap().permissions().mode() & 0o777, 0o600);
            let json: Metadata = serde_json::from_slice(&fs::read(dir.join(naming::meta_name_for(&meta.archive).unwrap())).unwrap()).unwrap();
            assert_eq!(json, meta);
            assert_eq!(json.user_id.as_deref(), Some("42"));
            // Aucun fichier temporaire de configuration laissé derrière.
            let leftovers = fs::read_dir(std::env::temp_dir()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("verseengine-mongodump-")).count();
            assert_eq!(leftovers, 0);
            mongorestore(&cfg.conn, &archive, &["--dryRun"]).await;
            let target = format!("VerseEngine_backup_test_{suffix}");
            let [from, to] = rename(&target);
            mongorestore(&cfg.conn, &archive, &["--nsInclude", &from, "--nsFrom", &from, "--nsTo", &to]).await;
            let restored = collections(&target).await;
            crate::database::db_client::get_db_client().await.database(&target).drop().await.unwrap();
            let expected: Vec<String> = live.iter().filter(|c| !music.contains(c)).cloned().collect();
            // Une collection vide créée par le bot pendant le test peut manquer : on vérifie
            // l'inclusion, à une collection près, et l'absence des fichiers audio.
            assert!(restored.iter().all(|c| expected.contains(c)), "restored {restored:?} expected {expected:?}");
            assert!(expected.len() - restored.len() <= 1, "restored {restored:?} expected {expected:?}");
            assert!(!restored.iter().any(|c| music.contains(c)));

            // 2. Musiques : les fichiers audio seuls.
            let meta = take(&cfg, Reason::Music, &Label::default(), &Scope::music(&live)).await.expect("music backup");
            let archive = dir.join(&meta.archive);
            mongorestore(&cfg.conn, &archive, &["--dryRun"]).await;
            let target = format!("VerseEngine_music_test_{suffix}");
            let [from, to] = rename(&target);
            mongorestore(&cfg.conn, &archive, &["--nsInclude", &from, "--nsFrom", &from, "--nsTo", &to]).await;
            let restored = collections(&target).await;
            crate::database::db_client::get_db_client().await.database(&target).drop().await.unwrap();
            let expected: Vec<String> = live.iter().filter(|c| music.contains(c)).cloned().collect();
            assert_eq!(restored, expected);

            assert_eq!(list(&dir).unwrap().len(), 2);
            fs::remove_dir_all(dir).unwrap();
        });
    }

    /// Lance `mongorestore` (mot de passe par `--config`) avec `extra` ; échoue le test sinon.
    async fn mongorestore(conn: &Connection, archive: &Path, extra: &[&str]) {
        let secret = SecretFile::create(&format!("password: {}\n", naming::yaml_double_quoted(&conn.password))).unwrap();
        let out = tokio::process::Command::new("mongorestore")
            .args(["--host", &conn.host, "--port", &conn.port, "--username", &conn.user, "--authenticationDatabase", &conn.auth_source])
            .arg("--config")
            .arg(&secret.0)
            .arg(format!("--archive={}", archive.display()))
            .arg("--gzip")
            .args(extra)
            .output()
            .await
            .unwrap();
        assert!(out.status.success(), "mongorestore {extra:?}: {}", tail(&out.stderr, 2000));
    }

    /// Collections d'une base (hors `system.*`), triées.
    async fn collections(db: &str) -> Vec<String> {
        let mut names = crate::database::db_client::get_db_client().await.database(db).list_collection_names().await.unwrap();
        names.retain(|n| !n.starts_with("system."));
        names.sort();
        names
    }

    #[test]
    fn scopes_build_the_expected_mongodump_options() {
        let regular = Scope::regular();
        assert_eq!(regular.command(), "mongodump --db VerseEngine --excludeCollection music_files.files --excludeCollection music_files.chunks --archive --gzip");
        let existing: Vec<String> = ["places", "music_files.chunks", "music_tracks", "music_files.files"].iter().map(|s| s.to_string()).collect();
        let music = Scope::music(&existing);
        assert_eq!(music.exclude, vec!["music_tracks".to_string(), "places".to_string()]);
    }
}
