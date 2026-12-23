//! File de calculs partagée équitablement : à chaque place libre, le demandeur qui a le moins calculé
//! récemment passe d'abord. Celui qui multiplie les calculs n'attend que derrière lui-même (audit
//! n°7, P1).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tokio::sync::oneshot;

/// Le temps consommé compte moitié moins après ce délai.
const HALF_LIFE: Duration = Duration::from_secs(600);

struct Waiting {
    who: u64,
    since: Instant,
    go: oneshot::Sender<Turn>,
}

#[derive(Default)]
struct State {
    running: usize,
    waiting: Vec<Waiting>,
    /// Secondes de calcul de chacun, à l'instant noté.
    spent: HashMap<u64, (f64, Instant)>,
}

impl State {
    fn spent(&self, who: u64, now: Instant) -> f64 {
        self.spent.get(&who).map_or(0.0, |(secs, at)| secs * 0.5f64.powf(now.saturating_duration_since(*at).as_secs_f64() / HALF_LIFE.as_secs_f64()))
    }

    /// Rang : le temps consommé, moins la moitié du temps attendu. Un flot de comptes neufs, qui n'ont
    /// rien consommé, ne passe pas sans fin devant qui attend déjà (audit n°8, F6).
    fn rank(&self, w: &Waiting, now: Instant) -> f64 {
        self.spent(w.who, now) - now.saturating_duration_since(w.since).as_secs_f64() / 2.0
    }

    /// Le suivant : le rang le plus bas, puis le premier arrivé.
    fn next(&mut self, now: Instant) -> Option<Waiting> {
        let (i, _) = self.waiting.iter().enumerate().min_by(|(i, a), (j, b)| self.rank(a, now).total_cmp(&self.rank(b, now)).then(i.cmp(j)))?;
        Some(self.waiting.remove(i))
    }
}

pub struct FairQueue {
    places: usize,
    state: Arc<Mutex<State>>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|p| p.into_inner())
}

/// Place dans la file, rendue quand elle est lâchée ; le temps passé est compté à son détenteur.
pub struct Turn {
    who: u64,
    since: Instant,
    state: Arc<Mutex<State>>,
}

impl FairQueue {
    pub fn new(places: usize) -> Self {
        Self { places, state: Arc::default() }
    }

    /// Attend une place pour `who`. Une attente abandonnée ne prend pas de place.
    pub async fn turn(&self, who: u64) -> Turn {
        let wait = {
            let mut s = lock(&self.state);
            if s.running < self.places {
                s.running += 1;
                return Turn { who, since: Instant::now(), state: self.state.clone() };
            }
            let (go, wait) = oneshot::channel();
            s.waiting.push(Waiting { who, since: Instant::now(), go });
            wait
        };
        wait.await.expect("a waiting turn is always given")
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let now = Instant::now();
        let mut s = lock(&self.state);
        let total = s.spent(self.who, now) + now.saturating_duration_since(self.since).as_secs_f64();
        s.spent.insert(self.who, (total, now));
        s.spent.retain(|_, (_, at)| now.saturating_duration_since(*at) < 10 * HALF_LIFE);
        s.waiting.retain(|w| !w.go.is_closed());
        match s.next(now) {
            // La place passe au suivant ; s'il part à cet instant, son `Turn` la rend à son tour.
            Some(next) => {
                let turn = Turn { who: next.who, since: now, state: self.state.clone() };
                drop(s);
                let _ = next.go.send(turn);
            }
            None => s.running -= 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Trente calculs du même demandeur en attente : un autre, arrivé après, passe avant eux.
    #[tokio::test]
    async fn the_least_served_goes_first() {
        let queue = Arc::new(FairQueue::new(1));
        let order = Arc::new(Mutex::new(vec![]));
        let first = queue.turn(1).await;
        let mut tasks = vec![];
        for who in std::iter::repeat_n(1, 30).chain([2]) {
            let (queue, order) = (queue.clone(), order.clone());
            tasks.push(tokio::spawn(async move {
                let _turn = queue.turn(who).await;
                order.lock().unwrap().push(who);
            }));
            tokio::task::yield_now().await;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        drop(first);
        for t in tasks {
            t.await.unwrap();
        }
        let order = order.lock().unwrap();
        assert_eq!((order.len(), order[0]), (31, 2));
        assert_eq!(lock(&queue.state).running, 0);
    }

    /// Audit n°8, F6 : qui attend depuis longtemps passe avant des comptes neufs arrivés ensuite.
    #[test]
    fn a_long_wait_beats_newcomers() {
        let start = Instant::now();
        let now = start + Duration::from_secs(10);
        let waiting = |who, since| Waiting { who, since, go: oneshot::channel().0 };
        let mut s = State { running: 1, waiting: vec![waiting(2, now), waiting(1, start), waiting(3, now)], spent: HashMap::from([(1, (4.0, now))]) };
        assert_eq!(s.next(now).unwrap().who, 1);
        s.waiting.push(waiting(1, now));
        assert_eq!(s.next(now).unwrap().who, 2);
    }

    #[tokio::test]
    async fn an_abandoned_wait_takes_no_place() {
        let queue = FairQueue::new(1);
        let first = queue.turn(1).await;
        assert!(tokio::time::timeout(Duration::from_millis(10), queue.turn(2)).await.is_err());
        drop(first);
        tokio::time::timeout(Duration::from_secs(5), queue.turn(3)).await.expect("the place is free");
        assert_eq!(lock(&queue.state).running, 0);
    }
}
