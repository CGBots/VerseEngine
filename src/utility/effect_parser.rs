use mongodb::bson::oid::ObjectId;
use crate::database::modifiers::{Modifier, ModifierType, ModifierLevel};
use crate::database::stats::{get_stat_by_name, StatValue};

pub struct EffectParser;

/// Faute dans un texte d'effets : ligne (à partir de 1), clé Fluent de la cause (`effect__…`) et
/// morceau fautif.
#[derive(Debug, Clone, PartialEq)]
pub struct EffectError {
    pub line: usize,
    pub key: &'static str,
    pub detail: String,
}

impl EffectError {
    fn new(key: &'static str, detail: impl Into<String>) -> Self {
        Self { line: 0, key, detail: detail.into() }
    }

    /// Message complet dans la langue `locale` (« Ligne 2 : … »).
    pub fn message(&self, locale: &str) -> String {
        let mut args = fluent::FluentArgs::new();
        args.set("detail", self.detail.clone());
        let reason = crate::translation::get_by_locale(locale, self.key, None, Some(&args));
        let mut line = fluent::FluentArgs::new();
        line.set("line", self.line as i64);
        line.set("error", reason);
        crate::translation::get_by_locale(locale, "effect__line_error", None, Some(&line))
    }
}

impl std::fmt::Display for EffectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message("fr"))
    }
}

/// Nature d'une statistique, qui fixe les valeurs qu'un effet peut lui donner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StatKind {
    Number,
    Bool,
    Text,
}

impl StatKind {
    pub fn of(v: &StatValue) -> Self {
        match v {
            StatValue::I64(_) | StatValue::F64(_) => StatKind::Number,
            StatValue::Bool(_) => StatKind::Bool,
            StatValue::String(_) => StatKind::Text,
        }
    }
}

/// Ligne d'effet lue, avant le rattachement à sa statistique.
#[derive(Debug, Clone, PartialEq)]
pub struct EffectLine {
    pub stat: String,
    pub value: StatValue,
    pub modifier_type: ModifierType,
    pub duration_secs: Option<u64>,
    pub level: ModifierLevel,
}

impl EffectParser {
    /// Lit un texte d'effets, une ligne par effet (`#` : commentaire).
    /// Syntaxe : `Stat: valeur [durée] [niveau]`, la valeur selon le type de la statistique :
    /// - nombre : `+5`, `-3`, `5`, `x1.2` (ou `*1.2`), `3 flat`, `=10` (valeur imposée) ;
    /// - booléen : `vrai` / `faux` (ou `true`, `false`, `oui`, `non`, `=vrai`…) ;
    /// - texte : `=mage` ou `="grand mage"`.
    ///
    /// Exemples : `Force: +5 10m joueur`, `Vitesse: x1.2 1h local`, `Vol: vrai 30s`,
    /// `Force: +2 1h salon "Carca/forge" distance`.
    pub async fn parse(text: &str, universe_id: ObjectId, source_id: ObjectId) -> Result<Vec<Modifier>, EffectError> {
        let mut modifiers = Vec::new();
        for (i, raw) in text.lines().enumerate() {
            let at = |mut e: EffectError| {
                e.line = i + 1;
                e
            };
            let Some(stat_name) = Self::stat_name(raw).map_err(at)? else { continue };
            let stat = get_stat_by_name(universe_id, &stat_name)
                .await
                .map_err(|_| at(EffectError::new("effect__database", stat_name.clone())))?
                .ok_or_else(|| at(EffectError::new("effect__unknown_stat", stat_name.clone())))?;
            let line = Self::parse_line(raw, StatKind::of(&stat.base_value)).map_err(at)?.expect("non-empty line");
            modifiers.push(Modifier {
                stat_id: stat._id,
                value: line.value,
                modifier_type: line.modifier_type,
                end_timestamp: line.duration_secs,
                source: source_id,
                level: line.level,
            });
        }
        Ok(modifiers)
    }

