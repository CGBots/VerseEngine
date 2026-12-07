//! « Pendant votre absence » : logique pure (fenêtre du résumé, regroupement du journal).
//! Voir `docs/activity/AWAY_SPEC.md`. Aucune lecture en base ici : tout est testable.
//!
//! Confidentialité : chaque groupe est construit à partir du **rôle exact** du joueur dans
//! l'entrée (acteur, cible, membre, voleur) et ne lit que les champs permis pour ce rôle. La
//! victime d'un vol ne lit jamais `actor`, `actor_name` ni `details.thief` (D3).

use std::collections::HashMap;

use mongodb::bson::Bson;
use serde::Serialize;

use crate::database::audit_log::{AuditEntry, AuditItem};

/// Absence minimale (s) pour qu'un résumé soit montré : un rechargement n'en donne jamais.
pub const AWAY_MIN_SECS: u64 = 10 * 60;
/// Battement de présence de la socket (s) : inférieur à `AWAY_MIN_SECS`.
pub const PRESENCE_BEAT_SECS: u64 = 5 * 60;
/// Entrées du journal lues au plus (les plus récentes).
pub const MAX_ENTRIES: i64 = 500;
/// Noms (lieux, personnages) gardés par groupe ; le reste n'est qu'un compte (`more`).
pub const MAX_NAMES: usize = 5;
/// Lignes d'objets gardées par liste.
pub const MAX_ITEMS: usize = 8;

/// Fenêtre `[since, until]` (secondes UNIX) d'un résumé.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    pub since: u64,
    pub until: u64,
}

/// Visite enregistrée (`activity_visits`), en secondes UNIX.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Visit {
    pub last_seen_at: u64,
    pub shown: Option<Window>,
}

/// Fenêtre à résumer (tableau de `AWAY_SPEC.md`). `None` : rien à montrer. La première visite
/// (aucun document) n'a pas de fenêtre.
pub fn decide_window(visit: Option<&Visit>, now: u64) -> Option<Window> {
    let visit = visit?;
    let away = now.saturating_sub(visit.last_seen_at) >= AWAY_MIN_SECS;
    match (visit.shown, away) {
        (Some(s), false) => Some(s),
        (Some(s), true) => Some(Window { since: s.since, until: now.max(s.until) }),
        (None, true) => Some(Window { since: visit.last_seen_at, until: now }),
        (None, false) => None,
    }
}

/// Le résumé montré peut-il être fermé par un client qui a vu jusqu'à `until` ?
pub fn can_dismiss(shown: Option<Window>, until: u64) -> bool {
    shown.is_some_and(|s| s.until <= until)
}

/// Une ligne d'objet (quantités de même nom additionnées).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemLine {
    pub name: String,
    pub amount: u64,
}

/// Liste de noms distincts, tronquée à `MAX_NAMES` (`more` : combien de plus).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct Names {
    pub names: Vec<String>,
    pub more: u64,
}

/// Un groupe du résumé (`kind` en `snake_case` côté JSON).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AwayGroup {
    Arrivals { count: u64, places: Names },
    Teleported { count: u64, places: Names },
    GroupJoined { count: u64, names: Names },
    GroupLeft { count: u64, names: Names },
    GroupInvites { count: u64, names: Names },
    CraftDone { count: u64, items: Vec<ItemLine> },
    FarmDone { count: u64, items: Vec<ItemLine> },
    TradesDone { count: u64, partners: Names, received: Vec<ItemLine>, given: Vec<ItemLine> },
    TradeProposals { count: u64, names: Names },
    ShopBought { count: u64, items: Vec<ItemLine>, paid: Vec<ItemLine> },
    ShopSold { count: u64, items: Vec<ItemLine>, earned: Vec<ItemLine> },
    /// Jamais le voleur (D3) : lieux et objets perdus seulement.
    TheftsSuffered { count: u64, places: Names, items: Vec<ItemLine> },
    /// Vols que le joueur a arrêtés : le voleur lui a été révélé à ce moment-là (D3).
    TheftsStopped { count: u64, names: Names },
    /// Vols réussis du joueur : cibles (personnage ou contenant) et butin.
    TheftsDone { count: u64, targets: Names, items: Vec<ItemLine> },
    /// Vols du joueur arrêtés ou expirés : jamais qui l'a arrêté.
    TheftsFailed { stopped: u64, expired: u64 },
}

