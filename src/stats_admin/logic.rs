//! Règles pures de l'éditeur de statistiques (`docs/activity/STATS_SPEC.md`) : nom, type,
//! valeurs, bornes, protection de `speed`, usages. Aucune entrée/sortie : tout est testé ici.

use mongodb::bson::oid::ObjectId;
use serde::{Deserialize, Serialize};

use crate::database::stats::{Stat, StatValue, SPEED_STAT};

/// Longueur maximale d'un nom de statistique (en caractères).
pub const MAX_STAT_NAME: usize = 32;
/// Longueur maximale d'une valeur de base texte.
pub const MAX_TEXT_VALUE: usize = 200;

/// Type d'une statistique, tel que l'admin le choisit (`StatValue` sans la valeur).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, poise::ChoiceParameter)]
#[serde(rename_all = "lowercase")]
pub enum StatKind {
    #[name = "stat_kind_int"]
    Int,
    #[name = "stat_kind_float"]
    Float,
    #[name = "stat_kind_text"]
    Text,
    #[name = "stat_kind_bool"]
    Bool,
}

impl StatKind {
    pub fn of(v: &StatValue) -> Self {
        match v {
            StatValue::I64(_) => StatKind::Int,
            StatValue::F64(_) => StatKind::Float,
            StatValue::String(_) => StatKind::Text,
            StatValue::Bool(_) => StatKind::Bool,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            StatKind::Int => "int",
            StatKind::Float => "float",
            StatKind::Text => "text",
            StatKind::Bool => "bool",
        }
    }

    /// Clé Fluent du nom du type (Discord et activité).
    pub fn label_key(self) -> &'static str {
        match self {
            StatKind::Int => "stat_kind_int",
            StatKind::Float => "stat_kind_float",
            StatKind::Text => "stat_kind_text",
            StatKind::Bool => "stat_kind_bool",
        }
    }

    /// Seuls les types numériques ont des bornes (la résolution ignore les autres).
    pub fn is_numeric(self) -> bool {
        matches!(self, StatKind::Int | StatKind::Float)
    }
}

/// Une statistique telle que l'admin la demande, avant contrôle par [`check_draft`].
#[derive(Debug, Clone, PartialEq)]
pub struct StatDraft {
    pub name: String,
    pub kind: StatKind,
    pub base: StatValue,
    pub min: Option<StatValue>,
    pub max: Option<StatValue>,
    /// Cachée aux joueurs ; `None` : inchangé (visible à la création).
    pub hidden: Option<bool>,
}

/// Lettres (tous alphabets), chiffres, espaces, `_`, `-`, `'` ; 1 à [`MAX_STAT_NAME`] caractères.
/// `:` (séparateur du parseur d'effets), `#` (commentaire) et retours à la ligne sont exclus.
pub fn valid_stat_name(name: &str) -> bool {
    let n = name.chars().count();
    n > 0
        && n <= MAX_STAT_NAME
        && name.trim() == name
        && name.chars().all(|c| c.is_alphanumeric() || c == ' ' || c == '_' || c == '-' || c == '\'')
}

/// Deux noms s'écrivent pareil dans une formule (« Flux  énergie », `flux_énergie`) : une condition ne
/// saurait plus laquelle lire (audit n°8, F3).
pub fn same_key(a: &str, b: &str) -> bool {
    crate::utility::formula::stat_key(a) == crate::utility::formula::stat_key(b)
}

/// Deux noms désignent la même statistique (comparaison sans casse).
pub fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// La statistique de vitesse des voyages (nom exact).
pub fn is_speed(name: &str) -> bool {
    name == SPEED_STAT
}

/// Valeur de base, contrôlée pour son type (décimaux finis, texte borné).
fn checked(v: StatValue) -> Result<StatValue, &'static str> {
    match &v {
        StatValue::F64(f) if !f.is_finite() => Err("stat_admin__invalid_value"),
        StatValue::String(s) if s.chars().count() > MAX_TEXT_VALUE => Err("stat_admin__invalid_value"),
        _ => Ok(v),
    }
}

