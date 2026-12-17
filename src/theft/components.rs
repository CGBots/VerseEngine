//! Identifiants des composants Discord du vol (boutons, menus) et décisions pures « qui a
//! cliqué ». Tout ce qu'il faut pour agir est dans l'identifiant : les boutons marchent encore
//! après un redémarrage du bot, et dans les messages privés (sans serveur).
//!
//! Formats (au plus 100 caractères) :
//! - `theft:stop:<vol>` : **Arrêter** (message du salon, message privé de la victime) ;
//! - `theft:oppose:<vol>` : ancien bouton **S'opposer**, traité comme « Arrêter » par un autre ;
//! - `theft:consent:<vol>` : **Fermer les yeux** ;
//! - `theft:who` : menu des joueurs présents (valeur : identifiant Discord du joueur) ;
//! - `theft:box:<action>:<arg>:<page>` : carrousel des contenants (`prev`, `next`, `refresh` :
//!   `arg` = univers ; `pick` : `arg` = contenant) ;
//! - `theft:loot:<action>:<vol>:<page>` : panneau du voleur (`prev`, `next`, `refresh`, `minus`,
//!   `plus`, `all`, `take`, `abort`).

use mongodb::bson::oid::ObjectId;

use crate::database::thefts::TheftTarget;
use crate::theft::logic;

pub const STOP_PREFIX: &str = "theft:stop:";
pub use crate::theft::notify::{CONSENT_PREFIX, OPPOSE_PREFIX};
/// Menu des joueurs présents.
pub const WHO_ID: &str = "theft:who";
/// Préfixe du carrousel des contenants (format de `utility::carousel`).
pub const BOX_PREFIX: &str = "theft:box";
/// Préfixe du panneau du voleur (format de `utility::carousel`).
pub const LOOT_PREFIX: &str = "theft:loot";

/// Action du carrousel des contenants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoxAction {
    /// Afficher la page (`prev`, `next`, `refresh`).
    Page,
    /// Choisir ce contenant.
    Pick(ObjectId),
}

/// Action du panneau du voleur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LootAction {
    /// Afficher la page (`prev`, `next`, `refresh`).
    Page,
    Minus,
    Plus,
    All,
    Take,
    Abort,
}

impl LootAction {
    fn name(self) -> &'static str {
        match self {
            LootAction::Page => "refresh",
            LootAction::Minus => "minus",
            LootAction::Plus => "plus",
            LootAction::All => "all",
            LootAction::Take => "take",
            LootAction::Abort => "abort",
        }
    }
}

/// Composant du vol cliqué.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Click {
    /// **Arrêter** (ou ancien **S'opposer** : `legacy`).
    Stop { theft: ObjectId, legacy: bool },
    Consent(ObjectId),
    Who,
    Box { action: BoxAction, page: usize },
    Loot { action: LootAction, theft: ObjectId, page: usize },
}

/// Lit l'identifiant d'un composant du vol.
pub fn parse(custom_id: &str) -> Option<Click> {
    if custom_id == WHO_ID {
        return Some(Click::Who);
    }
    let oid = |s: &str| ObjectId::parse_str(s).ok();
    if let Some(rest) = custom_id.strip_prefix(STOP_PREFIX) {
        return Some(Click::Stop { theft: oid(rest)?, legacy: false });
    }
    if let Some(rest) = custom_id.strip_prefix(OPPOSE_PREFIX) {
        return Some(Click::Stop { theft: oid(rest)?, legacy: true });
    }
    if let Some(rest) = custom_id.strip_prefix(CONSENT_PREFIX) {
        return Some(Click::Consent(oid(rest)?));
    }
    let parts: Vec<&str> = custom_id.split(':').collect();
    let [_, scope, action, arg, page] = parts.as_slice() else { return None };
    let page = page.parse().ok()?;
    match *scope {
        "box" => {
            let action = match *action {
                "prev" | "next" | "refresh" => BoxAction::Page,
                "pick" => BoxAction::Pick(oid(arg)?),
                _ => return None,
            };
            Some(Click::Box { action, page })
        }
        "loot" => {
            let action = match *action {
                "prev" | "next" | "refresh" => LootAction::Page,
                "minus" => LootAction::Minus,
                "plus" => LootAction::Plus,
                "all" => LootAction::All,
                "take" => LootAction::Take,
                "abort" => LootAction::Abort,
                _ => return None,
            };
            Some(Click::Loot { action, theft: oid(arg)?, page })
        }
        _ => None,
    }
}

