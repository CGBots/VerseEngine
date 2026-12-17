//! Noms lisibles pour le journal, résolus **à la lecture** : les entrées gardent les identifiants
//! (Discord, lieux, routes) dans leurs détails ; on les remplace par des noms avant affichage.
//! Joueur : nom du personnage dans l'univers, sinon nom Discord, sinon « ? » + fin d'identifiant.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use mongodb::bson::{Bson, Document};
use mongodb::bson::oid::ObjectId;
use serenity::all::{Http, UserId};

use crate::database::audit_log::AuditEntry;

/// Détails dont la valeur est un (ou des) joueur(s).
pub const PLAYER_KEYS: &[&str] = &["members", "partner", "thief", "teleported", "other", "by", "admin", "victim"];
/// Détails dont la valeur est un lieu (catégorie).
pub const PLACE_KEYS: &[&str] = &["from_place"];
/// Détails dont la valeur est une route (salon).
pub const ROAD_KEYS: &[&str] = &["from_road", "road_id"];
/// Détails techniques, sans intérêt à l'affichage (gardés en base et dans l'export).
pub const HIDDEN_KEYS: &[&str] = &["channel_id", "trade_id", "theft_id", "version"];

fn ids_of(v: &Bson) -> Vec<u64> {
    match v {
        Bson::String(s) => s.parse().ok().into_iter().collect(),
        Bson::Int64(n) => u64::try_from(*n).ok().into_iter().collect(),
        Bson::Array(a) => a.iter().flat_map(ids_of).collect(),
        _ => vec![],
    }
}

/// Identifiants à résoudre dans une page d'entrées : `(joueurs, lieux, routes)`.
pub fn wanted(entries: &[AuditEntry]) -> (HashSet<u64>, HashSet<u64>, HashSet<u64>) {
    let (mut players, mut places, mut roads) = (HashSet::new(), HashSet::new(), HashSet::new());
    for e in entries {
        if e.actor_name.as_deref().is_none_or(str::is_empty) {
            players.extend(e.actor.as_deref().and_then(|a| a.parse::<u64>().ok()));
        }
        if let Some(t) = e.target.as_ref().filter(|t| t.kind == "player" && (t.name.is_empty() || t.name == t.id)) {
            players.extend(t.id.parse::<u64>().ok());
        }
        for (k, v) in &e.details {
            if PLAYER_KEYS.contains(&k.as_str()) {
                players.extend(ids_of(v));
            } else if PLACE_KEYS.contains(&k.as_str()) {
                places.extend(ids_of(v));
            } else if ROAD_KEYS.contains(&k.as_str()) {
                roads.extend(ids_of(v));
            }
        }
    }
    (players, places, roads)
}

/// Noms résolus pour une page.
#[derive(Debug, Default, Clone)]
pub struct Names {
    pub players: HashMap<u64, String>,
    pub places: HashMap<u64, String>,
    pub roads: HashMap<u64, String>,
}

/// Nom affiché d'un joueur inconnu : « ? » et les 4 derniers chiffres (assez pour distinguer).
pub fn unknown_player(id: u64) -> String {
    let s = id.to_string();
    format!("?{}", &s[s.len().saturating_sub(4)..])
}

impl Names {
    fn player(&self, id: u64) -> String {
        self.players.get(&id).cloned().unwrap_or_else(|| unknown_player(id))
    }

    fn named(&self, key: &str, v: &Bson) -> Option<Bson> {
        let map: &dyn Fn(u64) -> String = if PLAYER_KEYS.contains(&key) {
            &|id| self.player(id)
        } else if PLACE_KEYS.contains(&key) {
            &|id| self.places.get(&id).cloned().unwrap_or_else(|| id.to_string())
        } else if ROAD_KEYS.contains(&key) {
            &|id| self.roads.get(&id).cloned().unwrap_or_else(|| id.to_string())
        } else {
            return None;
        };
        Some(match v {
            Bson::Array(a) => Bson::Array(a.iter().map(|x| ids_of(x).first().map(|id| Bson::String(map(*id))).unwrap_or_else(|| x.clone())).collect()),
            other => ids_of(other).first().map(|id| Bson::String(map(*id))).unwrap_or_else(|| other.clone()),
        })
    }

