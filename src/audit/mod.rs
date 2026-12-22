//! # Journal des opérations (admins)
//!
//! Voir `docs/activity/AUDIT_SPEC.md`. Les services partagés (voyage, échange, vol, craft,
//! farm, objets, réglages…) décrivent ce qui **vient d'avoir lieu** avec [`Audit`], puis
//! appellent [`Audit::record`] : l'écriture part en tâche de fond et un échec n'est que
//! journalisé (`tracing::warn!`). L'opération de jeu ne dépend donc jamais du journal.
//!
//! Les noms manquants (personnage de l'acteur, lieu, route, cible, objets) sont lus juste avant
//! l'écriture, dans la tâche de fond : ils sont figés à ce moment-là. Rien de secret n'y entre :
//! ni jeton, ni contenu de message privé.
//!
//! - [`format`] : mise en forme pure (ligne, résumé, CSV, durée, identifiants des boutons) ;
//! - [`command`] : la commande `/journal` et ses boutons.

pub mod command;
pub mod format;
pub mod names;

use mongodb::bson::oid::ObjectId;
use mongodb::bson::{Bson, DateTime, Document};

pub use crate::database::audit_log::{AuditEntry, AuditItem, AuditPlace, AuditTarget};
use crate::database::audit_log;

/// Sens d'un objet pour l'acteur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    /// Reçu (butin, produit, objet reçu dans un échange).
    In,
    /// Donné, consommé, posé.
    Out,
}

impl Dir {
    fn as_str(self) -> &'static str {
        match self {
            Dir::In => "in",
            Dir::Out => "out",
        }
    }
}

/// Une opération à noter. Construite par l'appelant, complétée (noms) puis écrite en tâche de
/// fond par [`Audit::record`].
#[derive(Debug, Clone)]
pub struct Audit {
    entry: AuditEntry,
    /// Acteur connu par son personnage seulement (objets posés, transferts de contenant).
    by_character: Option<ObjectId>,
    /// Lieu à déduire de la position (groupe) de ce joueur.
    position_of: Option<u64>,
}

impl Audit {
    pub fn new(universe_id: ObjectId, kind: &str) -> Self {
        Audit {
            entry: AuditEntry {
                id: ObjectId::new(),
                universe_id,
                at: DateTime::now(),
                kind: kind.to_string(),
                actor: None,
                actor_name: None,
                place: None,
                target: None,
                items: vec![],
                details: Document::new(),
            },
            by_character: None,
            position_of: None,
        }
    }

    /// L'entrée telle qu'elle sera écrite (noms pas encore complétés).
    #[cfg(test)]
    pub fn entry(&self) -> &AuditEntry {
        &self.entry
    }

    /// Acteur ; le nom de son personnage est lu à l'écriture.
    pub fn by(mut self, user_id: u64) -> Self {
        self.entry.actor = Some(user_id.to_string());
        self
    }

    pub fn by_named(mut self, user_id: u64, name: impl Into<String>) -> Self {
        self.entry.actor = Some(user_id.to_string());
        self.entry.actor_name = Some(name.into());
        self
    }

    /// Acteur connu par son personnage (le joueur est relu à l'écriture).
    pub fn by_character(mut self, character_id: ObjectId) -> Self {
        self.by_character = Some(character_id);
        self
    }

    /// Lieu (catégorie) ; son nom est lu à l'écriture.
    pub fn at_place(self, category_id: u64) -> Self {
        self.at_place_named(category_id, "")
    }

    pub fn at_place_named(mut self, category_id: u64, name: impl Into<String>) -> Self {
        self.entry.place = Some(AuditPlace { id: Some(category_id.to_string()), road_id: None, name: name.into() });
        self
    }

    /// Route (salon) ; son nom est lu à l'écriture.
    pub fn on_road(mut self, road_id: u64) -> Self {
        self.entry.place = Some(AuditPlace { id: None, road_id: Some(road_id.to_string()), name: String::new() });
        self
    }

    /// Lieu ou route où se trouve le groupe de `user_id` au moment de l'écriture.
    pub fn at_position_of(mut self, user_id: u64) -> Self {
        self.position_of = Some(user_id);
        self
    }

    /// Cible ; un nom vide est complété à l'écriture pour `player`, `place`, `road`,
    /// `container` et `item`.
    pub fn target(mut self, kind: &str, id: impl ToString, name: impl Into<String>) -> Self {
        self.entry.target = Some(AuditTarget { kind: kind.to_string(), id: id.to_string(), name: name.into() });
        self
    }

    pub fn target_player(self, user_id: u64) -> Self {
        self.target("player", user_id, "")
    }