pub fn stop_id(theft: ObjectId) -> String {
    format!("{STOP_PREFIX}{}", theft.to_hex())
}

pub fn consent_id(theft: ObjectId) -> String {
    format!("{CONSENT_PREFIX}{}", theft.to_hex())
}

pub fn pick_box_id(tool: ObjectId, page: usize) -> String {
    format!("{BOX_PREFIX}:pick:{}:{page}", tool.to_hex())
}

pub fn loot_id(action: LootAction, theft: ObjectId, page: usize) -> String {
    format!("{LOOT_PREFIX}:{}:{}:{page}", action.name(), theft.to_hex())
}

/// Type de cible choisi par `/steal start type:…`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, poise::ChoiceParameter)]
pub enum TargetKind {
    #[name = "Player"]
    Player,
    #[name = "Container"]
    Container,
}

/// Cible désignée par la valeur d'un choix : identifiant Discord (joueur) ou identifiant du
/// contenant.
pub fn target_of(kind: TargetKind, raw: &str) -> Option<TheftTarget> {
    match kind {
        TargetKind::Player => raw.parse().ok().map(|user_id| TheftTarget::Player { user_id }),
        TargetKind::Container => ObjectId::parse_str(raw).ok().map(|tool_id| TheftTarget::Container { tool_id }),
    }
}

/// Effet d'un clic sur **Arrêter**.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopEffect {
    /// Le voleur lui-même : il abandonne.
    Abort,
    /// Quelqu'un d'autre : il arrête le voleur (et lui seul apprend son nom).
    Oppose,
}

pub fn stop_effect(thief: u64, clicker: u64) -> StopEffect {
    if thief == clicker {
        StopEffect::Abort
    } else {
        StopEffect::Oppose
    }
}

/// Effet d'un clic sur **Fermer les yeux**.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsentEffect {
    /// La victime consent : le vol s'ouvre aussitôt.
    Consent,
    /// Tout autre (ou vol d'un contenant) : ce bouton ne le concerne pas.
    NotForYou,
}

pub fn consent_effect(target: &TheftTarget, clicker: u64) -> ConsentEffect {
    match target {
        TheftTarget::Player { user_id } if *user_id == clicker => ConsentEffect::Consent,
        _ => ConsentEffect::NotForYou,
    }
}

/// Seul le voleur utilise son panneau.
pub fn check_panel_user(thief: u64, clicker: u64) -> Result<(), &'static str> {
    if thief == clicker {
        Ok(())
    } else {
        Err("theft__not_yours")
    }
}

/// Page affichée parmi `len` (ramenée dans les bornes si le contenu a diminué).
pub fn clamp_page(page: usize, len: usize) -> usize {
    page.min(len.saturating_sub(1))
}

