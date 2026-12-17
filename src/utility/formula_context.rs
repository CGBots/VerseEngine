//! Variables natives des formules ([`Context`]) pour un joueur : heure de l'univers, taille de
//! son groupe, personnages au même endroit, lieu, voyage en cours et objets cités par
//! `objet("…")`. Partagé par les actions d'objets et les conditions de passage des routes.

use std::collections::HashMap;

use mongodb::bson::oid::ObjectId;

use crate::database::inventory::{HolderType, Inventory};
use crate::database::travel::{SpaceType, TravelGroup};
use crate::database::universe::Universe;
use crate::discord::poise_structs::Error;
use crate::utility::formula::{item_key, Context};

/// Contexte du joueur `character_id`, membre de `group` (aucun : seul, nulle part). Les objets
/// ne sont comptés que pour les noms de `items` (ceux que citent les formules).
pub async fn context_for(universe: &Universe, group: Option<&TravelGroup>, character_id: ObjectId, items: &[String], now: u64) -> Result<Context, Error> {
    let universe_id = universe.universe_id;
    let (group_size, present, place, on_road) = match group {
        Some(g) => (g.members.len().max(1) as u32, present_count(universe_id, g).await?, place_name(universe_id, g).await?, g.actual_space_type == SpaceType::Road),
        None => (1, 1, String::new(), false),
    };
    Ok(Context {
        time: crate::universe::time::world_time(universe, now),
        group: Some(group_size),
        present: Some(present),
        place: Some(place),
        on_road: Some(on_road),
        weather: Some(crate::weather::current(universe, now).map(|w| w.id().to_string()).unwrap_or_default()),
        items: Some(item_counts(universe_id, character_id, items).await?),
    })
}

/// Personnages au même endroit que `group` (même lieu, ou même route), ce groupe compris.
pub async fn present_count(universe_id: ObjectId, group: &TravelGroup) -> Result<u32, Error> {
    let groups = match group.actual_space_type {
        SpaceType::Place => crate::database::travel::get_groups_at_place(universe_id, group.actual_space_id).await?,
        SpaceType::Road => crate::database::travel::get_groups_on_road(universe_id, group.actual_space_id).await?,
    };
    let others: usize = groups.iter().filter(|g| g._id != group._id && crate::activity::group_invites::same_spot(group, g)).map(|g| g.members.len()).sum();
    Ok((others + group.members.len().max(1)) as u32)
}

/// Nom du lieu où est `group` ; vide sur une route (ou lieu introuvable).
async fn place_name(universe_id: ObjectId, group: &TravelGroup) -> Result<String, Error> {
    if group.actual_space_type != SpaceType::Place {
        return Ok(String::new());
    }
    Ok(crate::database::places::get_place_by_category_id(universe_id, group.actual_space_id).await?.map(|p| p.name).unwrap_or_default())
}

/// Exemplaires possédés par le personnage, pour chaque nom de `names` (clé [`item_key`]).
pub async fn item_counts(universe_id: ObjectId, character_id: ObjectId, names: &[String]) -> Result<HashMap<String, u64>, Error> {
    let mut out = HashMap::new();
    if names.is_empty() {
        return Ok(out);
    }
    let wanted: Vec<String> = names.iter().map(|n| item_key(n)).collect();
    let ids: HashMap<ObjectId, String> = crate::database::items::get_items_by_universe(universe_id)
        .await?
        .into_iter()
        .map(|i| (i._id, item_key(&i.item_name)))
        .filter(|(_, k)| wanted.contains(k))
        .collect();
    for line in Inventory::get_by_holder(universe_id, character_id, HolderType::Character).await? {
        if let Some(key) = ids.get(&line.item_id) {
            *out.entry(key.clone()).or_insert(0) += line.quantity;
        }
    }
    Ok(out)
}

/// Noms d'objets inconnus de l'univers parmi ceux cités (comparés par [`item_key`]).
pub fn unknown_items<'a>(cited: &'a [String], known: &[String]) -> Option<&'a String> {
    cited.iter().find(|c| !known.iter().any(|k| item_key(k) == item_key(c)))
}

#[cfg(test)]
mod tests {
    #[test]
    fn unknown_items_ignore_case_and_spaces() {
        let known = vec!["Barque".to_string(), "Clé d'or".to_string()];
        assert_eq!(super::unknown_items(&["barque ".into(), "CLÉ D'OR".into()], &known), None);
        assert_eq!(super::unknown_items(&["Barque".into(), "Rame".into()], &known), Some(&"Rame".to_string()));
    }
}