    /// Objet ; son nom est lu à l'écriture.
    pub fn item(self, item_id: ObjectId, amount: u64, dir: Option<Dir>) -> Self {
        self.named_item(Some(item_id), "", amount, dir)
    }

    pub fn named_item(mut self, item_id: Option<ObjectId>, name: impl Into<String>, amount: u64, dir: Option<Dir>) -> Self {
        self.entry.items.push(AuditItem { item_id, name: name.into(), amount: amount.min(i64::MAX as u64) as i64, dir: dir.map(|d| d.as_str().to_string()) });
        self
    }

    pub fn items(self, lines: impl IntoIterator<Item = (ObjectId, u64)>, dir: Option<Dir>) -> Self {
        lines.into_iter().fold(self, |a, (id, n)| a.item(id, n, dir))
    }

    pub fn detail(mut self, key: &str, value: impl Into<Bson>) -> Self {
        self.entry.details.insert(key, value.into());
        self
    }

    /// Nombre (les `u64` n'entrent pas tels quels en BSON).
    pub fn detail_n(self, key: &str, value: u64) -> Self {
        self.detail(key, value.min(i64::MAX as u64) as i64)
    }

    /// Identifiant Discord, en chaîne comme en base.
    pub fn detail_id(self, key: &str, value: u64) -> Self {
        self.detail(key, value.to_string())
    }

    /// Avant → après, seulement si la valeur a changé.
    pub fn change<T: PartialEq + Into<Bson>>(self, key: &str, before: T, after: T) -> Self {
        if before == after {
            return self;
        }
        self.detail(key, mongodb::bson::doc! {"before": before.into(), "after": after.into()})
    }

    /// Vrai si au moins un détail a été noté (ex. réglages réellement changés).
    pub fn has_details(&self) -> bool {
        !self.entry.details.is_empty()
    }

    /// Écrit l'entrée en tâche de fond. Ne bloque ni n'échoue jamais pour l'appelant.
    pub fn record(self) {
        tokio::spawn(async move {
            let kind = self.entry.kind.clone();
            if let Err(e) = self.write().await {
                tracing::warn!(kind, error = %e, "audit : entrée non écrite");
            }
        });
    }

    /// Complète les noms puis écrit l'entrée (appelé par [`Audit::record`] ; les tests l'attendent).
    pub async fn write(self) -> mongodb::error::Result<AuditEntry> {
        let entry = self.resolve().await;
        audit_log::insert(&entry).await?;
        Ok(entry)
    }

    /// Noms lus en base ; une lecture qui échoue laisse le champ tel quel (identifiant seul).
    async fn resolve(self) -> AuditEntry {
        use crate::database::characters::{get_character_by_id, get_character_by_user_id};
        let Audit { mut entry, by_character, position_of } = self;
        let universe_id = entry.universe_id;

        if let Some(character_id) = by_character.filter(|_| entry.actor.is_none()) {
            if let Ok(Some(c)) = get_character_by_id(character_id).await {
                entry.actor = Some(c.user_id.to_string());
                entry.actor_name = Some(c.name);
            }
        }
        if entry.actor_name.is_none() {
            if let Some(user_id) = entry.actor.as_deref().and_then(|a| a.parse::<u64>().ok()) {
                entry.actor_name = get_character_by_user_id(universe_id, user_id).await.ok().flatten().map(|c| c.name);
            }
        }
        if let Some(user_id) = position_of.filter(|_| entry.place.is_none()) {
            if let Ok(Some(g)) = crate::database::travel::get_group_of_user(universe_id, user_id).await {
                let id = g.actual_space_id.to_string();
                entry.place = Some(match g.actual_space_type {
                    crate::database::travel::SpaceType::Place => AuditPlace { id: Some(id), road_id: None, name: String::new() },
                    crate::database::travel::SpaceType::Road => AuditPlace { id: None, road_id: Some(id), name: String::new() },
                });
            }
        }
        if let Some(place) = entry.place.as_mut().filter(|p| p.name.is_empty()) {
            if let Some(id) = place.id.as_deref().and_then(|i| i.parse().ok()) {
                place.name = place_name(universe_id, id).await.unwrap_or_default();
            } else if let Some(id) = place.road_id.as_deref().and_then(|i| i.parse().ok()) {
                place.name = road_name(universe_id, id).await.unwrap_or_default();
            }
        }
        if let Some(target) = entry.target.as_mut().filter(|t| t.name.is_empty()) {
            target.name = target_name(universe_id, &target.kind, &target.id).await.unwrap_or_default();
        }
        for item in entry.items.iter_mut().filter(|i| i.name.is_empty()) {
            if let Some(id) = item.item_id {
                item.name = crate::database::items::get_item_by_id(universe_id, id).await.ok().flatten().map(|i| i.item_name).unwrap_or_else(|| id.to_hex());
            }
        }
        entry
    }
}

