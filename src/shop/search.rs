//! Recherche d'objets (`docs/activity/SHOP_SPEC.md`), commune à l'admin (objets de l'univers à
//! mettre en rayon, `/item search`) et au joueur (rayon d'un shop, `/shop browse`).
//! Même logique côté activité : `web/activity/src/shop/search.ts`.

use mongodb::bson::oid::ObjectId;

use crate::activity::map::azgaar::normalize_name;
use crate::database::items::Item;
use crate::item::ItemUsage;

/// Filtres, tous facultatifs (aucun : tout correspond).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ItemQuery {
    /// Le nom contient ce texte (sans casse ni accents).
    pub name: Option<String>,
    /// L'objet a un effet sur cette statistique.
    pub stat_id: Option<ObjectId>,
    pub usage: Option<ItemUsage>,
    /// Bornes du prix (ou de la valeur), incluses.
    pub min: Option<u64>,
    pub max: Option<u64>,
}

impl ItemQuery {
    #[cfg(test)] // seulement utilisé par les tests
    pub fn is_empty(&self) -> bool {
        *self == ItemQuery::default()
    }

    /// `price` : valeur de l'objet (admin) ou prix d'achat dans le shop (joueur).
    pub fn matches(&self, item: &Item, price: u64) -> bool {
        if let Some(name) = self.name.as_deref().map(normalize_name).filter(|n| !n.is_empty()) {
            if !normalize_name(&item.item_name).contains(&name) {
                return false;
            }
        }
        if let Some(stat) = self.stat_id {
            if !item.effects.iter().any(|e| e.stat_id == stat) {
                return false;
            }
        }
        if let Some(usage) = &self.usage {
            if *usage != item.item_usage {
                return false;
            }
        }
        self.min.is_none_or(|m| price >= m) && self.max.is_none_or(|m| price <= m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::modifiers::{Modifier, ModifierLevel, ModifierType};
    use crate::database::stats::StatValue;

    fn item(name: &str, usage: ItemUsage, stat: Option<ObjectId>) -> Item {
        Item {
            _id: ObjectId::new(),
            universe_id: ObjectId::new(),
            item_name: name.into(),
            item_usage: usage,
            effects: stat
                .map(|s| vec![Modifier { stat_id: s, value: StatValue::I64(1), modifier_type: ModifierType::Flats, end_timestamp: None, source: ObjectId::new(), level: ModifierLevel::Player }])
                .unwrap_or_default(),
            description: None,
            secret_informations: None,
            image: None,
            wiki_post_id: None,
            inventory_id: None,
            inventory_size: 0,
            value: 0,
        }
    }

    #[test]
    fn an_empty_query_matches_everything() {
        assert!(ItemQuery::default().is_empty());
        assert!(ItemQuery::default().matches(&item("Pain", ItemUsage::Consumable, None), 3));
    }

    #[test]
    fn names_match_without_case_or_accents() {
        let q = ItemQuery { name: Some("EPEE".into()), ..Default::default() };
        assert!(q.matches(&item("Grande épée", ItemUsage::Wearable, None), 0));
        assert!(!q.matches(&item("Bouclier", ItemUsage::Wearable, None), 0));
        let blank = ItemQuery { name: Some("  ".into()), ..Default::default() };
        assert!(blank.matches(&item("Bouclier", ItemUsage::Wearable, None), 0));
    }

    #[test]
    fn effects_usage_and_price_filter() {
        let force = ObjectId::new();
        let potion = item("Potion", ItemUsage::Consumable, Some(force));
        assert!(ItemQuery { stat_id: Some(force), ..Default::default() }.matches(&potion, 5));
        assert!(!ItemQuery { stat_id: Some(ObjectId::new()), ..Default::default() }.matches(&potion, 5));
        assert!(ItemQuery { usage: Some(ItemUsage::Consumable), ..Default::default() }.matches(&potion, 5));
        assert!(!ItemQuery { usage: Some(ItemUsage::Usable), ..Default::default() }.matches(&potion, 5));
        let range = ItemQuery { min: Some(5), max: Some(10), ..Default::default() };
        assert!(range.matches(&potion, 5) && range.matches(&potion, 10));
        assert!(!range.matches(&potion, 4) && !range.matches(&potion, 11));
    }
}
