//! Règles pures de l'échange (sans base ni Discord), testées unitairement.
//!
//! Les erreurs sont des clés Fluent `trade__…`, les mêmes pour la commande `/trade` et pour
//! l'API de l'activité.

use std::collections::HashSet;

use mongodb::bson::oid::ObjectId;

use crate::database::trades::{Trade, TradeLine, TradeSide, TradeStatus};
use crate::occupation::Busy;

/// Durée d'une proposition sans réponse.
pub const PROPOSAL_TTL_SECS: u64 = 120;
/// Un échange ouvert sans action pendant cette durée est annulé (`expired`).
pub const INACTIVITY_SECS: u64 = 10 * 60;
/// Lignes d'offre au plus, par joueur.
pub const MAX_LINES: usize = 20;
/// Quantité maximale d'une ligne. Les inventaires comptent en `i64` côté base : une quantité
/// plus grande changerait de signe une fois convertie, d'où une borne bien en dessous.
pub const MAX_AMOUNT: u64 = 1_000_000_000;
/// Durée pendant laquelle le dernier échange terminé est renvoyé (`last`), pour l'afficher.
pub const LAST_SHOWN_SECS: u64 = 60;

/// Côté d'un joueur dans l'échange.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// Proposant.
    A,
    /// Destinataire.
    B,
}

impl Side {
    /// Préfixe du champ en base (`a.items`, `b.validated`…).
    pub fn field(self) -> &'static str {
        match self {
            Side::A => "a",
            Side::B => "b",
        }
    }

    pub fn other(self) -> Side {
        match self {
            Side::A => Side::B,
            Side::B => Side::A,
        }
    }
}

/// Côté de `user_id`, ou `trade__not_yours` s'il n'est pas l'un des deux joueurs.
pub fn side_of(trade: &Trade, user_id: u64) -> Result<Side, &'static str> {
    if trade.a.user_id == user_id {
        Ok(Side::A)
    } else if trade.b.user_id == user_id {
        Ok(Side::B)
    } else {
        Err("trade__not_yours")
    }
}

pub fn side(trade: &Trade, side: Side) -> &TradeSide {
    match side {
        Side::A => &trade.a,
        Side::B => &trade.b,
    }
}

fn side_mut(trade: &mut Trade, side: Side) -> &mut TradeSide {
    match side {
        Side::A => &mut trade.a,
        Side::B => &mut trade.b,
    }
}

/// Fin de l'échange actif : fin de la proposition (`pending`) ou de la période d'inactivité
/// (`open`). `None` pour un échange terminé.
pub fn deadline(trade: &Trade) -> Option<u64> {
    match trade.status {
        TradeStatus::Pending => Some(trade.expires_at.unwrap_or(trade.created_at + PROPOSAL_TTL_SECS)),
        TradeStatus::Open => Some(trade.updated_at + INACTIVITY_SECS),
        _ => None,
    }
}

/// L'échange actif est arrivé à échéance : il doit passer en `expired`.
pub fn is_overdue(trade: &Trade, now: u64) -> bool {
    trade.active && deadline(trade).is_some_and(|d| now >= d)
}

/// Peut-on proposer ou accepter un échange ? Libre = ni voyage en cours, ni craft, ni farm, ni
/// échange ouvert, ni vol en cours. `me` choisit la clé : la sienne ou celle du partenaire (un
/// voleur lit `theft__busy` ; son partenaire, seulement « occupé », sans savoir pourquoi).
pub fn check_free(busy: &Busy, me: bool) -> Result<(), &'static str> {
    if me && busy.stealing {
        return Err("theft__busy");
    }
    if busy.travelling || busy.crafting || busy.farming || busy.trading || busy.stealing {
        Err(if me { "trade__busy" } else { "trade__partner_busy" })
    } else {
        Ok(())
    }
}

/// Seul le destinataire répond à une proposition encore en attente.
pub fn check_answer(trade: &Trade, user_id: u64) -> Result<(), &'static str> {
    if side_of(trade, user_id)? != Side::B {
        return Err("trade__not_yours");
    }
    if trade.status == TradeStatus::Expired {
        return Err("trade__expired");
    }
    if trade.status != TradeStatus::Pending {
        return Err("trade__not_pending");
    }
    Ok(())
}

/// L'un ou l'autre peut annuler tant que l'échange n'est pas terminé.
pub fn check_cancel(trade: &Trade, user_id: u64) -> Result<Side, &'static str> {
    let side = side_of(trade, user_id)?;
    if trade.status == TradeStatus::Expired {
        return Err("trade__expired");
    }
    if !trade.status.is_active() {
        return Err("trade__not_open");
    }
    Ok(side)
}