// ---------------------------------------------------------------------------
// Accumulateurs
// ---------------------------------------------------------------------------

#[derive(Default)]
struct NameAcc(Vec<String>);

impl NameAcc {
    fn push(&mut self, name: &str) {
        let name = name.trim();
        if !name.is_empty() && !self.0.iter().any(|n| n == name) {
            self.0.push(name.to_string());
        }
    }
    fn build(self) -> Names {
        let more = self.0.len().saturating_sub(MAX_NAMES) as u64;
        Names { names: self.0.into_iter().take(MAX_NAMES).collect(), more }
    }
}

#[derive(Default)]
struct ItemAcc(Vec<ItemLine>);

impl ItemAcc {
    fn add(&mut self, name: &str, amount: i64) {
        let amount = amount.max(0) as u64;
        let name = name.trim();
        if amount == 0 || name.is_empty() {
            return;
        }
        match self.0.iter_mut().find(|l| l.name == name) {
            Some(l) => l.amount = l.amount.saturating_add(amount),
            None => self.0.push(ItemLine { name: name.to_string(), amount }),
        }
    }
    fn add_dir(&mut self, items: &[AuditItem], dir: &str) {
        for i in items.iter().filter(|i| i.dir.as_deref() == Some(dir)) {
            self.add(&i.name, i.amount);
        }
    }
    /// Les plus grosses quantités d'abord (puis par nom), tronqué à `MAX_ITEMS`.
    fn build(mut self) -> Vec<ItemLine> {
        self.0.sort_by(|a, b| b.amount.cmp(&a.amount).then_with(|| a.name.cmp(&b.name)));
        self.0.truncate(MAX_ITEMS);
        self.0
    }
}

#[derive(Default)]
struct Acc {
    arrivals: (u64, NameAcc),
    teleported: (u64, NameAcc),
    joined: (u64, NameAcc),
    left: (u64, NameAcc),
    craft: (u64, ItemAcc),
    farm: (u64, ItemAcc),
    trades: (u64, NameAcc, ItemAcc, ItemAcc),
    proposals: (u64, NameAcc),
    bought: (u64, ItemAcc, ItemAcc),
    sold: (u64, ItemAcc, ItemAcc),
    suffered: (u64, NameAcc, ItemAcc),
    stopped: (u64, NameAcc),
    done: (u64, NameAcc, ItemAcc),
    failed_stopped: u64,
    failed_expired: u64,
}

fn place_name(e: &AuditEntry) -> &str {
    // Jamais une route : seul un lieu (catégorie) est nommé.
    e.place.as_ref().filter(|p| p.id.is_some()).map(|p| p.name.as_str()).unwrap_or("")
}

fn target_player(e: &AuditEntry) -> Option<&str> {
    e.target.as_ref().filter(|t| t.kind == "player").map(|t| t.id.as_str())
}

fn detail_str<'a>(e: &'a AuditEntry, key: &str) -> Option<&'a str> {
    e.details.get_str(key).ok()
}

fn is_member(e: &AuditEntry, me: &str) -> bool {
    match e.details.get("members") {
        Some(Bson::Array(a)) => a.iter().any(|m| m.as_str() == Some(me)),
        _ => false,
    }
}

