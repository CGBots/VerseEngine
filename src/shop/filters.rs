//! Filtres de recherche des carrousels (`/shop browse`, `/adminshop search`) gardés dans
//! l'identifiant des boutons : la page suivante garde les filtres, même après un redémarrage.
//!
//! Identifiant Discord : 100 caractères au plus. La statistique est donc désignée par son rang
//! dans la liste des statistiques triée par nom, et le texte cherché est tronqué.

use mongodb::bson::oid::ObjectId;

use crate::database::stats::Stat;
use crate::item::ItemUsage;
use crate::shop::search::ItemQuery;

/// Longueur gardée du texte cherché.
pub const MAX_NAME_IN_ID: usize = 24;

/// Filtres sous forme compacte : `usage`, `min`, `max`, `stat`, `name` (champs vides si absents).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Filters {
    pub usage: Option<ItemUsage>,
    pub min: Option<u64>,
    pub max: Option<u64>,
    /// Rang de la statistique dans [`sorted_stats`].
    pub stat: Option<usize>,
    pub name: Option<String>,
}

fn usage_code(u: &ItemUsage) -> &'static str {
    match u {
        ItemUsage::Consumable => "c",
        ItemUsage::Usable => "u",
        ItemUsage::Placeable => "p",
        ItemUsage::Wearable => "w",
        ItemUsage::None => "n",
    }
}

fn usage_of(code: &str) -> Option<ItemUsage> {
    Some(match code {
        "c" => ItemUsage::Consumable,
        "u" => ItemUsage::Usable,
        "p" => ItemUsage::Placeable,
        "w" => ItemUsage::Wearable,
        "n" => ItemUsage::None,
        _ => return None,
    })
}

/// Texte cherché sans `:` (séparateur des identifiants), tronqué.
pub fn clean_name(name: &str) -> Option<String> {
    let cleaned: String = name.chars().filter(|c| *c != ':' && !c.is_control()).take(MAX_NAME_IN_ID).collect();
    let cleaned = cleaned.trim().to_string();
    (!cleaned.is_empty()).then_some(cleaned)
}

/// Statistiques triées par nom : le rang de [`Filters::stat`] s'y rapporte.
pub fn sorted_stats(mut stats: Vec<Stat>) -> Vec<Stat> {
    stats.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a._id.cmp(&b._id)));
    stats
}

impl Filters {
    /// Champs de l'identifiant des boutons (5 champs, sans `:`).
    pub fn to_parts(&self) -> Vec<String> {
        let n = |v: Option<u64>| v.map(|v| v.to_string()).unwrap_or_default();
        vec![
            self.usage.as_ref().map(usage_code).unwrap_or_default().to_string(),
            n(self.min),
            n(self.max),
            self.stat.map(|s| s.to_string()).unwrap_or_default(),
            self.name.clone().unwrap_or_default(),
        ]
    }

    /// Relit les 5 champs de [`Filters::to_parts`]. Un champ invalide est ignoré.
    pub fn from_parts(parts: &[&str]) -> Filters {
        let get = |i: usize| parts.get(i).copied().unwrap_or("");
        Filters {
            usage: usage_of(get(0)),
            min: get(1).parse().ok(),
            max: get(2).parse().ok(),
            stat: get(3).parse().ok(),
            name: clean_name(get(4)),
        }
    }

    /// Requête de recherche (`stats` : [`sorted_stats`]).
    pub fn query(&self, stats: &[Stat]) -> ItemQuery {
        ItemQuery {
            name: self.name.clone(),
            stat_id: self.stat.and_then(|i| stats.get(i)).map(|s| s._id),
            usage: self.usage.clone(),
            min: self.min,
            max: self.max,
        }
    }

    /// Rang d'une statistique désignée par son nom (ou identifiant) dans `stats` triées.
    pub fn stat_index(stats: &[Stat], input: &str) -> Option<usize> {
        let input = input.trim();
        let id = ObjectId::parse_str(input).ok();
        stats.iter().position(|s| Some(s._id) == id || s.name.eq_ignore_ascii_case(input))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_survive_the_button_id() {
        let f = Filters { usage: Some(ItemUsage::Wearable), min: Some(5), max: None, stat: Some(2), name: Some("épée".into()) };
        let parts = f.to_parts();
        let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
        assert_eq!(Filters::from_parts(&refs), f);
        assert_eq!(Filters::from_parts(&["", "", "", "", ""]), Filters::default());
        assert_eq!(Filters::from_parts(&["x", "-1", "abc"]), Filters::default());
    }

    #[test]
    fn names_lose_separators_and_are_truncated() {
        assert_eq!(clean_name(" a:b "), Some("ab".into()));
        assert_eq!(clean_name(":::"), None);
        assert_eq!(clean_name(&"x".repeat(80)).unwrap().chars().count(), MAX_NAME_IN_ID);
    }

    #[test]
    fn the_longest_button_id_fits_discord() {
        let f = Filters { usage: Some(ItemUsage::Consumable), min: Some(1_000_000_000), max: Some(1_000_000_000), stat: Some(999), name: Some("é".repeat(MAX_NAME_IN_ID)) };
        // `shop:refresh:<shop>:<5 champs>:<page>` (le plus long des deux carrousels).
        let id = format!("shop:refresh:{}:{}:{}", ObjectId::new().to_hex(), f.to_parts().join(":"), 999);
        assert!(id.chars().count() <= 100, "{} > 100", id.chars().count());
    }
}
