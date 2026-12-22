//! # Occupations exclusives d'un joueur
//!
//! Voyage, craft et farm (fouille, `loot`) s'excluent : un joueur ne fait qu'une chose à la fois.
//! Un échange ouvert (`trade`) bloque aussi les trois : les objets offerts doivent rester là
//! jusqu'à la validation. Un vol en cours (`theft`, côté voleur) aussi : le voleur reste au lieu
//! jusqu'à la fin.
//! La règle est appliquée dans les services partagés (`travel::service`, `craft::service`,
//! `loot::service`), donc à l'identique pour les commandes slash et pour l'activité : l'interface
//! ne fait que la refléter.
//!
//! Les erreurs sont les clés Fluent déjà utilisées par les commandes (`recipe__…`,
//! `loot_table__…`, `travel__…`), pour que le joueur lise le même texte partout.

use mongodb::bson::oid::ObjectId;
use once_cell::sync::Lazy;

use crate::database::craft::PlayerCraft;
use crate::database::loot::PlayerLoot;
use crate::database::travel::get_group_of_user;
use crate::discord::poise_structs::Error;

/// Ce que le joueur veut commencer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Occupation {
    Travel,
    Craft,
    Farm,
}

/// Ce que le joueur fait déjà.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Busy {
    /// Groupe en route (`is_in_move`). Un groupe arrêté au milieu d'une route ne voyage pas.
    pub travelling: bool,
    pub crafting: bool,
    pub farming: bool,
    /// Échange `open` en cours (`crate::trade`). Une proposition en attente ne bloque rien.
    pub trading: bool,
    /// Vol en cours dont le joueur est le voleur (`crate::theft`). La cible n'est pas bloquée.
    pub stealing: bool,
}

impl Busy {
    /// Peut-on commencer `wanted` ? Sinon, clé Fluent de l'erreur.
    ///
    /// Un voyage déjà en cours n'empêche pas de « repartir » : le service de voyage gère lui-même
    /// la poursuite ou le demi-tour sur la route.
    pub fn check(&self, wanted: Occupation) -> Result<(), &'static str> {
        let refusal = match wanted {
            Occupation::Craft => [
                (self.travelling, "recipe__cannot_craft_while_moving"),
                (self.crafting, "recipe__craft_already_in_progress"),
                (self.farming, "recipe__cannot_craft_while_farming"),
                (self.trading, "trade__busy"),
                (self.stealing, "theft__busy"),
            ],
            Occupation::Farm => [
                (self.travelling, "loot_table__already_moving"),
                (self.crafting, "loot_table__already_crafting"),
                (self.farming, "loot_table__already_looting"),
                (self.trading, "trade__busy"),
                (self.stealing, "theft__busy"),
            ],
            Occupation::Travel => [
                (false, ""),
                (self.crafting, "travel__cannot_move_while_crafting"),
                (self.farming, "travel__cannot_move_while_farming"),
                (self.trading, "trade__busy"),
                (self.stealing, "theft__busy"),
            ],
        };
        match refusal.iter().find(|(busy, _)| *busy) {
            Some((_, key)) => Err(key),
            None => Ok(()),
        }
    }

    /// Occupé à autre chose que voyager (craft, farm, échange ouvert ou vol) : un tel joueur ne
    /// peut pas être emmené par son groupe.
    pub fn is_working(&self) -> bool {
        self.crafting || self.farming || self.trading || self.stealing
    }
}

/// Lit l'état du joueur en base.
pub async fn busy(universe_id: ObjectId, user_id: u64) -> mongodb::error::Result<Busy> {
    let (group, craft, loot, trading, stealing, riding) = tokio::join!(
        get_group_of_user(universe_id, user_id),
        PlayerCraft::get_by_user_id(universe_id, user_id),
        PlayerLoot::get_by_user_id(universe_id, user_id),
        crate::trade::service::is_trading(universe_id, user_id),
        crate::theft::service::is_stealing(universe_id, user_id),
        crate::shuttle::service::is_riding(universe_id, user_id),
    );
    Ok(Busy {
        // À bord d'une navette, on voyage (même arrêté à quai) : ni craft, ni farm, ni échange,
        // ni vol. Le service de voyage refuse lui-même un départ à pied (`shuttle__riding`).
        travelling: group?.is_some_and(|g| g.is_in_move) || riding?,
        crafting: craft?.is_some(),
        farming: loot?.is_some(),
        trading: trading?,
        stealing: stealing?,
    })
}

