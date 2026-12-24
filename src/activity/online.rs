//! Joueurs connectés à l'activité, pour ne pas leur envoyer en privé ce que l'activité affiche
//! déjà (fin de craft ou de farm, vol, effraction, échange…).
//!
//! Un joueur est en ligne dans un univers tant qu'une connexion temps réel (`/api/ws`) est ouverte
//! pour lui : il redevient joignable en privé dès que la dernière se ferme (activité quittée).
//! Le registre est en mémoire : l'activité tourne dans le même processus que le bot.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use mongodb::bson::oid::ObjectId;

type Key = (ObjectId, u64);

/// Nombre de connexions ouvertes par (univers, joueur) : un joueur peut avoir l'activité ouverte
/// sur plusieurs appareils.
static ONLINE: LazyLock<Mutex<HashMap<Key, usize>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn registry() -> std::sync::MutexGuard<'static, HashMap<Key, usize>> {
    ONLINE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Vrai si `user_id` a l'activité ouverte dans `universe_id`.
pub fn is_online(universe_id: ObjectId, user_id: u64) -> bool {
    registry().contains_key(&(universe_id, user_id))
}

/// Joueurs qui ont l'activité ouverte, et univers où elle l'est.
pub fn counts() -> (usize, usize) {
    let map = registry();
    let players: std::collections::HashSet<u64> = map.keys().map(|(_, user)| *user).collect();
    let universes: std::collections::HashSet<ObjectId> = map.keys().map(|(universe, _)| *universe).collect();
    (players.len(), universes.len())
}

/// Connexion d'un joueur, comptée tant qu'elle vit.
pub struct Online {
    key: Key,
}

impl Online {
    pub fn enter(universe_id: ObjectId, user_id: u64) -> Self {
        let key = (universe_id, user_id);
        *registry().entry(key).or_insert(0) += 1;
        Self { key }
    }
}

impl Drop for Online {
    fn drop(&mut self) {
        let mut map = registry();
        if let Some(n) = map.get_mut(&self.key) {
            *n -= 1;
            if *n == 0 {
                map.remove(&self.key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_player_is_online_until_the_last_connection_closes() {
        let (u, user) = (ObjectId::new(), 7);
        assert!(!is_online(u, user));
        let a = Online::enter(u, user);
        let b = Online::enter(u, user);
        assert!(is_online(u, user));
        assert!(!is_online(ObjectId::new(), user), "un autre univers n'est pas concerné");
        drop(a);
        assert!(is_online(u, user));
        drop(b);
        assert!(!is_online(u, user));
    }
}
