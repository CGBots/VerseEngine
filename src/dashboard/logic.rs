//! Calculs purs du tableau de bord (`docs/activity/DASHBOARD_SPEC.md`) : période, classements,
//! exploration. Aucune lecture en base ici : [`super::queries`] fournit les lignes déjà groupées
//! par MongoDB, ces fonctions les mettent en forme.

use std::collections::{HashMap, HashSet};

use serde::Serialize;

/// Taille des classements (objets, lieux, détenteurs, joueurs actifs).
pub const TOP: usize = 10;

// ---------------------------------------------------------------------------
// Période
// ---------------------------------------------------------------------------

/// Période des indicateurs tirés du journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
pub enum Period {
    #[serde(rename = "24h")]
    Day,
    #[default]
    #[serde(rename = "7d")]
    Week,
    #[serde(rename = "30d")]
    Month,
    /// Tout le journal (borné par sa durée de conservation).
    #[serde(rename = "all")]
    All,
}

impl Period {
    /// `24h`, `7d`, `30d`, `all` (et `7j` / `30j`, `tout` en français). Vide : 7 jours.
    pub fn parse(raw: Option<&str>) -> Option<Period> {
        match raw.map(str::trim).unwrap_or("").to_lowercase().as_str() {
            "" | "7d" | "7j" => Some(Period::Week),
            "24h" | "1d" | "1j" => Some(Period::Day),
            "30d" | "30j" => Some(Period::Month),
            "all" | "tout" => Some(Period::All),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Period::Day => "24h",
            Period::Week => "7d",
            Period::Month => "30d",
            Period::All => "all",
        }
    }

    /// Durée en secondes ; `None` : tout le journal.
    pub fn window_secs(self) -> Option<u64> {
        match self {
            Period::Day => Some(86_400),
            Period::Week => Some(7 * 86_400),
            Period::Month => Some(30 * 86_400),
            Period::All => None,
        }
    }

    /// Début de la période (secondes UNIX) ; `None` : pas de borne.
    pub fn since(self, now: u64) -> Option<u64> {
        self.window_secs().map(|w| now.saturating_sub(w))
    }
}

/// `n / total` en pourcentage, arrondi au dixième ; 0 si `total` est nul.
pub fn percent(n: u64, total: u64) -> f64 {
    if total == 0 {
        return 0.0;
    }
    ((n as f64 * 1000.0 / total as f64).round() / 10.0).min(100.0)
}