    /// L'entrée, prête à afficher : noms à la place des identifiants, détails techniques retirés.
    pub fn apply(&self, mut e: AuditEntry) -> AuditEntry {
        if e.actor_name.as_deref().is_none_or(str::is_empty) {
            e.actor_name = e.actor.as_deref().and_then(|a| a.parse().ok()).map(|id| self.player(id));
        }
        if let Some(t) = e.target.as_mut().filter(|t| t.kind == "player" && (t.name.is_empty() || t.name == t.id)) {
            if let Ok(id) = t.id.parse() {
                t.name = self.player(id);
            }
        }
        let mut details = Document::new();
        for (k, v) in e.details.iter() {
            if HIDDEN_KEYS.contains(&k.as_str()) {
                continue;
            }
            details.insert(k.clone(), self.named(k, v).unwrap_or_else(|| v.clone()));
        }
        e.details = details;
        e
    }
}

/// Résout les noms d'une page : personnages de l'univers, puis Discord (client du bot) pour les
/// joueurs sans personnage. Un échec laisse « ?1234 ».
pub async fn resolve(universe_id: ObjectId, http: Option<Arc<Http>>, entries: &[AuditEntry]) -> Names {
    let (players, places, roads) = wanted(entries);
    let mut names = Names::default();
    for id in players {
        let character = crate::database::characters::get_character_by_user_id(universe_id, id).await.ok().flatten().map(|c| c.name);
        let name = match character {
            Some(n) => Some(n),
            None => match &http {
                Some(h) => UserId::new(id.max(1)).to_user(h.as_ref()).await.ok().map(|u| u.global_name.unwrap_or(u.name)),
                None => None,
            },
        };
        if let Some(n) = name {
            names.players.insert(id, n);
        }
    }
    for id in places {
        if let Ok(Some(p)) = crate::database::places::get_place_by_category_id(universe_id, id).await {
            names.places.insert(id, p.name);
        }
    }
    for id in roads {
        if let Ok(Some(r)) = crate::database::road::get_road_by_channel_id(universe_id, id).await {
            names.roads.insert(id, r.road_name);
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::audit_log::AuditTarget;
    use mongodb::bson::{doc, DateTime};

    fn entry() -> AuditEntry {
        AuditEntry {
            id: ObjectId::new(),
            universe_id: ObjectId::new(),
            at: DateTime::now(),
            kind: "travel.arrive".into(),
            actor: Some("111".into()),
            actor_name: None,
            place: None,
            target: Some(AuditTarget { kind: "player".into(), id: "222".into(), name: String::new() }),
            items: vec![],
            details: doc! {"members": ["111", "333"], "from_place": "9", "channel_id": "55", "distance_km": 12i64},
        }
    }

    #[test]
    fn ids_become_names_and_technical_details_disappear() {
        let e = entry();
        let (p, pl, r) = wanted(std::slice::from_ref(&e));
        assert_eq!((p, pl, r.len()), (HashSet::from([111, 222, 333]), HashSet::from([9]), 0));
        let names = Names {
            players: HashMap::from([(111, "Aldric".to_string()), (222, "Mirelle".to_string())]),
            places: HashMap::from([(9, "Valombre".to_string())]),
            roads: HashMap::new(),
        };
        let out = names.apply(e);
        assert_eq!(out.actor_name.as_deref(), Some("Aldric"));
        assert_eq!(out.target.unwrap().name, "Mirelle");
        assert_eq!(out.details.get_array("members").unwrap(), &vec![Bson::String("Aldric".into()), Bson::String("?333".into())]);
        assert_eq!(out.details.get_str("from_place").unwrap(), "Valombre");
        assert!(out.details.get("channel_id").is_none(), "technical detail hidden");
        assert_eq!(out.details.get_i64("distance_km").unwrap(), 12);
    }

    #[test]
    fn unknown_players_keep_a_short_tag() {
        assert_eq!(unknown_player(987654321012345678), "?5678");
        assert_eq!(unknown_player(7), "?7");
    }
}
