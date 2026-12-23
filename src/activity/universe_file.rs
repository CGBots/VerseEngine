//! Fichier d'univers (`docs/activity/EXPORT_SPEC.md`) : format, lecture, écriture et validation.
//!
//! Le fichier décrit le **monde** d'un univers (réglages, stats, lieux, routes, zones, objets,
//! recettes, tables de fouille, adminshops, carte), jamais ses joueurs (X2). Aucune référence
//! Discord ni `ObjectId` : chaque entité porte une clé locale (`id`), unique dans sa section, et
//! les références pointent ces clés (X7). Tout est remappé à l'import.
//!
//! Le fichier est une **entrée non fiable** : la lecture borne la taille (compressée et
//! décompressée), refuse les champs inconnus, et [`validate`] vérifie versions, comptes, noms,
//! textes, nombres et références avant toute création.
//!
//! **Extensions** : un bot dérivé range ses propres sections dans `extensions` (`nom` → contenu
//! libre). Une section que ce bot ne connaît pas ([`known_extension`]) est ignorée et signalée,
//! jamais refusée : le même fichier passe d'un bot à l'autre.

use std::collections::{HashMap, HashSet};
use std::io::Read;

use serde::{Deserialize, Serialize};

use crate::activity::map::azgaar::{AzgaarMap, Burg};
use crate::activity::map::network::RoadCandidate;
use crate::database::loot_tables::{LootTableEntry, LootTableItem};
use crate::database::modifiers::{ModifierLevel, ModifierType};
use crate::database::places::PublishedText;
use crate::database::stats::StatValue;
use crate::database::universe_maps::{KeptInfo, MapSource, MapStyle, MapTerrain, MapZone};
use crate::item::ItemUsage;

/// Identifiant du format (champ `format`).
pub const FORMAT: &str = "verseengine.universe";
/// Version écrite par ce bot ; les versions plus récentes sont refusées.
pub const FORMAT_VERSION: u32 = 1;

/// Sections d'extensions au plus, et longueur maximale de leur nom.
pub const MAX_EXTENSIONS: usize = 32;
pub const MAX_EXTENSION_NAME: usize = 64;

/// Sections d'extensions que ce bot lit (les autres sont ignorées à l'import). Aucune ici.
pub fn known_extension(_name: &str) -> bool {
    false
}

/// Nom de section : `a-z`, `0-9`, `.`, `_`, `-` (ex. `exemple.meteo`), [`MAX_EXTENSION_NAME`] au plus.
fn valid_extension_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= MAX_EXTENSION_NAME && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
}

/// Taille max d'un fichier envoyé (comme une carte Azgaar).
pub const MAX_FILE_BYTES: usize = crate::activity::admin_import::MAX_MAP_BYTES;
/// Taille max une fois décompressé (protection contre les bombes gzip), appliquée pendant la lecture.
pub const MAX_JSON_BYTES: u64 = 64 * 1024 * 1024;
/// Mémoire du fichier une fois lu, estimée **avant** de le lire (audits n°3, A2, et n°5, C3).
pub const MAX_JSON_MEMORY: usize = 256 * 1024 * 1024;
/// Sauvegarde `.map` jointe à l'export au plus (X6).
pub const MAX_EXPORTED_MAP_SOURCE: usize = 8 * 1024 * 1024;

pub const MAX_PLACES: usize = 5000;
pub const MAX_ROADS: usize = 20_000;
pub const MAX_STATS: usize = 1000;
pub const MAX_ITEMS: usize = 20_000;
pub const MAX_RECIPES: usize = 10_000;
pub const MAX_LOOT_TABLES: usize = 10_000;
pub const MAX_AREAS: usize = 10_000;
pub const MAX_SHOPS: usize = 5000;
pub const MAX_MODIFIERS: usize = 100;
pub const MAX_PATH_POINTS: usize = 10_000;
pub const MAX_TOTAL_PATH_POINTS: usize = 1_000_000;
pub const MAX_NAME: usize = 100;
pub const MAX_RAW_TEXT: usize = 20_000;
pub const MAX_SHORT_TEXT: usize = 1000;
pub const MAX_DISTANCE: u64 = 10_000_000;
/// Délais (vol, tentatives de voyage, fouilles, fabrications) : 10 ans au plus.
pub const MAX_DELAY_SECS: u64 = 10 * 365 * 86_400;
pub const MAX_MAP_SIDE: f64 = 1_000_000.0;
pub const MAX_GRID_SIDE: u32 = 2048;
pub const MAX_RIVERS: usize = 100_000;
pub const MAX_QUANTITY: u64 = 1_000_000_000;

// ---------------------------------------------------------------------------
// Format
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UniverseFile {
    pub format: String,
    pub format_version: u32,
    pub exported_at: u64,
    pub universe_name: String,
    pub settings: Settings,
    #[serde(default)]
    pub stats: Vec<FileStat>,
    #[serde(default)]
    pub items: Vec<FileItem>,
    pub places: Vec<FilePlace>,
    #[serde(default)]
    pub roads: Vec<FileRoad>,
    #[serde(default)]
    pub areas: Vec<FileArea>,
    #[serde(default)]
    pub recipes: Vec<FileRecipe>,
    #[serde(default)]
    pub loot_tables: Vec<FileLootTable>,
    #[serde(default)]
    pub shops: Vec<FileShop>,
    pub map: FileMap,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map_source: Option<FileMapSource>,
    /// Ce que l'export n'a pas pu reprendre (information seulement).
    #[serde(default)]
    pub skipped: Skipped,
    /// Sections propres à d'autres bots (voir l'en-tête du module) : d'une section inconnue, seul
    /// le nom est gardé (contenu `null`, jamais construit en mémoire).
    #[serde(default, deserialize_with = "read_extensions", skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub extensions: std::collections::BTreeMap<String, serde_json::Value>,
}

/// Lit `extensions` : contenu des sections connues, nom seul des autres (audit n°5, C3).
fn read_extensions<'de, D: serde::Deserializer<'de>>(d: D) -> Result<std::collections::BTreeMap<String, serde_json::Value>, D::Error> {
    struct Sections;
    impl<'de> serde::de::Visitor<'de> for Sections {
        type Value = std::collections::BTreeMap<String, serde_json::Value>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a map of extension sections")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut out = Self::Value::new();
            while let Some(name) = map.next_key::<String>()? {
                if out.len() > MAX_EXTENSIONS {
                    return Err(serde::de::Error::custom("too many extensions"));
                }
                let content = if known_extension(&name) {
                    map.next_value()?
                } else {
                    map.next_value::<serde::de::IgnoredAny>()?;
                    serde_json::Value::Null
                };
                out.insert(name, content);
            }
            Ok(out)
        }
    }
    d.deserialize_map(Sections)
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// Vitesse du temps (%).
    pub time_modifier: u32,
    pub fog_enabled: bool,
    pub theft_delay_secs: u64,
    pub theft_ping_victim: bool,
    pub travel_attempt_cooldown_secs: u64,
    /// Monnaie : clé d'un objet.
    #[serde(default)]
    pub currency_item: Option<u32>,
    /// Météo : identifiant du climat (`tempere`, `aride`, `tropical`, `froid`). Absent : pas de météo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weather_climate: Option<String>,
    /// Jours d'une année (saisons). Absent : 364.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year_days: Option<u32>,
}

