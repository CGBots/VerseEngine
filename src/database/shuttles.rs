//! Collections `shuttle_lines` et `shuttle_rides` : lignes de navettes créées par un admin et
//! groupes à bord (`docs/activity/SHUTTLE_SPEC.md`, logique dans `crate::shuttle`).
//!
//! Une ligne ne stocke **aucune position** : la position de chaque navette se calcule à partir de
//! l'horaire (heure de l'univers), des routes et de la vitesse (`shuttle::logic`). Seuls les
//! groupes à bord (`shuttle_rides`) sont écrits, à la montée et à la descente.

use futures::TryStreamExt;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, Document};
use mongodb::options::IndexOptions;
use mongodb::{ClientSession, Collection, IndexModel};
use serde::{Deserialize, Serialize};
use serde_with::{serde_as, DisplayFromStr};

use crate::database::db_client::get_db_client;
use crate::database::db_namespace::{SHUTTLE_LINES_COLLECTION_NAME, SHUTTLE_RIDES_COLLECTION_NAME, VERSEENGINE_DB_NAME};

/// Au plus tant de lignes par univers.
pub const MAX_LINES_PER_UNIVERSE: u64 = 100;

/// Type de navette : seulement l'icône et les textes (toutes suivent les routes existantes).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default, poise::ChoiceParameter)]
#[serde(rename_all = "snake_case")]
pub enum ShuttleKind {
    #[default]
    #[name = "ShuttleLand"]
    Land,
    #[name = "ShuttleSea"]
    Sea,
    #[name = "ShuttleAir"]
    Air,
}

impl ShuttleKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ShuttleKind::Land => "land",
            ShuttleKind::Sea => "sea",
            ShuttleKind::Air => "air",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "land" => Some(ShuttleKind::Land),
            "sea" => Some(ShuttleKind::Sea),
            "air" => Some(ShuttleKind::Air),
            _ => None,
        }
    }

    pub fn emoji(self) -> &'static str {
        match self {
            ShuttleKind::Land => "🚌",
            ShuttleKind::Sea => "⛴️",
            ShuttleKind::Air => "🛩️",
        }
    }
}

/// Parcours d'une course.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default, poise::ChoiceParameter)]
#[serde(rename_all = "snake_case")]
pub enum LineMode {
    /// A → B → C puis C → B → A : la course se termine au premier arrêt.
    #[default]
    #[name = "ShuttleRoundTrip"]
    RoundTrip,
    /// A → B → C → A : la course boucle sur le premier arrêt.
    #[name = "ShuttleLoop"]
    Loop,
}

impl LineMode {
    pub fn as_str(self) -> &'static str {
        match self {
            LineMode::RoundTrip => "round_trip",
            LineMode::Loop => "loop",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "round_trip" => Some(LineMode::RoundTrip),
            "loop" => Some(LineMode::Loop),
            _ => None,
        }
    }
}

#[serde_as]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ShuttleLine {
    #[serde(rename = "_id")]
    pub id: ObjectId,
    pub universe_id: ObjectId,
    pub name: String,
    /// Nom en minuscules : unicité dans l'univers, sans casse.
    pub name_key: String,
    #[serde(default)]
    pub kind: ShuttleKind,
    #[serde(default)]
    pub mode: LineMode,
    /// Arrêts (catégories Discord des lieux), dans l'ordre de l'aller.
    #[serde_as(as = "Vec<DisplayFromStr>")]
    pub stops: Vec<u64>,
    /// Routes (`channel_id`) entre deux arrêts consécutifs de l'aller (`stops[i]` → `stops[i+1]`),
    /// plus, pour une boucle, le retour du dernier arrêt au premier. Calculées à l'enregistrement
    /// (plus court chemin) et gardées telles quelles : une nouvelle route ne change pas la ligne.
    #[serde_as(as = "Vec<Vec<DisplayFromStr>>")]
    pub paths: Vec<Vec<u64>>,
    /// Heures de départ du premier arrêt, en minutes de la journée de l'univers (0–1439), triées.
    pub departures: Vec<u32>,
    /// Arrêt à chaque arrêt, en minutes de l'univers.
    pub dwell_minutes: u32,
    /// Vitesse en km/h de l'univers (comme la statistique de vitesse des joueurs).
    pub speed_kmh: f64,
    /// Places (joueurs) par navette.
    pub capacity: u32,
    /// Prix payé par chaque membre du groupe à la montée, en monnaie de l'univers (0 : gratuit).
    pub fare: u64,
    /// Le calcul du trajet ignore les routes secrètes.
    #[serde(default)]
    pub avoid_secret: bool,
    pub enabled: bool,
    #[serde_as(as = "DisplayFromStr")]
    pub created_by: u64,
    pub created_at: u64,
    pub updated_at: u64,
}

