//! Mise en forme du journal, sans base ni Discord : ligne de `/journal`, résumé, export CSV,
//! lecture de la durée `depuis` et identifiants des boutons (filtres compris).

use mongodb::bson::{Bson, Document};

use crate::database::audit_log::AuditEntry;

/// Domaines du journal (choix `type` de `/journal`), dans l'ordre de la spécification.
pub const DOMAINS: [&str; 14] = ["travel", "teleport", "trade", "theft", "craft", "farm", "item", "character", "settings", "music", "map", "shop", "shuttle", "property"];

/// Lignes par page de `/journal`.
pub const PAGE_SIZE: u64 = 15;
/// Lignes au plus dans un export CSV.
pub const MAX_EXPORT_ROWS: i64 = 5000;
/// Durée `depuis` par défaut : 24 heures.
pub const DEFAULT_SINCE_SECS: u64 = 86_400;
/// Durée `depuis` la plus longue acceptée (10 ans : au-delà, le TTL a tout effacé de toute façon).
const MAX_SINCE_SECS: u64 = 3650 * 86_400;
/// Longueur maximale d'un résumé (une page de 15 lignes tient dans une description d'embed).
const MAX_SUMMARY_CHARS: usize = 160;
/// Longueur maximale d'une ligne : 15 lignes et les filtres tiennent dans 4 096 caractères.
const MAX_LINE_CHARS: usize = 260;

// ---------------------------------------------------------------------------
// Durée « depuis »
// ---------------------------------------------------------------------------

/// Lit une durée : un nombre suivi d'une unité (`30m`, `1h`, `24h`, `7j`, `7d`, `2sem`, `2w`,
/// espaces et majuscules permis, mots entiers aussi : `3 jours`, `2 hours`). Sans unité : heures.
/// `None` si illisible, nulle ou démesurée.
pub fn parse_since(raw: &str) -> Option<u64> {
    let s = raw.trim().to_lowercase();
    let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() || digits.len() > 9 {
        return None;
    }
    let n: u64 = digits.parse().ok()?;
    let unit = s[digits.len()..].trim();
    let factor = match unit {
        "" | "h" | "hr" | "hrs" | "heure" | "heures" | "hour" | "hours" => 3600,
        "m" | "mn" | "min" | "mins" | "minute" | "minutes" => 60,
        "j" | "d" | "jour" | "jours" | "day" | "days" => 86_400,
        "w" | "sem" | "semaine" | "semaines" | "week" | "weeks" => 7 * 86_400,
        _ => return None,
    };
    let secs = n.checked_mul(factor)?;
    (secs > 0 && secs <= MAX_SINCE_SECS).then_some(secs)
}

// ---------------------------------------------------------------------------
// Ligne et résumé
// ---------------------------------------------------------------------------

fn bson_short(v: &Bson) -> Option<String> {
    match v {
        Bson::String(s) => Some(s.clone()),
        Bson::Int32(n) => Some(n.to_string()),
        Bson::Int64(n) => Some(n.to_string()),
        Bson::Double(n) => Some(format!("{n}")),
        Bson::Boolean(b) => Some(b.to_string()),
        Bson::Array(a) if a.len() <= 5 => {
            let parts: Option<Vec<String>> = a.iter().map(bson_short).collect();
            parts.map(|p| p.join("/"))
        }
        Bson::Document(d) => match (d.get("before"), d.get("after")) {
            (Some(b), Some(a)) => Some(format!("{}→{}", bson_short(b)?, bson_short(a)?)),
            _ => None,
        },
        _ => None,
    }
}

/// Détails courts `clé=valeur` (les valeurs complexes sont laissées à l'export).
fn details_text(details: &Document) -> String {
    details.iter().filter_map(|(k, v)| bson_short(v).map(|v| format!("{k}={v}"))).collect::<Vec<_>>().join(" ")
}

