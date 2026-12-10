//! Condition de franchissement d'une route infranchissable (`Road::crossing`) : une formule
//! (`docs/activity/ITEM_ACTION_SPEC.md`) sur les stats du joueur, `joueur.subspatial >= 1` ou
//! `joueur.flux_énergie ou joueur.vol > 0`. Rien n'est imposé : l'admin crée ses stats (valeur du
//! personnage, effet temporaire donné par un objet…) et écrit la condition sur la route.

use crate::database::characters::get_character_by_user_id;
use crate::database::stats::Stat;
use crate::discord::poise_structs::Error;
use crate::utility::formula::{stat_key, Formula, FormulaError, Who};

/// Condition saisie par l'admin, vérifiée : formule valide qui ne cite que des stats du joueur
/// et des objets (`objet("…")`) existants. Vide : aucune condition (`None`).
pub fn check(text: &str, stat_names: &[String], item_names: &[String]) -> Result<Option<String>, FormulaError> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let f = Formula::parse(text)?;
    for (who, name) in f.refs() {
        if who != Who::Caster {
            return Err(FormulaError::new("road_crossing__player_only", format!("{}.{name}", who.word())));
        }
        if !stat_names.iter().any(|s| stat_key(s) == name) {
            return Err(FormulaError::new("formula__unknown_stat", name));
        }
    }
    if let Some(item) = crate::utility::formula_context::unknown_items(&f.items(), item_names) {
        return Err(FormulaError::new("formula__unknown_item", item.clone()));
    }
    Ok(Some(f.text().to_string()))
}

/// Membres de `members` qui ne remplissent pas `condition` au lieu `place_id` : tous s'il n'y en
/// a pas (ou si elle ne se calcule plus, une stat citée ayant été supprimée ou renommée).
pub async fn unable_to_cross(universe_id: mongodb::bson::oid::ObjectId, place_id: u64, members: &[u64], condition: Option<&str>) -> Result<Vec<u64>, Error> {
    let Some(formula) = condition.and_then(|c| Formula::parse(c).ok()) else { return Ok(members.to_vec()) };
    let universe = crate::database::universe::get_universe_by_id(universe_id).await?.ok_or("travel__server_not_found")?;
    let now = chrono::Utc::now().timestamp().max(0) as u64;
    // Le groupe qui part (tous les membres en font partie) : taille, présents, lieu de départ.
    let group = match members.first() {
        Some(&m) => crate::database::travel::get_group_of_user(universe_id, m).await?,
        None => None,
    };
    let cited = formula.items();
    let stats: Vec<Stat> = futures::TryStreamExt::try_collect(universe.get_stats().await?).await?;
    let refs = formula.refs();
    let mut out = Vec::new();
    for &m in members {
        let Some(ch) = get_character_by_user_id(universe_id, m).await? else {
            out.push(m);
            continue;
        };
        let vars = crate::item::action_service::values(&stats, &refs, place_id, [(&ch, Who::Caster), (&ch, Who::Target)]).await?;
        let var = |w: Who, n: &str| vars.get(&(w, n.to_string())).cloned();
        let ctx = crate::utility::formula_context::context_for(&universe, group.as_ref(), ch._id, &cited, now).await?;
        let mut roll = |n: u32| rand::RngExt::random_range(&mut rand::rng(), 1..=n.max(1));
        if !formula.eval_at(&var, &ctx, &mut roll, &mut Vec::new()).is_ok_and(|v| v.truthy()) {
            out.push(m);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {

    #[test]
    fn conditions_cite_existing_player_stats() {
        let stats = vec!["Subspatial".to_string(), "Flux énergie".to_string(), "speed".to_string()];
        let items = vec!["Barque".to_string()];
        let check = |t: &str, s: &[String]| super::check(t, s, &items);
        assert_eq!(check("  ", &stats), Ok(None));
        assert_eq!(check("objet(\"barque\") >= 1 et groupe <= 4 et heure < 20", &stats).map(|c| c.is_some()), Ok(true));
        assert_eq!(check("objet(\"Rame\")", &stats).unwrap_err().key, "formula__unknown_item");
        assert_eq!(check("joueur.subspatial >= 1", &stats), Ok(Some("joueur.subspatial >= 1".into())));
        assert_eq!(check("soi.flux_énergie ou joueur.speed > 10", &stats).map(|c| c.is_some()), Ok(true));
        assert_eq!(check("joueur.vol", &stats).unwrap_err().key, "formula__unknown_stat");
        assert_eq!(check("cible.subspatial", &stats).unwrap_err().key, "road_crossing__player_only");
        assert_eq!(check("joueur.subspatial >=", &stats).unwrap_err().key, "formula__incomplete");
    }
}
