//! Règles pures des propriétés privées (sans base ni Discord), testées unitairement
//! (`docs/activity/PROPERTY_SPEC.md`). Les erreurs sont des clés Fluent `property__…`, les mêmes
//! pour les commandes `/property`, `/adminproperty` et pour l'API de l'activité.

use mongodb::bson::oid::ObjectId;
use serenity::all::{PermissionOverwrite, PermissionOverwriteType, Permissions, RoleId, UserId};

use crate::database::properties::{Intrusion, Presence, PresenceMode, Property};
use crate::occupation::Busy;

/// Prix maximal (comme la valeur d'un objet).
pub const MAX_PRICE: u64 = crate::item::service::MAX_ITEM_VALUE;
/// Joueurs autorisés au plus par propriété (en plus du propriétaire).
pub const MAX_AUTHORIZED: usize = 25;
/// Longueur maximale du nom (nom de salon Discord).
pub const MAX_NAME_CHARS: usize = 100;
/// Salons d'un lieu qui reçoivent l'alerte d'effraction, au plus (limite de débit de Discord).
pub const MAX_ALERT_CHANNELS: usize = 10;
/// Plus grande heure enregistrable (`i64` en base).
pub const MAX_STORED_TIME: u64 = i64::MAX as u64;

// ---------------------------------------------------------------------------
// Saisie de l'admin
// ---------------------------------------------------------------------------

pub fn check_price(price: u64) -> Result<u64, &'static str> {
    if price > MAX_PRICE {
        Err("property__bad_price")
    } else {
        Ok(price)
    }
}

/// Temps d'entrée : tout entier positif ou nul, ramené à ce qu'on peut enregistrer.
pub fn clamp_entry_secs(secs: u64) -> u64 {
    secs.min(MAX_STORED_TIME / 2)
}

/// Nom de la propriété (et du salon créé) : 1 à 100 caractères, espaces retirés.
pub fn check_name(name: &str) -> Result<String, &'static str> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
        Err("property__bad_name")
    } else {
        Ok(name.to_string())
    }
}

// ---------------------------------------------------------------------------
// État
// ---------------------------------------------------------------------------

/// À vendre par l'univers : sans propriétaire, avec un prix.
pub fn is_for_sale(p: &Property) -> bool {
    p.owner_id.is_none() && p.price.is_some()
}

/// Le joueur a la clé : propriétaire ou autorisé.
pub fn has_access(p: &Property, user_id: u64) -> bool {
    p.owner_id == Some(user_id) || (p.owner_id.is_some() && p.authorized.contains(&user_id))
}

/// Achat : la propriété est à vendre, au prix annoncé, et l'acheteur ne la possède pas déjà.
pub fn check_buy(p: &Property, buyer: u64, expected_price: Option<u64>) -> Result<u64, &'static str> {
    if p.owner_id == Some(buyer) {
        return Err("property__already_yours");
    }
    let price = match (p.owner_id, p.price) {
        (None, Some(price)) => price,
        _ => return Err("property__not_for_sale"),
    };
    if expected_price.is_some_and(|e| e != price) {
        return Err("property__price_changed");
    }
    Ok(price)
}

/// Liste des autorisés : sans doublon, sans le propriétaire, au plus [`MAX_AUTHORIZED`].
pub fn clean_authorized(owner: u64, users: &[u64]) -> Result<Vec<u64>, &'static str> {
    let mut out: Vec<u64> = Vec::new();
    for u in users {
        if *u != owner && *u != 0 && !out.contains(u) {
            out.push(*u);
        }
    }
    if out.len() > MAX_AUTHORIZED {
        return Err("property__too_many_authorized");
    }
    Ok(out)
}

pub fn check_owner(p: &Property, user_id: u64) -> Result<(), &'static str> {
    if p.owner_id == Some(user_id) {
        Ok(())
    } else {
        Err("property__not_owner")
    }
}

// ---------------------------------------------------------------------------
// Entrer, effraction
// ---------------------------------------------------------------------------

/// Pour entrer (ou tenter d'entrer), il faut être arrêté au lieu de la propriété.
pub fn check_at_place(p: &Property, player_place: Option<u64>) -> Result<(), &'static str> {
    if player_place == Some(p.place_id) {
        Ok(())
    } else {
        Err("property__not_here")
    }
}