/// Modificateur permanent ; sa stat est une clé de `stats`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FileModifier {
    pub stat: u32,
    pub value: StatValue,
    pub kind: ModifierType,
    pub level: ModifierLevel,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FileStat {
    pub id: u32,
    pub name: String,
    pub base_value: StatValue,
    #[serde(default)]
    pub formula: Option<String>,
    #[serde(default)]
    pub min: Option<StatValue>,
    #[serde(default)]
    pub max: Option<StatValue>,
    #[serde(default)]
    pub modifiers: Vec<FileModifier>,
    /// Cachée aux joueurs. Absent du fichier sinon (relu par les versions antérieures).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FileItem {
    pub id: u32,
    pub name: String,
    pub usage: ItemUsage,
    #[serde(default)]
    pub effects: Vec<FileModifier>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub secret_informations: Option<String>,
    #[serde(default)]
    pub image: Option<String>,
    #[serde(default)]
    pub inventory_size: u64,
    #[serde(default)]
    pub value: u64,
    /// Réglage « utilisable sur quelqu'un », sous sa forme texte (les stats y sont citées par leur nom).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FilePlace {
    pub id: u32,
    pub name: String,
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub z: f64,
    #[serde(default)]
    pub azgaar_burg_id: Option<u64>,
    #[serde(default)]
    pub capital: bool,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub published: Option<PublishedText>,
    #[serde(default)]
    pub modifiers: Vec<FileModifier>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FileRoad {
    pub id: u32,
    pub a: u32,
    pub b: u32,
    pub distance: u64,
    #[serde(default)]
    pub secret: bool,
    /// Infranchissable seul (navette obligatoire).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub impassable: bool,
    /// Condition de franchissement (formule sur les stats du joueur, `travel::crossing`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crossing: Option<String>,
    /// Fiche de la route : brouillon et dernier texte publié (les posts du forum ne suivent pas).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published: Option<crate::database::places::PublishedText>,
    /// Tracé de `a` vers `b` (vide : ligne droite).
    #[serde(default)]
    pub path: Vec<[f64; 2]>,
    #[serde(default)]
    pub modifiers: Vec<FileModifier>,
}

/// Salon visé par une zone ou une table de fouille.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Hash)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Target {
    /// Catégorie du lieu.
    Place { place: u32 },
    /// Salon générique du lieu.
    Central { place: u32 },
    /// Salon de la route.
    Road { road: u32 },
    /// Salon ajouté à la main dans le lieu (X11) : rattaché au salon générique à l'import.
    PlaceChannel { place: u32, name: String },
}