/// Un groupe de voyage à bord d'une course.
#[serde_as]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ShuttleRide {
    #[serde(rename = "_id")]
    pub id: ObjectId,
    pub universe_id: ObjectId,
    pub line_id: ObjectId,
    /// Course : heure de départ réelle (secondes UNIX) du premier arrêt.
    pub run_start: i64,
    /// Groupe de voyage (`travels._id`).
    pub group_id: ObjectId,
    #[serde_as(as = "Vec<DisplayFromStr>")]
    pub members: Vec<u64>,
    /// Indice de l'arrêt de montée dans la séquence de la course.
    pub boarded_index: u32,
    pub boarded_at: u64,
    /// Prix payé par chaque membre.
    pub fare: u64,
}

pub fn name_key(name: &str) -> String {
    name.trim().to_lowercase()
}

async fn lines() -> Collection<ShuttleLine> {
    get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<ShuttleLine>(SHUTTLE_LINES_COLLECTION_NAME)
}

async fn rides() -> Collection<ShuttleRide> {
    get_db_client().await.database(VERSEENGINE_DB_NAME).collection::<ShuttleRide>(SHUTTLE_RIDES_COLLECTION_NAME)
}

#[cfg(test)]
pub async fn rides_for_tests() -> Collection<ShuttleRide> {
    rides().await
}

fn by_id(universe_id: ObjectId, id: ObjectId) -> Document {
    doc! {"_id": id, "universe_id": universe_id}
}

/// Index : un nom de ligne par univers (sans casse) ; un groupe à bord d'une seule navette.
pub async fn ensure_indexes() {
    let unique_name = IndexModel::builder()
        .keys(doc! {"universe_id": 1, "name_key": 1})
        .options(IndexOptions::builder().unique(true).name("one_shuttle_name_per_universe".to_string()).build())
        .build();
    if let Err(e) = lines().await.create_index(unique_name).await {
        eprintln!("Could not create the unique index on `{SHUTTLE_LINES_COLLECTION_NAME}`: {e:?}");
    }
    let one_ride = IndexModel::builder()
        .keys(doc! {"universe_id": 1, "group_id": 1})
        .options(IndexOptions::builder().unique(true).name("one_ride_per_group".to_string()).build())
        .build();
    let coll = rides().await;
    if let Err(e) = coll.create_index(one_ride).await {
        eprintln!("Could not create the unique index on `{SHUTTLE_RIDES_COLLECTION_NAME}`: {e:?}");
    }
    for keys in [doc! {"universe_id": 1, "members": 1}, doc! {"universe_id": 1, "line_id": 1, "run_start": 1}] {
        if let Err(e) = coll.create_index(IndexModel::builder().keys(keys).build()).await {
            eprintln!("Could not create an index on `{SHUTTLE_RIDES_COLLECTION_NAME}`: {e:?}");
        }
    }
}

// ---------------------------------------------------------------------------
// Lignes
// ---------------------------------------------------------------------------

pub async fn insert_line(line: &ShuttleLine) -> mongodb::error::Result<()> {
    lines().await.insert_one(line).await.map(|_| ())
}

pub async fn replace_line(line: &ShuttleLine) -> mongodb::error::Result<bool> {
    Ok(lines().await.replace_one(by_id(line.universe_id, line.id), line).await?.matched_count > 0)
}

pub async fn get_line(universe_id: ObjectId, id: ObjectId) -> mongodb::error::Result<Option<ShuttleLine>> {
    lines().await.find_one(by_id(universe_id, id)).await
}

pub async fn delete_line(universe_id: ObjectId, id: ObjectId) -> mongodb::error::Result<bool> {
    Ok(lines().await.delete_one(by_id(universe_id, id)).await?.deleted_count > 0)
}

/// Lignes d'un univers, par nom.
pub async fn lines_of_universe(universe_id: ObjectId) -> mongodb::error::Result<Vec<ShuttleLine>> {
    let mut out: Vec<ShuttleLine> = lines().await.find(doc! {"universe_id": universe_id}).await?.try_collect().await?;
    out.sort_by(|a, b| a.name_key.cmp(&b.name_key));
    Ok(out)
}