/// Que se passe-t-il quand `user_id` veut entrer ?
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    /// Propriétaire ou autorisé : il entre aussitôt.
    Resident,
    /// Sans autorisation : avertissement « violation de propriété » ; s'il confirme, effraction.
    Trespass,
}

pub fn entry_for(p: &Property, user_id: u64) -> Entry {
    if has_access(p, user_id) {
        Entry::Resident
    } else {
        Entry::Trespass
    }
}

/// L'intrus doit être libre (ni voyage, craft, farm, échange ouvert, vol).
pub fn check_free(busy: &Busy) -> Result<(), &'static str> {
    if busy.travelling || busy.is_working() {
        Err("property__busy")
    } else {
        Ok(())
    }
}

/// Délai d'une effraction : `max(temps d'entrée, délai de vol de l'univers)`.
pub fn intrusion_delay(entry_secs: u64, theft_delay_secs: u64) -> u64 {
    entry_secs.max(theft_delay_secs)
}

/// Fin du délai, addition saturée (un délai « infini » reste enregistrable).
pub fn intrusion_ends_at(now: u64, delay: u64) -> u64 {
    now.saturating_add(delay).min(MAX_STORED_TIME)
}

pub fn new_intrusion(p: &Property, intruder: u64, now: u64, delay: u64) -> Intrusion {
    Intrusion {
        _id: ObjectId::new(),
        universe_id: p.universe_id,
        property_id: p._id,
        place_id: p.place_id,
        intruder_id: intruder,
        started_at: now,
        ends_at: intrusion_ends_at(now, delay),
        alerts: vec![],
        owner_dm: None,
        ignored_by: vec![],
        active: true,
    }
}

/// Qui peut arrêter une effraction pendant le délai : toute personne présente au lieu (hors
/// l'intrus), et le propriétaire ou un autorisé d'où qu'il soit (comme la victime d'un vol).
pub fn check_stop(p: &Property, intrusion: &Intrusion, user_id: u64, user_place: Option<u64>) -> Result<(), &'static str> {
    if intrusion.intruder_id == user_id {
        return Err("property__own_intrusion");
    }
    if has_access(p, user_id) || user_place == Some(intrusion.place_id) {
        Ok(())
    } else {
        Err("property__not_here")
    }
}

/// Expulser `target` : seul un résident présent **dans** la propriété le peut (les joueurs des
/// autres salons du lieu ne peuvent plus agir une fois l'intrus entré). `by_presence` : où est
/// celui qui expulse ; `target_presence` : où est la cible.
pub fn check_expel(p: &Property, by: u64, by_presence: Option<&Presence>, target: u64, target_presence: Option<&Presence>) -> Result<(), &'static str> {
    if by == target {
        return Err("property__self");
    }
    let inside = by_presence.is_some_and(|pr| pr.property_id == p._id && pr.mode == PresenceMode::Resident);
    if !inside || !has_access(p, by) {
        return Err("property__not_inside");
    }
    match target_presence {
        Some(t) if t.property_id == p._id => {}
        _ => return Err("property__target_not_inside"),
    }
    if p.owner_id == Some(target) {
        return Err("property__cannot_expel_owner");
    }
    Ok(())
}

/// Une présence n'a plus lieu d'être : le joueur n'est plus arrêté au lieu, ou un résident a
/// perdu sa clé.
pub fn presence_is_stale(p: &Property, presence: &Presence, player_place: Option<u64>) -> bool {
    if player_place != Some(p.place_id) {
        return true;
    }
    presence.mode == PresenceMode::Resident && !has_access(p, presence.user_id)
}

// ---------------------------------------------------------------------------
// Vol à l'intérieur (crochet `theft`)
// ---------------------------------------------------------------------------

