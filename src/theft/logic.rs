//! Règles pures du vol (sans base ni Discord), testées unitairement.
//!
//! Les erreurs sont des clés Fluent `theft__…`, les mêmes pour la commande `/steal` et pour l'API
//! de l'activité.

use std::collections::HashSet;

use mongodb::bson::oid::ObjectId;

use crate::database::thefts::{Theft, TheftStatus, TheftTarget};
use crate::database::tool::Tool;
use crate::occupation::Busy;

/// Fin de la phase `open` : **jamais** (décision du 25/11/2026). Le voleur choisit à son rythme ;
/// le vol finit quand il prend, abandonne, ou que quelqu'un s'y oppose. `closes_at` vaut donc
/// toujours cette valeur, plus grande heure enregistrable.
pub const NEVER: u64 = MAX_STORED_TIME;
/// Lignes prises au plus.
pub const MAX_LINES: usize = 20;
/// Quantité maximale d'une ligne (inventaires en `i64` côté base).
pub const MAX_AMOUNT: u64 = crate::trade::logic::MAX_AMOUNT;
/// Plus grande heure enregistrable (les heures sont des `i64` en base).
pub const MAX_STORED_TIME: u64 = i64::MAX as u64;
/// Durée pendant laquelle le résultat du dernier vol est renvoyé au voleur (`last`).
pub const LAST_SHOWN_SECS: u64 = 60;

/// Fin d'un vol, vue par le voleur (`last.result`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Validé : les objets ont été pris.
    Done,
    /// Arrêté par un témoin (D4).
    Failed,
    /// Abandonné par le voleur (ou annulé par une téléportation).
    Aborted,
    /// Phase `open` dépassée.
    Expired,
}

impl Outcome {
    pub fn key(self) -> &'static str {
        match self {
            Outcome::Done => "theft__done",
            Outcome::Failed => "theft__failed",
            Outcome::Aborted => "theft__aborted",
            Outcome::Expired => "theft__expired",
        }
    }
}

// ---------------------------------------------------------------------------
// Réglages de l'univers
// ---------------------------------------------------------------------------

/// Délai d'opposition : tout entier positif ou nul, sans maximum. Ramené à ce qu'on peut
/// enregistrer (`i64` en base).
pub fn clamp_delay(delay_secs: u64) -> u64 {
    delay_secs.min(MAX_STORED_TIME)
}

// ---------------------------------------------------------------------------
// Phases
// ---------------------------------------------------------------------------

/// Heures `(opens_at, closes_at)` d'un vol lancé à `now`. Additions saturées : un délai
/// « infini » reste enregistrable ; la phase `open` ne finit pas d'elle-même ([`NEVER`]).
pub fn schedule(now: u64, delay_secs: u64) -> (u64, u64) {
    let opens_at = now.saturating_add(delay_secs).min(NEVER - 1);
    (opens_at, NEVER)
}

/// Phase réelle à `now`, d'après les heures ; `None` : le vol a expiré.
pub fn phase(theft: &Theft, now: u64) -> Option<TheftStatus> {
    if now >= theft.closes_at {
        None
    } else if now < theft.opens_at {
        Some(TheftStatus::Waiting)
    } else {
        Some(TheftStatus::Open)
    }
}

// ---------------------------------------------------------------------------
// Lancer
// ---------------------------------------------------------------------------

/// Le voleur doit être libre : ni voyage, ni craft, ni farm, ni échange, ni autre vol.
pub fn check_free(busy: &Busy) -> Result<(), &'static str> {
    if busy.stealing {
        Err("theft__already_stealing")
    } else if busy.travelling || busy.crafting || busy.farming || busy.trading {
        Err("theft__not_free")
    } else {
        Ok(())
    }
}

/// Le voleur est arrêté dans un lieu (`Some(catégorie)`), sinon `theft__not_here`.
pub fn thief_place(place: Option<u64>) -> Result<u64, &'static str> {
    place.ok_or("theft__not_here")
}

/// Cible joueur : quelqu'un d'autre, arrêté au même lieu.
pub fn check_player_target(thief: u64, victim: u64, thief_place: u64, victim_place: Option<u64>) -> Result<(), &'static str> {
    if thief == victim {
        return Err("theft__self");
    }
    if victim_place != Some(thief_place) {
        return Err("theft__target_not_here");
    }
    Ok(())
}

/// Cible contenant : objet posé dans le lieu, avec un inventaire, non protégé.
pub fn check_container_target(tool: &Tool, universe_id: ObjectId, place: u64) -> Result<(), &'static str> {
    if tool.universe_id != universe_id || tool.category_id != place {
        return Err("theft__target_not_here");
    }
    if tool.inventory_id.is_none() {
        return Err("theft__not_a_container");
    }
    if tool.protected {
        return Err("theft__protected_container");
    }
    Ok(())
}