impl Target {
    /// Cible effective à l'import : un salon ajouté à la main devient le salon générique.
    pub fn effective(&self) -> Target {
        match self {
            Target::PlaceChannel { place, .. } => Target::Central { place: *place },
            t => t.clone(),
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FileArea {
    pub target: Target,
    #[serde(default)]
    pub modifiers: Vec<FileModifier>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FileRecipe {
    pub name: String,
    /// `[quantité, objet]`.
    pub ingredients: Vec<(u64, u32)>,
    pub result: Vec<(u64, u32)>,
    #[serde(default)]
    pub tools_needed: Vec<u32>,
    pub delay: u64,
    #[serde(default)]
    pub raw_text: String,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct FileLootTable {
    pub target: Target,
    pub entries: Vec<LootTableEntry>,
    #[serde(default)]
    pub raw_text: String,
    #[serde(default)]
    pub rate_limit: Option<u64>,
    #[serde(default)]
    pub delay: Option<u64>,
}

impl PartialEq for FileLootTable {
    fn eq(&self, other: &Self) -> bool {
        // `LootTableEntry` n'implémente pas `PartialEq` : comparaison par sa forme JSON.
        self.target == other.target
            && self.raw_text == other.raw_text
            && self.rate_limit == other.rate_limit
            && self.delay == other.delay
            && serde_json::to_value(&self.entries).ok() == serde_json::to_value(&other.entries).ok()
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FileShopEntry {
    pub item: u32,
    #[serde(default)]
    pub buy_price: Option<u64>,
    #[serde(default)]
    pub sell_price: Option<u64>,
    #[serde(default)]
    pub stock: Option<u64>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FileShop {
    pub place: u32,
    pub name: String,
    #[serde(default)]
    pub entries: Vec<FileShopEntry>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FileMap {
    pub source: MapSource,
    pub width: f64,
    pub height: f64,
    #[serde(default)]
    pub terrain: Option<FileTerrain>,
    #[serde(default)]
    pub zone: Option<MapZone>,
    #[serde(default)]
    pub style: Option<FileStyle>,
    #[serde(default)]
    pub kept: KeptInfo,
}

/// Relief (0–255), en base64 dans le fichier.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FileTerrain {
    pub cols: u32,
    pub rows: u32,
    pub heights: String,
}

impl FileTerrain {
    pub fn from_terrain(t: &MapTerrain) -> Self {
        use base64::Engine;
        Self { cols: t.cols, rows: t.rows, heights: base64::engine::general_purpose::STANDARD.encode(&t.heights) }
    }

    pub fn to_terrain(&self) -> Option<MapTerrain> {
        use base64::Engine;
        let heights = base64::engine::general_purpose::STANDARD.decode(&self.heights).ok()?;
        Some(MapTerrain { cols: self.cols, rows: self.rows, heights })
    }
}

/// Octets en base64 dans le fichier (les grilles de `universe_maps` sont des binaires BSON, que
/// le JSON ne sait pas relire).
mod b64 {
    use base64::Engine;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&base64::engine::general_purpose::STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(d)?;
        base64::engine::general_purpose::STANDARD.decode(text).map_err(serde::de::Error::custom)
    }
}

/// Rendu façon Azgaar (`MapStyle`), grilles en base64.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FileStyle {
    pub cols: u32,
    pub rows: u32,
    #[serde(with = "b64")]
    pub surface: Vec<u8>,
    #[serde(with = "b64", default)]
    pub states: Vec<u8>,
    #[serde(default)]
    pub biome_colors: Vec<String>,
    #[serde(default)]
    pub state_colors: Vec<String>,
    #[serde(default)]
    pub rivers: Vec<crate::database::universe_maps::StyleRiver>,
    #[serde(default)]
    pub burgs: Vec<crate::database::universe_maps::BurgStyle>,
    #[serde(default)]
    pub exact: bool,
    #[serde(default)]
    pub pack: Option<FilePack>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FilePack {
    pub real: u32,
    #[serde(with = "b64")]
    pub points: Vec<u8>,
    #[serde(with = "b64")]
    pub biome: Vec<u8>,
    #[serde(with = "b64")]
    pub state: Vec<u8>,
    #[serde(with = "b64")]
    pub water: Vec<u8>,
    #[serde(default, with = "b64", skip_serializing_if = "Vec::is_empty")]
    pub relief: Vec<u8>,
}

impl From<MapStyle> for FileStyle {
    fn from(s: MapStyle) -> Self {
        Self {
            cols: s.cols,
            rows: s.rows,
            surface: s.surface,
            states: s.states,
            biome_colors: s.biome_colors,
            state_colors: s.state_colors,
            rivers: s.rivers,
            burgs: s.burgs,
            exact: s.exact,
            pack: s.pack.map(|p| FilePack { real: p.real, points: p.points, biome: p.biome, state: p.state, water: p.water, relief: p.relief }),
        }
    }
}

impl From<FileStyle> for MapStyle {
    fn from(s: FileStyle) -> Self {
        Self {
            cols: s.cols,
            rows: s.rows,
            surface: s.surface,
            states: s.states,
            biome_colors: s.biome_colors,
            state_colors: s.state_colors,
            rivers: s.rivers,
            burgs: s.burgs,
            exact: s.exact,
            pack: s.pack.map(|p| crate::database::universe_maps::PackCells { real: p.real, points: p.points, biome: p.biome, state: p.state, water: p.water, relief: p.relief }),
        }
    }
}

/// Sauvegarde `.map` jointe (X6), en base64.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FileMapSource {
    #[serde(default)]
    pub name: Option<String>,
    pub data: String,
}

impl FileMapSource {
    pub fn new(name: Option<String>, bytes: &[u8]) -> Self {
        use base64::Engine;
        Self { name, data: base64::engine::general_purpose::STANDARD.encode(bytes) }
    }

    pub fn bytes(&self) -> Option<Vec<u8>> {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.decode(&self.data).ok()
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Skipped {
    /// Zones et tables de fouille d'un salon qui n'appartient à aucun lieu ni route.
    #[serde(default)]
    pub channels: u32,
    /// Modificateurs temporaires (état de jeu, X13) ou d'une stat inconnue.
    #[serde(default)]
    pub modifiers: u32,
    /// Références d'objets disparus (recettes, shops).
    #[serde(default)]
    pub references: u32,
}

// ---------------------------------------------------------------------------
// Lecture et écriture
// ---------------------------------------------------------------------------

/// Erreur de lecture ou de validation : clé Fluent montrée à l'admin, détail pour le journal.
#[derive(Debug, Clone, PartialEq)]
pub struct FileError {
    pub key: &'static str,
    pub detail: String,
}

fn err(key: &'static str, detail: impl Into<String>) -> FileError {
    FileError { key, detail: detail.into() }
}

/// Fichier compressé (gzip), prêt à télécharger ou à joindre.
pub fn encode(file: &UniverseFile) -> Result<Vec<u8>, FileError> {
    use std::io::Write;
    let json = serde_json::to_vec(file).map_err(|e| err("activity__internal_error", e.to_string()))?;
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&json).map_err(|e| err("activity__internal_error", e.to_string()))?;
    gz.finish().map_err(|e| err("activity__internal_error", e.to_string()))
}

/// Lit un fichier (gzip ou JSON brut), sans le valider. Tailles bornées.
pub fn decode(bytes: &[u8]) -> Result<UniverseFile, FileError> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(err("activity__universe_file_too_big", format!("{} bytes", bytes.len())));
    }
    let json: Vec<u8> = if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(bytes)
            .take(MAX_JSON_BYTES + 1)
            .read_to_end(&mut out)
            .map_err(|e| err("activity__universe_file_invalid", e.to_string()))?;
        if out.len() as u64 > MAX_JSON_BYTES {
            return Err(err("activity__universe_file_too_big", "decompressed"));
        }
        out
    } else {
        bytes.to_vec()
    };
    let memory = crate::activity::map::azgaar::json_memory(&json);
    if memory > MAX_JSON_MEMORY {
        return Err(err("activity__universe_file_too_big", format!("{memory} bytes in memory")));
    }
    // La version d'abord : un fichier plus récent doit donner « version », pas « illisible ».
    #[derive(Deserialize)]
    struct Header {
        format: Option<String>,
        format_version: Option<u32>,
    }
    let header: Header = serde_json::from_slice(&json).map_err(|e| err("activity__universe_file_invalid", e.to_string()))?;
    if header.format.as_deref() != Some(FORMAT) {
        return Err(err("activity__universe_file_invalid", "format"));
    }
    match header.format_version {
        Some(v) if (1..=FORMAT_VERSION).contains(&v) => {}
        v => return Err(err("activity__universe_file_version", format!("{v:?}"))),
    }
    serde_json::from_slice(&json).map_err(|e| err("activity__universe_file_invalid", e.to_string()))
}

/// Lit puis valide.
pub fn read(bytes: &[u8]) -> Result<UniverseFile, FileError> {
    let file = decode(bytes)?;
    validate(&file)?;
    check_like_created(&file)?;
    Ok(file)
}

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

fn check_count(what: &str, n: usize, max: usize) -> Result<(), FileError> {
    if n > max {
        return Err(err("activity__universe_file_too_many", format!("{what}: {n} > {max}")));
    }
    Ok(())
}

/// Nom : non vide après retrait des espaces, `max` caractères au plus, sans caractère de contrôle.
fn check_name(what: &str, name: &str, max: usize) -> Result<(), FileError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > max || name.chars().any(char::is_control) {
        return Err(err("activity__universe_file_bad_name", format!("{what}: {name:?}")));
    }
    Ok(())
}

/// Texte libre : `max` caractères au plus ; retours à la ligne et tabulations permis.
fn check_text(what: &str, text: Option<&str>, max: usize) -> Result<(), FileError> {
    if let Some(t) = text {
        if t.chars().count() > max || t.chars().any(|c| c.is_control() && c != '\n' && c != '\r' && c != '\t') {
            return Err(err("activity__universe_file_bad_text", what.to_string()));
        }
    }
    Ok(())
}

fn check_finite(what: &str, values: &[f64]) -> Result<(), FileError> {
    if values.iter().any(|v| !v.is_finite()) {
        return Err(err("activity__universe_file_bad_number", what.to_string()));
    }
    Ok(())
}

fn check_value(what: &str, v: &StatValue) -> Result<(), FileError> {
    match v {
        StatValue::F64(f) => check_finite(what, &[*f]),
        StatValue::String(s) => check_text(what, Some(s), MAX_SHORT_TEXT),
        _ => Ok(()),
    }
}

fn check_modifiers(what: &str, mods: &[FileModifier], stats: &HashSet<u32>) -> Result<(), FileError> {
    check_count(what, mods.len(), MAX_MODIFIERS)?;
    for m in mods {
        if !stats.contains(&m.stat) {
            return Err(err("activity__universe_file_bad_reference", format!("{what}: stat {}", m.stat)));
        }
        check_value(what, &m.value)?;
    }
    Ok(())
}

/// Clés uniques d'une section.
fn unique_ids(what: &str, ids: impl Iterator<Item = u32>) -> Result<HashSet<u32>, FileError> {
    let mut set = HashSet::new();
    for id in ids {
        if !set.insert(id) {
            return Err(err("activity__universe_file_bad_reference", format!("{what}: duplicate id {id}")));
        }
    }
    Ok(set)
}

fn check_delay(what: &str, secs: u64) -> Result<(), FileError> {
    if secs > MAX_DELAY_SECS {
        return Err(err("activity__universe_file_bad_number", what.to_string()));
    }
    Ok(())
}

/// Probabilité de butin en pourcentage (comme `loot_table::service`) : finie, dans `[0, 100]`
/// (0 toléré pour d'anciennes données, l'export ne doit pas échouer dessus).
fn probability_ok(p: f64) -> bool { p.is_finite() && (0.0..=100.0).contains(&p) }

fn check_loot_item(i: &LootTableItem, items: &HashSet<&str>) -> Result<(), FileError> {
    check_name("loot item", &i.name, crate::loot_table::service::MAX_NAME_CHARS)?;
    if !probability_ok(i.probability) || i.min > i.max {
        return Err(err("activity__universe_file_bad_number", format!("loot item {}", i.name)));
    }
    if !items.contains(i.name.as_str()) {
        return Err(err("activity__universe_file_bad_reference", format!("loot item {}", i.name)));
    }
    Ok(())
}

/// Valeurs que la création refuse (audit n°8, F15). À la lecture d'un fichier seulement : l'export
/// d'un univers plus ancien n'échoue pas dessus.
pub fn check_like_created(f: &UniverseFile) -> Result<(), FileError> {
    use crate::loot_table::service::{MAX_PICKS, MAX_QUANTITY as MAX_FOUND, MAX_SECONDS};
    let number = |what: String| Err(err("activity__universe_file_bad_number", what));
    let mut names = HashSet::new();
    for s in &f.stats {
        if !names.insert(crate::utility::formula::stat_key(&s.name)) {
            return Err(err("activity__universe_file_bad_name", format!("duplicate stat {}", s.name)));
        }
        let (min, max, base) = (s.min.as_ref().map(StatValue::as_f64), s.max.as_ref().map(StatValue::as_f64), s.base_value.as_f64());
        let is_number = |v: &StatValue| matches!(v, StatValue::I64(_) | StatValue::F64(_));
        let bounds_ok = !min.zip(max).is_some_and(|(a, b)| a > b) && s.min.iter().chain(&s.max).all(|b| is_number(b) && is_number(&s.base_value));
        if !bounds_ok || min.is_some_and(|m| base < m) || max.is_some_and(|m| base > m) {
            return number(format!("stat {}", s.name));
        }
    }
    let item_ok = |i: &LootTableItem| i.max <= MAX_FOUND;
    for t in &f.loot_tables {
        if t.delay.unwrap_or(0) > MAX_SECONDS || t.rate_limit.unwrap_or(0) > MAX_SECONDS {
            return number("loot delay".into());
        }
        for e in &t.entries {
            let (name, ok) = match e {
                LootTableEntry::Item(i) => (&i.name, item_ok(i)),
                LootTableEntry::Set(s) => (&s.name, s.max <= MAX_PICKS && s.items.iter().all(item_ok)),
            };
            if !ok {
                return number(format!("loot {name}"));
            }
        }
    }
    Ok(())
}

fn check_target(what: &str, t: &Target, places: &HashSet<u32>, roads: &HashSet<u32>) -> Result<(), FileError> {
    let ok = match t {
        Target::Place { place } | Target::Central { place } => places.contains(place),
        Target::PlaceChannel { place, name } => {
            check_name(what, name, MAX_NAME)?;
            places.contains(place)
        }
        Target::Road { road } => roads.contains(road),
    };
    if !ok {
        return Err(err("activity__universe_file_bad_reference", format!("{what}: {t:?}")));
    }
    Ok(())
}

fn check_map(m: &FileMap) -> Result<(), FileError> {
    check_finite("map size", &[m.width, m.height])?;
    if m.width <= 0.0 || m.height <= 0.0 || m.width > MAX_MAP_SIDE || m.height > MAX_MAP_SIDE {
        return Err(err("activity__universe_file_bad_map", "size"));
    }
    if let Some(t) = &m.terrain {
        let ok = t.cols > 0 && t.rows > 0 && t.cols <= MAX_GRID_SIDE && t.rows <= MAX_GRID_SIDE;
        let terrain = t.to_terrain().ok_or_else(|| err("activity__universe_file_bad_map", "terrain base64"))?;
        if !ok || terrain.heights.len() != (t.cols * t.rows) as usize {
            return Err(err("activity__universe_file_bad_map", "terrain"));
        }
    }
    if let Some(z) = &m.zone {
        check_count("zone", z.polygon.len(), crate::activity::admin_import::MAX_ZONE_POINTS)?;
        check_finite("zone", &z.polygon.iter().flatten().copied().collect::<Vec<_>>())?;
    }
    if let Some(s) = &m.style {
        let cells = s.cols as usize * s.rows as usize;
        let grid_ok = s.cols <= MAX_GRID_SIDE && s.rows <= MAX_GRID_SIDE && s.surface.len() == cells && (s.states.is_empty() || s.states.len() == cells);
        let pack_ok = |p: &FilePack| crate::database::universe_maps::PackCells { real: p.real, points: p.points.clone(), biome: p.biome.clone(), state: p.state.clone(), water: p.water.clone(), relief: p.relief.clone() }.is_consistent();
        // Autant de cellules qu'une carte d'Azgaar au plus, et des positions finies proches d'elle.
        let near = |b: &[u8], side: f64| f32::from_le_bytes([b[0], b[1], b[2], b[3]]).is_finite() && (f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64).abs() <= side * 2.0 + 1000.0;
        let pack_bounded = |p: &FilePack| p.points.len() / 8 <= super::map::azgaar_file::MAX_CSV_VALUES
            && p.relief.len() <= 32 * super::map::azgaar_file::MAX_CSV_VALUES
            && p.points.chunks_exact(8).all(|c| near(&c[..4], m.width) && near(&c[4..], m.height));
        if !grid_ok || s.pack.as_ref().is_some_and(|p| !pack_ok(p) || !pack_bounded(p)) {
            return Err(err("activity__universe_file_bad_map", "style grid"));
        }
        check_count("rivers", s.rivers.len(), MAX_RIVERS)?;
        let points: usize = s.rivers.iter().map(|r| r.points.len()).sum();
        check_count("river points", points, MAX_TOTAL_PATH_POINTS)?;
        for r in &s.rivers {
            check_finite("rivers", &r.points.iter().flatten().chain(r.width.iter()).copied().collect::<Vec<_>>())?;
        }
        check_count("style burgs", s.burgs.len(), MAX_PLACES * 4)?;
        check_count("style colors", s.biome_colors.len() + s.state_colors.len(), 4096)?;
        if s.biome_colors.iter().chain(&s.state_colors).any(|c| c.len() > 32) {
            return Err(err("activity__universe_file_bad_map", "colors"));
        }
    }
    Ok(())
}

/// Validation stricte (§ 5 de la spec). Rien n'est créé tant qu'elle n'est pas passée.
pub fn validate(f: &UniverseFile) -> Result<(), FileError> {
    if f.format != FORMAT {
        return Err(err("activity__universe_file_invalid", "format"));
    }
    if !(1..=FORMAT_VERSION).contains(&f.format_version) {
        return Err(err("activity__universe_file_version", f.format_version.to_string()));
    }
    if crate::provisioning::universe::valid_universe_name(&f.universe_name).is_none() || f.universe_name.chars().any(char::is_control) {
        return Err(err("activity__universe_file_bad_name", "universe"));
    }

    // Comptes.
    if f.places.is_empty() {
        return Err(err("activity__universe_file_too_many", "no place"));
    }
    check_count("places", f.places.len(), MAX_PLACES)?;
    check_count("roads", f.roads.len(), MAX_ROADS)?;
    check_count("stats", f.stats.len(), MAX_STATS)?;
    check_count("items", f.items.len(), MAX_ITEMS)?;
    check_count("recipes", f.recipes.len(), MAX_RECIPES)?;
    check_count("loot tables", f.loot_tables.len(), MAX_LOOT_TABLES)?;
    check_count("areas", f.areas.len(), MAX_AREAS)?;
    check_count("shops", f.shops.len(), MAX_SHOPS)?;
    check_count("extensions", f.extensions.len(), MAX_EXTENSIONS)?;
    if let Some(name) = f.extensions.keys().find(|n| !valid_extension_name(n)) {
        return Err(err("activity__universe_file_bad_name", format!("extension: {name:?}")));
    }

    // Réglages.
    let s = &f.settings;
    if !crate::provisioning::universe::TIME_MODIFIER_RANGE.contains(&s.time_modifier) {
        return Err(err("activity__universe_file_bad_number", "time_modifier"));
    }
    check_delay("theft_delay_secs", s.theft_delay_secs)?;
    check_delay("travel_attempt_cooldown_secs", s.travel_attempt_cooldown_secs)?;

    // Stats.
    let stat_ids = unique_ids("stats", f.stats.iter().map(|s| s.id))?;
    let mut stat_names = HashSet::new();
    for st in &f.stats {
        check_name("stat", &st.name, MAX_NAME)?;
        if !stat_names.insert(st.name.trim()) {
            return Err(err("activity__universe_file_bad_name", format!("duplicate stat {}", st.name)));
        }
        check_text("stat formula", st.formula.as_deref(), MAX_SHORT_TEXT)?;
        for v in std::iter::once(&st.base_value).chain(st.min.iter()).chain(st.max.iter()) {
            check_value("stat value", v)?;
        }
        check_modifiers("stat modifiers", &st.modifiers, &stat_ids)?;
    }

    // Objets.
    let item_ids = unique_ids("items", f.items.iter().map(|i| i.id))?;
    let mut item_names: HashSet<&str> = HashSet::new();
    for it in &f.items {
        check_name("item", &it.name, crate::item::service::MAX_ITEM_NAME)?;
        if !item_names.insert(it.name.as_str()) {
            return Err(err("activity__universe_file_bad_name", format!("duplicate item {}", it.name)));
        }
        check_text("item description", it.description.as_deref(), crate::item::service::MAX_ITEM_DESCRIPTION)?;
        check_text("item secret", it.secret_informations.as_deref(), crate::item::service::MAX_ITEM_FIELD)?;
        if it.image.as_deref().is_some_and(|u| !crate::item::service::valid_image_url(u)) {
            return Err(err("activity__invalid_image_url", it.name.clone()));
        }
        if it.inventory_size > MAX_QUANTITY || it.value > MAX_QUANTITY {
            return Err(err("activity__universe_file_bad_number", format!("item {}", it.name)));
        }
        check_modifiers("item effects", &it.effects, &stat_ids)?;
    }
    if let Some(c) = s.currency_item {
        if !item_ids.contains(&c) {
            return Err(err("activity__universe_file_bad_reference", "currency"));
        }
    }
    if let Some(c) = s.weather_climate.as_deref().filter(|c| crate::weather::Climate::from_id(c).is_none()) {
        return Err(err("activity__universe_file_bad_reference", format!("weather climate {c}")));
    }
    if let Some(d) = s.year_days.filter(|d| !crate::weather::YEAR_DAYS_RANGE.contains(d)) {
        return Err(err("activity__universe_file_bad_reference", format!("year days {d}")));
    }

    // Lieux.
    let place_ids = unique_ids("places", f.places.iter().map(|p| p.id))?;
    for p in &f.places {
        check_name("place", &p.name, MAX_NAME)?;
        check_finite("place position", &[p.x, p.y, p.z])?;
        check_text("place description", p.description.as_deref(), crate::place::wiki::MAX_DESCRIPTION_CHARS)?;
        check_text("place published", p.published.as_ref().map(|t| t.text.as_str()), crate::place::wiki::MAX_DESCRIPTION_CHARS)?;
        check_modifiers("place modifiers", &p.modifiers, &stat_ids)?;
    }

    // Routes.
    let road_ids = unique_ids("roads", f.roads.iter().map(|r| r.id))?;
    let mut total_points = 0usize;
    for r in &f.roads {
        if r.a == r.b || !place_ids.contains(&r.a) || !place_ids.contains(&r.b) {
            return Err(err("activity__universe_file_bad_reference", format!("road {}", r.id)));
        }
        if !(1..=MAX_DISTANCE).contains(&r.distance) {
            return Err(err("activity__universe_file_bad_number", format!("road {} distance", r.id)));
        }
        check_count("road path", r.path.len(), MAX_PATH_POINTS)?;
        total_points += r.path.len();
        check_finite("road path", &r.path.iter().flatten().copied().collect::<Vec<_>>())?;
        check_modifiers("road modifiers", &r.modifiers, &stat_ids)?;
        check_text("road description", r.description.as_deref(), crate::place::wiki::MAX_DESCRIPTION_CHARS)?;
        check_text("road published", r.published.as_ref().map(|t| t.text.as_str()), crate::place::wiki::MAX_DESCRIPTION_CHARS)?;
        if let Some(c) = &r.crossing {
            let names: Vec<String> = f.stats.iter().map(|s| s.name.clone()).collect();
            let items: Vec<String> = f.items.iter().map(|i| i.name.clone()).collect();
            if !matches!(crate::travel::crossing::check(c, &names, &items), Ok(Some(_))) {
                return Err(err("activity__universe_file_bad_reference", format!("road {} crossing", r.id)));
            }
        }
    }
    check_count("road paths", total_points, MAX_TOTAL_PATH_POINTS)?;

    // Zones : une par cible effective.
    let mut area_targets = HashSet::new();
    for a in &f.areas {
        check_target("area", &a.target, &place_ids, &road_ids)?;
        check_modifiers("area modifiers", &a.modifiers, &stat_ids)?;
        if !matches!(a.target, Target::PlaceChannel { .. }) && !area_targets.insert(a.target.clone()) {
            return Err(err("activity__universe_file_bad_reference", "duplicate area"));
        }
    }

    // Recettes.
    let mut recipe_names = HashSet::new();
    for r in &f.recipes {
        check_name("recipe", &r.name, crate::recipe::service::MAX_RECIPE_NAME)?;
        if !recipe_names.insert(r.name.as_str()) {
            return Err(err("activity__universe_file_bad_name", format!("duplicate recipe {}", r.name)));
        }
        let lines = r.ingredients.len() + r.result.len() + r.tools_needed.len();
        check_count("recipe lines", lines, crate::recipe::service::MAX_RECIPE_LINES * 3)?;
        for (qty, item) in r.ingredients.iter().chain(&r.result) {
            if !item_ids.contains(item) || *qty == 0 || *qty > MAX_QUANTITY {
                return Err(err("activity__universe_file_bad_reference", format!("recipe {}", r.name)));
            }
        }
        if r.tools_needed.iter().any(|t| !item_ids.contains(t)) {
            return Err(err("activity__universe_file_bad_reference", format!("recipe {}", r.name)));
        }
        check_delay("recipe delay", r.delay)?;
        check_text("recipe text", Some(&r.raw_text), MAX_RAW_TEXT)?;
    }

    // Tables de fouille : une par cible (les salons ajoutés à la main sont départagés à l'import).
    let mut loot_targets = HashSet::new();
    for t in &f.loot_tables {
        check_target("loot table", &t.target, &place_ids, &road_ids)?;
        if !matches!(t.target, Target::PlaceChannel { .. }) && !loot_targets.insert(t.target.clone()) {
            return Err(err("activity__universe_file_bad_reference", "duplicate loot table"));
        }
        check_count("loot entries", t.entries.len(), crate::loot_table::service::MAX_ENTRIES)?;
        for e in &t.entries {
            match e {
                LootTableEntry::Item(i) => check_loot_item(i, &item_names)?,
                LootTableEntry::Set(set) => {
                    check_name("loot set", &set.name, crate::loot_table::service::MAX_NAME_CHARS)?;
                    if !probability_ok(set.probability) || set.min > set.max {
                        return Err(err("activity__universe_file_bad_number", format!("loot set {}", set.name)));
                    }
                    check_count("loot set items", set.items.len(), crate::loot_table::service::MAX_SET_ITEMS)?;
                    for i in &set.items {
                        check_loot_item(i, &item_names)?;
                    }
                }
            }
        }
        check_text("loot text", Some(&t.raw_text), MAX_RAW_TEXT)?;
        check_delay("loot delay", t.delay.unwrap_or(0))?;
        check_delay("loot rate limit", t.rate_limit.unwrap_or(0))?;
    }

    // Adminshops.
    let mut per_place: HashMap<u32, usize> = HashMap::new();
    let mut shop_names = HashSet::new();
    for sh in &f.shops {
        if !place_ids.contains(&sh.place) {
            return Err(err("activity__universe_file_bad_reference", format!("shop {}", sh.name)));
        }
        check_name("shop", &sh.name, crate::shop::logic::MAX_SHOP_NAME)?;
        if !shop_names.insert((sh.place, crate::database::admin_shops::name_key(&sh.name))) {
            return Err(err("activity__universe_file_bad_name", format!("duplicate shop {}", sh.name)));
        }
        let n = per_place.entry(sh.place).or_default();
        *n += 1;
        check_count("shops per place", *n, crate::database::admin_shops::MAX_SHOPS_PER_PLACE)?;
        check_count("shop entries", sh.entries.len(), crate::database::admin_shops::MAX_ENTRIES)?;
        let mut seen = HashSet::new();
        for e in &sh.entries {
            if !item_ids.contains(&e.item) || !seen.insert(e.item) {
                return Err(err("activity__universe_file_bad_reference", format!("shop {}", sh.name)));
            }
            if [e.buy_price, e.sell_price, e.stock].iter().flatten().any(|v| *v > MAX_QUANTITY) {
                return Err(err("activity__universe_file_bad_number", format!("shop {}", sh.name)));
            }
        }
    }

    check_map(&f.map)?;
    if let Some(src) = &f.map_source {
        check_text("map source name", src.name.as_deref(), MAX_NAME)?;
        let bytes = src.bytes().ok_or_else(|| err("activity__universe_file_bad_map", "map source base64"))?;
        if bytes.len() > crate::activity::admin_import::MAX_MAP_BYTES {
            return Err(err("activity__universe_file_too_big", "map source"));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Vers la chaîne d'import (X9)
// ---------------------------------------------------------------------------

/// Bourg qui représente un lieu du fichier dans le plan d'import (0 est réservé par Azgaar).
pub fn burg_of(place: u32) -> u64 {
    place as u64 + 1
}

/// Le fichier comme une carte en attente : lieux → bourgs, routes → routes dessinées (distance
/// et tracé du fichier, aucun détour retiré).
pub fn to_import_map(f: &UniverseFile) -> (AzgaarMap, Vec<RoadCandidate>) {
    let pos: HashMap<u32, (f64, f64)> = f.places.iter().map(|p| (p.id, (p.x, p.y))).collect();
    let map = AzgaarMap {
        name: Some(f.universe_name.clone()),
        width: f.map.width,
        height: f.map.height,
        distance_scale: None,
        distance_unit: Some("km".into()),
        burgs: f.places.iter().map(|p| Burg { id: burg_of(p.id), name: p.name.trim().to_string(), x: p.x, y: p.y, cell: None, capital: p.capital }).collect(),
        cells: vec![],
        routes: vec![],
        style: None,
    };
    let roads = f
        .roads
        .iter()
        .map(|r| {
            let path = if r.path.len() >= 2 { r.path.iter().map(|p| (p[0], p[1])).collect() } else { vec![pos[&r.a], pos[&r.b]] };
            RoadCandidate { burg_a: burg_of(r.a), burg_b: burg_of(r.b), distance_km: r.distance as f64, uses_sea: false, azgaar_routes: vec![r.id as u64], path }
        })
        .collect();
    (map, roads)
}

/// Paires de bourgs des routes secrètes (imposées à l'aperçu).
pub fn secret_pairs(f: &UniverseFile) -> HashSet<(u64, u64)> {
    f.roads.iter().filter(|r| r.secret).map(|r| (burg_of(r.a).min(burg_of(r.b)), burg_of(r.a).max(burg_of(r.b)))).collect()
}

/// Relief pour l'aperçu de l'assistant (0–100, comme une carte Azgaar).
pub fn preview_terrain(f: &UniverseFile) -> Option<serde_json::Value> {
    let t = f.map.terrain.as_ref()?.to_terrain()?;
    let heights: Vec<u8> = t.heights.iter().map(|&h| ((h as u32 * 100) / 255) as u8).collect();
    Some(serde_json::json!({ "cols": t.cols, "rows": t.rows, "heights": heights }))
}

/// Avertissements montrés à l'aperçu (X11).
#[derive(Serialize, Debug, Default, PartialEq)]
pub struct Warnings {
    /// Zones et tables d'un salon ajouté à la main, rattachées au salon générique.
    pub moved_to_central: u32,
    /// Zones et tables d'un salon ajouté à la main ignorées (le salon générique est déjà pris).
    pub dropped: u32,
}

/// Cibles effectives des zones et des tables (X11) : un salon ajouté à la main prend le salon
/// générique s'il est libre. Retourne, pour chaque élément, `Some(cible)` ou `None` (ignoré).
pub fn resolve_targets<'a>(targets: impl Iterator<Item = &'a Target> + Clone) -> (Vec<Option<Target>>, Warnings) {
    let taken: HashSet<Target> = targets.clone().filter(|t| !matches!(t, Target::PlaceChannel { .. })).cloned().collect();
    let mut used = taken.clone();
    let mut w = Warnings::default();
    let out = targets
        .map(|t| match t {
            Target::PlaceChannel { .. } => {
                let e = t.effective();
                if used.insert(e.clone()) {
                    w.moved_to_central += 1;
                    Some(e)
                } else {
                    w.dropped += 1;
                    None
                }
            }
            t => Some(t.clone()),
        })
        .collect();
    (out, w)
}

/// Résumé du fichier pour l'assistant.
pub fn summary(f: &UniverseFile) -> serde_json::Value {
    let (_, wa) = resolve_targets(f.areas.iter().map(|a| &a.target));
    let (_, wl) = resolve_targets(f.loot_tables.iter().map(|t| &t.target));
    serde_json::json!({
        "name": f.universe_name,
        "format_version": f.format_version,
        "exported_at": f.exported_at,
        "time_modifier": f.settings.time_modifier,
        "fog_enabled": f.settings.fog_enabled,
        "counts": {
            "places": f.places.len(), "roads": f.roads.len(), "stats": f.stats.len(), "items": f.items.len(),
            "recipes": f.recipes.len(), "loot_tables": f.loot_tables.len(), "areas": f.areas.len(), "shops": f.shops.len(),
        },
        "has_map_source": f.map_source.is_some(),
        "secret": secret_pairs(f).into_iter().map(|(a, b)| [a, b]).collect::<Vec<_>>(),
        "moved_to_central": wa.moved_to_central + wl.moved_to_central,
        "dropped": wa.dropped + wl.dropped,
        // Sections d'un autre bot que celui-ci ne sait pas lire : ignorées.
        "ignored_extensions": ignored_extensions(f),
    })
}

/// Sections d'extensions que ce bot ignorera à l'import (triées).
pub fn ignored_extensions(f: &UniverseFile) -> Vec<String> {
    f.extensions.keys().filter(|n| !known_extension(n)).cloned().collect()
}

/// Nom de fichier sûr pour l'export.
pub fn file_name(universe: &str) -> String {
    // ASCII seulement : le nom passe dans un en-tête HTTP (`Content-Disposition`).
    let clean: String = universe.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' }).collect();
    let mut name: String = clean.trim_matches('-').chars().take(40).collect();
    if name.is_empty() {
        name = "univers".into();
    }
    format!("{name}.verseengine.json.gz")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::database::loot_tables::LootTableSet;

    /// Petit fichier valide : 3 lieux, 2 routes, une stat, deux objets, une recette, une table,
    /// une zone, un shop.
    pub fn sample() -> UniverseFile {
        let m = |stat| FileModifier { stat, value: StatValue::F64(1.5), kind: ModifierType::Multiplier, level: ModifierLevel::Place };
        let place = |id, name: &str, x| FilePlace { id, name: name.into(), x, y: 10.0, z: 0.2, azgaar_burg_id: Some(id as u64 + 40), capital: false, description: Some("Une ville.\nAnimée.".into()), published: None, modifiers: vec![] };
        let item = |id, name: &str| FileItem { id, name: name.into(), usage: ItemUsage::None, effects: vec![], description: None, secret_informations: None, image: None, inventory_size: 0, value: 3, action: None };
        UniverseFile {
            format: FORMAT.into(),
            format_version: FORMAT_VERSION,
            exported_at: 1_764_547_200,
            universe_name: "Moria".into(),
            settings: Settings { time_modifier: 200, fog_enabled: true, theft_delay_secs: 3600, theft_ping_victim: true, travel_attempt_cooldown_secs: 60, currency_item: Some(0), weather_climate: Some("aride".into()), year_days: Some(300) },
            stats: vec![FileStat { id: 0, name: "speed".into(), base_value: StatValue::I64(5), formula: None, min: Some(StatValue::I64(0)), max: None, modifiers: vec![], hidden: false }, FileStat { id: 1, name: "force".into(), base_value: StatValue::I64(1), formula: None, min: None, max: None, modifiers: vec![], hidden: true }],
            items: vec![item(0, "Or"), FileItem { action: Some("consommé: oui\ncible force: 1".into()), ..item(1, "Épée") }],
            places: vec![FilePlace { modifiers: vec![m(1)], ..place(0, "Bree", 0.0) }, place(1, "Archet", 50.0), place(2, "Combe", 90.0)],
            roads: vec![
                FileRoad { id: 0, a: 0, b: 1, distance: 40, secret: false, impassable: false, crossing: None, description: Some("Un col.".into()), published: None, path: vec![[0.0, 10.0], [25.0, 20.0], [50.0, 10.0]], modifiers: vec![m(0)] },
                FileRoad { id: 1, a: 1, b: 2, distance: 12, secret: true, impassable: true, crossing: Some("joueur.force >= 2".into()), description: None, published: None, path: vec![], modifiers: vec![] },
            ],
            areas: vec![FileArea { target: Target::Central { place: 1 }, modifiers: vec![m(1)] }],
            recipes: vec![FileRecipe { name: "Forger".into(), ingredients: vec![(2, 0)], result: vec![(1, 1)], tools_needed: vec![], delay: 60, raw_text: "2 Or => 1 Épée".into() }],
            loot_tables: vec![FileLootTable {
                target: Target::Place { place: 0 },
                entries: vec![
                    LootTableEntry::Item(LootTableItem { name: "Or".into(), probability: 0.5, min: 1, max: 3, stock: None, secret: false }),
                    LootTableEntry::Set(LootTableSet { name: "Trésor".into(), probability: 0.1, min: 1, max: 1, stock: Some(2), items: vec![LootTableItem { name: "Épée".into(), probability: 1.0, min: 1, max: 1, stock: None, secret: true }], secret: false }),
                ],
                raw_text: "Or: 0.5".into(),
                rate_limit: Some(10),
                delay: None,
            }],
            shops: vec![FileShop { place: 0, name: "Forge".into(), entries: vec![FileShopEntry { item: 1, buy_price: Some(30), sell_price: None, stock: Some(5) }] }],
            map: FileMap { source: MapSource::Manual, width: 100.0, height: 50.0, terrain: Some(FileTerrain::from_terrain(&MapTerrain { cols: 2, rows: 2, heights: vec![0, 64, 128, 255] })), zone: None, style: None, kept: KeptInfo::default() },
            map_source: Some(FileMapSource::new(Some("Moria".into()), b"map")),
            skipped: Skipped::default(),
            extensions: Default::default(),
        }
    }

    #[test]
    fn a_file_round_trips_through_gzip() {
        let f = sample();
        let bytes = encode(&f).unwrap();
        assert!(bytes.starts_with(&[0x1f, 0x8b]), "gzip");
        assert_eq!(read(&bytes).unwrap(), f);
        // JSON brut accepté aussi.
        assert_eq!(read(&serde_json::to_vec(&f).unwrap()).unwrap(), f);
        assert_eq!(f.map_source.as_ref().unwrap().bytes().unwrap(), b"map");
        assert_eq!(f.map.terrain.as_ref().unwrap().to_terrain().unwrap().heights, vec![0, 64, 128, 255]);
    }

    #[test]
    fn the_map_style_survives_json() {
        use crate::database::universe_maps::{PackCells, StyleRiver};
        let mut f = sample();
        f.map.style = Some(FileStyle::from(MapStyle {
            cols: 2, rows: 1, surface: vec![4, 200], states: vec![1, 0], biome_colors: vec!["#aaa".into()], state_colors: vec![],
            rivers: vec![StyleRiver { points: vec![[1.0, 1.0], [2.0, 2.0]], width: [0.5, 1.0] }], burgs: vec![], exact: true,
            pack: Some(PackCells { real: 1, points: PackCells::encode_points(&[(1.0, 2.0)]), biome: vec![4], state: vec![1], water: vec![0], relief: vec![] }),
        }));
        let back = read(&encode(&f).unwrap()).unwrap();
        assert_eq!(back.map.style, f.map.style);
        let style: MapStyle = back.map.style.unwrap().into();
        assert_eq!(style.pack.unwrap().points(), vec![(1.0, 2.0)]);
    }

    #[test]
    fn unknown_fields_garbage_and_newer_versions_are_refused() {
        assert_eq!(decode(b"not json").unwrap_err().key, "activity__universe_file_invalid");
        assert_eq!(decode(b"{\"format\":\"other\"}").unwrap_err().key, "activity__universe_file_invalid");
        let mut v = serde_json::to_value(sample()).unwrap();
        v["format_version"] = serde_json::json!(FORMAT_VERSION + 1);
        assert_eq!(decode(&serde_json::to_vec(&v).unwrap()).unwrap_err().key, "activity__universe_file_version");
        let mut v = serde_json::to_value(sample()).unwrap();
        v["places"][0]["role_id"] = serde_json::json!("123");
        assert_eq!(decode(&serde_json::to_vec(&v).unwrap()).unwrap_err().key, "activity__universe_file_invalid", "no Discord id sneaks in");
    }

    #[test]
    fn extension_sections_are_kept_and_unknown_ones_ignored() {
        let mut v = serde_json::to_value(sample()).unwrap();
        v["extensions"] = serde_json::json!({ "other.weather": { "anything": [1, 2] }, "x": 3 });
        let f = read(&serde_json::to_vec(&v).unwrap()).expect("unknown extensions do not refuse the file");
        assert_eq!(ignored_extensions(&f), vec!["other.weather".to_string(), "x".to_string()]);
        assert_eq!(summary(&f)["ignored_extensions"], serde_json::json!(["other.weather", "x"]));
        let back: serde_json::Value = serde_json::from_slice(&serde_json::to_vec(&f).unwrap()).unwrap();
        assert_eq!(back["extensions"]["other.weather"], serde_json::Value::Null, "only the name is kept (audit n°5, C3)");
        assert!(serde_json::to_value(sample()).unwrap().get("extensions").is_none(), "absent when empty");
        v["extensions"] = serde_json::json!({ "Bad Name": 1 });
        assert_eq!(read(&serde_json::to_vec(&v).unwrap()).unwrap_err().key, "activity__universe_file_bad_name");
    }

    #[test]
    fn a_gzip_bomb_is_refused() {
        use std::io::Write;
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        let zeros = vec![b' '; 1 << 20];
        for _ in 0..(MAX_JSON_BYTES / (1 << 20) + 2) {
            gz.write_all(&zeros).unwrap();
        }
        let bytes = gz.finish().unwrap();
        assert!(bytes.len() < MAX_FILE_BYTES);
        assert_eq!(decode(&bytes).unwrap_err().key, "activity__universe_file_too_big");
        assert_eq!(decode(&vec![0u8; MAX_FILE_BYTES + 1]).unwrap_err().key, "activity__universe_file_too_big");
    }

    /// Audit n°3 (activite A2) : 16 Mio de `0,` sous `extensions`, compressés en quelques Ko,
    /// faisaient monter la mémoire à des Gio avant tout refus. Refusé maintenant **avant** la
    /// lecture ; un fichier honnête avec une extension passe toujours.
    #[test]
    fn a_json_amplification_is_refused_before_reading() {
        use std::io::Write;
        let text = format!(r#"{{"format":"verseengine.universe","format_version":1,"extensions":{{"a.b":[{}0]}}}}"#, "0,".repeat(8 << 20));
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        gz.write_all(text.as_bytes()).unwrap();
        let bytes = gz.finish().unwrap();
        assert!(bytes.len() < 100_000);
        let start = std::time::Instant::now();
        let e = decode(&bytes).unwrap_err();
        assert_eq!(e.key, "activity__universe_file_too_big", "{}", e.detail);
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
        // Audit n°5, C3 : de petits objets coûtent bien plus que leur texte.
        let objects = format!(r#"{{"format":"verseengine.universe","format_version":1,"extensions":{{"a.b":[{}0]}}}}"#, r#"{"":0},"#.repeat(1 << 20));
        assert_eq!(decode(objects.as_bytes()).unwrap_err().key, "activity__universe_file_too_big");
        let mut honest = serde_json::to_value(sample()).unwrap();
        honest["extensions"] = serde_json::json!({ "other.thing": [1, 2, 3] });
        assert!(read(&serde_json::to_vec(&honest).unwrap()).is_ok());
    }

    /// Audit n°8, F15 : ce que la création refuse, l'import aussi ; l'export d'un vieil univers passe.
    #[test]
    fn an_import_refuses_what_the_creation_refuses() {
        let stat = |id, name: &str, base, min, max| FileStat { id, name: name.into(), base_value: StatValue::I64(base), formula: None, min: Some(StatValue::I64(min)), max: Some(StatValue::I64(max)), modifiers: vec![], hidden: false };
        let with = |stats: Vec<FileStat>| {
            let mut f = sample();
            f.stats.extend(stats);
            check_like_created(&f).map_err(|e| e.key)
        };
        assert_eq!(with(vec![stat(9001, "Ruse", 5, 0, 10)]), Ok(()));
        assert_eq!(with(vec![stat(9001, "Ruse", 5, 10, 0)]), Err("activity__universe_file_bad_number"));
        assert_eq!(with(vec![stat(9001, "Ruse", 50, 0, 10)]), Err("activity__universe_file_bad_number"));
        assert_eq!(with(vec![stat(9001, "Flux énergie", 5, 0, 10), stat(9002, "flux  Énergie", 5, 0, 10)]), Err("activity__universe_file_bad_name"));
        let mut f = sample();
        let item = f.items[0].name.clone();
        f.loot_tables[0].entries = vec![LootTableEntry::Item(LootTableItem { name: item, probability: 1.0, min: 1, max: u32::MAX, stock: None, secret: false })];
        assert_eq!(check_like_created(&f).unwrap_err().key, "activity__universe_file_bad_number");
        let mut f = sample();
        f.loot_tables[0].delay = Some(9 * 365 * 86_400);
        assert_eq!(check_like_created(&f).unwrap_err().key, "activity__universe_file_bad_number");
        assert!(validate(&f).is_ok(), "an old universe is still exported");
    }

    fn key_of(f: impl FnOnce(&mut UniverseFile)) -> &'static str {
        let mut file = sample();
        f(&mut file);
        validate(&file).unwrap_err().key
    }

    /// Un ensemble de fouille relu depuis la base reste un ensemble (avant, il était lu comme un
    /// objet et perdait ses objets : `LootTableEntry` essayait l'objet en premier).
    #[test]
    fn loot_sets_survive_bson() {
        let entries = sample().loot_tables[0].entries.clone();
        let back: Vec<LootTableEntry> = mongodb::bson::from_bson(mongodb::bson::to_bson(&entries).unwrap()).unwrap();
        assert!(matches!(&back[0], LootTableEntry::Item(i) if i.name == "Or"));
        assert!(matches!(&back[1], LootTableEntry::Set(s) if s.items.len() == 1));
    }

    #[test]
    fn the_sample_is_valid() {
        validate(&sample()).unwrap();
    }

    /// Audit n°5, C4 et C1 : image d'objet en `https` seulement ; cellules de carte bornées.
    #[test]
    fn item_images_and_map_cells_are_checked() {
        for bad in ["javascript:alert(1)", "http://127.0.0.1/a.png", "/api/me", "https://a b"] {
            assert_eq!(key_of(|f| f.items[0].image = Some(bad.into())), "activity__invalid_image_url", "{bad}");
        }
        let pack = |points: Vec<(f64, f64)>| {
            let n = points.len();
            FilePack { real: n as u32, points: crate::database::universe_maps::PackCells::encode_points(&points), biome: vec![1; n], state: vec![0; n], water: vec![0; n], relief: vec![] }
        };
        let style = |p: FilePack| FileStyle { cols: 1, rows: 1, surface: vec![4], states: vec![], biome_colors: vec![], state_colors: vec![], rivers: vec![], burgs: vec![], exact: true, pack: Some(p) };
        let with = |p: FilePack| {
            let mut f = sample();
            f.map.style = Some(style(p));
            validate(&f).map_err(|e| e.key)
        };
        assert_eq!(with(pack(vec![(1.0, 1.0), (2.0, 3.0), (4.0, 1.0)])), Ok(()));
        assert_eq!(with(pack(vec![(f64::NAN, 1.0), (2.0, 3.0)])), Err("activity__universe_file_bad_map"));
        assert_eq!(with(pack(vec![(1e30, 1.0), (2.0, 3.0)])), Err("activity__universe_file_bad_map"));
        assert_eq!(with(pack(vec![(1.0, 1.0); crate::activity::map::azgaar_file::MAX_CSV_VALUES + 1])), Err("activity__universe_file_bad_map"));
    }

    #[test]
    fn references_are_checked() {
        assert_eq!(key_of(|f| f.roads[0].b = 99), "activity__universe_file_bad_reference");
        assert_eq!(key_of(|f| f.roads[0].b = 0), "activity__universe_file_bad_reference", "a loop");
        assert_eq!(key_of(|f| f.places[1].id = 0), "activity__universe_file_bad_reference", "duplicate key");
        assert_eq!(key_of(|f| f.settings.currency_item = Some(99)), "activity__universe_file_bad_reference");
        assert_eq!(key_of(|f| f.places[0].modifiers[0].stat = 7), "activity__universe_file_bad_reference");
        assert_eq!(key_of(|f| f.recipes[0].result[0].1 = 99), "activity__universe_file_bad_reference");
        assert_eq!(key_of(|f| f.shops[0].entries[0].item = 99), "activity__universe_file_bad_reference");
        assert_eq!(key_of(|f| f.shops[0].place = 99), "activity__universe_file_bad_reference");
        assert_eq!(key_of(|f| f.areas[0].target = Target::Road { road: 9 }), "activity__universe_file_bad_reference");
        assert_eq!(
            key_of(|f| if let LootTableEntry::Item(i) = &mut f.loot_tables[0].entries[0] { i.name = "Inconnu".into() }),
            "activity__universe_file_bad_reference",
            "loot tables name existing items"
        );
        let dup = sample().loot_tables[0].clone();
        assert_eq!(key_of(|f| f.loot_tables.push(dup)), "activity__universe_file_bad_reference", "one table per target");
    }

    #[test]
    fn names_texts_and_numbers_are_bounded() {
        assert_eq!(key_of(|f| f.places[0].name = "  ".into()), "activity__universe_file_bad_name");
        assert_eq!(key_of(|f| f.places[0].name = "x".repeat(101)), "activity__universe_file_bad_name");
        assert_eq!(key_of(|f| f.places[0].name = "a\u{0}b".into()), "activity__universe_file_bad_name");
        assert_eq!(key_of(|f| f.items[1].name = "Or".into()), "activity__universe_file_bad_name", "unique item names");
        assert_eq!(key_of(|f| f.universe_name = String::new()), "activity__universe_file_bad_name");
        assert_eq!(key_of(|f| f.places[0].description = Some("x".repeat(4001))), "activity__universe_file_bad_text");
        assert_eq!(key_of(|f| f.places[0].x = f64::NAN), "activity__universe_file_bad_number");
        assert_eq!(key_of(|f| f.roads[0].distance = 0), "activity__universe_file_bad_number");
        assert_eq!(key_of(|f| f.settings.time_modifier = 0), "activity__universe_file_bad_number");
        assert_eq!(
            key_of(|f| if let LootTableEntry::Item(i) = &mut f.loot_tables[0].entries[0] { i.probability = 150.0 }),
            "activity__universe_file_bad_number"
        );
        assert_eq!(key_of(|f| f.map.width = 0.0), "activity__universe_file_bad_map");
        assert_eq!(key_of(|f| f.map.terrain.as_mut().unwrap().cols = 3), "activity__universe_file_bad_map");
    }

    #[test]
    fn counts_are_bounded() {
        assert_eq!(key_of(|f| f.places.clear()), "activity__universe_file_too_many");
        let shop = sample().shops[0].clone();
        assert_eq!(
            key_of(|f| f.shops = (0..21).map(|i| FileShop { name: format!("S{i}"), ..shop.clone() }).collect()),
            "activity__universe_file_too_many",
            "20 shops per place"
        );
        assert_eq!(key_of(|f| f.places[0].modifiers = vec![f.places[0].modifiers[0].clone(); MAX_MODIFIERS + 1]), "activity__universe_file_too_many");
    }

    #[test]
    fn the_file_becomes_a_drawn_map_for_the_import_pipeline() {
        let f = sample();
        let (map, roads) = to_import_map(&f);
        assert_eq!(map.burgs.iter().map(|b| b.id).collect::<Vec<_>>(), vec![1, 2, 3]);
        assert_eq!(roads.len(), 2);
        assert_eq!((roads[0].burg_a, roads[0].burg_b, roads[0].distance_km), (1, 2, 40.0));
        assert_eq!(roads[0].path.len(), 3, "the stored path");
        assert_eq!(roads[1].path, vec![(50.0, 10.0), (90.0, 10.0)], "a straight line without path");
        assert_eq!(secret_pairs(&f), [(2, 3)].into_iter().collect());
        // Le plan d'import garde tout, avec les distances du fichier.
        use crate::activity::map::import_plan::{build_plan, ImportOptions, KnownServer};
        use crate::activity::map::partition::ServerLoad;
        let options = ImportOptions { servers: vec![KnownServer { guild_id: 1, load: ServerLoad { channels: 14, roles: 8 } }], explicit_roads: Some(roads), secret: secret_pairs(&f), ..Default::default() };
        let plan = build_plan(&map, &options, &[], &[]).unwrap();
        assert_eq!(plan.places.len(), 3);
        assert_eq!(plan.roads.iter().map(|r| (r.distance, r.secret)).collect::<Vec<_>>(), vec![(40, false), (12, true)]);
        assert_eq!(preview_terrain(&f).unwrap()["heights"], serde_json::json!([0, 25, 50, 100]));
    }

    #[test]
    fn hand_made_channels_fall_back_to_the_central_channel_once() {
        let targets = [
            Target::PlaceChannel { place: 0, name: "forge".into() },
            Target::PlaceChannel { place: 0, name: "cave".into() },
            Target::Central { place: 1 },
            Target::PlaceChannel { place: 1, name: "tour".into() },
        ];
        let (out, w) = resolve_targets(targets.iter());
        assert_eq!(out, vec![Some(Target::Central { place: 0 }), None, Some(Target::Central { place: 1 }), None]);
        assert_eq!(w, Warnings { moved_to_central: 1, dropped: 2 });
    }

    #[test]
    fn export_file_names_are_safe() {
        assert_eq!(file_name("Les Terres de Moria"), "Les-Terres-de-Moria.verseengine.json.gz");
        assert_eq!(file_name("../.."), "univers.verseengine.json.gz");
    }
}