/// Nouvelle sélection après **−**, **+** ou **Tout** sur l'objet `item` (`available` exemplaires).
/// Une quantité nulle retire la ligne.
pub fn adjust(lines: &[(ObjectId, u64)], item: ObjectId, available: u64, action: LootAction) -> Result<Vec<(ObjectId, u64)>, &'static str> {
    let current = lines.iter().find(|(i, _)| *i == item).map(|(_, a)| *a).unwrap_or(0);
    let wanted = match action {
        LootAction::Minus => current.saturating_sub(1),
        LootAction::Plus => current.saturating_add(1).min(available),
        LootAction::All => available,
        _ => current,
    }
    .min(logic::MAX_AMOUNT);
    let mut out: Vec<(ObjectId, u64)> = lines.iter().copied().filter(|(i, _)| *i != item).collect();
    if wanted > 0 {
        match lines.iter().position(|(i, _)| *i == item) {
            Some(pos) => out.insert(pos.min(out.len()), (item, wanted)),
            None => out.push((item, wanted)),
        }
    }
    if out.len() > logic::MAX_LINES {
        return Err("theft__too_many_lines");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip_and_fit_discord() {
        let (t, tool) = (ObjectId::new(), ObjectId::new());
        assert_eq!(parse(&stop_id(t)), Some(Click::Stop { theft: t, legacy: false }));
        assert_eq!(parse(&format!("theft:oppose:{}", t.to_hex())), Some(Click::Stop { theft: t, legacy: true }));
        assert_eq!(parse(&consent_id(t)), Some(Click::Consent(t)));
        assert_eq!(parse(WHO_ID), Some(Click::Who));
        assert_eq!(parse(&pick_box_id(tool, 3)), Some(Click::Box { action: BoxAction::Pick(tool), page: 3 }));
        // Boutons Précédent / Suivant / Actualiser de `utility::carousel`.
        let u = ObjectId::new().to_hex();
        assert_eq!(parse(&format!("theft:box:next:{u}:2")), Some(Click::Box { action: BoxAction::Page, page: 2 }));
        assert_eq!(parse(&format!("theft:loot:prev:{}:0", t.to_hex())), Some(Click::Loot { action: LootAction::Page, theft: t, page: 0 }));
        for a in [LootAction::Page, LootAction::Minus, LootAction::Plus, LootAction::All, LootAction::Take, LootAction::Abort] {
            let id = loot_id(a, t, 19);
            assert!(id.len() <= 100, "{id}");
            assert_eq!(parse(&id), Some(Click::Loot { action: a, theft: t, page: 19 }));
        }
        for bad in ["theft:stop:zzz", "theft:box:pick:nope:0", "theft:loot:eat:0123456789abcdef01234567:0", "theft:loot:plus:0123456789abcdef01234567:x", "theft:what", "tool_sel:prev:a:b:0"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_chosen_kind_gives_the_target() {
        let tool = ObjectId::new();
        assert_eq!(target_of(TargetKind::Player, "42"), Some(TheftTarget::Player { user_id: 42 }));
        assert_eq!(target_of(TargetKind::Container, &tool.to_hex()), Some(TheftTarget::Container { tool_id: tool }));
        assert_eq!(target_of(TargetKind::Player, &tool.to_hex()), None);
        assert_eq!(target_of(TargetKind::Container, "42"), None);
    }

    #[test]
    fn stop_by_the_thief_aborts_and_by_anyone_else_opposes() {
        assert_eq!(stop_effect(7, 7), StopEffect::Abort);
        assert_eq!(stop_effect(7, 8), StopEffect::Oppose);
    }

    #[test]
    fn only_the_victim_can_consent() {
        let player = TheftTarget::Player { user_id: 5 };
        assert_eq!(consent_effect(&player, 5), ConsentEffect::Consent);
        assert_eq!(consent_effect(&player, 6), ConsentEffect::NotForYou);
        let container = TheftTarget::Container { tool_id: ObjectId::new() };
        assert_eq!(consent_effect(&container, 5), ConsentEffect::NotForYou);
    }

    #[test]
    fn only_the_thief_uses_his_panel() {
        assert_eq!(check_panel_user(1, 1), Ok(()));
        assert_eq!(check_panel_user(1, 2), Err("theft__not_yours"));
    }

    #[test]
    fn minus_plus_all_change_the_selection() {
        let (a, b) = (ObjectId::new(), ObjectId::new());
        let lines = adjust(&[], a, 3, LootAction::Plus).unwrap();
        assert_eq!(lines, vec![(a, 1)]);
        let lines = adjust(&lines, b, 5, LootAction::All).unwrap();
        assert_eq!(lines, vec![(a, 1), (b, 5)]);
        // Plafonné à ce qui est disponible.
        assert_eq!(adjust(&lines, b, 5, LootAction::Plus).unwrap(), vec![(a, 1), (b, 5)]);
        // Ordre conservé ; à zéro, la ligne disparaît.
        assert_eq!(adjust(&lines, a, 3, LootAction::Plus).unwrap(), vec![(a, 2), (b, 5)]);
        assert_eq!(adjust(&lines, a, 3, LootAction::Minus).unwrap(), vec![(b, 5)]);
        assert_eq!(adjust(&[], a, 3, LootAction::Minus).unwrap(), vec![]);
        // Au plus MAX_LINES objets différents.
        let full: Vec<_> = (0..logic::MAX_LINES).map(|_| (ObjectId::new(), 1)).collect();
        assert_eq!(adjust(&full, a, 3, LootAction::Plus), Err("theft__too_many_lines"));
        assert!(adjust(&full, full[0].0, 3, LootAction::Plus).is_ok());
    }

    #[test]
    fn the_page_stays_in_bounds() {
        assert_eq!(clamp_page(5, 3), 2);
        assert_eq!(clamp_page(1, 3), 1);
        assert_eq!(clamp_page(4, 0), 0);
    }
}
