//! Verrous et tâches de fond par clé (univers, propriété, partie…) : ce qui est lent chez l'un
//! n'attend jamais chez l'autre (audit n°5 : aucune file commune à tous les univers).

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::sync::{Arc, LazyLock, Mutex as StdMutex, MutexGuard};

use tokio::sync::{Mutex, OwnedMutexGuard};

/// Un verrou par clé. Une clé que personne ne tient ni n'attend n'occupe plus de mémoire.
pub struct Locks<K>(LazyLock<StdMutex<HashMap<K, Arc<Mutex<()>>>>>);

impl<K: Eq + Hash> Locks<K> {
    pub const fn new() -> Self {
        Self(LazyLock::new(Default::default))
    }

    fn of(&self, key: K) -> Arc<Mutex<()>> {
        let mut all = self.0.lock().unwrap_or_else(|p| p.into_inner());
        all.retain(|_, l| Arc::strong_count(l) > 1);
        all.entry(key).or_default().clone()
    }

    /// Attend son tour pour `key` (les demandes passent dans l'ordre).
    pub async fn lock(&self, key: K) -> OwnedMutexGuard<()> {
        self.of(key).lock_owned().await
    }

    /// Le verrou de `key` s'il est libre, sans attendre.
    pub fn try_lock(&self, key: K) -> Option<OwnedMutexGuard<()>> {
        self.of(key).try_lock_owned().ok()
    }
}

/// Clés dont une tâche s'occupe en ce moment.
pub struct Busy<K: 'static>(LazyLock<StdMutex<HashSet<K>>>);

impl<K: Eq + Hash + Copy> Busy<K> {
    pub const fn new() -> Self {
        Self(LazyLock::new(Default::default))
    }

    fn set(&self) -> MutexGuard<'_, HashSet<K>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Prend `key` ; `None` si une tâche l'a déjà. Rendue quand la valeur est lâchée, même sur une
    /// panique.
    pub fn take(&'static self, key: K) -> Option<Taken<K>> {
        self.set().insert(key).then(|| Taken { all: self, key })
    }
}

pub struct Taken<K: Eq + Hash + Copy + 'static> {
    all: &'static Busy<K>,
    key: K,
}

impl<K: Eq + Hash + Copy> Drop for Taken<K> {
    fn drop(&mut self) {
        self.all.set().remove(&self.key);
    }
}

/// Place parmi `places`, attendue deux secondes au plus : la limite étale la charge de nombreux
/// univers, mais des univers lents qui gardent toutes les places ne bloquent pas les autres (audit
/// n°8, M1 et F1).
pub async fn place_soon(places: &'static tokio::sync::Semaphore) -> Option<tokio::sync::SemaphorePermit<'static>> {
    tokio::time::timeout(std::time::Duration::from_secs(2), places.acquire()).await.ok()?.ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn a_held_key_does_not_hold_the_others() {
        static LOCKS: Locks<u64> = Locks::new();
        let held = LOCKS.lock(1).await;
        let _other = tokio::time::timeout(Duration::from_secs(1), LOCKS.lock(2)).await.expect("another key is free");
        assert!(tokio::time::timeout(Duration::from_millis(50), LOCKS.lock(1)).await.is_err());
        drop(held);
        let _again = tokio::time::timeout(Duration::from_secs(1), LOCKS.lock(1)).await.expect("released");
        drop(_other);
        let _third = LOCKS.lock(3).await;
        assert!(LOCKS.0.lock().unwrap().len() <= 2, "unused keys are forgotten");
    }

    #[test]
    fn a_key_is_taken_once_and_given_back() {
        static BUSY: Busy<u64> = Busy::new();
        let first = BUSY.take(1).unwrap();
        assert!(BUSY.take(1).is_none());
        assert!(BUSY.take(2).is_some());
        drop(first);
        assert!(BUSY.take(1).is_some());
    }
}
