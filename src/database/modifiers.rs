use mongodb::bson::oid::ObjectId;
use serde::{Deserialize, Serialize};
use serde_with::serde_as;
use crate::database::stats::StatValue;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum ModifierType{
    Base,
    Multiplier,
    Flats,
    /// Remplace la valeur à ce niveau (`=10`, `vrai`, `="mage"`) : seule forme possible pour une
    /// statistique booléenne ou texte. Plusieurs à un même niveau : la dernière l'emporte.
    Set,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum ModifierLevel {
    Player,
    /// `lieu` : toute la catégorie du lieu (ou la route, en voyage).
    Place,
    /// `local` : un salon (celui où se trouve le joueur, ou la route en voyage). Dans un effet
    /// enregistré sur un salon (`Area`), désigne ce salon.
    Area,
    Universe,
    /// `lieu "Carca"` : un lieu précis (effet d'objet). Sans `remote`, seulement si le joueur y est.
    /// Appliqué, il devient un effet `Place` de ce lieu.
    NamedPlace {
        place: String,
        #[serde(default)]
        remote: bool,
    },
    /// `salon` (choisi par le joueur), `salon "forge"` (celui de ce nom dans le lieu du joueur) ou
    /// `salon "Carca/forge"` (celui d'un lieu précis ; sans `remote`, seulement si le joueur y est).
    /// Appliqué, il devient un effet `Area` de ce salon.
    Salon {
        #[serde(default)]
        place: Option<String>,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        remote: bool,
    },
}

#[serde_as]
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Modifier{
    pub stat_id: ObjectId,
    pub value: StatValue,
    pub modifier_type: ModifierType,
    pub end_timestamp: Option<u64>,
    pub source: ObjectId,
    #[serde(default = "default_modifier_level")]
    pub level: ModifierLevel,
}

fn default_modifier_level() -> ModifierLevel {
    ModifierLevel::Player
}

impl Modifier {
    pub fn is_active(&self) -> bool {
        if let Some(end) = self.end_timestamp {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("Time went backwards")
                .as_secs();
            return now < end;
        }
        true
    }
}