/// Modifier son offre ou valider : échange ouvert, version vue = version courante.
pub fn check_edit(trade: &Trade, user_id: u64, version: u64) -> Result<Side, &'static str> {
    let side = side_of(trade, user_id)?;
    if trade.status == TradeStatus::Expired {
        return Err("trade__expired");
    }
    if trade.status != TradeStatus::Open {
        return Err("trade__not_open");
    }
    if trade.version != version {
        return Err("trade__stale");
    }
    Ok(side)
}

/// Forme de l'offre : au plus [`MAX_LINES`] lignes, quantités de 1 à [`MAX_AMOUNT`], chaque
/// objet une seule fois.
pub fn check_offer_shape(lines: &[TradeLine]) -> Result<(), &'static str> {
    if lines.len() > MAX_LINES {
        return Err("trade__too_many_lines");
    }
    if lines.iter().any(|l| l.amount == 0 || l.amount > MAX_AMOUNT) {
        return Err("trade__bad_amount");
    }
    let mut seen = HashSet::new();
    if !lines.iter().all(|l| seen.insert(l.item_id)) {
        return Err("trade__duplicate_item");
    }
    Ok(())
}

/// Chaque objet existe dans l'univers (`known`) et le joueur en a assez (`stock`, inventaire du
/// personnage).
pub fn check_offer_stock(lines: &[TradeLine], known: &HashSet<ObjectId>, stock: &[(ObjectId, u64)]) -> Result<(), &'static str> {
    if lines.iter().any(|l| !known.contains(&l.item_id)) {
        return Err("trade__unknown_item");
    }
    for line in lines {
        let have: u64 = stock.iter().filter(|(id, _)| *id == line.item_id).map(|(_, q)| *q).sum();
        if have < line.amount {
            return Err("trade__not_enough");
        }
    }
    Ok(())
}

/// Nouvelle offre de `side` : elle remplace toute l'ancienne, **annule les deux validations** et
/// incrémente la version (l'autre joueur doit revoir l'échange avant de valider).
pub fn apply_offer(trade: &mut Trade, who: Side, lines: Vec<TradeLine>, now: u64) {
    side_mut(trade, who).items = lines;
    trade.a.validated = false;
    trade.b.validated = false;
    trade.version += 1;
    trade.updated_at = now;
}

/// Validation de `side`. Renvoie vrai si les deux ont validé : l'échange est à exécuter.
pub fn apply_validation(trade: &mut Trade, who: Side, now: u64) -> bool {
    side_mut(trade, who).validated = true;
    trade.updated_at = now;
    trade.a.validated && trade.b.validated
}

/// Un échange vide des deux côtés ne peut pas être validé.
pub fn check_not_empty(trade: &Trade) -> Result<(), &'static str> {
    if trade.a.items.is_empty() && trade.b.items.is_empty() && trade.a.properties.is_empty() && trade.b.properties.is_empty() {
        Err("trade__empty")
    } else {
        Ok(())
    }
}

/// Fusionne `amount` exemplaires de `item_id` dans une offre (commande `/trade add`).
pub fn add_line(lines: &[TradeLine], item_id: ObjectId, amount: u64) -> Vec<TradeLine> {
    let mut out = lines.to_vec();
    match out.iter_mut().find(|l| l.item_id == item_id) {
        Some(l) => l.amount = l.amount.saturating_add(amount),
        None => out.push(TradeLine { item_id, amount }),
    }
    out
}

/// Retire une ligne d'une offre (commande `/trade remove`).
pub fn remove_line(lines: &[TradeLine], item_id: ObjectId) -> Vec<TradeLine> {
    lines.iter().copied().filter(|l| l.item_id != item_id).collect()
}

/// Lieu commun de deux joueurs (catégorie du lieu), sinon `trade__not_here`. `None` : le joueur
/// n'est pas arrêté dans un lieu (sur une route, en voyage, ou sans groupe).
pub fn common_place(mine: Option<u64>, theirs: Option<u64>) -> Result<u64, &'static str> {
    match (mine, theirs) {
        (Some(a), Some(b)) if a == b => Ok(a),
        _ => Err("trade__not_here"),
    }
}