/// Identifiants des joueurs dont le nom est à lire (voleurs arrêtés par `me`) : seuls noms qui ne
/// sont pas déjà figés dans le journal.
pub fn names_needed(entries: &[AuditEntry], me: u64) -> Vec<u64> {
    let me = me.to_string();
    let mut ids: Vec<u64> = entries
        .iter()
        .filter(|e| e.kind == "theft.stop" && e.actor.as_deref() == Some(&me))
        .filter_map(|e| detail_str(e, "thief"))
        .filter(|t| *t != me)
        .filter_map(|t| t.parse().ok())
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// Regroupe les entrées du journal (dans l'ordre chronologique) pour le joueur `me`.
/// `names` : noms des personnages lus pour [`names_needed`] ; `invites` : invitants des
/// invitations de groupe en attente reçues dans la fenêtre.
pub fn summarize(entries: &[AuditEntry], me: u64, names: &HashMap<u64, String>, invites: &[String]) -> Vec<AwayGroup> {
    let me_s = me.to_string();
    let me = me_s.as_str();
    let mut a = Acc::default();
    for e in entries {
        let by_me = e.actor.as_deref() == Some(me);
        let targets_me = target_player(e) == Some(me);
        let thief_is_me = detail_str(e, "thief") == Some(me);
        match e.kind.as_str() {
            "travel.arrive" if by_me || is_member(e, me) => {
                a.arrivals.0 += 1;
                a.arrivals.1.push(place_name(e));
            }
            "teleport.player" if targets_me => {
                a.teleported.0 += 1;
                a.teleported.1.push(place_name(e));
            }
            "travel.join" if targets_me && !by_me => {
                a.joined.0 += 1;
                a.joined.1.push(e.actor_name.as_deref().unwrap_or(""));
            }
            "travel.leave" if targets_me && !by_me => {
                a.left.0 += 1;
                a.left.1.push(e.actor_name.as_deref().unwrap_or(""));
            }
            "craft.done" if by_me => {
                a.craft.0 += 1;
                a.craft.1.add_dir(&e.items, "in");
            }
            "farm.done" if by_me => {
                a.farm.0 += 1;
                a.farm.1.add_dir(&e.items, "in");
            }
            "trade.done" if by_me || targets_me => {
                a.trades.0 += 1;
                // Les sens sont ceux de l'acteur : inversés quand l'acteur est le partenaire.
                let (partner, received, given) = if by_me {
                    (e.target.as_ref().map(|t| t.name.as_str()).unwrap_or(""), "in", "out")
                } else {
                    (e.actor_name.as_deref().unwrap_or(""), "out", "in")
                };
                a.trades.1.push(partner);
                a.trades.2.add_dir(&e.items, received);
                a.trades.3.add_dir(&e.items, given);
            }
            "trade.propose" if targets_me && !by_me => {
                a.proposals.0 += 1;
                a.proposals.1.push(e.actor_name.as_deref().unwrap_or(""));
            }
            "shop.buy" if by_me => {
                a.bought.0 += 1;
                a.bought.1.add_dir(&e.items, "in");
                a.bought.2.add_dir(&e.items, "out");
            }
            "shop.sell" if by_me => {
                a.sold.0 += 1;
                a.sold.1.add_dir(&e.items, "out");
                a.sold.2.add_dir(&e.items, "in");
            }
            // Victime : lieu et objets perdus, rien d'autre (D3).
            "theft.done" if targets_me && !by_me => {
                a.suffered.0 += 1;
                a.suffered.1.push(place_name(e));
                a.suffered.2.add_dir(&e.items, "in");
            }
            "theft.done" if by_me => {
                a.done.0 += 1;
                a.done.1.push(e.target.as_ref().map(|t| t.name.as_str()).unwrap_or(""));
                a.done.2.add_dir(&e.items, "in");
            }
            "theft.stop" if by_me && !thief_is_me => {
                if let Some(name) = detail_str(e, "thief").and_then(|t| t.parse::<u64>().ok()).and_then(|t| names.get(&t)) {
                    a.stopped.0 += 1;
                    a.stopped.1.push(name);
                }
            }
            "theft.stop" if thief_is_me && !by_me => a.failed_stopped += 1,
            "theft.abort" if thief_is_me && e.actor.is_none() => a.failed_stopped += 1,
            "theft.expire" if thief_is_me => a.failed_expired += 1,
            _ => {}
        }
    }

    let mut out = Vec::new();
    let count_names = |out: &mut Vec<AwayGroup>, (n, names): (u64, NameAcc), f: fn(u64, Names) -> AwayGroup| {
        if n > 0 {
            out.push(f(n, names.build()));
        }
    };
    count_names(&mut out, a.arrivals, |count, places| AwayGroup::Arrivals { count, places });
    count_names(&mut out, a.teleported, |count, places| AwayGroup::Teleported { count, places });
    count_names(&mut out, a.joined, |count, names| AwayGroup::GroupJoined { count, names });
    count_names(&mut out, a.left, |count, names| AwayGroup::GroupLeft { count, names });
    if !invites.is_empty() {
        let mut acc = NameAcc::default();
        invites.iter().for_each(|n| acc.push(n));
        out.push(AwayGroup::GroupInvites { count: invites.len() as u64, names: acc.build() });
    }
    if a.craft.0 > 0 {
        out.push(AwayGroup::CraftDone { count: a.craft.0, items: a.craft.1.build() });
    }
    if a.farm.0 > 0 {
        out.push(AwayGroup::FarmDone { count: a.farm.0, items: a.farm.1.build() });
    }
    if a.trades.0 > 0 {
        out.push(AwayGroup::TradesDone { count: a.trades.0, partners: a.trades.1.build(), received: a.trades.2.build(), given: a.trades.3.build() });
    }
    count_names(&mut out, a.proposals, |count, names| AwayGroup::TradeProposals { count, names });
    if a.bought.0 > 0 {
        out.push(AwayGroup::ShopBought { count: a.bought.0, items: a.bought.1.build(), paid: a.bought.2.build() });
    }
    if a.sold.0 > 0 {
        out.push(AwayGroup::ShopSold { count: a.sold.0, items: a.sold.1.build(), earned: a.sold.2.build() });
    }
    if a.suffered.0 > 0 {
        out.push(AwayGroup::TheftsSuffered { count: a.suffered.0, places: a.suffered.1.build(), items: a.suffered.2.build() });
    }
    count_names(&mut out, a.stopped, |count, names| AwayGroup::TheftsStopped { count, names });
    if a.done.0 > 0 {
        out.push(AwayGroup::TheftsDone { count: a.done.0, targets: a.done.1.build(), items: a.done.2.build() });
    }
    if a.failed_stopped + a.failed_expired > 0 {
        out.push(AwayGroup::TheftsFailed { stopped: a.failed_stopped, expired: a.failed_expired });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::audit_log::{secs_to_datetime, AuditPlace, AuditTarget};
    use mongodb::bson::oid::ObjectId;
    use mongodb::bson::Document;

    const ME: u64 = 100;
    const OTHER: u64 = 200;

    fn e(kind: &str, actor: Option<u64>, actor_name: &str) -> AuditEntry {
        AuditEntry {
            id: ObjectId::new(),
            universe_id: ObjectId::new(),
            at: secs_to_datetime(1_000),
            kind: kind.into(),
            actor: actor.map(|a| a.to_string()),
            actor_name: Some(actor_name.to_string()).filter(|n| !n.is_empty()),
            place: None,
            target: None,
            items: vec![],
            details: Document::new(),
        }
    }
    fn at(mut x: AuditEntry, place: &str) -> AuditEntry {
        x.place = Some(AuditPlace { id: Some("1".into()), road_id: None, name: place.into() });
        x
    }
    fn target(mut x: AuditEntry, kind: &str, id: u64, name: &str) -> AuditEntry {
        x.target = Some(AuditTarget { kind: kind.into(), id: id.to_string(), name: name.into() });
        x
    }
    fn item(mut x: AuditEntry, name: &str, amount: i64, dir: &str) -> AuditEntry {
        x.items.push(AuditItem { item_id: None, name: name.into(), amount, dir: Some(dir.into()) });
        x
    }
    fn detail(mut x: AuditEntry, key: &str, value: impl Into<Bson>) -> AuditEntry {
        x.details.insert(key, value.into());
        x
    }
    fn names(list: &[&str]) -> Names {
        Names { names: list.iter().map(|s| s.to_string()).collect(), more: 0 }
    }
    fn line(name: &str, amount: u64) -> ItemLine {
        ItemLine { name: name.into(), amount }
    }
    fn run(entries: &[AuditEntry]) -> Vec<AwayGroup> {
        summarize(entries, ME, &HashMap::new(), &[])
    }

    #[test]
    fn a_reload_never_shows_a_summary() {
        assert_eq!(decide_window(None, 10_000), None, "first visit");
        let fresh = Visit { last_seen_at: 10_000, shown: None };
        assert_eq!(decide_window(Some(&fresh), 10_000 + AWAY_MIN_SECS - 1), None);
        assert_eq!(decide_window(Some(&fresh), 10_000 + AWAY_MIN_SECS), Some(Window { since: 10_000, until: 10_000 + AWAY_MIN_SECS }));
        assert!(PRESENCE_BEAT_SECS < AWAY_MIN_SECS, "a restart between two beats is not an absence");
    }

    #[test]
    fn an_undismissed_summary_is_kept_then_merged() {
        let shown = Window { since: 100, until: 5_000 };
        let reloaded = Visit { last_seen_at: 5_010, shown: Some(shown) };
        assert_eq!(decide_window(Some(&reloaded), 5_020), Some(shown));
        let away_again = Visit { last_seen_at: 6_000, shown: Some(shown) };
        assert_eq!(decide_window(Some(&away_again), 9_000), Some(Window { since: 100, until: 9_000 }));
        assert!(can_dismiss(Some(shown), 5_000));
        assert!(!can_dismiss(Some(shown), 4_999), "an old tab does not dismiss a newer summary");
        assert!(!can_dismiss(None, 5_000));
    }

    #[test]
    fn arrivals_are_counted_with_distinct_places() {
        let members = vec![OTHER.to_string(), ME.to_string()];
        let entries = vec![
            detail(at(e("travel.arrive", Some(OTHER), "Bob"), "Port"), "members", members.clone()),
            at(e("travel.arrive", Some(ME), "Moi"), "Val"),
            detail(at(e("travel.arrive", Some(OTHER), "Bob"), "Port"), "members", members),
            // Un autre groupe : jamais compté.
            detail(at(e("travel.arrive", Some(OTHER), "Bob"), "Secret"), "members", vec![OTHER.to_string()]),
        ];
        assert_eq!(run(&entries), vec![AwayGroup::Arrivals { count: 3, places: names(&["Port", "Val"]) }]);
    }

    #[test]
    fn crafts_and_farms_sum_their_products() {
        let entries = vec![
            item(item(e("craft.done", Some(ME), ""), "Pain", 2, "in"), "Farine", 3, "out"),
            item(e("craft.done", Some(ME), ""), "Pain", 1, "in"),
            item(item(e("farm.done", Some(ME), ""), "Bois", 4, "in"), "Pomme", 4, "in"),
            item(e("craft.done", Some(OTHER), ""), "Épée", 1, "in"),
        ];
        assert_eq!(
            run(&entries),
            vec![
                AwayGroup::CraftDone { count: 2, items: vec![line("Pain", 3)] },
                AwayGroup::FarmDone { count: 1, items: vec![line("Bois", 4), line("Pomme", 4)] },
            ]
        );
    }

    #[test]
    fn trade_directions_follow_the_viewer() {
        // Validé en dernier par le partenaire : ses `out` sont mes `in`.
        let by_partner = item(item(target(e("trade.done", Some(OTHER), "Bob"), "player", ME, "Moi"), "Or", 5, "out"), "Pain", 2, "in");
        let by_me = item(target(e("trade.done", Some(ME), "Moi"), "player", OTHER, "Bob"), "Sel", 1, "in");
        assert_eq!(
            run(&[by_partner, by_me]),
            vec![AwayGroup::TradesDone { count: 2, partners: names(&["Bob"]), received: vec![line("Or", 5), line("Sel", 1)], given: vec![line("Pain", 2)] }]
        );
    }

    #[test]
    fn a_victim_never_learns_the_thief() {
        let stolen = detail(item(at(target(e("theft.done", Some(OTHER), "Voleur"), "player", ME, "Moi"), "Place"), "Or", 7, "in"), "theft_id", "x");
        let groups = run(&[stolen]);
        assert_eq!(groups, vec![AwayGroup::TheftsSuffered { count: 1, places: names(&["Place"]), items: vec![line("Or", 7)] }]);
        let json = serde_json::to_string(&groups).unwrap();
        assert!(!json.contains("Voleur") && !json.contains(&OTHER.to_string()), "{json}");
        // Tentatives arrêtées, expirées, lancées ou ouvertes : aucune trace chez la victime.
        let attempts = [
            detail(target(e("theft.stop", Some(300), "Témoin"), "player", ME, ""), "thief", OTHER.to_string()),
            detail(target(e("theft.expire", None, ""), "player", ME, ""), "thief", OTHER.to_string()),
            target(e("theft.start", Some(OTHER), "Voleur"), "player", ME, ""),
            detail(target(e("theft.open", None, ""), "player", ME, ""), "thief", OTHER.to_string()),
        ];
        assert_eq!(run(&attempts), vec![]);
    }

    #[test]
    fn only_the_one_who_stopped_a_theft_learns_the_thief() {
        let stop = detail(target(e("theft.stop", Some(ME), "Moi"), "player", 300, "Cible"), "thief", OTHER.to_string());
        assert_eq!(names_needed(std::slice::from_ref(&stop), ME), vec![OTHER]);
        let known = HashMap::from([(OTHER, "Bob".to_string())]);
        assert_eq!(summarize(std::slice::from_ref(&stop), ME, &known, &[]), vec![AwayGroup::TheftsStopped { count: 1, names: names(&["Bob"]) }]);
        // Le voleur arrêté : jamais qui l'a arrêté.
        let groups = summarize(&[stop], OTHER, &known, &[]);
        assert_eq!(groups, vec![AwayGroup::TheftsFailed { stopped: 1, expired: 0 }]);
        assert!(!serde_json::to_string(&groups).unwrap().contains("Moi"));
    }

    #[test]
    fn a_thief_sees_his_successes_and_failures() {
        let done = item(target(e("theft.done", Some(ME), "Moi"), "container", 1, "Coffre"), "Or", 3, "in");
        let expired = detail(e("theft.expire", None, ""), "thief", ME.to_string());
        let aborted = detail(detail(e("theft.abort", None, ""), "thief", ME.to_string()), "reason", "teleport");
        let mine = e("theft.abort", Some(ME), "Moi");
        assert_eq!(
            run(&[done, expired, aborted, mine]),
            vec![AwayGroup::TheftsDone { count: 1, targets: names(&["Coffre"]), items: vec![line("Or", 3)] }, AwayGroup::TheftsFailed { stopped: 1, expired: 1 }]
        );
    }

    #[test]
    fn a_teleport_never_names_the_admin_nor_the_origin() {
        let tp = detail(at(target(e("teleport.player", Some(OTHER), "Admin"), "player", ME, "Moi"), "Capitale"), "from_road", "999");
        let groups = run(&[tp]);
        assert_eq!(groups, vec![AwayGroup::Teleported { count: 1, places: names(&["Capitale"]) }]);
        let json = serde_json::to_string(&groups).unwrap();
        assert!(!json.contains("Admin") && !json.contains("999"));
    }

    #[test]
    fn roads_are_never_named() {
        let mut on_road = e("travel.arrive", Some(ME), "");
        on_road.place = Some(AuditPlace { id: None, road_id: Some("5".into()), name: "Route secrète".into() });
        assert_eq!(run(&[on_road]), vec![AwayGroup::Arrivals { count: 1, places: Names::default() }]);
    }

    #[test]
    fn admin_and_unrelated_entries_are_ignored() {
        let entries = [
            e("settings.universe", Some(ME), "Moi"),
            e("music.add", Some(ME), "Moi"),
            e("shop.create", Some(ME), "Moi"),
            target(e("character.refuse", Some(OTHER), "Admin"), "player", ME, "Moi"),
            e("item.protect", Some(ME), "Moi"),
            target(e("trade.done", Some(OTHER), "Bob"), "player", 300, "Carl"),
            target(e("travel.join", Some(ME), "Moi"), "player", OTHER, "Bob"),
        ];
        assert_eq!(run(&entries), vec![]);
    }

    #[test]
    fn group_shop_and_proposal_entries_are_grouped() {
        let entries = [
            target(e("travel.join", Some(OTHER), "Bob"), "player", ME, "Moi"),
            target(e("travel.leave", Some(300), "Carl"), "player", ME, "Moi"),
            target(e("trade.propose", Some(OTHER), "Bob"), "player", ME, "Moi"),
            item(item(e("shop.buy", Some(ME), ""), "Pain", 2, "in"), "Écu", 10, "out"),
            item(item(e("shop.sell", Some(ME), ""), "Bois", 1, "out"), "Écu", 3, "in"),
        ];
        assert_eq!(
            summarize(&entries, ME, &HashMap::new(), &["Dora".to_string()]),
            vec![
                AwayGroup::GroupJoined { count: 1, names: names(&["Bob"]) },
                AwayGroup::GroupLeft { count: 1, names: names(&["Carl"]) },
                AwayGroup::GroupInvites { count: 1, names: names(&["Dora"]) },
                AwayGroup::TradeProposals { count: 1, names: names(&["Bob"]) },
                AwayGroup::ShopBought { count: 1, items: vec![line("Pain", 2)], paid: vec![line("Écu", 10)] },
                AwayGroup::ShopSold { count: 1, items: vec![line("Bois", 1)], earned: vec![line("Écu", 3)] },
            ]
        );
    }

    #[test]
    fn long_lists_are_truncated() {
        let entries: Vec<_> = (0..8).map(|i| at(e("travel.arrive", Some(ME), ""), &format!("L{i}"))).collect();
        let AwayGroup::Arrivals { count, places } = &run(&entries)[0] else { panic!("arrivals expected") };
        assert_eq!((*count, places.names.len(), places.more), (8, MAX_NAMES, 3));
        let many = (0..12).fold(e("farm.done", Some(ME), ""), |x, i| item(x, &format!("I{i:02}"), 1, "in"));
        let AwayGroup::FarmDone { items, .. } = &run(&[many])[0] else { panic!("farm expected") };
        assert_eq!(items.len(), MAX_ITEMS);
    }

    #[test]
    fn groups_serialize_with_a_snake_case_kind() {
        let g = AwayGroup::TheftsFailed { stopped: 1, expired: 2 };
        assert_eq!(serde_json::to_value(&g).unwrap(), serde_json::json!({"kind": "thefts_failed", "stopped": 1, "expired": 2}));
        let a = AwayGroup::Arrivals { count: 1, places: names(&["Port"]) };
        assert_eq!(serde_json::to_value(&a).unwrap(), serde_json::json!({"kind": "arrivals", "count": 1, "places": {"names": ["Port"], "more": 0}}));
    }
}