// ---------------------------------------------------------------------------
// Monnaie
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Holder {
    pub name: String,
    pub amount: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CurrencyStats {
    pub name: String,
    pub total: i64,
    pub in_characters: i64,
    pub in_containers: i64,
    pub holders: Vec<Holder>,
}

/// Monnaie à partir des sommes par type de détenteur (`Character` ; tout le reste est un
/// contenant) et des plus gros détenteurs (déjà triés par la base).
pub fn currency_stats(name: String, sums: &[(String, i64)], holders: Vec<Holder>) -> CurrencyStats {
    let in_characters: i64 = sums.iter().filter(|(t, _)| t == "Character").map(|(_, n)| (*n).max(0)).sum();
    let in_containers: i64 = sums.iter().filter(|(t, _)| t != "Character").map(|(_, n)| (*n).max(0)).sum();
    CurrencyStats { name, total: in_characters + in_containers, in_characters, in_containers, holders }
}

// ---------------------------------------------------------------------------
// Objets échangés
// ---------------------------------------------------------------------------

/// Types du journal comptés comme des échanges d'objets.
pub const TRADED_KINDS: [&str; 4] = ["trade.done", "shop.buy", "shop.sell", "theft.done"];
/// Types où la ligne de monnaie (le prix) est ignorée.
pub const SHOP_KINDS: [&str; 2] = ["shop.buy", "shop.sell"];

/// Ligne groupée par la base : un objet (identifiant, ou nom sans identifiant) pour un type.
#[derive(Debug, Clone, PartialEq)]
pub struct TradedRow {
    pub key: String,
    pub name: String,
    pub kind: String,
    pub quantity: i64,
    pub operations: u64,
}

/// Quantités par source.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct Sources {
    pub trade: i64,
    pub buy: i64,
    pub sell: i64,
    pub theft: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TradedItem {
    pub name: String,
    pub quantity: i64,
    pub operations: u64,
    pub sources: Sources,
}

/// Regroupe les lignes par objet, puis classe par quantité, opérations, nom ; garde `top`.
pub fn rank_traded(rows: Vec<TradedRow>, top: usize) -> Vec<TradedItem> {
    let mut by_item: HashMap<String, TradedItem> = HashMap::new();
    for r in rows {
        let e = by_item.entry(r.key).or_insert_with(|| TradedItem { name: r.name.clone(), quantity: 0, operations: 0, sources: Sources::default() });
        if e.name.is_empty() {
            e.name = r.name.clone();
        }
        let q = r.quantity.max(0);
        e.quantity += q;
        e.operations += r.operations;
        match r.kind.as_str() {
            "trade.done" => e.sources.trade += q,
            "shop.buy" => e.sources.buy += q,
            "shop.sell" => e.sources.sell += q,
            "theft.done" => e.sources.theft += q,
            _ => {}
        }
    }
    let mut items: Vec<TradedItem> = by_item.into_values().filter(|i| i.quantity > 0 || i.operations > 0).collect();
    items.sort_by(|a, b| b.quantity.cmp(&a.quantity).then(b.operations.cmp(&a.operations)).then_with(|| a.name.cmp(&b.name)));
    items.truncate(top);
    items
}

// ---------------------------------------------------------------------------
// Joueurs actifs
// ---------------------------------------------------------------------------

/// Domaines du journal qui sont des opérations de jeu (préfixes `domaine.`).
pub const PLAYER_DOMAINS: [&str; 7] = ["travel", "trade", "theft", "craft", "farm", "item", "character"];
/// Types précis d'opérations de jeu hors de ces domaines.
pub const PLAYER_KINDS: [&str; 2] = ["shop.buy", "shop.sell"];
/// Types de ces domaines qui sont des actions d'équipe (pas une activité de joueur).
pub const STAFF_KINDS: [&str; 3] = ["item.container_protect", "character.accept", "character.refuse"];

/// Identifiant présent dans les opérations de la période ; `operations` : en tant qu'acteur.
#[derive(Debug, Clone, PartialEq)]
pub struct ActorRow {
    pub user_id: String,
    pub operations: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ActivePlayer {
    pub name: String,
    pub operations: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ActivityStats {
    pub active: u64,
    pub characters: u64,
    pub percent: f64,
    pub top: Vec<ActivePlayer>,
}

/// Nom d'un joueur : son personnage, sinon `?` et la fin de son identifiant.
pub fn player_name(names: &HashMap<u64, String>, user_id: &str) -> String {
    match user_id.parse::<u64>() {
        Ok(id) => names.get(&id).cloned().unwrap_or_else(|| crate::audit::names::unknown_player(id)),
        Err(_) => user_id.to_string(),
    }
}

pub fn activity(rows: &[ActorRow], names: &HashMap<u64, String>, characters: u64, top: usize) -> ActivityStats {
    let distinct: HashSet<&str> = rows.iter().map(|r| r.user_id.as_str()).filter(|u| !u.is_empty()).collect();
    let mut ranked: Vec<&ActorRow> = rows.iter().filter(|r| r.operations > 0 && !r.user_id.is_empty()).collect();
    ranked.sort_by(|a, b| b.operations.cmp(&a.operations).then_with(|| a.user_id.cmp(&b.user_id)));
    let active = distinct.len() as u64;
    ActivityStats {
        active,
        characters,
        percent: percent(active, characters),
        top: ranked.into_iter().take(top).map(|r| ActivePlayer { name: player_name(names, &r.user_id), operations: r.operations }).collect(),
    }
}

// ---------------------------------------------------------------------------
// Lieux visités
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct PlaceRow {
    pub place_id: Option<String>,
    /// Nom figé dans le journal.
    pub name: String,
    pub arrivals: u64,
    pub travellers: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlaceVisits {
    pub name: String,
    pub arrivals: u64,
    pub travellers: u64,
}

/// Classe les lieux par arrivées, voyageurs, nom (nom actuel du lieu s'il existe encore).
pub fn rank_places(rows: Vec<PlaceRow>, names: &HashMap<u64, String>, top: usize) -> Vec<PlaceVisits> {
    let mut out: Vec<PlaceVisits> = rows
        .into_iter()
        .filter(|r| r.arrivals > 0)
        .map(|r| {
            let current = r.place_id.as_deref().and_then(|p| p.parse::<u64>().ok()).and_then(|id| names.get(&id).cloned());
            let name = current.or_else(|| Some(r.name.clone()).filter(|n| !n.is_empty())).unwrap_or_else(|| "?".into());
            PlaceVisits { name, arrivals: r.arrivals, travellers: r.travellers.max(r.arrivals) }
        })
        .collect();
    out.sort_by(|a, b| b.arrivals.cmp(&a.arrivals).then(b.travellers.cmp(&a.travellers)).then_with(|| a.name.cmp(&b.name)));
    out.truncate(top);
    out
}

// ---------------------------------------------------------------------------
// Exploration
// ---------------------------------------------------------------------------

/// Route réduite à ce que l'exploration lit (identifiants Discord).
#[derive(Debug, Clone, PartialEq)]
pub struct RoadLink {
    pub channel_id: u64,
    pub a: u64,
    pub b: u64,
    pub secret: bool,
}

/// Routes empruntées par un joueur (`known_roads`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Explorer {
    pub user_id: u64,
    pub roads: HashSet<u64>,
    pub completed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlayerExploration {
    pub name: String,
    pub discovered: u64,
    pub percent: f64,
    /// Félicitation « toute la carte découverte » reçue.
    pub completed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Exploration {
    pub percent: f64,
    pub places: u64,
    pub discoverable: u64,
    pub discovered: u64,
    pub secret_roads: u64,
    pub secret_found: u64,
    /// Un par personnage, le plus avancé d'abord.
    pub players: Vec<PlayerExploration>,
}

/// Exploration globale et par joueur (définitions : `DASHBOARD_SPEC.md`). `places` : lieux
/// existants (catégories) ; `characters` : joueurs de l'univers et nom de leur personnage.
pub fn exploration(places: &HashSet<u64>, roads: &[RoadLink], explorers: &[Explorer], characters: &HashMap<u64, String>) -> Exploration {
    let known_by_anyone: HashSet<u64> = explorers.iter().flat_map(|e| e.roads.iter().copied()).collect();
    let visible = roads.iter().filter(|r| !r.secret || known_by_anyone.contains(&r.channel_id));
    let discoverable: HashSet<u64> = visible.flat_map(|r| [r.a, r.b]).filter(|p| places.contains(p)).collect();
    let by_id: HashMap<u64, &RoadLink> = roads.iter().map(|r| (r.channel_id, r)).collect();
    let discovered_by = |e: &Explorer| -> HashSet<u64> {
        e.roads.iter().filter_map(|id| by_id.get(id)).flat_map(|r| [r.a, r.b]).filter(|p| discoverable.contains(p)).collect()
    };

    let mut all_discovered: HashSet<u64> = HashSet::new();
    let by_user: HashMap<u64, &Explorer> = explorers.iter().map(|e| (e.user_id, e)).collect();
    for e in explorers {
        all_discovered.extend(discovered_by(e));
    }
    let total = discoverable.len() as u64;
    let mut players: Vec<PlayerExploration> = characters
        .iter()
        .map(|(user_id, name)| {
            let (n, completed) = by_user.get(user_id).map(|e| (discovered_by(e).len() as u64, e.completed)).unwrap_or((0, false));
            PlayerExploration { name: name.clone(), discovered: n, percent: percent(n, total), completed }
        })
        .collect();
    players.sort_by(|a, b| b.discovered.cmp(&a.discovered).then_with(|| a.name.cmp(&b.name)));

    Exploration {
        percent: percent(all_discovered.len() as u64, total),
        places: places.len() as u64,
        discoverable: total,
        discovered: all_discovered.len() as u64,
        secret_roads: roads.iter().filter(|r| r.secret).count() as u64,
        secret_found: roads.iter().filter(|r| r.secret && known_by_anyone.contains(&r.channel_id)).count() as u64,
        players,
    }
}

// ---------------------------------------------------------------------------
// Tableau complet
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Dashboard {
    pub period: Period,
    /// Secondes UNIX.
    pub generated_at: u64,
    /// Début de la période (secondes UNIX) ; `None` : tout le journal.
    pub since: Option<u64>,
    /// Conservation du journal (jours) : borne de « tout ».
    pub retention_days: u64,
    /// `None` : l'univers n'a pas de monnaie.
    pub currency: Option<CurrencyStats>,
    pub traded: Vec<TradedItem>,
    pub activity: ActivityStats,
    pub places: Vec<PlaceVisits>,
    pub exploration: Exploration,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn periods_are_parsed() {
        assert_eq!(Period::parse(None), Some(Period::Week));
        assert_eq!(Period::parse(Some(" 24h ")), Some(Period::Day));
        assert_eq!(Period::parse(Some("30j")), Some(Period::Month));
        assert_eq!(Period::parse(Some("ALL")), Some(Period::All));
        assert_eq!(Period::parse(Some("2d")), None);
        assert_eq!(Period::Day.since(100_000), Some(100_000 - 86_400));
        assert_eq!(Period::Week.since(10), Some(0), "saturates");
        assert_eq!(Period::All.since(100), None);
        for p in [Period::Day, Period::Week, Period::Month, Period::All] {
            assert_eq!(Period::parse(Some(p.as_str())), Some(p));
            assert_eq!(serde_json::to_value(p).unwrap(), p.as_str());
        }
    }

    #[test]
    fn percentages_are_rounded_and_safe() {
        assert_eq!(percent(1, 3), 33.3);
        assert_eq!(percent(2, 3), 66.7);
        assert_eq!(percent(0, 0), 0.0);
        assert_eq!(percent(5, 4), 100.0, "capped");
    }

    #[test]
    fn currency_is_split_between_characters_and_containers() {
        let sums = vec![("Character".to_string(), 120), ("Item".to_string(), 30), ("Other".to_string(), 5)];
        let c = currency_stats("Or".into(), &sums, vec![Holder { name: "A".into(), amount: 100 }]);
        assert_eq!((c.total, c.in_characters, c.in_containers), (155, 120, 35));
        let empty = currency_stats("Or".into(), &[], vec![]);
        assert_eq!(empty.total, 0);
    }

    fn row(key: &str, kind: &str, q: i64, ops: u64) -> TradedRow {
        TradedRow { key: key.into(), name: key.to_uppercase(), kind: kind.into(), quantity: q, operations: ops }
    }

    #[test]
    fn traded_items_are_merged_and_ranked() {
        let rows = vec![
            row("pain", "trade.done", 3, 2),
            row("pain", "shop.buy", 10, 4),
            row("epee", "theft.done", 1, 1),
            row("bois", "shop.sell", 13, 1),
            row("pierre", "shop.sell", 1, 3),
        ];
        let ranked = rank_traded(rows, 3);
        assert_eq!(ranked.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), vec!["PAIN", "BOIS", "PIERRE"]);
        assert_eq!(ranked[0].quantity, 13);
        assert_eq!(ranked[0].operations, 6);
        assert_eq!(ranked[0].sources, Sources { trade: 3, buy: 10, sell: 0, theft: 0 });
        assert_eq!(ranked[0].quantity, ranked[1].quantity, "tie broken by operations");
    }

    #[test]
    fn active_players_are_counted_once_and_ranked_by_operations() {
        let names = HashMap::from([(1u64, "Alice".to_string()), (2, "Bob".to_string())]);
        let rows = vec![
            ActorRow { user_id: "1".into(), operations: 5 },
            ActorRow { user_id: "2".into(), operations: 0 }, // seulement membre d'un groupe
            ActorRow { user_id: "12345".into(), operations: 7 },
        ];
        let a = activity(&rows, &names, 4, 10);
        assert_eq!((a.active, a.characters, a.percent), (3, 4, 75.0));
        assert_eq!(a.top.iter().map(|p| (p.name.as_str(), p.operations)).collect::<Vec<_>>(), vec![("?2345", 7), ("Alice", 5)]);
    }

    #[test]
    fn places_use_current_names() {
        let names = HashMap::from([(7u64, "Port neuf".to_string())]);
        let rows = vec![
            PlaceRow { place_id: Some("7".into()), name: "Port".into(), arrivals: 2, travellers: 5 },
            PlaceRow { place_id: Some("8".into()), name: "Forêt".into(), arrivals: 4, travellers: 0 },
            PlaceRow { place_id: None, name: String::new(), arrivals: 1, travellers: 1 },
            PlaceRow { place_id: Some("9".into()), name: "Vide".into(), arrivals: 0, travellers: 0 },
        ];
        let ranked = rank_places(rows, &names, 10);
        assert_eq!(ranked.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), vec!["Forêt", "Port neuf", "?"]);
        assert_eq!(ranked[0].travellers, 4, "at least one traveller per arrival");
    }

    /// A —1— B —2— C, C —3(secrète)— D, D —4(secrète)— E ; F isolé.
    fn map() -> (HashSet<u64>, Vec<RoadLink>) {
        let places = HashSet::from([1, 2, 3, 4, 5, 6]);
        let road = |id, a, b, secret| RoadLink { channel_id: id, a, b, secret };
        (places, vec![road(1, 1, 2, false), road(2, 2, 3, false), road(3, 3, 4, true), road(4, 4, 5, true), road(5, 1, 99, false)])
    }

    #[test]
    fn exploration_counts_endpoints_of_travelled_roads() {
        let (places, roads) = map();
        let chars = HashMap::from([(10u64, "Alice".to_string()), (20, "Bob".to_string()), (30, "Chloé".to_string())]);
        let explorers = vec![
            Explorer { user_id: 10, roads: HashSet::from([1]), completed: false },
            Explorer { user_id: 20, roads: HashSet::from([2, 3]), completed: true },
            // Route supprimée depuis : ignorée.
            Explorer { user_id: 40, roads: HashSet::from([77]), completed: false },
        ];
        let e = exploration(&places, &roads, &explorers, &chars);
        // Découvrables : A, B, C (publiques) + D (secrète trouvée) ; E (secrète inconnue), F
        // (isolé) et 99 (lieu supprimé) non comptés.
        assert_eq!((e.places, e.discoverable, e.discovered), (6, 4, 4));
        assert_eq!(e.percent, 100.0);
        assert_eq!((e.secret_roads, e.secret_found), (2, 1));
        let players: Vec<_> = e.players.iter().map(|p| (p.name.as_str(), p.discovered, p.percent, p.completed)).collect();
        assert_eq!(players, vec![("Bob", 3, 75.0, true), ("Alice", 2, 50.0, false), ("Chloé", 0, 0.0, false)]);
    }

    #[test]
    fn exploration_without_roads_is_zero() {
        let e = exploration(&HashSet::from([1]), &[], &[], &HashMap::new());
        assert_eq!((e.percent, e.discoverable, e.discovered), (0.0, 0, 0));
        let (places, roads) = map();
        let none = exploration(&places, &roads, &[], &HashMap::new());
        assert_eq!((none.percent, none.discoverable, none.secret_found), (0.0, 3, 0));
    }
}