/// Univers qui ont des lignes ou des passagers.
pub async fn universes() -> mongodb::error::Result<Vec<ObjectId>> {
    let mut all = lines().await.distinct("universe_id", doc! {}).await?;
    all.extend(rides().await.distinct("universe_id", doc! {}).await?);
    let mut all: Vec<ObjectId> = all.iter().filter_map(|b| b.as_object_id()).collect();
    all.sort();
    all.dedup();
    Ok(all)
}

pub async fn count_lines(universe_id: ObjectId) -> mongodb::error::Result<u64> {
    lines().await.count_documents(doc! {"universe_id": universe_id}).await
}

// ---------------------------------------------------------------------------
// Passagers
// ---------------------------------------------------------------------------

pub async fn insert_ride_with_session(session: &mut ClientSession, ride: &ShuttleRide) -> mongodb::error::Result<()> {
    rides().await.insert_one(ride).session(session).await.map(|_| ())
}

pub async fn delete_ride(universe_id: ObjectId, id: ObjectId) -> mongodb::error::Result<bool> {
    Ok(rides().await.delete_one(by_id(universe_id, id)).await?.deleted_count > 0)
}

/// Groupe à bord dont `user_id` est membre.
pub async fn ride_of_user(universe_id: ObjectId, user_id: u64) -> mongodb::error::Result<Option<ShuttleRide>> {
    rides().await.find_one(doc! {"universe_id": universe_id, "members": user_id.to_string()}).await
}

pub async fn ride_of_group(universe_id: ObjectId, group_id: ObjectId) -> mongodb::error::Result<Option<ShuttleRide>> {
    rides().await.find_one(doc! {"universe_id": universe_id, "group_id": group_id}).await
}

/// Groupes à bord des courses d'une ligne.
pub async fn rides_of_line(universe_id: ObjectId, line_id: ObjectId) -> mongodb::error::Result<Vec<ShuttleRide>> {
    rides().await.find(doc! {"universe_id": universe_id, "line_id": line_id}).await?.try_collect().await
}

pub async fn rides_of_universe(universe_id: ObjectId) -> mongodb::error::Result<Vec<ShuttleRide>> {
    rides().await.find(doc! {"universe_id": universe_id}).await?.try_collect().await
}

/// Un membre quitte le groupe à bord ; les autres restent.
pub async fn remove_rider(universe_id: ObjectId, id: ObjectId, user_id: u64) -> mongodb::error::Result<()> {
    rides().await.update_one(by_id(universe_id, id), doc! {"$pull": {"members": user_id.to_string()}}).await.map(|_| ())
}

/// Groupe retiré de toute navette (téléportation, groupe disparu). Renvoie le nombre retiré.
pub async fn delete_ride_of_group(universe_id: ObjectId, group_id: ObjectId) -> mongodb::error::Result<u64> {
    Ok(rides().await.delete_many(doc! {"universe_id": universe_id, "group_id": group_id}).await?.deleted_count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_round_trip_through_bson() {
        let line = ShuttleLine {
            id: ObjectId::new(),
            universe_id: ObjectId::new(),
            name: "Ligne 1".into(),
            name_key: name_key("Ligne 1"),
            kind: ShuttleKind::Sea,
            mode: LineMode::Loop,
            stops: vec![1, 2, 3],
            paths: vec![vec![10], vec![20, 21], vec![30]],
            departures: vec![480, 720],
            dwell_minutes: 10,
            speed_kmh: 40.0,
            capacity: 12,
            fare: 3,
            avoid_secret: true,
            enabled: true,
            created_by: 7,
            created_at: 1,
            updated_at: 2,
        };
        let d = mongodb::bson::to_document(&line).unwrap();
        assert_eq!(d.get_str("kind").unwrap(), "sea");
        assert_eq!(d.get_str("mode").unwrap(), "loop");
        let back: ShuttleLine = mongodb::bson::from_document(d).unwrap();
        assert_eq!(back, line);
    }

    #[test]
    fn kinds_and_modes_parse_their_names() {
        for k in [ShuttleKind::Land, ShuttleKind::Sea, ShuttleKind::Air] {
            assert_eq!(ShuttleKind::parse(k.as_str()), Some(k));
        }
        for m in [LineMode::RoundTrip, LineMode::Loop] {
            assert_eq!(LineMode::parse(m.as_str()), Some(m));
        }
        assert_eq!(LineMode::parse("x"), None);
    }
}
