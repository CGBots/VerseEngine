//! Règles pures des adminshops (`docs/activity/SHOP_SPEC.md`) : prix effectifs, quantités,
//! noms, et alertes d'enrichissement. Aucune entrée-sortie : testées ici.

use std::collections::HashMap;

use mongodb::bson::oid::ObjectId;

use crate::database::admin_shops::{AdminShop, ShopEntry};
use crate::item::service::MAX_ITEM_VALUE;
use crate::utility::loot_table_parser::VALID_NAME_RE;

/// Longueur maximale d'un nom de shop.
pub const MAX_SHOP_NAME: usize = 50;
/// Exemplaires achetés ou revendus en une fois, au plus.
pub const MAX_QUANTITY: u64 = 1000;
/// Stock maximal réglable.
pub const MAX_STOCK: u64 = MAX_ITEM_VALUE;

/// Nom de shop acceptable : mêmes caractères qu'un nom d'objet, 50 au plus.
pub fn valid_shop_name(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty() && VALID_NAME_RE.is_match(name) && name.chars().count() <= MAX_SHOP_NAME
}

/// Prix payé par le joueur pour acheter un exemplaire.
pub fn buy_price(entry: &ShopEntry, value: u64) -> u64 {
    entry.buy_price.unwrap_or(value)
}

/// Prix payé au joueur pour un exemplaire racheté.
pub fn sell_price(entry: &ShopEntry, value: u64) -> u64 {
    entry.sell_price.unwrap_or(value)
}

/// Quantité acceptable (1 à [`MAX_QUANTITY`]).
pub fn check_quantity(n: u64) -> Result<u64, &'static str> {
    if (1..=MAX_QUANTITY).contains(&n) { Ok(n) } else { Err("shop__invalid_quantity") }
}

/// Montant total de `n` exemplaires, sans dépassement.
pub fn total(price: u64, n: u64) -> Result<u64, &'static str> {
    price.checked_mul(n).ok_or("shop__too_expensive")
}

/// Bornes d'un objet mis en rayon (prix, stock).
pub fn check_entry(entry: &ShopEntry) -> Result<(), &'static str> {
    let price_ok = |p: Option<u64>| p.is_none_or(|p| p <= MAX_ITEM_VALUE);
    if !price_ok(entry.buy_price) || !price_ok(entry.sell_price) || entry.stock.is_some_and(|s| s > MAX_STOCK) {
        return Err("shop__invalid_price");
    }
    Ok(())
}

/// Où le joueur revendrait plus cher qu'il n'achète.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arbitrage {
    pub item_id: ObjectId,
    /// Shop où l'objet s'achète trop peu cher.
    pub buy_shop: ObjectId,
    pub buy_price: u64,
    /// Shop qui le rachète plus cher ; `None` : la valeur par défaut de l'objet.
    pub sell_shop: Option<ObjectId>,
    pub sell_price: u64,
}

/// Alertes d'enrichissement de l'univers : pour chaque objet et chaque shop qui le vend, si son
/// prix d'achat est **inférieur** à la valeur de l'objet ou au prix de rachat d'un shop (le même
/// ou un autre), une alerte avec le rachat le plus élevé. Les objets sans valeur connue
/// (supprimés) sont ignorés.
pub fn arbitrage(shops: &[AdminShop], values: &HashMap<ObjectId, u64>) -> Vec<Arbitrage> {
    // Rachat le plus élevé de chaque objet, et le shop qui le propose (le premier à égalité).
    let mut best_sell: HashMap<ObjectId, (u64, Option<ObjectId>)> = HashMap::new();
    for shop in shops {
        for e in &shop.entries {
            let Some(&value) = values.get(&e.item_id) else { continue };
            let best = best_sell.entry(e.item_id).or_insert((value, None));
            let s = sell_price(e, value);
            if s > best.0 {
                *best = (s, Some(shop.id));
            }
        }
    }
    let mut out = Vec::new();
    for shop in shops {
        for e in &shop.entries {
            let Some(&value) = values.get(&e.item_id) else { continue };
            let (s, sell_shop) = best_sell[&e.item_id];
            let b = buy_price(e, value);
            if b < s {
                out.push(Arbitrage { item_id: e.item_id, buy_shop: shop.id, buy_price: b, sell_shop, sell_price: s });
            }
        }
    }
    out
}