/// Refuse `wanted` si le joueur est déjà occupé.
pub async fn ensure_free(universe_id: ObjectId, user_id: u64, wanted: Occupation) -> Result<(), Error> {
    busy(universe_id, user_id).await?.check(wanted).map_err(Error::from)
}

/// Refuse un départ si un membre du groupe crafte ou farme : le voyage l'emmènerait avec lui.
/// `actor` reçoit l'erreur précise ; pour un autre membre, `travel__group_member_busy`.
pub async fn ensure_group_can_travel(universe_id: ObjectId, actor: u64, members: &[u64]) -> Result<(), Error> {
    busy(universe_id, actor).await?.check(Occupation::Travel)?;
    for member in members.iter().filter(|m| **m != actor) {
        if busy(universe_id, *member).await?.is_working() {
            return Err("travel__group_member_busy".into());
        }
    }
    Ok(())
}

/// Verrous par joueur, répartis sur un nombre fixe de mutex (mémoire bornée).
const STRIPES: usize = 64;
static LOCKS: Lazy<Vec<tokio::sync::Mutex<()>>> = Lazy::new(|| (0..STRIPES).map(|_| tokio::sync::Mutex::new(())).collect());

/// Mélange les 12 octets de l'univers et le joueur (FNV-1a). Les octets 4 à 8 d'un identifiant
/// sont fixes pour un processus : seuls, ils mettraient trop de joueurs dans la même case.
fn stripe(universe_id: ObjectId, user_id: u64) -> usize {
    let mut h = 0xCBF2_9CE4_8422_2325u64;
    for b in universe_id.bytes().into_iter().chain(user_id.to_le_bytes()) {
        h = (h ^ b as u64).wrapping_mul(0x0100_0000_01B3);
    }
    (h % STRIPES as u64) as usize
}

/// Sérialise les débuts d'action d'un même joueur dans ce processus : sans lui, un craft lancé
/// par commande slash et un farm lancé depuis l'activité au même instant passeraient tous deux la
/// vérification. Tenu seulement le temps de vérifier puis d'écrire ; ne jamais le reprendre
/// pendant qu'on le tient (le mutex n'est pas réentrant).
pub async fn lock(universe_id: ObjectId, user_id: u64) -> tokio::sync::MutexGuard<'static, ()> {
    LOCKS[stripe(universe_id, user_id)].lock().await
}

/// Ordre de prise des verrous de deux joueurs : toujours la plus petite bande d'abord (deux
/// échanges croisés ne s'attendent pas l'un l'autre), et une seule fois si les deux joueurs
/// tombent sur la même bande (le mutex n'est pas réentrant).
fn pair_stripes(universe_id: ObjectId, a: u64, b: u64) -> (usize, Option<usize>) {
    let (x, y) = (stripe(universe_id, a), stripe(universe_id, b));
    match x.cmp(&y) {
        std::cmp::Ordering::Equal => (x, None),
        std::cmp::Ordering::Less => (x, Some(y)),
        std::cmp::Ordering::Greater => (y, Some(x)),
    }
}