/// Valeur JSON (activité) du type demandé. Un entier écrit `3.0` est refusé pour `int`.
pub fn value_from_json(kind: StatKind, v: &serde_json::Value) -> Result<StatValue, &'static str> {
    let bad = "stat_admin__invalid_value";
    checked(match kind {
        StatKind::Int => StatValue::I64(v.as_i64().ok_or(bad)?),
        StatKind::Float => StatValue::F64(v.as_f64().ok_or(bad)?),
        StatKind::Text => StatValue::String(v.as_str().ok_or(bad)?.trim().to_string()),
        StatKind::Bool => StatValue::Bool(v.as_bool().ok_or(bad)?),
    })
}

/// Borne JSON : `null`/absente = pas de borne ; refusée pour un type non numérique.
pub fn bound_from_json(kind: StatKind, v: Option<&serde_json::Value>) -> Result<Option<StatValue>, &'static str> {
    match v {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(_) if !kind.is_numeric() => Err("stat_admin__bounds_numeric_only"),
        Some(v) => value_from_json(kind, v).map(Some),
    }
}

/// Valeur saisie dans une commande. Booléens : `true/false`, `vrai/faux`, `oui/non`, `1/0`.
/// Décimaux : la virgule est acceptée (`2,5`).
pub fn value_from_text(kind: StatKind, s: &str) -> Result<StatValue, &'static str> {
    let bad = "stat_admin__invalid_value";
    let s = s.trim();
    checked(match kind {
        StatKind::Int => StatValue::I64(s.parse().map_err(|_| bad)?),
        StatKind::Float => StatValue::F64(s.replace(',', ".").parse().map_err(|_| bad)?),
        StatKind::Text => StatValue::String(s.to_string()),
        StatKind::Bool => StatValue::Bool(match s.to_lowercase().as_str() {
            "true" | "vrai" | "oui" | "yes" | "1" => true,
            "false" | "faux" | "non" | "no" | "0" => false,
            _ => return Err(bad),
        }),
    })
}

/// Borne saisie dans une commande : `-` (ou `aucun`, `none`, vide) retire la borne.
pub fn bound_from_text(kind: StatKind, s: &str) -> Result<Option<StatValue>, &'static str> {
    let s = s.trim();
    if matches!(s.to_lowercase().as_str(), "" | "-" | "aucun" | "aucune" | "none" | "∞") {
        return Ok(None);
    }
    if !kind.is_numeric() {
        return Err("stat_admin__bounds_numeric_only");
    }
    value_from_text(kind, s).map(Some)
}

/// Conversion d'une valeur vers un type : identique, ou `int` ↔ `float` (arrondi vers `int`).
pub fn convert(v: &StatValue, kind: StatKind) -> Option<StatValue> {
    match (v, kind) {
        (StatValue::I64(i), StatKind::Float) => Some(StatValue::F64(*i as f64)),
        (StatValue::F64(f), StatKind::Int) if f.is_finite() => Some(StatValue::I64(f.round() as i64)),
        (v, k) if StatKind::of(v) == k => Some(v.clone()),
        _ => None,
    }
}

/// Brouillon d'une création depuis l'activité.
pub fn draft_from_json(name: &str, kind: StatKind, base: &serde_json::Value, min: Option<&serde_json::Value>, max: Option<&serde_json::Value>) -> Result<StatDraft, &'static str> {
    Ok(StatDraft {
        name: name.trim().to_string(),
        kind,
        base: value_from_json(kind, base)?,
        min: bound_from_json(kind, min)?,
        max: bound_from_json(kind, max)?,
        hidden: None,
    })
}

