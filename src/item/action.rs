//! Action d'un objet utilisé sur quelqu'un, sur soi ou sur le lieu (`docs/activity/ITEM_ACTION_SPEC.md`).
//!
//! Réglée par un texte, une ligne par réglage ou par effet :
//!
//! ```text
//! consommé: non
//! recharge: 30s
//! condition: lanceur.force >= 3
//! réussite: 60 + lanceur.dextérité - cible.agilité
//! cible vie: -(1d6 + lanceur.force) immédiat
//! lanceur endurance: -1 immédiat
//! lieu vitesse: x0.5 10m
//! échec lanceur vie: -2 immédiat
//! ```
//!
//! Le texte est relu ([`parse_action`]) puis réécrit ([`action_text`]) : les statistiques sont
//! gardées par identifiant, les formules telles quelles.

use mongodb::bson::oid::ObjectId;
use serde::{Deserialize, Serialize};

use crate::database::modifiers::ModifierLevel;

use crate::database::stats::{Stat, StatValue};
use crate::utility::formula::{stat_key, Formula};

/// Longueur maximale du texte d'une action.
pub const MAX_ACTION_TEXT: usize = 4000;
/// Nombre maximal d'effets (réussite et échec confondus).
pub const MAX_ACTION_EFFECTS: usize = 20;
/// Recharge maximale : 30 jours.
pub const MAX_COOLDOWN_SECS: u64 = 30 * 86_400;
/// Durée maximale d'un effet : 365 jours.
pub const MAX_EFFECT_SECS: u64 = 365 * 86_400;

/// Sur qui ou quoi porte un effet.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ActionTarget {
    /// La personne visée (le lanceur lui-même s'il ne vise personne).
    Target,
    Caster,
    /// `lieu` : le lieu du lanceur (toute la catégorie), ou un lieu précis (`ActionEffect::level`).
    Place,
    /// `local` : le salon où se trouve le lanceur.
    Area,
    Universe,
    /// `salon` : un salon du lieu, nommé ou choisi par le lanceur (`ActionEffect::level`).
    Salon,
}

impl ActionTarget {
    fn from_word(w: &str) -> Option<Self> {
        Some(match w.to_lowercase().as_str() {
            "cible" | "target" => ActionTarget::Target,
            "lanceur" | "caster" | "soi" | "self" => ActionTarget::Caster,
            "lieu" | "place" => ActionTarget::Place,
            "local" | "area" => ActionTarget::Area,
            "salon" | "channel" => ActionTarget::Salon,
            "univers" | "universe" => ActionTarget::Universe,
            _ => return None,
        })
    }

    pub fn word(self) -> &'static str {
        match self {
            ActionTarget::Target => "cible",
            ActionTarget::Caster => "lanceur",
            ActionTarget::Place => "lieu",
            ActionTarget::Area => "local",
            ActionTarget::Salon => "salon",
            ActionTarget::Universe => "univers",
        }
    }

    /// Où s'applique un effet qui ne touche pas un personnage (`item::spot`).
    pub fn level(self) -> Option<ModifierLevel> {
        match self {
            ActionTarget::Place => Some(ModifierLevel::Place),
            ActionTarget::Area => Some(ModifierLevel::Area),
            ActionTarget::Salon => Some(ModifierLevel::Salon { place: None, name: None, remote: false }),
            _ => None,
        }
    }

    /// Effet sur un personnage (lanceur ou cible).
    pub fn is_character(self) -> bool {
        matches!(self, ActionTarget::Target | ActionTarget::Caster)
    }
}

/// Comment la valeur calculée s'applique.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EffectMode {
    /// Change la valeur du personnage une fois pour toutes (dans les bornes de la statistique).
    Instant,
    /// Modificateur additif (`+5`).
    Base,
    /// Modificateur multiplicateur (`x1.5`).
    Multiplier,
    /// Ajout après multiplication (`5 flat`).
    Flats,
    /// Valeur imposée le temps de l'effet (`=10`, `vrai`, `="mage"`) : seule forme pour une
    /// statistique booléenne ou texte.
    Set,
    /// Valeur imposée une fois pour toutes sur la fiche (`=10 immédiat`, `faux immédiat`).
    Assign,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ActionEffect {
    pub target: ActionTarget,
    pub stat_id: ObjectId,
    pub mode: EffectMode,
    /// Formule de la valeur.
    pub amount: String,
    /// Durée d'un modificateur ; aucune : permanent. Jamais pour un effet immédiat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<u64>,
    /// Lieu ou salon précis (`lieu "Carca"`, `salon "forge"`, `salon "Carca/forge" distance`) ;
    /// aucun : celui que désigne `target`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<ModifierLevel>,
}

