//! # Effacements définitifs et leur journal
//!
//! - **Univers** ([`erase_universe`]) : tout document de la base qui porte son identifiant
//!   (`universe_id`, ou `_id` égal à l'univers) dans **toutes** les collections, plus ses fichiers
//!   (musiques, sauvegardes `.map`, fonds de carte). Une collection ajoutée plus tard est donc
//!   couverte sans y penser, du moment qu'elle range l'univers dans `universe_id`.
//! - **Personnage** : `characters::deletion` (données du joueur dans l'univers).
//!
//! Chaque effacement est écrit dans un **journal hors de la base**, `<BACKUP_DIR>/erasures.jsonl`
//! (une ligne JSON par effacement : date, sorte, univers, joueur). Une restauration de sauvegarde
//! ramène les données effacées depuis ; `RpBot_reborn reapply-erasures <archive>` les efface de
//! nouveau (procédure : `docs/activity/BACKUP_SPEC.md`, « Restauration et effacements »).

use std::io::Write;
use std::path::PathBuf;

use futures::TryStreamExt;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, Document};
use serde::{Deserialize, Serialize};

use crate::database::db_client::get_db_client;
use crate::database::db_namespace::VERSEENGINE_DB_NAME;
use crate::discord::poise_structs::Error;

/// Nom du journal, dans `BACKUP_DIR`.
pub const JOURNAL_FILE: &str = "erasures.jsonl";

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Character,
    Universe,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Secondes Unix.
    pub at: u64,
    pub kind: Kind,
    pub universe_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn journal_path() -> Option<PathBuf> {
    std::env::var_os("BACKUP_DIR").filter(|d| !d.is_empty()).map(|d| PathBuf::from(d).join(JOURNAL_FILE))
}

/// Ajoute une ligne au journal. Sans `BACKUP_DIR` (pas de sauvegardes, donc rien à
/// ré-effacer) : rien. Une écriture impossible est signalée, l'effacement reste fait.
pub fn record(kind: Kind, universe_id: ObjectId, user_id: Option<u64>) {
    let Some(path) = journal_path() else { return };
    let entry = Entry { at: now(), kind, universe_id: universe_id.to_hex(), user_id: user_id.map(|u| u.to_string()) };
    let written = (|| -> std::io::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut f = options.open(&path)?;
        let line = serde_json::to_string(&entry).map_err(std::io::Error::other)?;
        writeln!(f, "{line}")
    })();
    if let Err(e) = written {
        tracing::error!(path = %path.display(), error = %e, ?entry, "effacement : journal impossible à écrire (à noter à la main pour une restauration)");
    }
}

/// Lignes du journal (une ligne illisible est ignorée et signalée).
pub fn parse_journal(text: &str) -> Vec<Entry> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(l).map_err(|e| tracing::warn!(error = %e, line = l, "effacement : ligne du journal illisible")).ok())
        .collect()
}

/// Date d'une sauvegarde : nom d'archive (`verseengine-20261129T030000Z-…`) ou secondes Unix.
pub fn since_of(arg: &str) -> Option<u64> {
    let name = std::path::Path::new(arg.trim()).file_name()?.to_str()?;
    if let Ok(secs) = name.parse::<u64>() {
        return Some(secs);
    }
    crate::backup::naming::parse_archive_name(name).map(|(t, _)| t.timestamp().max(0) as u64)
}

/// Effacements à refaire après restauration d'une sauvegarde prise à `since` : ceux faits depuis
/// (marge d'une heure : une sauvegarde dure quelques instants, refaire un effacement est sans effet).
pub fn to_reapply(entries: &[Entry], since: u64) -> Vec<Entry> {
    entries.iter().filter(|e| e.at + 3600 >= since).cloned().collect()
}

// ---------------------------------------------------------------------------
// Univers
// ---------------------------------------------------------------------------

/// Collections GridFS (`<bucket>.files` / `.chunks`) : effacées par leurs fichiers, pas par le
/// balayage.
fn is_gridfs(name: &str) -> bool {
    name.ends_with(".files") || name.ends_with(".chunks")
}

/// Supprime les fichiers d'un bucket GridFS qui répondent à `filter` (sur `<bucket>.files`).
async fn delete_files(bucket: &str, filter: Document) -> mongodb::error::Result<()> {
    let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
    let files: Vec<Document> = db.collection::<Document>(&format!("{bucket}.files")).find(filter).await?.try_collect().await?;
    let gridfs = db.gridfs_bucket(mongodb::options::GridFsBucketOptions::builder().bucket_name(bucket.to_string()).build());
    for f in files {
        if let Some(id) = f.get("_id").cloned() {
            let _ = gridfs.delete(id).await;
        }
    }
    Ok(())
}