/// Brouillon d'une modification depuis Discord : une option absente garde la valeur actuelle
/// (convertie si le type change entre `int` et `float`).
pub fn edit_draft(current: &Stat, name: Option<&str>, kind: Option<StatKind>, base: Option<&str>, min: Option<&str>, max: Option<&str>) -> Result<StatDraft, &'static str> {
    let kind = kind.unwrap_or_else(|| StatKind::of(&current.base_value));
    let keep = |v: &Option<StatValue>| -> Result<Option<StatValue>, &'static str> {
        match v {
            None => Ok(None),
            Some(_) if !kind.is_numeric() => Ok(None),
            Some(v) => convert(v, kind).map(Some).ok_or("stat_admin__type_locked"),
        }
    };
    Ok(StatDraft {
        name: name.map(|n| n.trim().to_string()).unwrap_or_else(|| current.name.clone()),
        kind,
        base: match base {
            Some(b) => value_from_text(kind, b)?,
            None => convert(&current.base_value, kind).ok_or("stat_admin__type_locked")?,
        },
        min: match min {
            Some(m) => bound_from_text(kind, m)?,
            None => keep(&current.min)?,
        },
        max: match max {
            Some(m) => bound_from_text(kind, m)?,
            None => keep(&current.max)?,
        },
        hidden: None,
    })
}

/// Contrôle complet d'un brouillon. `current` : la statistique modifiée (`None` à la création) ;
/// `all` : toutes les statistiques de l'univers (la modifiée comprise).
pub fn check_draft(draft: &StatDraft, current: Option<&Stat>, all: &[Stat]) -> Result<(), &'static str> {
    if !valid_stat_name(&draft.name) {
        return Err("stat_admin__invalid_name");
    }
    if StatKind::of(&draft.base) != draft.kind {
        return Err("stat_admin__invalid_value");
    }
    checked(draft.base.clone())?;
    if let Some(cur) = current {
        if is_speed(&cur.name) && draft.name != cur.name {
            return Err("stat_admin__speed_protected");
        }
        let old = StatKind::of(&cur.base_value);
        if old != draft.kind && !(old.is_numeric() && draft.kind.is_numeric()) {
            return Err("stat_admin__type_locked");
        }
    }
    if same_name(&draft.name, SPEED_STAT) && !is_speed(&draft.name) {
        return Err("stat_admin__speed_name");
    }
    if is_speed(&draft.name) && !draft.kind.is_numeric() {
        return Err("stat_admin__speed_numeric");
    }
    let current_id = current.map(|c| c._id);
    if all.iter().any(|s| Some(s._id) != current_id && same_key(&s.name, &draft.name)) {
        return Err("stat_admin__name_taken");
    }
    for bound in [&draft.min, &draft.max].into_iter().flatten() {
        if !draft.kind.is_numeric() {
            return Err("stat_admin__bounds_numeric_only");
        }
        if StatKind::of(bound) != draft.kind {
            return Err("stat_admin__invalid_value");
        }
        checked(bound.clone())?;
    }
    if let (Some(min), Some(max)) = (&draft.min, &draft.max) {
        if min.as_f64() > max.as_f64() {
            return Err("stat_admin__min_above_max");
        }
    }
    if draft.kind.is_numeric() {
        let base = draft.base.as_f64();
        if draft.min.as_ref().is_some_and(|m| base < m.as_f64()) || draft.max.as_ref().is_some_and(|m| base > m.as_f64()) {
            return Err("stat_admin__base_out_of_bounds");
        }
    }
    Ok(())
}

/// Valeur réglée pour un personnage : du type de la statistique et dans ses bornes.
pub fn check_value(stat: &Stat, value: &StatValue) -> Result<(), &'static str> {
    if !stat.hidden {
        return Err("stat_admin__not_hidden");
    }
    if StatKind::of(value) != StatKind::of(&stat.base_value) {
        return Err("stat_admin__invalid_value");
    }
    checked(value.clone())?;
    if StatKind::of(value).is_numeric() {
        let v = value.as_f64();
        if stat.min.as_ref().is_some_and(|m| v < m.as_f64()) || stat.max.as_ref().is_some_and(|m| v > m.as_f64()) {
            return Err("stat_admin__value_out_of_bounds");
        }
    }
    Ok(())
}