async fn place_name(universe_id: ObjectId, category_id: u64) -> Option<String> {
    crate::database::places::get_place_by_category_id(universe_id, category_id).await.ok().flatten().map(|p| p.name)
}

async fn road_name(universe_id: ObjectId, channel_id: u64) -> Option<String> {
    crate::database::road::get_road_by_channel_id(universe_id, channel_id).await.ok().flatten().map(|r| r.road_name)
}

async fn target_name(universe_id: ObjectId, kind: &str, id: &str) -> Option<String> {
    match kind {
        "player" => {
            let user_id = id.parse().ok()?;
            crate::database::characters::get_character_by_user_id(universe_id, user_id).await.ok().flatten().map(|c| c.name)
        }
        "place" => place_name(universe_id, id.parse().ok()?).await,
        "road" => road_name(universe_id, id.parse().ok()?).await,
        "container" => crate::database::tool::Tool::get_by_id(universe_id, ObjectId::parse_str(id).ok()?).await.ok().flatten().map(|t| t.name),
        "item" => crate::database::items::get_item_by_id(universe_id, ObjectId::parse_str(id).ok()?).await.ok().flatten().map(|i| i.item_name),
        _ => None,
    }
}

/// Lance la création des index au démarrage (`main`), sans le retarder.
pub async fn ensure_indexes() {
    audit_log::ensure_indexes().await;
}

/// Tests d'intégration : attend (2 s au plus) que l'écriture en tâche de fond de `kind` soit
/// faite dans l'univers, puis renvoie les entrées trouvées (la plus récente d'abord).
#[cfg(test)]
pub async fn wait_for(universe_id: ObjectId, kind: &str) -> Vec<AuditEntry> {
    let query = audit_log::AuditQuery { universe_id, kind_prefix: Some(kind.to_string()), ..Default::default() };
    for _ in 0..40 {
        let found = audit_log::find(&query, 0, 100).await.unwrap_or_default();
        if !found.is_empty() {
            return found;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    vec![]
}

#[cfg(test)]
mod tests {
    use super::*;
    use mongodb::bson::doc;

    #[test]
    fn an_entry_is_built_step_by_step() {
        let u = ObjectId::new();
        let bread = ObjectId::new();
        let a = Audit::new(u, "trade.done")
            .by_named(12, "Alice")
            .at_place_named(5, "Port")
            .target_player(13)
            .item(bread, 3, Some(Dir::In))
            .named_item(None, "épée", 1, Some(Dir::Out))
            .detail_n("version", 2)
            .detail_id("partner", 13);
        let e = a.entry();
        assert_eq!((e.kind.as_str(), e.actor.as_deref(), e.actor_name.as_deref()), ("trade.done", Some("12"), Some("Alice")));
        assert_eq!(e.place, Some(AuditPlace { id: Some("5".into()), road_id: None, name: "Port".into() }));
        assert_eq!(e.target.as_ref().map(|t| (t.kind.as_str(), t.id.as_str(), t.name.as_str())), Some(("player", "13", "")));
        assert_eq!(e.items[0], AuditItem { item_id: Some(bread), name: String::new(), amount: 3, dir: Some("in".into()) });
        assert_eq!(e.items[1].dir.as_deref(), Some("out"));
        assert_eq!(e.details, doc! {"version": 2_i64, "partner": "13"});
        assert_eq!(e.universe_id, u);
    }

    #[test]
    fn only_real_changes_are_noted() {
        let a = Audit::new(ObjectId::new(), "settings.universe").change("fog_enabled", false, false).change("time_modifier", 100_i64, 100_i64);
        assert!(!a.has_details());
        let a = a.change("time_modifier", 100_i64, 250_i64);
        assert_eq!(a.entry().details, doc! {"time_modifier": {"before": 100_i64, "after": 250_i64}});
        let road = Audit::new(ObjectId::new(), "travel.stop").on_road(9);
        assert_eq!(road.entry().place.as_ref().and_then(|p| p.road_id.as_deref()), Some("9"));
        let huge = Audit::new(ObjectId::new(), "x").detail_n("n", u64::MAX).item(ObjectId::new(), u64::MAX, None);
        assert_eq!(huge.entry().details.get_i64("n").unwrap(), i64::MAX);
        assert_eq!(huge.entry().items[0].amount, i64::MAX);
    }
}