/// Nouveau vol (statut `open` d'emblée si le délai est nul).
pub fn new_theft(universe_id: ObjectId, place_id: u64, thief_id: u64, target: TheftTarget, now: u64, delay_secs: u64) -> Theft {
    let (opens_at, closes_at) = schedule(now, delay_secs);
    Theft {
        _id: ObjectId::new(),
        universe_id,
        place_id,
        thief_id,
        target,
        target_key: target.key(),
        status: if opens_at <= now { TheftStatus::Open } else { TheftStatus::Waiting },
        started_at: now,
        opens_at,
        closes_at,
        channel_id: None,
        message_id: None,
        victim_dm_channel_id: None,
        victim_dm_message_id: None,
        ignored_by: vec![],
        active: true,
    }
}

// ---------------------------------------------------------------------------
// S'opposer, prendre
// ---------------------------------------------------------------------------

/// Joueur visé par le vol (`None` pour un contenant).
pub fn victim_of(theft: &Theft) -> Option<u64> {
    match theft.target {
        TheftTarget::Player { user_id } => Some(user_id),
        TheftTarget::Container { .. } => None,
    }
}

/// N'importe quel joueur présent au lieu, sauf le voleur, pendant `waiting` et `open`. La
/// **victime** peut s'opposer d'où qu'elle soit : elle sait que c'est elle qu'on vole.
pub fn check_oppose(theft: &Theft, user_id: u64, user_place: Option<u64>, now: u64) -> Result<(), &'static str> {
    if theft.thief_id == user_id {
        return Err("theft__own_theft");
    }
    if user_place != Some(theft.place_id) && victim_of(theft) != Some(user_id) {
        return Err("theft__not_here");
    }
    if phase(theft, now).is_none() {
        return Err("theft__expired");
    }
    Ok(())
}

/// La victime « ferme les yeux » : elle consent au vol, le délai d'attente prend fin. Renvoie les
/// nouvelles heures `(opens_at, closes_at)` si le vol attendait encore ; `None` sinon (déjà
/// ouvert : rien à avancer).
pub fn consent(theft: &Theft, user_id: u64, now: u64) -> Result<Option<(u64, u64)>, &'static str> {
    if victim_of(theft) != Some(user_id) {
        return Err("theft__not_victim");
    }
    match phase(theft, now) {
        None => Err("theft__expired"),
        Some(TheftStatus::Open) => Ok(None),
        Some(TheftStatus::Waiting) => Ok(Some(schedule(now, 0))),
    }
}

/// Voir le butin ou valider : le voleur seulement, après le délai, avant la fin.
pub fn check_take(theft: &Theft, user_id: u64, now: u64) -> Result<(), &'static str> {
    if theft.thief_id != user_id {
        return Err("theft__not_yours");
    }
    match phase(theft, now) {
        None => Err("theft__expired"),
        Some(TheftStatus::Waiting) => Err("theft__not_open_yet"),
        Some(TheftStatus::Open) => Ok(()),
    }
}

/// Contenu volable : inventaire (lignes `(objet, quantité)`), lignes d'un même objet
/// additionnées, dans l'ordre de l'inventaire.
pub fn stealable(stock: &[(ObjectId, u64)]) -> Vec<(ObjectId, u64)> {
    let mut out: Vec<(ObjectId, u64)> = Vec::new();
    for (item, qty) in stock {
        if *qty == 0 {
            continue;
        }
        match out.iter_mut().find(|(i, _)| i == item) {
            Some((_, q)) => *q = q.saturating_add(*qty),
            None => out.push((*item, *qty)),
        }
    }
    out
}

/// Forme d'une prise : 1 à [`MAX_LINES`] lignes, quantités de 1 à [`MAX_AMOUNT`], chaque objet une
/// fois.
pub fn check_take_shape(lines: &[(ObjectId, u64)]) -> Result<(), &'static str> {
    if lines.is_empty() {
        return Err("theft__empty");
    }
    if lines.len() > MAX_LINES {
        return Err("theft__too_many_lines");
    }
    if lines.iter().any(|(_, a)| *a == 0 || *a > MAX_AMOUNT) {
        return Err("theft__bad_amount");
    }
    let mut seen = HashSet::new();
    if !lines.iter().all(|(i, _)| seen.insert(*i)) {
        return Err("theft__duplicate_item");
    }
    Ok(())
}