/// Valeur lisible (journal, Discord) ; `—` pour une borne absente.
pub fn display_value(v: Option<&StatValue>) -> String {
    match v {
        None => "—".into(),
        Some(StatValue::I64(i)) => i.to_string(),
        Some(StatValue::F64(f)) => f.to_string(),
        Some(StatValue::String(s)) => s.clone(),
        Some(StatValue::Bool(b)) => b.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Impact d'une modification sur les fiches
// ---------------------------------------------------------------------------

/// Personnage qui garde sa propre valeur (sa copie) : il ne suit pas la nouvelle base.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OwnValue {
    pub name: String,
    pub value: StatValue,
    /// Sa valeur sort des nouvelles bornes : la valeur finale sera ramenée dans les bornes.
    pub clamped: bool,
}

/// Qui suit la nouvelle base, qui garde la sienne. Aucune valeur de personnage n'est modifiée.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct BaseImpact {
    /// Triés par nom (sans casse).
    pub keep: Vec<OwnValue>,
    /// Personnages sans copie : ils suivent la base de l'univers.
    pub follow: usize,
}

/// La modification compte pour les fiches : base, type ou bornes changés (pas un simple renommage).
pub fn base_matters(before: &Stat, after: &Stat) -> bool {
    before.base_value != after.base_value || before.min != after.min || before.max != after.max
}

/// Impact sur les personnages `(nom, valeur propre éventuelle)` de la statistique `after`.
pub fn base_impact(characters: &[(String, Option<StatValue>)], after: &Stat) -> BaseImpact {
    let numeric = StatKind::of(&after.base_value).is_numeric();
    let outside = |v: &StatValue| {
        let x = v.as_f64();
        numeric && (after.min.as_ref().is_some_and(|m| x < m.as_f64()) || after.max.as_ref().is_some_and(|m| x > m.as_f64()))
    };
    let mut keep: Vec<OwnValue> = characters
        .iter()
        .filter_map(|(name, v)| v.as_ref().map(|v| OwnValue { name: name.clone(), value: v.clone(), clamped: outside(v) }))
        .collect();
    keep.sort_by_key(|o| o.name.to_lowercase());
    BaseImpact { follow: characters.len() - keep.len(), keep }
}

/// Liste lisible, tronquée : `limit` éléments puis le nombre restant.
pub fn truncated<T: Clone>(list: &[T], limit: usize) -> (Vec<T>, usize) {
    (list.iter().take(limit).cloned().collect(), list.len().saturating_sub(limit))
}

// ---------------------------------------------------------------------------
// Usages
// ---------------------------------------------------------------------------

/// Un modificateur, réduit à ce qui compte ici.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModRef {
    pub stat_id: ObjectId,
    /// Fin (secondes UNIX) ; `None` : permanent.
    pub end: Option<u64>,
}

impl ModRef {
    fn active_on(&self, stat_id: ObjectId, now: u64) -> bool {
        self.stat_id == stat_id && self.end.is_none_or(|e| now < e)
    }
}

/// Copie d'une statistique dans une fiche : `(_id, nom)`.
#[derive(Debug, Clone, PartialEq)]
pub struct CharacterScan {
    pub copies: Vec<(Option<ObjectId>, String)>,
    pub modifiers: Vec<ModRef>,
}

/// Tout ce qui peut viser une statistique dans un univers, lu une fois pour toutes les
/// statistiques (liste) ou pour une seule (suppression).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsageScan {
    /// `(nom de l'objet, stat_id de ses effets)`.
    pub items: Vec<(String, Vec<ObjectId>)>,
    pub characters: Vec<CharacterScan>,
    pub places: Vec<Vec<ModRef>>,
    pub areas: Vec<Vec<ModRef>>,
    pub roads: Vec<Vec<ModRef>>,
    pub stats: Vec<Vec<ModRef>>,
}

/// Modificateurs actifs qui visent une statistique, par porteur.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ModifierUses {
    pub characters: usize,
    pub places: usize,
    pub areas: usize,
    pub roads: usize,
    pub stats: usize,
}

impl ModifierUses {
    pub fn total(&self) -> usize {
        self.characters + self.places + self.areas + self.roads + self.stats
    }
}

/// Usages d'une statistique (voir la spécification, « Suppression »).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct StatUses {
    /// Objets dont un effet vise la statistique (noms triés).
    pub items: Vec<String>,
    /// Modificateurs actifs.
    pub modifiers: ModifierUses,
    /// Fiches qui ont une copie de la statistique (valeurs perdues à la suppression, non bloquant).
    pub character_values: usize,
}