impl ActionEffect {
    /// Où s'applique l'effet (aucun : sur un personnage ou sur l'univers).
    pub fn spot(&self) -> Option<ModifierLevel> {
        self.level.clone().or_else(|| self.target.level())
    }
}

/// Réglage d'un objet utilisable sur quelqu'un. Collection `item_actions`, un document par objet.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ItemAction {
    #[serde(rename = "_id")]
    pub item_id: ObjectId,
    pub universe_id: ObjectId,
    /// L'objet disparaît à l'usage (réussi ou non).
    pub consumed: bool,
    pub cooldown_secs: u64,
    /// Formule vraie ou fausse : fausse, l'objet ne s'utilise pas et rien n'est dépensé.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    /// Chance de réussite en % (formule, bornée entre 0 et 100) ; aucune : toujours réussi.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chance: Option<String>,
    pub effects: Vec<ActionEffect>,
    #[serde(default)]
    pub fail_effects: Vec<ActionEffect>,
}

/// Erreur de lecture : ligne (à partir de 1, 0 pour l'ensemble), clé Fluent et morceau fautif.
#[derive(Debug, Clone, PartialEq)]
pub struct ActionError {
    pub line: usize,
    pub key: &'static str,
    pub detail: String,
}

impl std::fmt::Display for ActionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.key)
    }
}

fn err(line: usize, key: &'static str, detail: impl Into<String>) -> ActionError {
    ActionError { line, key, detail: detail.into() }
}

/// Durée `30s`, `5m`, `2h`, `1j` (ou `1d`).
fn duration(word: &str) -> Option<u64> {
    let w = word.to_lowercase();
    let unit = w.chars().last()?;
    let n: u64 = w[..w.len() - unit.len_utf8()].parse().ok()?;
    let mult = match unit {
        's' => 1,
        'm' => 60,
        'h' => 3600,
        'j' | 'd' => 86_400,
        _ => return None,
    };
    n.checked_mul(mult)
}

fn show_duration(secs: u64) -> String {
    for (unit, size) in [("j", 86_400), ("h", 3600), ("m", 60)] {
        if secs >= size && secs % size == 0 {
            return format!("{}{unit}", secs / size);
        }
    }
    format!("{secs}s")
}

fn yes_no(line: usize, v: &str) -> Result<bool, ActionError> {
    match v.trim().to_lowercase().as_str() {
        "oui" | "yes" | "vrai" | "true" => Ok(true),
        "non" | "no" | "faux" | "false" => Ok(false),
        other => Err(err(line, "item_action__bad_yes_no", other)),
    }
}

/// Vérifie une formule : lisible, et ne cite que des statistiques et des objets de l'univers.
fn check_formula(line: usize, text: &str, stats: &[Stat], items: &[String]) -> Result<String, ActionError> {
    let f = Formula::parse(text).map_err(|e| err(line, e.key, e.detail))?;
    for (who, name) in f.refs() {
        if !stats.iter().any(|s| stat_key(&s.name) == name) {
            return Err(err(line, "formula__unknown_stat", format!("{}.{name}", who.word())));
        }
    }
    if let Some(item) = crate::utility::formula_context::unknown_items(&f.items(), items) {
        return Err(err(line, "formula__unknown_item", item.clone()));
    }
    Ok(f.text().to_string())
}

fn is_numeric(v: &StatValue) -> bool {
    matches!(v, StatValue::I64(_) | StatValue::F64(_))
}