/// Chaque ligne est dans le contenu volable, en quantité suffisante. Un objet protégé n'y est
/// pas : il est refusé comme un objet absent (le voleur ne sait pas qu'il existe).
pub fn check_take_stock(lines: &[(ObjectId, u64)], available: &[(ObjectId, u64)]) -> Result<(), &'static str> {
    for (item, amount) in lines {
        let have = available.iter().find(|(i, _)| i == item).map(|(_, q)| *q).unwrap_or(0);
        if have < *amount {
            return Err("theft__not_enough");
        }
    }
    Ok(())
}

/// Joueurs prévenus d'un changement : présents au lieu, voleur et victime (sans doublon).
pub fn witnesses(present: &[u64], thief: u64, victim: Option<u64>) -> Vec<u64> {
    let mut out: Vec<u64> = present.iter().copied().chain([thief]).chain(victim).collect();
    out.sort_unstable();
    out.dedup();
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn tool(universe_id: ObjectId, place: u64, container: bool, protected: bool) -> Tool {
        Tool {
            _id: Some(ObjectId::new()),
            universe_id,
            server_id: 1,
            owner_id: None,
            category_id: place,
            channel_id: 2,
            area_id: None,
            original_item: ObjectId::new(),
            name: "Coffre".into(),
            chained: None,
            inventory_id: container.then(ObjectId::new),
            inventory_size: 5,
            protected,
        }
    }

    pub(crate) fn theft(now: u64, delay: u64) -> Theft {
        new_theft(ObjectId::new(), 10, 1, TheftTarget::Player { user_id: 2 }, now, delay)
    }

    #[test]
    fn the_delay_has_no_upper_bound_and_is_stored_without_overflow() {
        assert_eq!(clamp_delay(0), 0);
        assert_eq!(clamp_delay(86_400 * 365 * 100), 86_400 * 365 * 100, "no maximum");
        assert_eq!(clamp_delay(u64::MAX), i64::MAX as u64);
        assert_eq!(schedule(1000, 60), (1060, NEVER), "no time limit to choose");
        let (opens, closes) = schedule(1000, u64::MAX);
        assert!(opens < closes && closes == i64::MAX as u64, "saturated, open phase never ends");
        assert_eq!(phase(&theft(1000, 60), u64::MAX / 4), Some(TheftStatus::Open), "still open, years later");
        assert!(mongodb::bson::to_document(&theft(1000, u64::MAX)).is_ok(), "storable");
    }

    #[test]
    fn a_theft_waits_then_stays_open() {
        let t = theft(1000, 60);
        assert_eq!(t.status, TheftStatus::Waiting);
        assert_eq!(phase(&t, 1000), Some(TheftStatus::Waiting));
        assert_eq!(phase(&t, 1059), Some(TheftStatus::Waiting));
        assert_eq!(phase(&t, 1060), Some(TheftStatus::Open));
        assert_eq!(phase(&t, 1000 + 86_400 * 365), Some(TheftStatus::Open), "no time limit to choose");
        let now = theft(1000, 0);
        assert_eq!((now.status, phase(&now, 1000)), (TheftStatus::Open, Some(TheftStatus::Open)), "a zero delay opens at once");
        assert_eq!(check_oppose(&now, 3, Some(10), 1000), Ok(()), "still opposable");
    }

    #[test]
    fn only_a_free_thief_may_start() {
        let free = Busy::default();
        assert_eq!(check_free(&free), Ok(()));
        assert_eq!(check_free(&Busy { stealing: true, ..free }), Err("theft__already_stealing"));
        for b in [Busy { travelling: true, ..free }, Busy { crafting: true, ..free }, Busy { farming: true, ..free }, Busy { trading: true, ..free }] {
            assert_eq!(check_free(&b), Err("theft__not_free"), "{b:?}");
        }
        assert_eq!(thief_place(None), Err("theft__not_here"), "on a road");
        assert_eq!(thief_place(Some(4)), Ok(4));
    }

    #[test]
    fn a_player_target_is_someone_else_in_the_same_place() {
        assert_eq!(check_player_target(1, 2, 10, Some(10)), Ok(()));
        assert_eq!(check_player_target(1, 1, 10, Some(10)), Err("theft__self"));
        assert_eq!(check_player_target(1, 2, 10, Some(11)), Err("theft__target_not_here"));
        assert_eq!(check_player_target(1, 2, 10, None), Err("theft__target_not_here"), "travelling or on a road");
    }

    #[test]
    fn a_container_target_is_an_unprotected_container_of_the_place() {
        let u = ObjectId::new();
        assert_eq!(check_container_target(&tool(u, 10, true, false), u, 10), Ok(()));
        assert_eq!(check_container_target(&tool(u, 10, true, true), u, 10), Err("theft__protected_container"));
        assert_eq!(check_container_target(&tool(u, 10, false, false), u, 10), Err("theft__not_a_container"));
        assert_eq!(check_container_target(&tool(u, 11, true, false), u, 10), Err("theft__target_not_here"));
        assert_eq!(check_container_target(&tool(ObjectId::new(), 10, true, false), u, 10), Err("theft__target_not_here"), "other universe");
    }

    #[test]
    fn anyone_present_but_the_thief_may_oppose_until_the_end() {
        let t = theft(1000, 60);
        assert_eq!(check_oppose(&t, 3, Some(10), 1000), Ok(()), "while waiting");
        assert_eq!(check_oppose(&t, 2, Some(10), 1100), Ok(()), "the victim too, while open");
        assert_eq!(check_oppose(&t, 1, Some(10), 1000), Err("theft__own_theft"));
        assert_eq!(check_oppose(&t, 3, Some(11), 1000), Err("theft__not_here"));
        assert_eq!(check_oppose(&t, 3, None, 1000), Err("theft__not_here"));
        assert_eq!(check_oppose(&t, 3, Some(10), 1000 + 86_400 * 30), Ok(()), "until the thief is done, however long");
    }

    #[test]
    fn only_the_thief_takes_and_only_once_open() {
        let t = theft(1000, 60);
        assert_eq!(check_take(&t, 1, 1000), Err("theft__not_open_yet"));
        assert_eq!(check_take(&t, 1, 1060), Ok(()));
        assert_eq!(check_take(&t, 2, 1060), Err("theft__not_yours"));
        assert_eq!(check_take(&t, 1, 1000 + 86_400 * 30), Ok(()), "no time limit to choose");
    }

    #[test]
    fn stealable_lines_are_merged_and_checked() {
        let (a, b, c) = (ObjectId::new(), ObjectId::new(), ObjectId::new());
        let stock = [(a, 2), (b, 1), (c, 0), (a, 3)];
        assert_eq!(stealable(&stock), vec![(a, 5), (b, 1)]);
        assert_eq!(check_take_stock(&[(a, 5), (b, 1)], &stealable(&stock)), Ok(()));
        assert_eq!(check_take_stock(&[(a, 6)], &stealable(&stock)), Err("theft__not_enough"));
        assert_eq!(check_take_stock(&[(c, 1)], &stealable(&stock)), Err("theft__not_enough"));
    }

    #[test]
    fn take_shape_rules() {
        let (x, y) = (ObjectId::new(), ObjectId::new());
        assert_eq!(check_take_shape(&[]), Err("theft__empty"));
        assert_eq!(check_take_shape(&[(x, 1), (y, MAX_AMOUNT)]), Ok(()));
        assert_eq!(check_take_shape(&[(x, 0)]), Err("theft__bad_amount"));
        assert_eq!(check_take_shape(&[(x, u64::MAX)]), Err("theft__bad_amount"));
        assert_eq!(check_take_shape(&[(x, 1), (x, 1)]), Err("theft__duplicate_item"));
        let many: Vec<_> = (0..=MAX_LINES).map(|_| (ObjectId::new(), 1)).collect();
        assert_eq!(check_take_shape(&many), Err("theft__too_many_lines"));
    }

    #[test]
    fn witnesses_are_the_present_players_the_thief_and_the_victim() {
        assert_eq!(witnesses(&[5, 3, 1], 1, Some(9)), vec![1, 3, 5, 9]);
        assert_eq!(witnesses(&[], 1, None), vec![1]);
    }

    #[test]
    fn the_victim_opposes_from_anywhere_and_closing_eyes_is_consent() {
        let theft = new_theft(ObjectId::new(), 10, 1, TheftTarget::Player { user_id: 2 }, 1000, 86_400);
        // La victime, partie ailleurs, peut s'opposer ; un témoin ailleurs, non.
        assert_eq!(check_oppose(&theft, 2, Some(99), 1001), Ok(()));
        assert_eq!(check_oppose(&theft, 3, Some(99), 1001), Err("theft__not_here"));
        // Fermer les yeux : seule la victime consent ; le vol s'ouvre aussitôt.
        assert_eq!(consent(&theft, 3, 1001), Err("theft__not_victim"));
        let (opens, closes) = consent(&theft, 2, 1001).unwrap().unwrap();
        assert_eq!(opens, 1001);
        assert!(closes > opens);
        let mut opened = theft.clone();
        (opened.opens_at, opened.closes_at) = (opens, closes);
        assert_eq!(consent(&opened, 2, 1002), Ok(None), "already open: nothing to move");
        assert_eq!(victim_of(&new_theft(ObjectId::new(), 10, 1, TheftTarget::Container { tool_id: ObjectId::new() }, 1000, 60)), None);
    }
}
