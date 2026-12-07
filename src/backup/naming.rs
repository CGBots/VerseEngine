//! Noms des fichiers de sauvegarde et métadonnées (logique pure, sans IO).
//!
//! Le nom porte l'heure de début (UTC, à la seconde) et la raison : la rétention ne lit que le
//! nom (voir `docs/activity/BACKUP_SPEC.md`, « Fichiers »).

use chrono::{DateTime, NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};

/// Préfixe commun : seuls les fichiers qui le portent sont gérés (jamais un fichier inconnu).
pub const PREFIX: &str = "verseengine-";
/// Extension de l'archive complète.
pub const ARCHIVE_EXT: &str = ".archive.gz";
/// Extension des métadonnées.
pub const META_EXT: &str = ".json";
/// Suffixe de l'archive pendant la copie.
pub const PARTIAL_SUFFIX: &str = ".partial";

const TIME_FORMAT: &str = "%Y%m%dT%H%M%SZ";

/// Raison d'une sauvegarde.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Sauvegarde horaire automatique.
    Scheduled,
    /// Juste avant un import de carte.
    BeforeImport,
    /// Juste après un import de carte réussi.
    AfterImport,
    /// Fichiers audio des musiques seuls (hebdomadaire, rétention à part).
    Music,
    /// Juste avant une édition de la carte (MAP_EDIT_SPEC.md).
    BeforeMapEdit,
    /// Juste après une édition de la carte réussie.
    AfterMapEdit,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::Scheduled => "scheduled",
            Reason::BeforeImport => "before_import",
            Reason::AfterImport => "after_import",
            Reason::Music => "music",
            Reason::BeforeMapEdit => "before_map_edit",
            Reason::AfterMapEdit => "after_map_edit",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "scheduled" => Some(Reason::Scheduled),
            "before_import" => Some(Reason::BeforeImport),
            "after_import" => Some(Reason::AfterImport),
            "music" => Some(Reason::Music),
            "before_map_edit" => Some(Reason::BeforeMapEdit),
            "after_map_edit" => Some(Reason::AfterMapEdit),
            _ => None,
        }
    }

    /// Sauvegarde annotée (gardée au moins 30 jours).
    pub fn is_labeled(self) -> bool {
        matches!(self, Reason::BeforeImport | Reason::AfterImport | Reason::BeforeMapEdit | Reason::AfterMapEdit)
    }

    /// Sauvegarde des musiques (fichiers audio seuls), hors rétention grand-père / père / fils.
    pub fn is_music(self) -> bool {
        self == Reason::Music
    }
}

/// Base du nom (sans extension) : `verseengine-20261201T140000Z-scheduled`.
pub fn base_name(started_at: DateTime<Utc>, reason: Reason) -> String {
    format!("{PREFIX}{}-{}", started_at.format(TIME_FORMAT), reason.as_str())
}

/// Nom de l'archive.
pub fn archive_name(started_at: DateTime<Utc>, reason: Reason) -> String {
    format!("{}{ARCHIVE_EXT}", base_name(started_at, reason))
}

/// Nom du fichier de métadonnées qui accompagne l'archive `archive`.
pub fn meta_name_for(archive: &str) -> Option<String> {
    archive.strip_suffix(ARCHIVE_EXT).map(|base| format!("{base}{META_EXT}"))
}

/// Lit l'heure et la raison d'un nom d'archive. `None` pour tout autre fichier (métadonnées,
/// archive partielle, fichier inconnu).
pub fn parse_archive_name(name: &str) -> Option<(DateTime<Utc>, Reason)> {
    let rest = name.strip_prefix(PREFIX)?.strip_suffix(ARCHIVE_EXT)?;
    let (time, reason) = rest.split_once('-')?;
    let time = NaiveDateTime::parse_from_str(time, TIME_FORMAT).ok()?.and_utc();
    Some((time, Reason::parse(reason)?))
}

/// Métadonnées écrites à côté de chaque archive (`<base>.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Metadata {
    /// Version du format de ce fichier.
    pub format: u32,
    pub archive: String,
    pub reason: Reason,
    pub started_at: DateTime<Utc>,
    pub finished_at: DateTime<Utc>,
    pub duration_ms: u64,
    pub size_bytes: u64,
    /// Commande utilisée (sans aucun paramètre de connexion).
    pub command: String,
    pub universe_id: Option<String>,
    pub universe_name: Option<String>,
    /// Chaîne : les identifiants Discord dépassent la précision des nombres JSON.
    pub user_id: Option<String>,
}