/// Lit le texte d'une action. Texte vide : `None` (l'objet ne s'utilise pas sur quelqu'un).
/// `items` : noms des objets de l'univers (pour `objet("…")`).
pub fn parse_action(text: &str, item_id: ObjectId, universe_id: ObjectId, stats: &[Stat], items: &[String]) -> Result<Option<ItemAction>, ActionError> {
    if text.chars().count() > MAX_ACTION_TEXT {
        return Err(err(0, "item_action__too_long", MAX_ACTION_TEXT.to_string()));
    }
    let mut action = ItemAction { item_id, universe_id, consumed: true, cooldown_secs: 0, condition: None, chance: None, effects: vec![], fail_effects: vec![] };
    let mut any = false;
    for (i, raw) in text.lines().enumerate() {
        let n = i + 1;
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        any = true;
        let Some((head, value)) = line.split_once(':') else {
            return Err(err(n, "item_action__missing_colon", line));
        };
        let (head, value) = (head.trim(), value.trim());
        match head.to_lowercase().as_str() {
            "consommé" | "consomme" | "consumed" => action.consumed = yes_no(n, value)?,
            "recharge" | "cooldown" => {
                let secs = if value == "0" { 0 } else { duration(value).ok_or_else(|| err(n, "item_action__bad_duration", value))? };
                if secs > MAX_COOLDOWN_SECS {
                    return Err(err(n, "item_action__bad_duration", value));
                }
                action.cooldown_secs = secs;
            }
            "condition" => action.condition = Some(check_formula(n, value, stats, items)?),
            "réussite" | "reussite" | "chance" | "success" => action.chance = Some(check_formula(n, value, stats, items)?),
            _ => {
                let (head_rest, quoted) = crate::utility::effect_parser::EffectParser::take_quoted(head).map_err(|d| err(n, "item_action__bad_place", d.detail))?;
                let mut words: Vec<&str> = head_rest.split_whitespace().collect();
                let fail = words.first().is_some_and(|w| matches!(w.to_lowercase().as_str(), "échec" | "echec" | "fail"));
                if fail {
                    words.remove(0);
                }
                let target = words.first().and_then(|w| ActionTarget::from_word(w)).ok_or_else(|| err(n, "item_action__unknown_setting", head))?;
                // `distance` juste après la cible (et son nom) : lieu précis visé de loin.
                let remote = words.len() > 2 && matches!(words[1].to_lowercase().as_str(), "distance" | "remote");
                let stat_name = words[if remote { 2 } else { 1 }..].join(" ");
                let level = match target.level() {
                    Some(base) => {
                        let precise = crate::utility::effect_parser::EffectParser::precise(base.clone(), quoted, remote).map_err(|(_, d)| err(n, "item_action__bad_place", d))?;
                        (precise != base).then_some(precise)
                    }
                    None if quoted.is_some() || remote => return Err(err(n, "item_action__bad_place", head)),
                    None => None,
                };
                let stat = stats
                    .iter()
                    .find(|s| s.name.to_lowercase() == stat_name.to_lowercase())
                    .ok_or_else(|| err(n, "item_action__unknown_stat", stat_name.clone()))?;
                let mut effect = parse_effect(n, target, stat, value, stats, items)?;
                effect.level = level;
                if fail { action.fail_effects.push(effect) } else { action.effects.push(effect) }
            }
        }
    }
    if !any {
        return Ok(None);
    }
    if action.effects.len() + action.fail_effects.len() > MAX_ACTION_EFFECTS {
        return Err(err(0, "item_action__too_many_effects", MAX_ACTION_EFFECTS.to_string()));
    }
    if action.effects.is_empty() && action.fail_effects.is_empty() {
        return Err(err(0, "item_action__no_effect", ""));
    }
    Ok(Some(action))
}