/// Alertes qui concernent un objet d'un shop (comme acheteur ou revendeur) : celles à afficher
/// quand l'admin vient de régler ce prix.
pub fn arbitrage_for(all: &[Arbitrage], shop_id: ObjectId, item_id: ObjectId) -> Vec<Arbitrage> {
    all.iter().filter(|a| a.item_id == item_id && (a.buy_shop == shop_id || a.sell_shop == Some(shop_id))).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(item: ObjectId, buy: Option<u64>, sell: Option<u64>) -> ShopEntry {
        ShopEntry { item_id: item, buy_price: buy, sell_price: sell, stock: None }
    }

    fn shop(entries: Vec<ShopEntry>) -> AdminShop {
        AdminShop { id: ObjectId::new(), universe_id: ObjectId::new(), category_id: 1, name: "S".into(), name_key: "s".into(), created_by: 1, created_at: 0, entries }
    }

    #[test]
    fn prices_follow_the_value_unless_overridden() {
        let e = entry(ObjectId::new(), None, Some(4));
        assert_eq!((buy_price(&e, 10), sell_price(&e, 10)), (10, 4));
        let e = entry(ObjectId::new(), Some(12), None);
        assert_eq!((buy_price(&e, 10), sell_price(&e, 10)), (12, 10));
    }

    #[test]
    fn quantities_and_totals_are_bounded() {
        assert!(check_quantity(0).is_err());
        assert_eq!(check_quantity(MAX_QUANTITY), Ok(MAX_QUANTITY));
        assert!(check_quantity(MAX_QUANTITY + 1).is_err());
        assert_eq!(total(7, 3), Ok(21));
        assert_eq!(total(u64::MAX, 2), Err("shop__too_expensive"));
        assert!(check_entry(&entry(ObjectId::new(), Some(MAX_ITEM_VALUE + 1), None)).is_err());
        assert!(check_entry(&ShopEntry { stock: Some(MAX_STOCK + 1), ..entry(ObjectId::new(), None, None) }).is_err());
    }

    #[test]
    fn shop_names_use_item_name_rules() {
        assert!(valid_shop_name("Forge naine"));
        assert!(!valid_shop_name("  "));
        assert!(!valid_shop_name("a:b"));
        assert!(!valid_shop_name(&"x".repeat(MAX_SHOP_NAME + 1)));
    }

    #[test]
    fn default_prices_never_alert() {
        let item = ObjectId::new();
        let shops = vec![shop(vec![entry(item, None, None)]), shop(vec![entry(item, None, None)])];
        assert!(arbitrage(&shops, &HashMap::from([(item, 10)])).is_empty());
    }

    #[test]
    fn buying_below_the_value_alerts() {
        let item = ObjectId::new();
        let s = shop(vec![entry(item, Some(8), None)]);
        let a = arbitrage(std::slice::from_ref(&s), &HashMap::from([(item, 10)]));
        assert_eq!(a, vec![Arbitrage { item_id: item, buy_shop: s.id, buy_price: 8, sell_shop: None, sell_price: 10 }]);
    }

    #[test]
    fn buying_below_another_shops_buyback_alerts() {
        let item = ObjectId::new();
        let cheap = shop(vec![entry(item, Some(12), Some(5))]);
        let generous = shop(vec![entry(item, Some(20), Some(15))]);
        let a = arbitrage(&[cheap.clone(), generous.clone()], &HashMap::from([(item, 10)]));
        assert_eq!(a.len(), 1);
        assert_eq!((a[0].buy_shop, a[0].sell_shop, a[0].buy_price, a[0].sell_price), (cheap.id, Some(generous.id), 12, 15));
        assert_eq!(arbitrage_for(&a, generous.id, item).len(), 1, "the generous buyback is shown to its shop too");
        assert!(arbitrage_for(&a, generous.id, ObjectId::new()).is_empty());
    }

    #[test]
    fn a_buyback_above_the_own_price_alerts() {
        let item = ObjectId::new();
        let s = shop(vec![entry(item, Some(10), Some(11))]);
        let a = arbitrage(std::slice::from_ref(&s), &HashMap::from([(item, 10)]));
        assert_eq!(a[0].sell_shop, Some(s.id));
    }

    #[test]
    fn deleted_items_are_ignored() {
        let s = shop(vec![entry(ObjectId::new(), Some(0), Some(100))]);
        assert!(arbitrage(&[s], &HashMap::new()).is_empty());
    }
}
