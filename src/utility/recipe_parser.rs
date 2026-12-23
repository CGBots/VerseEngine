use mongodb::bson::oid::ObjectId;
use crate::database::items::get_item_by_name;

pub struct RecipeParser;

#[derive(Debug, Clone)]
pub struct ParsedRecipe {
    pub ingredients: Vec<(u64, ObjectId)>,
    pub result: Vec<(u64, ObjectId)>,
    pub tools_needed: Vec<ObjectId>,
}

impl RecipeParser {
    /// Analyse le texte brut de la recette pour extraire les ingrédients, résultats et outils.
    ///
    /// # Syntaxe
    /// - `> [nom de l'item] [quantité]` : Item obtenu (résultat).
    /// - `< [nom de l'item] [quantité]` : Item utilisé (ingrédient).
    /// - `- [nom de l'item]` : Outil nécessaire (non consommé).
    pub async fn parse(text: &str, universe_id: ObjectId) -> Result<ParsedRecipe, String> {
        let mut ingredients = Vec::new();
        let mut result_items = Vec::new();
        let mut tools_needed = Vec::new();

        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }

            if line.starts_with('>') {
                let (name, qty) = Self::parse_line(&line[1..])?;
                let item = get_item_by_name(universe_id, &name).await
                    .map_err(|e| format!("Erreur DB: {}", e))?
                    .ok_or_else(|| format!("recipe__item_not_found:{}", name))?;
                result_items.push((qty, item._id));
            } else if line.starts_with('<') {
                let (name, qty) = Self::parse_line(&line[1..])?;
                let item = get_item_by_name(universe_id, &name).await
                    .map_err(|e| format!("Erreur DB: {}", e))?
                    .ok_or_else(|| format!("recipe__item_not_found:{}", name))?;
                ingredients.push((qty, item._id));
            } else if line.starts_with('-') {
                let name = line[1..].trim();
                let item = get_item_by_name(universe_id, name).await
                    .map_err(|e| format!("Erreur DB: {}", e))?
                    .ok_or_else(|| format!("recipe__item_not_found:{}", name))?;
                tools_needed.push(item._id);
            }
        }

        // Même borne que l'activité, quelle que soit la voie (audit n°6, E6).
        let bounds = 1..=crate::recipe::service::MAX_LINE_QUANTITY;
        if ingredients.iter().chain(&result_items).any(|(qty, _)| !bounds.contains(qty)) {
            return Err("recipe__invalid_quantity".to_string());
        }

        if ingredients.is_empty() && result_items.is_empty() {
             return Err("recipe__empty_recipe".to_string());
        }

        Ok(ParsedRecipe {
            ingredients,
            result: result_items,
            tools_needed,
        })
    }

    fn parse_line(content: &str) -> Result<(String, u64), String> {
        let parts: Vec<&str> = content.split_whitespace().collect();
        if parts.is_empty() {
            return Err("recipe__invalid_line".to_string());
        }

        // On suppose que le dernier élément peut être la quantité s'il est numérique
        if parts.len() > 1 {
            if let Ok(qty) = parts.last().unwrap().parse::<u64>() {
                let name = parts[..parts.len()-1].join(" ");
                return Ok((name, qty));
            }
        }

        Ok((parts.join(" "), 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::eco_test_support as eco;

    /// Audit n°6, E6 : mêmes bornes que l'activité pour une recette écrite dans Discord.
    #[test]
    #[ignore = "needs MongoDB"]
    fn quantities_are_bounded() {
        crate::test_support::block_on(async {
            let (u, _) = eco::universe().await;
            eco::item(u, "Bois").await;
            eco::item(u, "Planche").await;
            let parse = async |from: u64, to: u64| RecipeParser::parse(&format!("< Bois {from}\n> Planche {to}"), u).await.map(|_| ());
            assert_eq!(parse(2, 1).await, Ok(()));
            assert_eq!(parse(10_000, 10_000).await, Ok(()));
            for (from, to) in [(10_001, 1), (1, 1 << 62), (0, 1)] {
                assert_eq!(parse(from, to).await, Err("recipe__invalid_quantity".to_string()), "{from} {to}");
            }
        });
    }
}