/// Efface tout ce qui appartient à l'univers. Recommençable : un second passage ne trouve rien.
pub async fn erase_universe(universe_id: ObjectId) -> Result<(), Error> {
    crate::travel::logic::forget_universe(universe_id).await;
    // Fichiers d'abord : leurs références sont dans les collections balayées ensuite.
    crate::database::music::delete_universe_music(universe_id).await?;
    delete_files("map_sources", doc! {"metadata.universe_id": universe_id}).await?;
    delete_files("map_backgrounds", doc! {"filename": {"$regex": format!("^{}\\.", universe_id.to_hex())}}).await?;

    let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
    let mine = doc! {"$or": [{"universe_id": universe_id}, {"_id": universe_id}]};
    for name in db.list_collection_names().await? {
        if name.starts_with("system.") || is_gridfs(&name) {
            continue;
        }
        db.collection::<Document>(&name).delete_many(mine.clone()).await?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Ré-effacement après restauration
// ---------------------------------------------------------------------------

/// Refait les effacements du journal postérieurs à la sauvegarde restaurée (`since`). Renvoie
/// (personnages, univers) traités.
pub async fn reapply(since: u64) -> Result<(usize, usize), Error> {
    let path = journal_path().ok_or("BACKUP_DIR absent : pas de journal des effacements")?;
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("{}: {e}", path.display()).into()),
    };
    let (mut characters, mut universes) = (0, 0);
    for e in to_reapply(&parse_journal(&text), since) {
        let Ok(universe_id) = ObjectId::parse_str(&e.universe_id) else { continue };
        match (e.kind, e.user_id.as_deref().and_then(|u| u.parse::<u64>().ok())) {
            (Kind::Universe, _) => {
                erase_universe(universe_id).await?;
                universes += 1;
            }
            (Kind::Character, Some(user_id)) => {
                crate::characters::deletion::erase_again(universe_id, user_id).await?;
                characters += 1;
            }
            (Kind::Character, None) => {}
        }
    }
    Ok((characters, universes))
}

/// Ligne de commande `reapply-erasures <archive restaurée | secondes Unix>`.
pub async fn run_cli(arg: Option<&str>) -> Result<String, Error> {
    let arg = arg.ok_or("usage : RpBot_reborn reapply-erasures <nom de l'archive restaurée | secondes Unix>")?;
    let since = since_of(arg).ok_or("date illisible : donnez le nom de l'archive restaurée ou des secondes Unix")?;
    let (c, u) = reapply(since).await?;
    Ok(format!("effacements refaits depuis {since} : {c} personnage(s), {u} univers"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn journal_lines_round_trip_and_bad_lines_are_skipped() {
        let e = Entry { at: 10, kind: Kind::Character, universe_id: "aa".into(), user_id: Some("42".into()) };
        let u = Entry { at: 20, kind: Kind::Universe, universe_id: "bb".into(), user_id: None };
        let text = format!("{}\nnot json\n\n{}\n", serde_json::to_string(&e).unwrap(), serde_json::to_string(&u).unwrap());
        assert_eq!(parse_journal(&text), vec![e, u]);
        assert!(!serde_json::to_string(&Entry { at: 1, kind: Kind::Universe, universe_id: "x".into(), user_id: None }).unwrap().contains("user_id"));
    }

    #[test]
    fn only_erasures_since_the_backup_are_redone() {
        let at = |s| Entry { at: s, kind: Kind::Universe, universe_id: "u".into(), user_id: None };
        let all = [at(1_000), at(10_000), at(20_000)];
        assert_eq!(to_reapply(&all, 12_000), vec![at(10_000), at(20_000)], "one hour margin");
        assert_eq!(to_reapply(&all, 30_000), vec![]);
    }

    /// Tout document de l'univers part, dans toutes les collections (même une inconnue du code) ;
    /// un autre univers n'est pas touché.
    #[test]
    #[ignore = "integration test: needs a running MongoDB (MONGODB_* env vars); run with --ignored"]
    fn a_universe_is_erased_from_every_collection() {
        crate::test_support::block_on(async {
            let (u, other) = (ObjectId::new(), ObjectId::new());
            let db = get_db_client().await.database(VERSEENGINE_DB_NAME);
            let extra = "erasure_test_extra";
            let names = [crate::database::db_namespace::INVENTORY_COLLECTION_NAME, crate::database::db_namespace::THEFTS_COLLECTION_NAME, crate::database::db_namespace::AUDIT_LOG_COLLECTION_NAME, extra];
            for name in names {
                for id in [u, other] {
                    db.collection::<Document>(name).insert_one(doc! {"universe_id": id, "x": 1}).await.unwrap();
                }
            }
            db.collection::<Document>(extra).insert_one(doc! {"_id": u}).await.unwrap();
            let result = async {
                erase_universe(u).await.unwrap();
                for name in names {
                    assert_eq!(db.collection::<Document>(name).count_documents(doc! {"universe_id": u}).await.unwrap(), 0, "{name}");
                    assert_eq!(db.collection::<Document>(name).count_documents(doc! {"universe_id": other}).await.unwrap(), 1, "{name} of another universe");
                }
                assert_eq!(db.collection::<Document>(extra).count_documents(doc! {"_id": u}).await.unwrap(), 0, "documents keyed by the universe id");
                erase_universe(u).await.unwrap();
            };
            let outcome = futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(result)).await;
            for name in names {
                db.collection::<Document>(name).delete_many(doc! {"universe_id": other}).await.unwrap();
            }
            db.collection::<Document>(extra).drop().await.unwrap();
            outcome.unwrap();
        });
    }

    #[test]
    fn the_backup_date_comes_from_its_name_or_seconds() {
        assert_eq!(since_of("1795600303"), Some(1_795_600_303));
        let name = crate::backup::naming::archive_name(chrono::DateTime::from_timestamp(1_795_600_800, 0).unwrap(), crate::backup::naming::Reason::Scheduled);
        assert_eq!(since_of(&name), Some(1_795_600_800));
        assert_eq!(since_of(&format!("/backups/{name}")), Some(1_795_600_800), "a path works too");
        assert_eq!(since_of("hier"), None);
    }
}