/// Annotation d'une sauvegarde prise autour d'un import.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Label {
    pub universe_id: Option<String>,
    pub universe_name: Option<String>,
    pub user_id: Option<u64>,
}

/// Échappe une chaîne pour une valeur YAML entre guillemets doubles.
///
/// Sert au fichier `--config` de `mongodump` (mot de passe) : tout caractère spécial ou de
/// contrôle est échappé, la valeur relue est exactement la chaîne d'origine.
pub fn yaml_double_quoted(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn archive_names_round_trip() {
        let t = Utc.with_ymd_and_hms(2026, 12, 1, 14, 0, 5).unwrap();
        for reason in [Reason::Scheduled, Reason::BeforeImport, Reason::AfterImport, Reason::Music] {
            let name = archive_name(t, reason);
            assert_eq!(parse_archive_name(&name), Some((t, reason)));
        }
        assert_eq!(archive_name(t, Reason::BeforeImport), "verseengine-20261201T140005Z-before_import.archive.gz");
    }

    #[test]
    fn foreign_and_partial_files_are_not_archives() {
        for name in [
            "verseengine-20261201T140005Z-scheduled.json",
            "verseengine-20261201T140005Z-scheduled.archive.gz.partial",
            "verseengine-20261201T140005Z-other.archive.gz",
            "verseengine-2026-12-01-scheduled.archive.gz",
            "other-20261201T140005Z-scheduled.archive.gz",
            "notes.txt",
            "",
        ] {
            assert_eq!(parse_archive_name(name), None, "{name}");
        }
    }

    #[test]
    fn the_metadata_file_sits_next_to_the_archive() {
        assert_eq!(
            meta_name_for("verseengine-20261201T140005Z-scheduled.archive.gz").as_deref(),
            Some("verseengine-20261201T140005Z-scheduled.json")
        );
        assert_eq!(meta_name_for("x.txt"), None);
    }

    #[test]
    fn only_import_backups_are_labeled() {
        assert!(!Reason::Scheduled.is_labeled());
        assert!(Reason::BeforeImport.is_labeled());
        assert!(Reason::AfterImport.is_labeled());
        assert!(!Reason::Music.is_labeled());
        assert!(Reason::BeforeMapEdit.is_labeled() && Reason::AfterMapEdit.is_labeled());
        let t = Utc.with_ymd_and_hms(2026, 12, 1, 14, 0, 0).unwrap();
        for r in [Reason::BeforeMapEdit, Reason::AfterMapEdit] {
            assert_eq!(parse_archive_name(&archive_name(t, r)), Some((t, r)));
        }
        assert!(Reason::Music.is_music());
        assert!(!Reason::Scheduled.is_music());
    }

    #[test]
    fn metadata_serializes_reason_and_ids_as_strings() {
        let t = Utc.with_ymd_and_hms(2026, 12, 1, 14, 35, 12).unwrap();
        let m = Metadata {
            format: 1,
            archive: archive_name(t, Reason::BeforeImport),
            reason: Reason::BeforeImport,
            started_at: t,
            finished_at: t,
            duration_ms: 7,
            size_bytes: 42,
            command: "mongodump --db VerseEngine --archive --gzip".into(),
            universe_id: None,
            universe_name: Some("Terres d'Ys \"2\"".into()),
            user_id: Some(u64::MAX.to_string()),
        };
        let json = serde_json::to_value(&m).unwrap();
        assert_eq!(json["reason"], "before_import");
        assert_eq!(json["user_id"], "18446744073709551615");
        assert_eq!(json["started_at"], "2026-12-01T14:35:12Z");
        assert!(json["universe_id"].is_null());
        let back: Metadata = serde_json::from_value(json).unwrap();
        assert_eq!(back, m);
    }

    #[test]
    fn yaml_escaping_neutralizes_special_characters() {
        assert_eq!(yaml_double_quoted("abc"), "\"abc\"");
        assert_eq!(yaml_double_quoted("a\"b\\c"), "\"a\\\"b\\\\c\"");
        assert_eq!(yaml_double_quoted("a\nb\u{1}"), "\"a\\nb\\x01\"");
        // Caractères YAML significatifs hors guillemets : sans effet entre guillemets doubles.
        assert_eq!(yaml_double_quoted("#: '{}[]&*!|>%@`"), "\"#: '{}[]&*!|>%@`\"");
        assert_eq!(yaml_double_quoted("pässwörd"), "\"pässwörd\"");
    }
}