    /// Nom de la statistique d'une ligne ; `None` pour une ligne vide ou un commentaire.
    fn stat_name(raw: &str) -> Result<Option<String>, EffectError> {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            return Ok(None);
        }
        let (name, _) = line.split_once(':').ok_or_else(|| EffectError::new("effect__missing_colon", line))?;
        let name = name.trim();
        if name.is_empty() {
            return Err(EffectError::new("effect__missing_stat", line));
        }
        Ok(Some(name.to_string()))
    }

    /// Lit une ligne pour une statistique de nature `kind` (pur).
    pub fn parse_line(raw: &str, kind: StatKind) -> Result<Option<EffectLine>, EffectError> {
        let Some(stat) = Self::stat_name(raw)? else { return Ok(None) };
        let rest = raw.trim().split_once(':').map(|(_, r)| r).unwrap_or("");
        let (mut rest, mut quoted) = Self::take_quoted(rest)?;
        let mut words: Vec<String> = rest.split_whitespace().map(str::to_string).collect();
        if words.is_empty() {
            return Err(EffectError::new("effect__missing_value", stat));
        }
        let first = words.remove(0);
        // Texte entre guillemets : la valeur d'une stat texte (`="grand mage"`), sinon le lieu ou
        // le salon du niveau.
        let value_text = if kind == StatKind::Text && first == "=" {
            let t = quoted.take().ok_or_else(|| EffectError::new("effect__text_value", first.clone()))?;
            let (r, q) = Self::take_quoted(&words.join(" "))?;
            rest = r;
            quoted = q;
            words = rest.split_whitespace().map(str::to_string).collect();
            Some(t)
        } else {
            None
        };

        let mut duration = None;
        let mut level = ModifierLevel::Player;
        let mut remote = false;
        let mut flat = false;
        for w in &words {
            let lower = w.to_lowercase();
            if matches!(lower.as_str(), "distance" | "remote") {
                remote = true;
            } else if lower == "flat" {
                flat = true;
            } else if let Some(l) = Self::try_parse_level(&lower) {
                level = l;
            } else if Self::is_duration(&lower) {
                if duration.is_some() {
                    return Err(EffectError::new("effect__two_durations", w.clone()));
                }
                duration = Some(Self::parse_duration_to_seconds(&lower)?);
            } else {
                return Err(EffectError::new("effect__unknown_word", w.clone()));
            }
        }

        let (value, modifier_type) = match (kind, value_text) {
            (StatKind::Text, Some(t)) => (StatValue::String(t), ModifierType::Set),
            (StatKind::Text, None) => match first.strip_prefix('=').filter(|t| !t.is_empty()) {
                Some(t) => (StatValue::String(t.to_string()), ModifierType::Set),
                None => return Err(EffectError::new("effect__text_value", first)),
            },
            (StatKind::Bool, _) => match Self::parse_bool(first.strip_prefix('=').unwrap_or(&first)) {
                Some(b) => (StatValue::Bool(b), ModifierType::Set),
                None => return Err(EffectError::new("effect__bool_value", first)),
            },
            (StatKind::Number, _) => Self::parse_value(&first, flat)?,
        };
        if flat && modifier_type != ModifierType::Flats {
            return Err(EffectError::new("effect__flat_misplaced", first_or(&value)));
        }
        let level = Self::precise(level, quoted, remote).map_err(|(key, detail)| EffectError::new(key, detail))?;
        Ok(Some(EffectLine { stat, value, modifier_type, duration_secs: duration, level }))
    }

    fn parse_bool(s: &str) -> Option<bool> {
        match s.to_lowercase().as_str() {
            "vrai" | "true" | "oui" | "yes" | "1" => Some(true),
            "faux" | "false" | "non" | "no" | "0" => Some(false),
            _ => None,
        }
    }

    fn try_parse_level(s: &str) -> Option<ModifierLevel> {
        match s.to_lowercase().as_str() {
            "joueur" | "player" => Some(ModifierLevel::Player),
            "lieu" | "place" => Some(ModifierLevel::Place),
            "local" | "area" => Some(ModifierLevel::Area),
            "salon" | "channel" => Some(ModifierLevel::Salon { place: None, name: None, remote: false }),
            "univers" | "universe" => Some(ModifierLevel::Universe),
            _ => None,
        }
    }

    /// Retire le premier texte entre guillemets de `s` : `(reste, texte)`.
    pub fn take_quoted(s: &str) -> Result<(String, Option<String>), EffectError> {
        let Some(open) = s.find('"') else { return Ok((s.to_string(), None)) };
        let rest = &s[open + 1..];
        let close = rest.find('"').ok_or_else(|| EffectError::new("effect__unclosed_quote", ""))?;
        let quoted = rest[..close].trim().to_string();
        if quoted.is_empty() {
            return Err(EffectError::new("effect__empty_quote", ""));
        }
        Ok((format!("{} {}", &s[..open], &rest[close + 1..]), Some(quoted)))
    }

    /// Niveau précisé par un nom (`lieu "Carca"`, `salon "forge"`, `salon "Carca/forge"`) et par
    /// `distance` (lieu précis seulement).
    pub fn precise(level: ModifierLevel, quoted: Option<String>, remote: bool) -> Result<ModifierLevel, (&'static str, String)> {
        let level = match (level, quoted) {
            (level, None) => level,
            (ModifierLevel::Place, Some(place)) => ModifierLevel::NamedPlace { place, remote },
            (ModifierLevel::Salon { .. }, Some(q)) => match q.split_once('/') {
                Some((p, n)) if !p.trim().is_empty() && !n.trim().is_empty() => ModifierLevel::Salon { place: Some(p.trim().into()), name: Some(n.trim().into()), remote },
                Some(_) => return Err(("effect__bad_salon", q)),
                None => ModifierLevel::Salon { place: None, name: Some(q), remote: false },
            },
            (_, Some(q)) => return Err(("effect__quote_needs_place", q)),
        };
        let precise = matches!(level, ModifierLevel::NamedPlace { .. } | ModifierLevel::Salon { place: Some(_), .. });
        if remote && !precise {
            return Err(("effect__remote_needs_place", String::new()));
        }
        Ok(level)
    }

    fn is_duration(s: &str) -> bool {
        let s = s.to_lowercase();
        if s.is_empty() { return false; }
        let has_digit = s.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false);
        let has_unit = s.ends_with('s') || s.ends_with('m') || s.ends_with('h') || s.ends_with('d') || s.ends_with('j');
        has_digit && has_unit
    }

    /// Valeur d'une statistique numérique ; `flat` : le mot « flat » suit (`3 flat`).
    fn parse_value(s: &str, flat: bool) -> Result<(StatValue, ModifierType), EffectError> {
        let num = |t: &str| t.replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite());
        let bad = || EffectError::new("effect__number_value", s);
        let lower = s.to_lowercase();
        if let Some(t) = lower.strip_suffix("flat").filter(|t| !t.is_empty()) {
            return Ok((StatValue::F64(num(t).ok_or_else(bad)?), ModifierType::Flats));
        }
        if flat {
            return Ok((StatValue::F64(num(s).ok_or_else(bad)?), ModifierType::Flats));
        }
        if let Some(t) = s.strip_prefix('x').or_else(|| s.strip_prefix('X')).or_else(|| s.strip_prefix('*')).or_else(|| s.strip_prefix('×')) {
            return Ok((StatValue::F64(num(t).ok_or_else(bad)?), ModifierType::Multiplier));
        }
        if let Some(t) = s.strip_prefix('=') {
            return Ok((StatValue::F64(num(t).ok_or_else(bad)?), ModifierType::Set));
        }
        if Self::parse_bool(s).is_some() && num(s).is_none() {
            return Err(EffectError::new("effect__bool_on_number", s));
        }
        Ok((StatValue::F64(num(s.strip_prefix('+').unwrap_or(s)).ok_or_else(bad)?), ModifierType::Base))
    }

    fn parse_duration_to_seconds(d: &str) -> Result<u64, EffectError> {
        let d = d.trim().to_lowercase();

        let num_str: String = d.chars().take_while(|c| c.is_digit(10)).collect();
        let unit_str: String = d.chars().skip_while(|c| c.is_digit(10)).collect();

        if num_str.is_empty() {
            return Err(EffectError::new("effect__bad_duration", d));
        }

        let num = num_str.parse::<u64>().map_err(|_| EffectError::new("effect__bad_duration", d.clone()))?;
        
        let multiplier = match unit_str.trim() {
            "s" => 1,
            "m" => 60,
            "h" => 3600,
            "d" | "j" => 86400,
            "" => 60, // Par défaut minutes ?
            _ => return Err(EffectError::new("effect__bad_duration", d.clone())),
        };

        num.checked_mul(multiplier).ok_or_else(|| EffectError::new("effect__bad_duration", d.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(raw: &str, kind: StatKind) -> Result<(StatValue, ModifierType, Option<u64>), &'static str> {
        EffectParser::parse_line(raw, kind).map(|l| { let l = l.unwrap(); (l.value, l.modifier_type, l.duration_secs) }).map_err(|e| e.key)
    }

    #[test]
    fn values_follow_the_stat_kind() {
        use StatKind::*;
        assert_eq!(line("Force: +5 10m joueur", Number), Ok((StatValue::F64(5.0), ModifierType::Base, Some(600))));
        assert_eq!(line("Force: -3", Number), Ok((StatValue::F64(-3.0), ModifierType::Base, None)));
        assert_eq!(line("Vitesse: x1,5 1h local", Number), Ok((StatValue::F64(1.5), ModifierType::Multiplier, Some(3600))));
        assert_eq!(line("HP: 10 flat univers", Number), Ok((StatValue::F64(10.0), ModifierType::Flats, None)));
        assert_eq!(line("HP: 10flat", Number), Ok((StatValue::F64(10.0), ModifierType::Flats, None)));
        assert_eq!(line("Force: =12 2j", Number), Ok((StatValue::F64(12.0), ModifierType::Set, Some(172_800))));
        // Booléen : le cas de l'utilisateur.
        assert_eq!(line("Franchissement: true 30s joueur", Bool), Ok((StatValue::Bool(true), ModifierType::Set, Some(30))));
        assert_eq!(line("Franchissement: =faux", Bool), Ok((StatValue::Bool(false), ModifierType::Set, None)));
        assert_eq!(line("Franchissement: +1", Bool), Err("effect__bool_value"));
        assert_eq!(line("Force: vrai", Number), Err("effect__bool_on_number"));
        // Texte.
        assert_eq!(line("Classe: =mage 1h", Text), Ok((StatValue::String("mage".into()), ModifierType::Set, Some(3600))));
        let l = EffectParser::parse_line("Classe: =\"grand mage\" 1h lieu \"Carca\"", Text).unwrap().unwrap();
        assert_eq!((l.value, l.level), (StatValue::String("grand mage".into()), ModifierLevel::NamedPlace { place: "Carca".into(), remote: false }));
        assert_eq!(line("Classe: mage", Text), Err("effect__text_value"));
        assert_eq!(line("Classe: vrai flat", Bool), Err("effect__flat_misplaced"));
    }

    #[test]
    fn mistakes_are_named() {
        use StatKind::*;
        assert_eq!(line("Force +5", Number), Err("effect__missing_colon"));
        assert_eq!(line("Force:", Number), Err("effect__missing_value"));
        assert_eq!(line("Force: +5 30sec", Number), Err("effect__unknown_word"));
        assert_eq!(line("Force: +5 1.5h", Number), Err("effect__bad_duration"));
        assert_eq!(line("Force: +5 1h 2h", Number), Err("effect__two_durations"));
        assert_eq!(line("Force: beaucoup", Number), Err("effect__number_value"));
        assert!(EffectParser::parse_line("# commentaire", Number).unwrap().is_none());
    }

    #[test]
    fn places_and_channels_can_be_precise() {
        let salon = ModifierLevel::Salon { place: None, name: None, remote: false };
        let (rest, q) = EffectParser::take_quoted(" +2 1h salon \"Carca/la forge\" distance").unwrap();
        assert_eq!(q.as_deref(), Some("Carca/la forge"));
        assert!(rest.contains("salon") && rest.contains("distance") && !rest.contains('"'));
        assert_eq!(EffectParser::precise(salon.clone(), q, true).unwrap(), ModifierLevel::Salon { place: Some("Carca".into()), name: Some("la forge".into()), remote: true });
        assert_eq!(EffectParser::precise(salon.clone(), Some("forge".into()), false).unwrap(), ModifierLevel::Salon { place: None, name: Some("forge".into()), remote: false });
        assert_eq!(EffectParser::precise(ModifierLevel::Place, Some("Carca".into()), true).unwrap(), ModifierLevel::NamedPlace { place: "Carca".into(), remote: true });
        // `distance` sans lieu précis, nom après un autre niveau, salon mal écrit : refusés.
        assert!(EffectParser::precise(salon.clone(), Some("forge".into()), true).is_err());
        assert!(EffectParser::precise(ModifierLevel::Player, Some("Carca".into()), false).is_err());
        assert!(EffectParser::precise(salon, Some("Carca/".into()), false).is_err());
        assert!(EffectParser::take_quoted("salon \"forge").is_err());
    }
}

fn first_or(v: &StatValue) -> String {
    match v {
        StatValue::F64(f) => f.to_string(),
        StatValue::I64(i) => i.to_string(),
        StatValue::Bool(b) => b.to_string(),
        StatValue::String(t) => t.clone(),
    }
}