/// Verrouille deux joueurs à la fois (proposer ou accepter un échange les engage tous deux).
/// Même règle que [`lock`] : ne pas reprendre le verrou d'un de ces joueurs en le tenant.
pub async fn lock_pair(universe_id: ObjectId, a: u64, b: u64) -> (tokio::sync::MutexGuard<'static, ()>, Option<tokio::sync::MutexGuard<'static, ()>>) {
    let (first, second) = pair_stripes(universe_id, a, b);
    let first = LOCKS[first].lock().await;
    let second = match second {
        Some(i) => Some(LOCKS[i].lock().await),
        None => None,
    };
    (first, second)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FREE: Busy = Busy { travelling: false, crafting: false, farming: false, trading: false, stealing: false };

    #[test]
    fn a_free_player_may_start_anything() {
        for wanted in [Occupation::Travel, Occupation::Craft, Occupation::Farm] {
            assert_eq!(FREE.check(wanted), Ok(()), "{wanted:?}");
        }
    }

    #[test]
    fn travelling_blocks_craft_and_farm_but_not_a_new_departure() {
        let b = Busy { travelling: true, ..FREE };
        assert_eq!(b.check(Occupation::Craft), Err("recipe__cannot_craft_while_moving"));
        assert_eq!(b.check(Occupation::Farm), Err("loot_table__already_moving"));
        assert_eq!(b.check(Occupation::Travel), Ok(()), "continuing or turning back is the travel service's call");
    }

    #[test]
    fn crafting_blocks_everything() {
        let b = Busy { crafting: true, ..FREE };
        assert_eq!(b.check(Occupation::Craft), Err("recipe__craft_already_in_progress"));
        assert_eq!(b.check(Occupation::Farm), Err("loot_table__already_crafting"));
        assert_eq!(b.check(Occupation::Travel), Err("travel__cannot_move_while_crafting"));
    }

    #[test]
    fn farming_blocks_everything() {
        let b = Busy { farming: true, ..FREE };
        assert_eq!(b.check(Occupation::Craft), Err("recipe__cannot_craft_while_farming"));
        assert_eq!(b.check(Occupation::Farm), Err("loot_table__already_looting"));
        assert_eq!(b.check(Occupation::Travel), Err("travel__cannot_move_while_farming"));
    }

    #[test]
    fn travelling_is_reported_first_like_the_slash_commands() {
        let b = Busy { travelling: true, crafting: true, farming: true, trading: true, stealing: true };
        assert_eq!(b.check(Occupation::Craft), Err("recipe__cannot_craft_while_moving"));
        assert_eq!(b.check(Occupation::Farm), Err("loot_table__already_moving"));
    }

    #[test]
    fn only_craft_farm_and_trade_count_as_work() {
        assert!(!Busy { travelling: true, ..FREE }.is_working());
        assert!(Busy { crafting: true, ..FREE }.is_working());
        assert!(Busy { farming: true, ..FREE }.is_working());
        assert!(Busy { trading: true, ..FREE }.is_working(), "the group cannot take a trading member away");
        assert!(Busy { stealing: true, ..FREE }.is_working(), "nor a thief");
    }

    #[test]
    fn an_open_trade_blocks_travel_craft_and_farm() {
        let b = Busy { trading: true, ..FREE };
        for wanted in [Occupation::Travel, Occupation::Craft, Occupation::Farm] {
            assert_eq!(b.check(wanted), Err("trade__busy"), "{wanted:?}");
        }
    }

    #[test]
    fn a_theft_in_progress_blocks_travel_craft_and_farm() {
        let b = Busy { stealing: true, ..FREE };
        for wanted in [Occupation::Travel, Occupation::Craft, Occupation::Farm] {
            assert_eq!(b.check(wanted), Err("theft__busy"), "{wanted:?}");
        }
    }

    #[test]
    fn two_players_are_locked_in_a_fixed_order_and_once_per_stripe() {
        let u = ObjectId::new();
        let (first, second) = pair_stripes(u, 1, 2);
        assert_eq!(pair_stripes(u, 2, 1), (first, second), "same order whoever proposes");
        if let Some(s) = second {
            assert!(first < s);
        }
        assert_eq!(pair_stripes(u, 5, 5), (stripe(u, 5), None));
    }

    #[tokio::test]
    async fn locking_a_pair_twice_in_opposite_orders_does_not_deadlock() {
        let u = ObjectId::new();
        for (a, b) in [(1, 2), (3, 3), (10, 77)] {
            let guards = lock_pair(u, a, b).await;
            drop(guards);
            let guards = lock_pair(u, b, a).await;
            assert!(LOCKS[stripe(u, a)].try_lock().is_err());
            drop(guards);
            assert!(LOCKS[stripe(u, a)].try_lock().is_ok());
        }
    }

    /// Audit n°3 : des joueurs voisins d'univers du même processus se répartissent sur les cases.
    #[test]
    fn players_spread_over_the_locks() {
        let used: std::collections::HashSet<usize> = (0..256u64).map(|i| stripe(ObjectId::new(), 1_000_000_000_000_000 + (i << 22))).collect();
        assert!(used.len() > 48, "{} cases", used.len());
    }

    #[test]
    fn the_same_player_always_takes_the_same_lock() {
        let u = ObjectId::new();
        assert_eq!(stripe(u, 42), stripe(u, 42));
        assert!(stripe(u, 42) < STRIPES);
    }

    #[tokio::test]
    async fn a_second_start_waits_for_the_first() {
        let u = ObjectId::new();
        let first = lock(u, 7).await;
        assert!(LOCKS[stripe(u, 7)].try_lock().is_err());
        drop(first);
        assert!(LOCKS[stripe(u, 7)].try_lock().is_ok());
    }
}