/// `-(1d6 + lanceur.force) immédiat`, `x0.5 10m`, `3 flat 1h`, `+2`.
fn parse_effect(n: usize, target: ActionTarget, stat: &Stat, value: &str, stats: &[Stat], items: &[String]) -> Result<ActionEffect, ActionError> {
    let mut words: Vec<&str> = value.split_whitespace().collect();
    let (mut instant, mut flat, mut duration_secs) = (false, false, None);
    // Mots-clés en fin de ligne, dans n'importe quel ordre.
    while let Some(last) = words.last() {
        let lower = last.to_lowercase();
        if matches!(lower.as_str(), "immédiat" | "immediat" | "instant" | "instantané") {
            instant = true;
        } else if lower == "flat" {
            flat = true;
        } else if let Some(d) = duration(&lower).filter(|_| !lower.contains(|c: char| c == '(' || c == ')')) {
            if d == 0 || d > MAX_EFFECT_SECS {
                return Err(err(n, "item_action__bad_duration", *last));
            }
            duration_secs = Some(d);
        } else {
            break;
        }
        words.pop();
    }
    let mut amount = words.join(" ");
    // Valeur imposée : `=formule`, ou `vrai` / `faux` pour un booléen.
    let bool_word = match amount.to_lowercase().as_str() {
        "vrai" | "true" | "oui" | "yes" => Some("vrai"),
        "faux" | "false" | "non" | "no" => Some("faux"),
        _ => None,
    };
    let set = amount.starts_with('=') || (bool_word.is_some() && matches!(stat.base_value, StatValue::Bool(_)));
    if set {
        if flat {
            return Err(err(n, "item_action__set_mixed", stat.name.clone()));
        }
        amount = match amount.strip_prefix('=') {
            Some(rest) => rest.trim().to_string(),
            None => bool_word.unwrap_or_default().to_string(),
        };
        if amount.is_empty() {
            return Err(err(n, "item_action__missing_value", stat.name.clone()));
        }
        let amount = check_formula(n, &amount, stats, items)?;
        if instant && duration_secs.is_some() {
            return Err(err(n, "item_action__instant_mixed", stat.name.clone()));
        }
        if instant && !target.is_character() {
            return Err(err(n, "item_action__instant_on_place", target.word()));
        }
        let mode = if instant { EffectMode::Assign } else { EffectMode::Set };
        return Ok(ActionEffect { target, stat_id: stat._id, mode, amount, duration_secs, level: None });
    }
    if !is_numeric(&stat.base_value) {
        return Err(err(n, "item_action__stat_not_numeric", stat.name.clone()));
    }
    let multiplier = amount.starts_with(['x', 'X', '×']) && !amount.chars().nth(1).is_some_and(|c| c.is_alphabetic());
    if multiplier {
        amount = amount.chars().skip(1).collect::<String>().trim().to_string();
    }
    if amount.is_empty() {
        return Err(err(n, "item_action__missing_value", stat.name.clone()));
    }
    let amount = check_formula(n, &amount, stats, items)?;
    let mode = match (instant, multiplier, flat) {
        (true, false, false) => EffectMode::Instant,
        (true, _, _) => return Err(err(n, "item_action__instant_mixed", stat.name.clone())),
        (false, true, true) => return Err(err(n, "item_action__flat_multiplier", stat.name.clone())),
        (false, true, false) => EffectMode::Multiplier,
        (false, false, true) => EffectMode::Flats,
        (false, false, false) => EffectMode::Base,
    };
    if mode == EffectMode::Instant {
        if !target.is_character() {
            return Err(err(n, "item_action__instant_on_place", target.word()));
        }
        if duration_secs.is_some() {
            return Err(err(n, "item_action__instant_mixed", stat.name.clone()));
        }
    }
    Ok(ActionEffect { target, stat_id: stat._id, mode, amount, duration_secs, level: None })
}

fn effect_line(e: &ActionEffect, stats: &[Stat], fail: bool) -> String {
    let stat = stats.iter().find(|s| s._id == e.stat_id).map(|s| s.name.as_str()).unwrap_or("?");
    let value = match e.mode {
        EffectMode::Multiplier => format!("x{}", e.amount),
        EffectMode::Flats => format!("{} flat", e.amount),
        EffectMode::Instant => format!("{} immédiat", e.amount),
        EffectMode::Base => e.amount.clone(),
        EffectMode::Set => format!("={}", e.amount),
        EffectMode::Assign => format!("={} immédiat", e.amount),
    };
    let duration = e.duration_secs.map(|d| format!(" {}", show_duration(d))).unwrap_or_default();
    let target = match &e.level {
        Some(level) => crate::item::service::level_word(level),
        None => e.target.word().to_string(),
    };
    format!("{}{target} {stat}: {value}{duration}", if fail { "échec " } else { "" })
}