/// Objets : `+3 pain` (reçus), `−1 épée` (donnés), `2× gemme` (sans sens).
pub fn items_text(entry: &AuditEntry) -> String {
    entry
        .items
        .iter()
        .map(|i| match i.dir.as_deref() {
            Some("in") => format!("+{} {}", i.amount, i.name),
            Some("out") => format!("−{} {}", i.amount, i.name),
            _ => format!("{}× {}", i.amount, i.name),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Résumé d'une opération : cible, objets, détails.
pub fn summary(entry: &AuditEntry) -> String {
    let mut parts = Vec::new();
    if let Some(t) = &entry.target {
        let name = if t.name.is_empty() { t.id.clone() } else { t.name.clone() };
        parts.push(format!("→ {name}"));
    }
    let items = items_text(entry);
    if !items.is_empty() {
        parts.push(items);
    }
    let details = details_text(&entry.details);
    if !details.is_empty() {
        parts.push(details);
    }
    truncate(&parts.join(" · "), MAX_SUMMARY_CHARS)
}

/// Échappe le Markdown de Discord (un nom de personnage ne doit pas casser la mise en page).
fn escape_md(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '*' | '_' | '`' | '~' | '|' | '>' | '\\' | '[' | ']') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Une ligne de `/journal` : horodatage relatif de Discord, type, acteur, lieu, résumé.
/// `bot` : libellé de l'acteur quand c'est le bot (expiration, balayage).
pub fn line(entry: &AuditEntry, bot: &str) -> String {
    let secs = entry.at.timestamp_millis().div_euclid(1000);
    let actor = match (&entry.actor_name, &entry.actor) {
        (Some(name), _) if !name.is_empty() => escape_md(name),
        (_, Some(id)) => format!("<@{id}>"),
        _ => bot.to_string(),
    };
    let mut out = format!("<t:{secs}:R> `{}` **{actor}**", entry.kind);
    if let Some(place) = entry.place.as_ref().filter(|p| !p.name.is_empty()) {
        out.push_str(&format!(" @ {}", escape_md(&place.name)));
    }
    let summary = summary(entry);
    if !summary.is_empty() {
        out.push_str(&format!(" · {}", escape_md(&summary)));
    }
    truncate(&out, MAX_LINE_CHARS)
}

// ---------------------------------------------------------------------------
// Export CSV
// ---------------------------------------------------------------------------

/// Champ CSV (RFC 4180) : entre guillemets s'il contient séparateur, guillemet ou fin de ligne ;
/// un champ qui commencerait par `=`, `+`, `-` ou `@` est préfixé d'une apostrophe pour qu'un
/// tableur ne l'exécute pas comme une formule (un nom de personnage vient d'un joueur).
pub fn csv_field(raw: &str) -> String {
    let s = if raw.starts_with(['=', '+', '-', '@', '\t', '\r']) { format!("'{raw}") } else { raw.to_string() };
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

pub const CSV_HEADER: &str = "at,kind,actor,actor_name,place_id,road_id,place_name,target_kind,target_id,target_name,items,details";

/// Une ligne CSV (sans fin de ligne).
pub fn csv_row(e: &AuditEntry) -> String {
    let at = chrono::DateTime::from_timestamp_millis(e.at.timestamp_millis()).map(|d| d.to_rfc3339()).unwrap_or_default();
    let place = e.place.clone().unwrap_or_default();
    let target = e.target.clone().unwrap_or_default();
    let items = e.items.iter().map(|i| format!("{}:{}:{}", i.dir.as_deref().unwrap_or(""), i.amount, i.name)).collect::<Vec<_>>().join("; ");
    let details = if e.details.is_empty() { String::new() } else { Bson::Document(e.details.clone()).into_relaxed_extjson().to_string() };
    [
        at,
        e.kind.clone(),
        e.actor.clone().unwrap_or_default(),
        e.actor_name.clone().unwrap_or_default(),
        place.id.unwrap_or_default(),
        place.road_id.unwrap_or_default(),
        place.name,
        target.kind,
        target.id,
        target.name,
        items,
        details,
    ]
    .iter()
    .map(|f| csv_field(f))
    .collect::<Vec<_>>()
    .join(",")
}

/// Fichier CSV complet (en-tête compris, fins de ligne CRLF).
pub fn to_csv(entries: &[AuditEntry]) -> String {
    let mut out = String::from(CSV_HEADER);
    out.push_str("\r\n");
    for e in entries {
        out.push_str(&csv_row(e));
        out.push_str("\r\n");
    }
    out
}

// ---------------------------------------------------------------------------
// Boutons : filtres dans l'identifiant
// ---------------------------------------------------------------------------

/// Préfixe des boutons de `/journal`.
pub const PREFIX: &str = "audit";

/// Action d'un bouton.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewAction {
    /// Afficher la page `page`.
    Page,
    /// Exporter tout le filtre en CSV.
    Export,
}

/// Ce qu'affiche `/journal` : filtres et page. Tout tient dans l'identifiant du bouton
/// (≤ 100 caractères) : les boutons marchent encore après un redémarrage du bot. Les bornes sont
/// absolues (`since`, `until`) : les pages ne glissent pas quand de nouvelles opérations arrivent.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct View {
    pub page: u64,
    pub actor: Option<u64>,
    /// Indice dans [`DOMAINS`].
    pub domain: Option<usize>,
    pub since: u64,
    pub until: u64,
    pub place: Option<u64>,
}

fn opt(v: Option<u64>) -> String {
    v.map(|n| n.to_string()).unwrap_or_default()
}

impl View {
    /// `audit:<p|x>:<page>:<joueur>:<domaine>:<depuis>:<jusqu'à>:<lieu>` (champs vides si absents).
    pub fn custom_id(&self, action: ViewAction) -> String {
        let a = match action {
            ViewAction::Page => "p",
            ViewAction::Export => "x",
        };
        format!("{PREFIX}:{a}:{}:{}:{}:{}:{}:{}", self.page, opt(self.actor), self.domain.map(|d| d.to_string()).unwrap_or_default(), self.since, self.until, opt(self.place))
    }

    pub fn parse(custom_id: &str) -> Option<(ViewAction, View)> {
        let parts: Vec<&str> = custom_id.split(':').collect();
        let [PREFIX, a, page, actor, domain, since, until, place] = parts.as_slice() else { return None };
        let action = match *a {
            "p" => ViewAction::Page,
            "x" => ViewAction::Export,
            _ => return None,
        };
        let optional = |s: &str| -> Option<Option<u64>> { if s.is_empty() { Some(None) } else { s.parse().ok().map(Some) } };
        let domain = match optional(domain)? {
            Some(d) if (d as usize) < DOMAINS.len() => Some(d as usize),
            Some(_) => return None,
            None => None,
        };
        let view = View { page: page.parse().ok()?, actor: optional(actor)?, domain, since: since.parse().ok()?, until: until.parse().ok()?, place: optional(place)? };
        (view.since <= view.until).then_some((action, view))
    }

    /// Filtre de lecture pour l'univers `universe_id`.
    pub fn query(&self, universe_id: mongodb::bson::oid::ObjectId) -> crate::database::audit_log::AuditQuery {
        crate::database::audit_log::AuditQuery {
            universe_id,
            actor: self.actor,
            kind_prefix: self.domain.map(|d| DOMAINS[d].to_string()),
            since: Some(self.since),
            until: Some(self.until),
            place_id: self.place,
        }
    }
}

/// Nombre de pages pour `total` lignes (au moins une, même vide).
pub fn page_count(total: u64) -> u64 {
    total.div_ceil(PAGE_SIZE).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::audit_log::{secs_to_datetime, AuditItem, AuditPlace, AuditTarget};
    use mongodb::bson::doc;
    use mongodb::bson::oid::ObjectId;

    fn sample() -> AuditEntry {
        AuditEntry {
            id: ObjectId::new(),
            universe_id: ObjectId::new(),
            at: secs_to_datetime(1_700_000_000),
            kind: "trade.done".into(),
            actor: Some("12".into()),
            actor_name: Some("Alice".into()),
            place: Some(AuditPlace { id: Some("5".into()), road_id: None, name: "Port".into() }),
            target: Some(AuditTarget { kind: "player".into(), id: "13".into(), name: "Bob".into() }),
            items: vec![
                AuditItem { item_id: None, name: "pain".into(), amount: 3, dir: Some("in".into()) },
                AuditItem { item_id: None, name: "épée".into(), amount: 1, dir: Some("out".into()) },
            ],
            details: doc! {"version": 2_i64, "fog": {"before": false, "after": true}, "big": {"x": 1}},
        }
    }

    #[test]
    fn durations_are_read_robustly() {
        assert_eq!(parse_since("1h"), Some(3600));
        assert_eq!(parse_since("24h"), Some(86_400));
        assert_eq!(parse_since("7j"), Some(7 * 86_400));
        assert_eq!(parse_since(" 7 D "), Some(7 * 86_400));
        assert_eq!(parse_since("30j"), Some(30 * 86_400));
        assert_eq!(parse_since("90min"), Some(5400));
        assert_eq!(parse_since("2sem"), Some(14 * 86_400));
        assert_eq!(parse_since("3 jours"), Some(3 * 86_400));
        assert_eq!(parse_since("12"), Some(12 * 3600), "no unit: hours");
        for bad in ["", "h", "0h", "-1h", "1.5h", "1y", "abc", "7jj", "99999999999h", "5000j"] {
            assert_eq!(parse_since(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_line_tells_who_what_where() {
        let e = sample();
        assert_eq!(summary(&e), "→ Bob · +3 pain, −1 épée · version=2 fog=false→true");
        let l = line(&e, "bot");
        assert!(l.starts_with("<t:1700000000:R> `trade.done` **Alice** @ Port · "), "{l}");
        let mut by_bot = e.clone();
        by_bot.actor = None;
        by_bot.actor_name = None;
        assert!(line(&by_bot, "⚙ bot").contains("**⚙ bot**"));
        let mut unnamed = e.clone();
        unnamed.actor_name = None;
        assert!(line(&unnamed, "bot").contains("**<@12>**"));
        unnamed.actor_name = Some("*evil*".into());
        assert!(line(&unnamed, "bot").contains(r"**\*evil\***"), "markdown is escaped");
        let mut long = e;
        long.target = None;
        long.items = (0..50).map(|i| AuditItem { item_id: None, name: format!("objet{i}"), amount: 1, dir: None }).collect();
        assert!(summary(&long).chars().count() <= 160);
        assert!(summary(&long).ends_with('…'));
    }

    #[test]
    fn csv_fields_are_escaped() {
        assert_eq!(csv_field("plain"), "plain");
        assert_eq!(csv_field("a,b"), "\"a,b\"");
        assert_eq!(csv_field("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_field("two\nlines"), "\"two\nlines\"");
        assert_eq!(csv_field("=HYPERLINK(1)"), "'=HYPERLINK(1)");
        assert_eq!(csv_field("-1,2"), "\"'-1,2\"");
        let csv = to_csv(&[sample()]);
        let mut lines = csv.split("\r\n");
        assert_eq!(lines.next(), Some(CSV_HEADER));
        let row = lines.next().unwrap();
        assert!(row.starts_with("2023-11-14T22:13:20+00:00,trade.done,12,Alice,5,,Port,player,13,Bob,in:3:pain; out:1:épée,"), "{row}");
        assert!(row.contains("\"{\"\"version\"\":2"), "details as quoted JSON: {row}");
        assert_eq!(lines.next(), Some(""));
    }

    #[test]
    fn custom_ids_round_trip_and_stay_short() {
        let full = View { page: 12, actor: Some(u64::MAX), domain: Some(7), since: 1_700_000_000, until: 1_800_000_000, place: Some(u64::MAX) };
        for action in [ViewAction::Page, ViewAction::Export] {
            let id = full.custom_id(action);
            assert!(id.len() <= 100, "{} chars", id.len());
            assert_eq!(View::parse(&id), Some((action, full.clone())));
        }
        let empty = View { since: 1, until: 2, ..Default::default() };
        assert_eq!(empty.custom_id(ViewAction::Page), "audit:p:0:::1:2:");
        assert_eq!(View::parse("audit:p:0:::1:2:"), Some((ViewAction::Page, empty)));
        for bad in ["audit:p:0", "audit:z:0:::1:2:", "audit:p:x:::1:2:", "audit:p:0::99:1:2:", "audit:p:0:::3:2:", "theft:p:0:::1:2:", "audit:p:0:::1:2::"] {
            assert_eq!(View::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn views_become_queries() {
        let u = ObjectId::new();
        let v = View { page: 0, actor: Some(4), domain: Some(3), since: 10, until: 20, place: Some(8) };
        let q = v.query(u);
        assert_eq!((q.actor, q.kind_prefix.as_deref(), q.since, q.until, q.place_id), (Some(4), Some("theft"), Some(10), Some(20), Some(8)));
        assert_eq!(page_count(0), 1);
        assert_eq!(page_count(15), 1);
        assert_eq!(page_count(16), 2);
    }
}