/// Nouvel échange proposé par `from` à `to`.
pub fn new_trade(universe_id: ObjectId, from: u64, to: u64, place_id: u64, now: u64) -> Trade {
    Trade {
        _id: ObjectId::new(),
        universe_id,
        a: TradeSide::new(from),
        b: TradeSide::new(to),
        status: TradeStatus::Pending,
        place_id,
        version: 0,
        created_at: now,
        updated_at: now,
        expires_at: Some(now + PROPOSAL_TTL_SECS),
        participants: vec![from, to],
        active: true,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn open_trade() -> Trade {
        let mut t = new_trade(ObjectId::new(), 1, 2, 10, 1000);
        t.status = TradeStatus::Open;
        t.expires_at = None;
        t
    }

    fn line(item_id: ObjectId, amount: u64) -> TradeLine {
        TradeLine { item_id, amount }
    }

    #[test]
    fn a_proposal_lasts_two_minutes_and_an_open_trade_ten_minutes_of_inactivity() {
        let t = new_trade(ObjectId::new(), 1, 2, 10, 1000);
        assert_eq!(deadline(&t), Some(1120));
        assert!(!is_overdue(&t, 1119));
        assert!(is_overdue(&t, 1120));
        let mut o = open_trade();
        o.updated_at = 2000;
        assert_eq!(deadline(&o), Some(2600));
        assert!(!is_overdue(&o, 2599) && is_overdue(&o, 2600));
        o.status = TradeStatus::Done;
        o.active = false;
        assert_eq!(deadline(&o), None);
        assert!(!is_overdue(&o, u64::MAX));
    }

    #[test]
    fn only_the_two_players_have_a_side() {
        let t = open_trade();
        assert_eq!(side_of(&t, 1), Ok(Side::A));
        assert_eq!(side_of(&t, 2), Ok(Side::B));
        assert_eq!(side_of(&t, 3), Err("trade__not_yours"));
        assert_eq!(Side::A.other(), Side::B);
        assert_eq!((Side::A.field(), Side::B.field()), ("a", "b"));
    }

    #[test]
    fn only_the_recipient_answers_a_pending_proposal() {
        let t = new_trade(ObjectId::new(), 1, 2, 10, 0);
        assert_eq!(check_answer(&t, 2), Ok(()));
        assert_eq!(check_answer(&t, 1), Err("trade__not_yours"), "the proposer cannot accept for the other");
        assert_eq!(check_answer(&t, 3), Err("trade__not_yours"));
        assert_eq!(check_answer(&open_trade(), 2), Err("trade__not_pending"));
        let mut late = t.clone();
        late.status = TradeStatus::Expired;
        assert_eq!(check_answer(&late, 2), Err("trade__expired"));
    }

    #[test]
    fn either_player_cancels_until_the_trade_is_over() {
        let t = new_trade(ObjectId::new(), 1, 2, 10, 0);
        assert_eq!(check_cancel(&t, 1), Ok(Side::A));
        assert_eq!(check_cancel(&open_trade(), 2), Ok(Side::B));
        assert_eq!(check_cancel(&t, 3), Err("trade__not_yours"));
        for s in [TradeStatus::Done, TradeStatus::Cancelled, TradeStatus::Declined] {
            let mut done = open_trade();
            done.status = s;
            assert_eq!(check_cancel(&done, 1), Err("trade__not_open"), "{s:?}");
        }
        let mut late = open_trade();
        late.status = TradeStatus::Expired;
        assert_eq!(check_cancel(&late, 1), Err("trade__expired"));
        assert_eq!(check_edit(&late, 1, 0), Err("trade__expired"));
    }

    #[test]
    fn edits_need_an_open_trade_and_the_current_version() {
        let mut t = open_trade();
        t.version = 3;
        assert_eq!(check_edit(&t, 1, 3), Ok(Side::A));
        assert_eq!(check_edit(&t, 2, 2), Err("trade__stale"), "never act on an offer you have not seen");
        assert_eq!(check_edit(&t, 9, 3), Err("trade__not_yours"));
        let pending = new_trade(ObjectId::new(), 1, 2, 10, 0);
        assert_eq!(check_edit(&pending, 1, 0), Err("trade__not_open"));
    }

    #[test]
    fn offer_shape_rules() {
        let (x, y) = (ObjectId::new(), ObjectId::new());
        assert_eq!(check_offer_shape(&[]), Ok(()), "an empty offer is allowed");
        assert_eq!(check_offer_shape(&[line(x, 1), line(y, MAX_AMOUNT)]), Ok(()));
        assert_eq!(check_offer_shape(&[line(x, 0)]), Err("trade__bad_amount"));
        assert_eq!(check_offer_shape(&[line(x, MAX_AMOUNT + 1)]), Err("trade__bad_amount"));
        assert_eq!(check_offer_shape(&[line(x, u64::MAX)]), Err("trade__bad_amount"), "no sign flip once stored as i64");
        assert_eq!(check_offer_shape(&[line(x, 1), line(x, 2)]), Err("trade__duplicate_item"));
        let many: Vec<_> = (0..MAX_LINES).map(|_| line(ObjectId::new(), 1)).collect();
        assert_eq!(check_offer_shape(&many), Ok(()));
        let too_many: Vec<_> = (0..=MAX_LINES).map(|_| line(ObjectId::new(), 1)).collect();
        assert_eq!(check_offer_shape(&too_many), Err("trade__too_many_lines"));
    }

    #[test]
    fn offered_items_must_exist_and_be_owned_in_quantity() {
        let (x, y, ghost) = (ObjectId::new(), ObjectId::new(), ObjectId::new());
        let known = HashSet::from([x, y]);
        let stock = [(x, 3), (y, 1)];
        assert_eq!(check_offer_stock(&[line(x, 3), line(y, 1)], &known, &stock), Ok(()));
        assert_eq!(check_offer_stock(&[line(x, 4)], &known, &stock), Err("trade__not_enough"));
        assert_eq!(check_offer_stock(&[line(ghost, 1)], &known, &stock), Err("trade__unknown_item"));
        assert_eq!(check_offer_stock(&[line(y, 1)], &known, &[]), Err("trade__not_enough"), "known item, but not in this inventory");
    }

    #[test]
    fn any_offer_change_resets_both_validations_and_bumps_the_version() {
        let mut t = open_trade();
        t.a.validated = true;
        t.b.validated = true;
        apply_offer(&mut t, Side::B, vec![line(ObjectId::new(), 2)], 1500);
        assert!(!t.a.validated && !t.b.validated);
        assert_eq!((t.version, t.updated_at, t.b.items.len()), (1, 1500, 1));
        apply_offer(&mut t, Side::A, vec![], 1600);
        assert_eq!(t.version, 2, "even emptying an offer is a change");
    }

    #[test]
    fn the_trade_runs_when_both_have_validated() {
        let mut t = open_trade();
        assert!(!apply_validation(&mut t, Side::A, 1100));
        assert!(!apply_validation(&mut t, Side::A, 1101), "validating twice is not the other's validation");
        assert!(apply_validation(&mut t, Side::B, 1102));
        assert_eq!(t.updated_at, 1102);
    }

    #[test]
    fn an_empty_trade_cannot_be_validated() {
        let mut t = open_trade();
        assert_eq!(check_not_empty(&t), Err("trade__empty"));
        t.b.items.push(line(ObjectId::new(), 1));
        assert_eq!(check_not_empty(&t), Ok(()), "a gift is a valid trade");
    }

    #[test]
    fn adding_merges_and_removing_drops_a_line() {
        let (x, y) = (ObjectId::new(), ObjectId::new());
        let lines = add_line(&[], x, 2);
        let lines = add_line(&lines, x, 3);
        let lines = add_line(&lines, y, 1);
        assert_eq!(lines, vec![line(x, 5), line(y, 1)]);
        assert_eq!(remove_line(&lines, x), vec![line(y, 1)]);
        assert_eq!(remove_line(&lines, ObjectId::new()), lines);
    }

    #[test]
    fn only_a_free_player_may_trade() {
        let free = Busy::default();
        assert_eq!(check_free(&free, true), Ok(()));
        for busy in [
            Busy { travelling: true, ..free },
            Busy { crafting: true, ..free },
            Busy { farming: true, ..free },
            Busy { trading: true, ..free },
        ] {
            assert_eq!(check_free(&busy, true), Err("trade__busy"), "{busy:?}");
            assert_eq!(check_free(&busy, false), Err("trade__partner_busy"), "{busy:?}");
        }
        let thief = Busy { stealing: true, ..free };
        assert_eq!(check_free(&thief, true), Err("theft__busy"));
        assert_eq!(check_free(&thief, false), Err("trade__partner_busy"), "the thief stays anonymous");
    }

    #[test]
    fn both_players_must_stand_in_the_same_place() {
        assert_eq!(common_place(Some(4), Some(4)), Ok(4));
        assert_eq!(common_place(Some(4), Some(5)), Err("trade__not_here"));
        assert_eq!(common_place(None, Some(4)), Err("trade__not_here"), "on a road");
        assert_eq!(common_place(None, None), Err("trade__not_here"), "both on the same road is not a place");
    }

    #[test]
    fn a_new_proposal_is_pending_for_two_minutes() {
        let t = new_trade(ObjectId::new(), 1, 2, 10, 50);
        assert_eq!((t.status, t.version, t.expires_at, t.active), (TradeStatus::Pending, 0, Some(170), true));
        assert_eq!(t.participants, vec![1, 2]);
    }
}