/// Texte d'une action, relu tel quel par [`parse_action`].
pub fn action_text(a: &ItemAction, stats: &[Stat]) -> String {
    let mut lines = vec![format!("consommé: {}", if a.consumed { "oui" } else { "non" })];
    if a.cooldown_secs > 0 {
        lines.push(format!("recharge: {}", show_duration(a.cooldown_secs)));
    }
    if let Some(c) = &a.condition {
        lines.push(format!("condition: {c}"));
    }
    if let Some(c) = &a.chance {
        lines.push(format!("réussite: {c}"));
    }
    lines.extend(a.effects.iter().map(|e| effect_line(e, stats, false)));
    lines.extend(a.fail_effects.iter().map(|e| effect_line(e, stats, true)));
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stat(name: &str, base: StatValue) -> Stat {
        Stat { _id: ObjectId::new(), universe_id: ObjectId::new(), name: name.into(), base_value: base, formula: None, min: None, max: None, modifiers: vec![], hidden: false }
    }

    fn stats() -> Vec<Stat> {
        vec![
            stat("Points de vie", StatValue::I64(20)),
            stat("force", StatValue::I64(3)),
            stat("speed", StatValue::F64(3.0)),
            stat("classe", StatValue::String("mage".into())),
            stat("Franchissement", StatValue::Bool(false)),
        ]
    }

    fn parse(text: &str) -> Result<Option<ItemAction>, ActionError> {
        parse_action(text, ObjectId::new(), ObjectId::new(), &stats(), &[])
    }

    #[test]
    fn a_full_action_is_read_and_rewritten() {
        let st = stats();
        let text = "# Épée\nconsommé: non\nrecharge: 90s\ncondition: lanceur.force >= 2 et lanceur.classe != \"barde\"\nréussite: 60 + lanceur.force * 5\ncible Points de vie: -(1d6 + lanceur.force) immédiat\nlocal speed: x0.5 10m\nlanceur force: +1 1h\nlieu force: 2 flat\néchec lanceur points de vie: -2 immédiat";
        let a = parse_action(text, ObjectId::new(), ObjectId::new(), &st, &[]).unwrap().unwrap();
        assert!(!a.consumed);
        assert_eq!(a.cooldown_secs, 90);
        assert_eq!(a.chance.as_deref(), Some("60 + lanceur.force * 5"));
        assert_eq!(a.effects.len(), 4);
        assert_eq!(a.effects[0], ActionEffect { target: ActionTarget::Target, stat_id: st[0]._id, mode: EffectMode::Instant, amount: "-(1d6 + lanceur.force)".into(), duration_secs: None, level: None });
        assert_eq!((a.effects[1].target, a.effects[1].mode, a.effects[1].amount.as_str(), a.effects[1].duration_secs), (ActionTarget::Area, EffectMode::Multiplier, "0.5", Some(600)));
        assert_eq!((a.effects[2].mode, a.effects[2].duration_secs), (EffectMode::Base, Some(3600)));
        assert_eq!((a.effects[3].target, a.effects[3].mode), (ActionTarget::Place, EffectMode::Flats));
        assert_eq!(a.fail_effects.len(), 1);
        let again = action_text(&a, &st);
        // Lieux et salons précis, relus tels quels.
        let precise = "salon \"forge\" force: +1 1h\nsalon \"Carca/forge\" distance force: +2\nlieu \"Carca\" force: 1 flat\nsalon force: +1";
        let p = parse_action(precise, ObjectId::new(), ObjectId::new(), &st, &[]).unwrap().unwrap();
        assert_eq!(p.effects[0].level, Some(ModifierLevel::Salon { place: None, name: Some("forge".into()), remote: false }));
        assert_eq!(p.effects[1].level, Some(ModifierLevel::Salon { place: Some("Carca".into()), name: Some("forge".into()), remote: true }));
        assert_eq!(p.effects[2].level, Some(ModifierLevel::NamedPlace { place: "Carca".into(), remote: false }));
        assert_eq!((p.effects[3].target, p.effects[3].level.clone()), (ActionTarget::Salon, None));
        let back = action_text(&p, &st);
        assert!(back.contains("salon \"Carca/forge\" distance force: +2") && back.contains("lieu \"Carca\" force: 1 flat"), "{back}");
        assert_eq!(parse_action(&back, ObjectId::new(), ObjectId::new(), &st, &[]).unwrap().unwrap().effects, p.effects);
        assert_eq!(parse("lieu distance force: +1").unwrap_err().key, "item_action__bad_place");
        assert_eq!(parse("cible \"Carca\" force: +1").unwrap_err().key, "item_action__bad_place");
        assert!(again.contains("recharge: 90s") && again.contains("local speed: x0.5 10m") && again.contains("échec lanceur Points de vie: -2 immédiat"), "{again}");
        let reread = parse_action(&again, a.item_id, a.universe_id, &st, &[]).unwrap().unwrap();
        assert_eq!(reread, a);
    }

    #[test]
    fn booleans_texts_and_numbers_can_be_imposed() {
        let st = stats();
        let a = parse_action("lanceur Franchissement: vrai 30s\ncible classe: =\"grand mage\" 1h\nlanceur force: =10 immédiat\ncible Franchissement: faux immédiat", ObjectId::new(), ObjectId::new(), &st, &[]).unwrap().unwrap();
        let got: Vec<_> = a.effects.iter().map(|e| (e.mode, e.amount.as_str(), e.duration_secs)).collect();
        assert_eq!(got, vec![(EffectMode::Set, "vrai", Some(30)), (EffectMode::Set, "\"grand mage\"", Some(3600)), (EffectMode::Assign, "10", None), (EffectMode::Assign, "faux", None)]);
        assert_eq!(parse_action(&action_text(&a, &st), a.item_id, a.universe_id, &st, &[]).unwrap().unwrap(), a);
        // Booléen ou texte sans valeur imposée : refusé, avec la cause.
        assert_eq!(parse("lanceur Franchissement: +1").unwrap_err().key, "item_action__stat_not_numeric");
        assert_eq!(parse("cible classe: mage").unwrap_err().key, "item_action__stat_not_numeric");
        assert_eq!(parse("lanceur Franchissement: vrai flat").unwrap_err().key, "item_action__set_mixed");
        assert_eq!(parse("lieu force: =3 immédiat").unwrap_err().key, "item_action__instant_on_place");
    }

    #[test]
    fn defaults_and_empty_text() {
        assert_eq!(parse("").unwrap(), None);
        assert_eq!(parse("# rien\n\n").unwrap(), None);
        let st = stats();
        let a = parse_action("cible force: 1", ObjectId::new(), ObjectId::new(), &st, &[]).unwrap().unwrap();
        assert!(a.consumed && a.cooldown_secs == 0 && a.condition.is_none() && a.chance.is_none());
        assert_eq!(action_text(&a, &st), "consommé: oui\ncible force: 1");
    }

    #[test]
    fn mistakes_name_their_line() {
        let e = |t: &str| parse(t).unwrap_err();
        assert_eq!(e("consommé: peut-être"), err(1, "item_action__bad_yes_no", "peut-être"));
        assert_eq!(e("cible force: 1\nvoisin force: 1").line, 2);
        assert_eq!(e("voisin force: 1").key, "item_action__unknown_setting");
        assert_eq!(e("cible mana: 1").key, "item_action__unknown_stat");
        assert_eq!(e("cible classe: 1").key, "item_action__stat_not_numeric");
        assert_eq!(e("cible force 1").key, "item_action__missing_colon");
        assert_eq!(e("cible force: immédiat").key, "item_action__missing_value");
        assert_eq!(e("cible force: 1d6 + lanceur.mana").key, "formula__unknown_stat");
        assert_eq!(e("cible force: 1 +").key, "formula__incomplete");
        assert_eq!(e("local force: 1 immédiat").key, "item_action__instant_on_place");
        assert_eq!(e("cible force: 1 immédiat 10m").key, "item_action__instant_mixed");
        assert_eq!(e("cible force: x2 flat").key, "item_action__flat_multiplier");
        assert_eq!(e("recharge: bientôt").key, "item_action__bad_duration");
        assert_eq!(e("recharge: 31j").key, "item_action__bad_duration");
        assert_eq!(e("condition: lanceur.force > 1").key, "item_action__no_effect");
        assert_eq!(e(&"cible force: 1\n".repeat(21)).key, "item_action__too_many_effects");
    }

    #[test]
    fn durations() {
        assert_eq!(duration("30s"), Some(30));
        assert_eq!(duration("5m"), Some(300));
        assert_eq!(duration("2j"), Some(172_800));
        assert_eq!(duration("1d"), Some(86_400));
        assert_eq!(duration("d"), None);
        assert_eq!(show_duration(7200), "2h");
        assert_eq!(show_duration(90), "90s");
    }

    #[test]
    fn native_variables_and_cited_items_are_checked() {
        let st = stats();
        let text = "condition: objet(\"Barque\") >= 1 et groupe >= 2 et non en_route et lieu = \"Port\"\ncible force: +(presents + heure) immédiat";
        assert!(parse_action(text, ObjectId::new(), ObjectId::new(), &st, &["barque".to_string()]).unwrap().is_some());
        let e = parse_action(text, ObjectId::new(), ObjectId::new(), &st, &[]).unwrap_err();
        assert_eq!((e.line, e.key), (1, "formula__unknown_item"));
    }
}
