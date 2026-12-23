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

/// Statistique citée par la condition `text` dont le nom est porté par deux statistiques.
pub fn ambiguous_stat(text: &str, stat_names: &[String]) -> Option<String> {
    Formula::parse(text).ok()?.refs().into_iter().map(|(_, name)| name).find(|name| stat_names.iter().filter(|s| stat_key(s) == *name).count() > 1)
}

/// Membres de `members` qui ne remplissent pas `condition` au lieu `place_id` : tous s'il n'y en
/// a pas (ou si elle ne se calcule plus : stat citée supprimée, renommée ou en double). Une route au
/// passage illisible reste fermée sans gêner les autres (audit n°9, G1).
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
        let vars = match crate::item::action_service::values(&stats, &refs, place_id, [(&ch, Who::Caster), (&ch, Who::Target)]).await {
            Err(e) if e.to_string() == crate::item::action_service::AMBIGUOUS_STAT => return Ok(members.to_vec()),
            vars => vars?,
        };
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

#[cfg(test)]
mod audit9_tests {
    use crate::item::eco_test_support as eco;
    use crate::test_support::{block_on, random_id};
    use crate::travel::service::{destinations, tests_support_road};
    use mongodb::bson::{doc, oid::ObjectId, Document};

    #[test]
    fn a_doubled_stat_is_told_to_the_admin() {
        let names = ["Force vive".to_string(), "force_vive".to_string(), "Ruse".to_string()];
        assert_eq!(super::ambiguous_stat("joueur.ruse > 1 et joueur.force_vive > 1", &names).as_deref(), Some("force_vive"));
        assert_eq!(super::ambiguous_stat("joueur.ruse > 1", &names), None);
    }

    /// Audit n°9, G1 : une condition sur une statistique en double ferme sa route, pas les autres.
    #[test]
    #[ignore = "needs MongoDB"]
    fn a_doubled_stat_closes_only_its_road() {
        block_on(async {
            let (u, guild) = eco::universe().await;
            let user = random_id();
            let (here, port, peak) = (random_id(), random_id(), random_id());
            for (id, name) in [(here, "Ici"), (port, "Port"), (peak, "Pic")] {
                crate::database::places::Place { _id: ObjectId::new(), universe_id: u, server_id: guild, category_id: id, role: 1, name: name.into(), modifiers: vec![], central_channel_id: None, wiki: Default::default() }.insert().await.unwrap();
            }
            eco::player(u, user, here).await;
            tests_support_road(u, random_id(), here, port, false).insert().await.unwrap();
            let mut hard = tests_support_road(u, random_id(), here, peak, false);
            (hard.impassable, hard.crossing) = (true, Some("joueur.force_vive >= 1".into()));
            hard.insert().await.unwrap();
            let stats = eco::db().await.collection::<Document>(crate::database::db_namespace::STATS_COLLECTION_NAME);
            let stat = |name: &str| doc! {"_id": ObjectId::new(), "universe_id": u, "name": name, "base_value": {"I64": 1_i64}, "formula": null, "min": null, "max": null, "modifiers": [], "hidden": false};
            let names = async || {
                let mut n: Vec<String> = destinations(guild, user).await.unwrap().into_iter().map(|d| d.place.name).collect();
                n.sort();
                n
            };
            stats.insert_one(stat("Force vive")).await.unwrap();
            assert_eq!(names().await, ["Pic", "Port"]);
            stats.insert_one(stat("force_vive")).await.unwrap();
            assert_eq!(names().await, ["Port"]);
            // Audit n°9, G3 : l'activité et la commande trouvent un lieu par son nom exact seulement.
            let named = async |t: &str| crate::travel::start::named_destination(guild, t).await.map_err(|e| e.to_string());
            assert_eq!(named(" pic ").await, Ok(peak));
            assert_eq!(named(&format!("<#{port}>")).await, Ok(port));
            assert_eq!(named("pi").await, Err("travel__place_not_found".to_string()));
            crate::erasure::erase_universe(u).await.unwrap();
        });
    }
}