impl StatUses {
    /// Une suppression non forcée est refusée.
    pub fn blocking(&self) -> bool {
        !self.items.is_empty() || self.modifiers.total() > 0
    }
}

/// Usages de la statistique `(stat_id, name)` à l'instant `now`.
pub fn uses_of(scan: &UsageScan, stat_id: ObjectId, name: &str, now: u64) -> StatUses {
    let count = |holders: &[Vec<ModRef>]| holders.iter().flatten().filter(|m| m.active_on(stat_id, now)).count();
    let mut items: Vec<String> = scan.items.iter().filter(|(_, ids)| ids.contains(&stat_id)).map(|(n, _)| n.clone()).collect();
    items.sort_by_key(|n| n.to_lowercase());
    StatUses {
        items,
        modifiers: ModifierUses {
            characters: scan.characters.iter().flat_map(|c| &c.modifiers).filter(|m| m.active_on(stat_id, now)).count(),
            places: count(&scan.places),
            areas: count(&scan.areas),
            roads: count(&scan.roads),
            stats: count(&scan.stats),
        },
        character_values: scan.characters.iter().filter(|c| c.copies.iter().any(|(id, n)| *id == Some(stat_id) || n == name)).count(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn stat(name: &str, base: StatValue, min: Option<StatValue>, max: Option<StatValue>) -> Stat {
        Stat { _id: ObjectId::new(), universe_id: ObjectId::new(), name: name.into(), base_value: base, formula: None, min, max, modifiers: vec![], hidden: false }
    }

    fn draft(name: &str, base: StatValue, min: Option<StatValue>, max: Option<StatValue>) -> StatDraft {
        StatDraft { name: name.into(), kind: StatKind::of(&base), base, min, max, hidden: None }
    }

    #[test]
    fn names_are_checked() {
        for ok in ["Force", "Points de vie", "PV_max", "Charisme-2", "Agilité", "L'esprit", "力"] {
            assert!(valid_stat_name(ok), "{ok}");
        }
        for bad in ["", " Force", "Force ", "For:ce", "#PV", "a\nb", "Force!", &"a".repeat(MAX_STAT_NAME + 1)] {
            assert!(!valid_stat_name(bad), "{bad:?}");
        }
        assert!(valid_stat_name(&"é".repeat(MAX_STAT_NAME)), "counted in characters");
    }

    #[test]
    fn names_are_unique_without_case() {
        let all = vec![stat("Force", StatValue::I64(1), None, None), stat("speed", StatValue::I64(3), None, None)];
        assert_eq!(check_draft(&draft("force", StatValue::I64(1), None, None), None, &all), Err("stat_admin__name_taken"));
        assert_eq!(check_draft(&draft("Agilité", StatValue::I64(1), None, None), None, &all), Ok(()));
        // La statistique modifiée ne se gêne pas elle-même (changement de casse permis).
        assert_eq!(check_draft(&draft("FORCE", StatValue::I64(2), None, None), Some(&all[0]), &all), Ok(()));
        assert_eq!(check_draft(&draft("Force", StatValue::I64(2), None, None), Some(&all[0]), &all), Ok(()));
    }

    #[test]
    fn speed_is_protected() {
        let speed = stat(SPEED_STAT, StatValue::I64(3), Some(StatValue::I64(0)), Some(StatValue::I64(999)));
        let all = vec![speed.clone()];
        assert_eq!(check_draft(&draft("vitesse", StatValue::I64(3), None, None), Some(&speed), &all), Err("stat_admin__speed_protected"));
        assert_eq!(check_draft(&draft(SPEED_STAT, StatValue::String("x".into()), None, None), Some(&speed), &all), Err("stat_admin__type_locked"));
        // Retirer le maximum, passer en décimal : permis.
        assert_eq!(check_draft(&draft(SPEED_STAT, StatValue::I64(5), Some(StatValue::I64(0)), None), Some(&speed), &all), Ok(()));
        assert_eq!(check_draft(&draft(SPEED_STAT, StatValue::F64(4.5), None, None), Some(&speed), &all), Ok(()));
        // Une variante de casse de `speed` est refusée ; `speed` créée seulement numérique.
        assert_eq!(check_draft(&draft("Speed", StatValue::I64(3), None, None), None, &[]), Err("stat_admin__speed_name"));
        assert_eq!(check_draft(&draft(SPEED_STAT, StatValue::Bool(true), None, None), None, &[]), Err("stat_admin__speed_numeric"));
        assert_eq!(check_draft(&draft(SPEED_STAT, StatValue::I64(3), None, None), None, &all), Err("stat_admin__name_taken"));
        assert_eq!(check_draft(&draft(SPEED_STAT, StatValue::I64(3), None, None), None, &[]), Ok(()));
    }

    #[test]
    fn bounds_and_base_are_consistent() {
        let d = |base, min, max| check_draft(&draft("PV", base, min, max), None, &[]);
        assert_eq!(d(StatValue::I64(5), Some(StatValue::I64(10)), Some(StatValue::I64(1))), Err("stat_admin__min_above_max"));
        assert_eq!(d(StatValue::I64(0), Some(StatValue::I64(1)), None), Err("stat_admin__base_out_of_bounds"));
        assert_eq!(d(StatValue::I64(11), None, Some(StatValue::I64(10))), Err("stat_admin__base_out_of_bounds"));
        assert_eq!(d(StatValue::I64(10), Some(StatValue::I64(10)), Some(StatValue::I64(10))), Ok(()));
        assert_eq!(d(StatValue::F64(0.5), Some(StatValue::F64(0.0)), Some(StatValue::F64(1.0))), Ok(()));
        assert_eq!(d(StatValue::I64(1), Some(StatValue::F64(0.0)), None), Err("stat_admin__invalid_value"), "bounds have the stat's type");
        assert_eq!(d(StatValue::Bool(true), Some(StatValue::I64(0)), None), Err("stat_admin__bounds_numeric_only"));
        assert_eq!(d(StatValue::F64(f64::NAN), None, None), Err("stat_admin__invalid_value"));
        assert_eq!(d(StatValue::F64(1.0), None, Some(StatValue::F64(f64::INFINITY))), Err("stat_admin__invalid_value"));
        assert_eq!(d(StatValue::String("x".repeat(MAX_TEXT_VALUE + 1)), None, None), Err("stat_admin__invalid_value"));
    }

    #[test]
    fn only_numeric_types_change() {
        let force = stat("Force", StatValue::I64(1), None, None);
        let all = vec![force.clone()];
        assert_eq!(check_draft(&draft("Force", StatValue::F64(1.5), None, None), Some(&force), &all), Ok(()));
        assert_eq!(check_draft(&draft("Force", StatValue::String("1".into()), None, None), Some(&force), &all), Err("stat_admin__type_locked"));
        let text = stat("Titre", StatValue::String("Aucun".into()), None, None);
        assert_eq!(check_draft(&draft("Titre", StatValue::Bool(false), None, None), Some(&text), std::slice::from_ref(&text)), Err("stat_admin__type_locked"));
    }

    #[test]
    fn json_values_follow_the_type() {
        assert_eq!(value_from_json(StatKind::Int, &json!(3)), Ok(StatValue::I64(3)));
        assert_eq!(value_from_json(StatKind::Int, &json!(3.5)), Err("stat_admin__invalid_value"));
        assert_eq!(value_from_json(StatKind::Int, &json!("3")), Err("stat_admin__invalid_value"));
        assert_eq!(value_from_json(StatKind::Float, &json!(3)), Ok(StatValue::F64(3.0)));
        assert_eq!(value_from_json(StatKind::Text, &json!("  Noble ")), Ok(StatValue::String("Noble".into())));
        assert_eq!(value_from_json(StatKind::Bool, &json!(true)), Ok(StatValue::Bool(true)));
        assert_eq!(bound_from_json(StatKind::Int, Some(&json!(null))), Ok(None));
        assert_eq!(bound_from_json(StatKind::Int, None), Ok(None));
        assert_eq!(bound_from_json(StatKind::Text, Some(&json!(1))), Err("stat_admin__bounds_numeric_only"));
        let d = draft_from_json(" PV ", StatKind::Int, &json!(10), Some(&json!(0)), None).unwrap();
        assert_eq!(d, StatDraft { name: "PV".into(), kind: StatKind::Int, base: StatValue::I64(10), min: Some(StatValue::I64(0)), max: None, hidden: None });
    }

    #[test]
    fn text_values_follow_the_type() {
        assert_eq!(value_from_text(StatKind::Float, "2,5"), Ok(StatValue::F64(2.5)));
        assert_eq!(value_from_text(StatKind::Float, "inf"), Err("stat_admin__invalid_value"));
        assert_eq!(value_from_text(StatKind::Int, "x"), Err("stat_admin__invalid_value"));
        assert_eq!(value_from_text(StatKind::Bool, "Oui"), Ok(StatValue::Bool(true)));
        assert_eq!(value_from_text(StatKind::Bool, "peut-être"), Err("stat_admin__invalid_value"));
        assert_eq!(bound_from_text(StatKind::Int, "-"), Ok(None));
        assert_eq!(bound_from_text(StatKind::Int, "aucun"), Ok(None));
        assert_eq!(bound_from_text(StatKind::Int, "-5"), Ok(Some(StatValue::I64(-5))));
        assert_eq!(bound_from_text(StatKind::Bool, "1"), Err("stat_admin__bounds_numeric_only"));
    }

    #[test]
    fn a_discord_edit_keeps_what_is_not_given() {
        let speed = stat(SPEED_STAT, StatValue::I64(3), Some(StatValue::I64(0)), Some(StatValue::I64(999)));
        // Retirer le plafond seulement.
        let d = edit_draft(&speed, None, None, None, None, Some("-")).unwrap();
        assert_eq!(d, StatDraft { name: SPEED_STAT.into(), kind: StatKind::Int, base: StatValue::I64(3), min: Some(StatValue::I64(0)), max: None, hidden: None });
        // Passage en décimal : base et bornes converties.
        let d = edit_draft(&speed, None, Some(StatKind::Float), None, None, None).unwrap();
        assert_eq!((d.base, d.min, d.max), (StatValue::F64(3.0), Some(StatValue::F64(0.0)), Some(StatValue::F64(999.0))));
        // Vers texte : la base ne se convertit pas.
        assert_eq!(edit_draft(&speed, None, Some(StatKind::Text), None, None, None), Err("stat_admin__type_locked"));
        let d = edit_draft(&speed, Some(" vitesse "), None, Some("7"), None, None).unwrap();
        assert_eq!((d.name.as_str(), d.base), ("vitesse", StatValue::I64(7)));
    }

    #[test]
    fn conversions_stay_numeric() {
        assert_eq!(convert(&StatValue::F64(2.6), StatKind::Int), Some(StatValue::I64(3)));
        assert_eq!(convert(&StatValue::I64(2), StatKind::Float), Some(StatValue::F64(2.0)));
        assert_eq!(convert(&StatValue::Bool(true), StatKind::Bool), Some(StatValue::Bool(true)));
        assert_eq!(convert(&StatValue::Bool(true), StatKind::Int), None);
    }

    #[test]
    fn the_impact_lists_who_keeps_an_own_value() {
        let before = stat("Force", StatValue::I64(2), Some(StatValue::I64(0)), None);
        let after = Stat { base_value: StatValue::I64(5), max: Some(StatValue::I64(10)), ..before.clone() };
        assert!(base_matters(&before, &after));
        assert!(!base_matters(&before, &Stat { name: "Puissance".into(), ..before.clone() }), "a rename alone does not matter");
        assert!(base_matters(&before, &Stat { base_value: StatValue::F64(2.0), ..before.clone() }), "a type change matters");
        let characters = vec![
            ("bob".to_string(), Some(StatValue::I64(12))),
            ("Alice".to_string(), Some(StatValue::I64(7))),
            ("Chloé".to_string(), None),
            ("Denis".to_string(), None),
        ];
        let i = base_impact(&characters, &after);
        assert_eq!(i.follow, 2);
        assert_eq!(
            i.keep,
            vec![
                OwnValue { name: "Alice".into(), value: StatValue::I64(7), clamped: false },
                OwnValue { name: "bob".into(), value: StatValue::I64(12), clamped: true },
            ]
        );
        let text = stat("Titre", StatValue::String("x".into()), None, None);
        assert!(!base_impact(&[("A".into(), Some(StatValue::String("zzz".into())))], &text).keep[0].clamped);
        assert_eq!(truncated(&[1, 2, 3], 2), (vec![1, 2], 1));
        assert_eq!(truncated(&[1], 15), (vec![1], 0));
    }

    #[test]
    fn uses_count_active_references_only() {
        let (force, other) = (ObjectId::new(), ObjectId::new());
        let now = 1_000;
        let m = |stat_id, end| ModRef { stat_id, end };
        let scan = UsageScan {
            items: vec![("Potion".into(), vec![force]), ("Anneau".into(), vec![other, force]), ("Pain".into(), vec![other])],
            characters: vec![
                CharacterScan { copies: vec![(Some(force), "Force".into())], modifiers: vec![m(force, None), m(force, Some(10))] },
                CharacterScan { copies: vec![(None, "Force".into())], modifiers: vec![] },
                CharacterScan { copies: vec![(Some(other), "Agilité".into())], modifiers: vec![m(other, None)] },
            ],
            places: vec![vec![m(force, Some(2_000))], vec![]],
            areas: vec![vec![m(other, None)]],
            roads: vec![vec![m(force, Some(999))]],
            stats: vec![vec![m(force, None)]],
        };
        let u = uses_of(&scan, force, "Force", now);
        assert_eq!(u.items, vec!["Anneau".to_string(), "Potion".to_string()]);
        assert_eq!(u.modifiers, ModifierUses { characters: 1, places: 1, areas: 0, roads: 0, stats: 1 });
        assert_eq!(u.character_values, 2, "by id or by name");
        assert!(u.blocking());
        let none = uses_of(&UsageScan { characters: scan.characters.clone(), ..Default::default() }, ObjectId::new(), "Charisme", now);
        assert!(!none.blocking());
        // Seules les copies : pas bloquant.
        let only_copies = uses_of(&UsageScan { characters: vec![scan.characters[1].clone()], ..Default::default() }, force, "Force", now);
        assert_eq!((only_copies.blocking(), only_copies.character_values), (false, 1));
    }

    #[test]
    fn hidden_values_have_the_type_and_bounds_of_the_stat() {
        let karma = Stat { hidden: true, ..stat("Karma", StatValue::I64(0), Some(StatValue::I64(-5)), Some(StatValue::I64(5))) };
        assert_eq!(check_value(&karma, &StatValue::I64(-5)), Ok(()));
        assert_eq!(check_value(&karma, &StatValue::I64(6)), Err("stat_admin__value_out_of_bounds"));
        assert_eq!(check_value(&karma, &StatValue::F64(1.0)), Err("stat_admin__invalid_value"));
        assert_eq!(check_value(&Stat { hidden: false, ..karma.clone() }, &StatValue::I64(1)), Err("stat_admin__not_hidden"));
        let mut d = draft(SPEED_STAT, StatValue::I64(3), None, None);
        d.hidden = Some(true);
        assert_eq!(check_draft(&d, None, &[]), Ok(()), "la vitesse peut être cachée");
    }
}

#[cfg(test)]
mod audit8_tests {
    use super::*;

    /// Audit n°8, F3 : un nom qui s'écrit pareil dans une formule est déjà pris.
    #[test]
    fn a_name_is_unique_as_formulas_read_it() {
        let stat = |name: &str| Stat { _id: mongodb::bson::oid::ObjectId::new(), universe_id: mongodb::bson::oid::ObjectId::new(), name: name.into(), base_value: StatValue::I64(0), formula: None, min: None, max: None, modifiers: vec![], hidden: false };
        let draft = |name: &str| StatDraft { name: name.into(), kind: StatKind::Int, base: StatValue::I64(0), min: None, max: None, hidden: None };
        let all = [stat("Flux énergie")];
        for name in ["flux  énergie", "Flux_Énergie", "FLUX ÉNERGIE"] {
            assert_eq!(check_draft(&draft(name), None, &all), Err("stat_admin__name_taken"), "{name}");
        }
        assert_eq!(check_draft(&draft("Flux"), None, &all), Ok(()));
    }
}