/// Un vol ne vise que ce qui est **à la même position** dans le lieu : dehors (`None`) ou dans
/// la même propriété.
pub fn check_theft_position(thief: Option<ObjectId>, target: Option<ObjectId>) -> Result<(), &'static str> {
    if thief != target {
        return Err("property__not_same_room");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Permissions Discord du salon
// ---------------------------------------------------------------------------

/// Droits d'un résident (propriétaire ou autorisé).
pub fn resident_allow() -> Permissions {
    Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES | Permissions::READ_MESSAGE_HISTORY
}

/// Droits d'un intrus : il voit et écrit, sans l'historique.
pub fn intruder_overwrite(user_id: u64) -> PermissionOverwrite {
    PermissionOverwrite { allow: Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES, deny: Permissions::READ_MESSAGE_HISTORY, kind: PermissionOverwriteType::Member(UserId::new(user_id)) }
}

/// Permissions voulues du salon : caché à `@everyone` et au rôle du lieu ; une permission
/// **par membre** (discret : aucun rôle) pour le propriétaire, les autorisés et les intrus entrés.
pub fn desired_overwrites(p: &Property, place_role: u64, intruders: &[u64]) -> Vec<PermissionOverwrite> {
    let mut out = vec![PermissionOverwrite { allow: Permissions::empty(), deny: Permissions::VIEW_CHANNEL, kind: PermissionOverwriteType::Role(RoleId::new(p.server_id)) }];
    if place_role != 0 && place_role != p.server_id {
        out.push(PermissionOverwrite { allow: Permissions::empty(), deny: Permissions::VIEW_CHANNEL, kind: PermissionOverwriteType::Role(RoleId::new(place_role)) });
    }
    let mut residents: Vec<u64> = p.owner_id.into_iter().collect();
    if p.owner_id.is_some() {
        residents.extend(p.authorized.iter().copied());
    }
    for user in &residents {
        out.push(PermissionOverwrite { allow: resident_allow(), deny: Permissions::empty(), kind: PermissionOverwriteType::Member(UserId::new(*user)) });
    }
    for user in intruders.iter().filter(|u| !residents.contains(u)) {
        out.push(intruder_overwrite(*user));
    }
    out
}

/// Permissions à écrire : celles voulues, plus les permissions de **rôles** posées à la main par
/// les admins du serveur (modérateurs…), gardées telles quelles. Les permissions par membre ne
/// viennent que de la propriété (une clé retirée disparaît).
pub fn merge_overwrites(current: &[PermissionOverwrite], desired: &[PermissionOverwrite]) -> Vec<PermissionOverwrite> {
    let mut out = desired.to_vec();
    for o in current {
        if let PermissionOverwriteType::Role(_) = o.kind {
            if !desired.iter().any(|d| d.kind == o.kind) {
                out.push(o.clone());
            }
        }
    }
    out
}

/// Les permissions du salon sont-elles déjà celles voulues (ordre indifférent) ?
pub fn same_overwrites(a: &[PermissionOverwrite], b: &[PermissionOverwrite]) -> bool {
    a.len() == b.len() && a.iter().all(|x| b.iter().any(|y| y.kind == x.kind && y.allow == x.allow && y.deny == x.deny))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn property(owner: Option<u64>, price: Option<u64>) -> Property {
        Property {
            _id: ObjectId::new(),
            universe_id: ObjectId::new(),
            place_id: 100,
            server_id: 1,
            channel_id: 200,
            name: "Maison".into(),
            owner_id: owner,
            price,
            authorized: vec![7],
            entry_secs: 0,
            created_by: 1,
            created_at: 0,
            acquired_at: None,
        }
    }

    fn presence(p: &Property, user: u64, mode: PresenceMode) -> Presence {
        Presence { universe_id: p.universe_id, user_id: user, property_id: p._id, place_id: p.place_id, mode, since: 0 }
    }

    #[test]
    fn admin_input_is_bounded() {
        assert_eq!(check_price(0), Ok(0), "a free property is allowed");
        assert_eq!(check_price(MAX_PRICE + 1), Err("property__bad_price"));
        assert_eq!(check_name("  Manoir  "), Ok("Manoir".into()));
        assert_eq!(check_name("   "), Err("property__bad_name"));
        assert_eq!(check_name(&"x".repeat(101)), Err("property__bad_name"));
        assert_eq!(clamp_entry_secs(u64::MAX), MAX_STORED_TIME / 2);
    }

    #[test]
    fn only_an_unowned_priced_property_is_for_sale() {
        assert!(is_for_sale(&property(None, Some(10))));
        assert!(!is_for_sale(&property(None, None)), "unlisted");
        assert!(!is_for_sale(&property(Some(3), Some(10))), "owned: the kept price is for a later resale");
        let p = property(None, Some(10));
        assert_eq!(check_buy(&p, 5, Some(10)), Ok(10));
        assert_eq!(check_buy(&p, 5, None), Ok(10));
        assert_eq!(check_buy(&p, 5, Some(9)), Err("property__price_changed"));
        assert_eq!(check_buy(&property(Some(5), Some(10)), 5, None), Err("property__already_yours"));
        assert_eq!(check_buy(&property(Some(3), Some(10)), 5, None), Err("property__not_for_sale"));
        assert_eq!(check_buy(&property(None, None), 5, None), Err("property__not_for_sale"));
    }

    #[test]
    fn access_belongs_to_the_owner_and_the_authorized() {
        let p = property(Some(3), None);
        assert!(has_access(&p, 3) && has_access(&p, 7));
        assert!(!has_access(&p, 8));
        // Sans propriétaire, une ancienne liste ne donne rien.
        assert!(!has_access(&property(None, Some(1)), 7));
        assert_eq!(entry_for(&p, 7), Entry::Resident);
        assert_eq!(entry_for(&p, 8), Entry::Trespass);
        assert_eq!(check_owner(&p, 7), Err("property__not_owner"));
    }

    #[test]
    fn the_authorized_list_is_cleaned_and_bounded() {
        assert_eq!(clean_authorized(3, &[4, 3, 4, 5, 0]), Ok(vec![4, 5]));
        let many: Vec<u64> = (10..10 + MAX_AUTHORIZED as u64 + 1).collect();
        assert_eq!(clean_authorized(3, &many), Err("property__too_many_authorized"));
    }

    #[test]
    fn the_intrusion_delay_is_the_longest_of_entry_and_theft_delays() {
        assert_eq!(intrusion_delay(30, 86_400), 86_400);
        assert_eq!(intrusion_delay(600, 0), 600);
        assert_eq!(intrusion_ends_at(u64::MAX - 1, u64::MAX), MAX_STORED_TIME, "saturated, storable");
        let p = property(Some(3), None);
        let i = new_intrusion(&p, 9, 1_000, 60);
        assert_eq!((i.ends_at, i.place_id, i.intruder_id, i.active), (1_060, 100, 9, true));
    }

    #[test]
    fn present_people_and_key_holders_can_stop_an_intrusion() {
        let p = property(Some(3), None);
        let i = new_intrusion(&p, 9, 0, 60);
        assert_eq!(check_stop(&p, &i, 9, Some(100)), Err("property__own_intrusion"));
        assert_eq!(check_stop(&p, &i, 50, Some(100)), Ok(()), "anyone at the place");
        assert_eq!(check_stop(&p, &i, 50, Some(101)), Err("property__not_here"));
        assert_eq!(check_stop(&p, &i, 3, None), Ok(()), "the owner from anywhere");
        assert_eq!(check_stop(&p, &i, 7, Some(42)), Ok(()), "an authorized player from anywhere");
    }

    #[test]
    fn only_a_resident_inside_can_expel() {
        let p = property(Some(3), None);
        let owner_in = presence(&p, 3, PresenceMode::Resident);
        let intruder_in = presence(&p, 9, PresenceMode::Intruder);
        assert_eq!(check_expel(&p, 3, Some(&owner_in), 9, Some(&intruder_in)), Ok(()));
        assert_eq!(check_expel(&p, 3, None, 9, Some(&intruder_in)), Err("property__not_inside"), "the owner in another channel of the place");
        assert_eq!(check_expel(&p, 9, Some(&intruder_in), 3, Some(&owner_in)), Err("property__not_inside"), "an intruder expels nobody");
        assert_eq!(check_expel(&p, 3, Some(&owner_in), 9, None), Err("property__target_not_inside"));
        let auth_in = presence(&p, 7, PresenceMode::Resident);
        assert_eq!(check_expel(&p, 7, Some(&auth_in), 3, Some(&owner_in)), Err("property__cannot_expel_owner"));
        assert_eq!(check_expel(&p, 7, Some(&auth_in), 7, Some(&auth_in)), Err("property__self"));
        let elsewhere = Presence { property_id: ObjectId::new(), ..owner_in.clone() };
        assert_eq!(check_expel(&p, 3, Some(&elsewhere), 9, Some(&intruder_in)), Err("property__not_inside"));
    }

    #[test]
    fn a_presence_ends_when_leaving_the_place_or_losing_the_key() {
        let mut p = property(Some(3), None);
        let auth = presence(&p, 7, PresenceMode::Resident);
        assert!(!presence_is_stale(&p, &auth, Some(100)));
        assert!(presence_is_stale(&p, &auth, Some(101)), "travelled away");
        assert!(presence_is_stale(&p, &auth, None), "on the road");
        p.authorized.clear();
        assert!(presence_is_stale(&p, &auth, Some(100)), "key taken back");
        assert!(!presence_is_stale(&p, &presence(&p, 9, PresenceMode::Intruder), Some(100)), "an intruder stays until expelled or gone");
    }

    #[test]
    fn theft_needs_the_same_room() {
        let house = ObjectId::new();
        assert_eq!(check_theft_position(None, None), Ok(()));
        assert_eq!(check_theft_position(Some(house), Some(house)), Ok(()));
        assert_eq!(check_theft_position(None, Some(house)), Err("property__not_same_room"));
        assert_eq!(check_theft_position(Some(house), None), Err("property__not_same_room"));
    }

    #[test]
    fn a_free_player_may_intrude() {
        assert_eq!(check_free(&Busy::default()), Ok(()));
        assert_eq!(check_free(&Busy { travelling: true, ..Default::default() }), Err("property__busy"));
        assert_eq!(check_free(&Busy { stealing: true, ..Default::default() }), Err("property__busy"));
    }

    #[test]
    fn the_channel_is_hidden_and_opened_member_by_member() {
        let p = property(Some(3), None);
        let o = desired_overwrites(&p, 55, &[9, 7]);
        let find = |kind: PermissionOverwriteType| o.iter().find(|x| x.kind == kind).cloned();
        assert_eq!(find(PermissionOverwriteType::Role(RoleId::new(1))).unwrap().deny, Permissions::VIEW_CHANNEL, "@everyone");
        assert_eq!(find(PermissionOverwriteType::Role(RoleId::new(55))).unwrap().deny, Permissions::VIEW_CHANNEL, "place role");
        assert_eq!(find(PermissionOverwriteType::Member(UserId::new(3))).unwrap().allow, resident_allow());
        let intruder = find(PermissionOverwriteType::Member(UserId::new(9))).unwrap();
        assert!(intruder.allow.contains(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES));
        assert_eq!(intruder.deny, Permissions::READ_MESSAGE_HISTORY, "no history for an intruder");
        assert_eq!(find(PermissionOverwriteType::Member(UserId::new(7))).unwrap().allow, resident_allow(), "an authorized player is never downgraded");
        assert_eq!(o.len(), 5);
        // Sans propriétaire : seuls les refus.
        assert_eq!(desired_overwrites(&property(None, Some(1)), 55, &[]).len(), 2);
    }

    #[test]
    fn manual_role_overwrites_are_kept_but_stale_member_keys_go() {
        let p = property(Some(3), None);
        let desired = desired_overwrites(&p, 55, &[]);
        let moderators = PermissionOverwrite { allow: Permissions::VIEW_CHANNEL, deny: Permissions::empty(), kind: PermissionOverwriteType::Role(RoleId::new(77)) };
        let old_key = PermissionOverwrite { allow: resident_allow(), deny: Permissions::empty(), kind: PermissionOverwriteType::Member(UserId::new(99)) };
        let merged = merge_overwrites(&[moderators.clone(), old_key], &desired);
        assert!(merged.contains(&moderators));
        assert!(!merged.iter().any(|o| o.kind == PermissionOverwriteType::Member(UserId::new(99))));
        assert!(same_overwrites(&merged, &merged.iter().rev().cloned().collect::<Vec<_>>()));
        assert!(!same_overwrites(&merged, &desired));
    }
}
