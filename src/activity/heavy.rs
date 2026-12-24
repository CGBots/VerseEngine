//! Calculs lourds des imports (lecture d'une carte ou d'un fichier d'univers, plan, édition) :
//! hors des fils de l'exécuteur, **un seul à la fois par personne** et quelques-uns en parallèle
//! pour tout le bot (la moitié des cœurs), avec un budget de temps. Un fichier piégé ne peut donc
//! ni occuper les fils communs à tous les univers, ni tourner sans fin, ni prendre toutes les
//! places : au pire, il retarde un peu les autres imports.
//!
//! Le budget est vérifié par les boucles longues ([`over_budget`]) ; un calcul qui le dépasse
//! s'arrête au plus tôt et son résultat est jeté ([`with_budget`]).

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use tokio::sync::Semaphore;

use crate::activity::error::ApiError;

/// Attente maximale d'une place dans la file avant de répondre « occupé ».
pub const QUEUE_WAIT: Duration = Duration::from_secs(45);
/// Budget de la lecture d'un fichier envoyé (carte `.map`, fichier d'univers).
pub const READ_BUDGET: Duration = Duration::from_secs(30);
/// Budget d'un plan d'import (routes, répartition entre serveurs) ou d'une carte d'origine.
pub const PLAN_BUDGET: Duration = Duration::from_secs(30);

/// Calculs d'import en même temps pour tout le bot : la moitié des cœurs (au moins 2), pour que
/// les imports ne prennent jamais toute la machine.
static QUEUE: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(slots())));

static BUSY: AtomicU64 = AtomicU64::new(0);
static TOO_HEAVY: AtomicU64 = AtomicU64::new(0);

/// État de la file, pour les sondes.
pub struct Load {
    pub running: usize,
    pub slots: usize,
    /// Refus depuis le démarrage : pas de place à temps, budget dépassé.
    pub busy: u64,
    pub too_heavy: u64,
}

pub fn load() -> Load {
    let slots = slots();
    Load { running: slots.saturating_sub(QUEUE.available_permits()), slots, busy: BUSY.load(Ordering::Relaxed), too_heavy: TOO_HEAVY.load(Ordering::Relaxed) }
}

/// Une place par personne : un même compte n'a qu'un calcul d'import à la fois.
static PER_USER: LazyLock<Mutex<HashMap<u64, Arc<Semaphore>>>> = LazyLock::new(Mutex::default);

fn slots() -> usize {
    std::thread::available_parallelism().map_or(2, |n| n.get() / 2).max(2)
}

/// Place de `user_id`, retirée de la table quand plus personne ne l'attend ni ne la tient.
struct UserSlot {
    user_id: u64,
    sem: Arc<Semaphore>,
}

impl UserSlot {
    fn of(user_id: u64) -> Self {
        let sem = PER_USER.lock().unwrap_or_else(|e| e.into_inner()).entry(user_id).or_insert_with(|| Arc::new(Semaphore::new(1))).clone();
        UserSlot { user_id, sem }
    }
}

impl Drop for UserSlot {
    fn drop(&mut self) {
        let mut map = PER_USER.lock().unwrap_or_else(|e| e.into_inner());
        // La table et cette place : plus personne d'autre.
        if Arc::strong_count(&self.sem) <= 2 {
            map.remove(&self.user_id);
        }
    }
}

thread_local! {
    /// Échéance du calcul en cours sur ce fil, et abandon demandé (`give_up`).
    static DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
    static GAVE_UP: Cell<bool> = const { Cell::new(false) };
}

/// Le calcul en cours a-t-il dépassé son budget ? Toujours faux hors de [`with_budget`].
pub fn over_budget() -> bool {
    if GAVE_UP.with(Cell::get) {
        return true;
    }
    match DEADLINE.with(Cell::get) {
        Some(d) if Instant::now() >= d => {
            GAVE_UP.with(|g| g.set(true));
            true
        }
        _ => false,
    }
}

/// Abandonne le calcul en cours (une limite de taille est atteinte en route) : son résultat sera
/// jeté par [`with_budget`]. Sans effet hors de [`with_budget`].
pub fn give_up() {
    if DEADLINE.with(Cell::get).is_some() {
        GAVE_UP.with(|g| g.set(true));
    }
}

/// Calcul trop long (ou trop gros) : abandonné.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooHeavy;

/// Lance `f` sur ce fil avec un budget de temps. `Err` si le budget a été dépassé ou si `f` a
/// abandonné : un résultat partiel n'est jamais rendu.
pub fn with_budget<T>(limit: Duration, f: impl FnOnce() -> T) -> Result<T, TooHeavy> {
    struct Reset(Option<Instant>, bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            DEADLINE.with(|d| d.set(self.0));
            GAVE_UP.with(|g| g.set(self.1));
        }
    }
    // Dans un calcul déjà borné, l'échéance la plus proche l'emporte ; la sienne revient ensuite.
    let outer = DEADLINE.with(Cell::get);
    let _reset = Reset(outer, GAVE_UP.with(Cell::get));
    let mine = Instant::now() + limit;
    DEADLINE.with(|d| d.set(Some(outer.map_or(mine, |o| o.min(mine)))));
    GAVE_UP.with(|g| g.set(false));
    let out = f();
    if over_budget() {
        return Err(TooHeavy);
    }
    Ok(out)
}

/// Lance un calcul lourd d'import de `user_id` : attend que son calcul précédent soit fini, puis
/// une place dans la file commune (au plus [`QUEUE_WAIT`] en tout), puis le fait sur un fil
/// bloquant, avec le budget `limit`. Les places restent prises jusqu'à la fin du calcul, même si
/// le client est parti.
pub async fn run<T: Send + 'static>(user_id: u64, limit: Duration, f: impl FnOnce() -> T + Send + 'static) -> Result<T, ApiError> {
    let slot = UserSlot::of(user_id);
    let (mine, permit) = tokio::time::timeout(QUEUE_WAIT, async {
        let mine = slot.sem.clone().acquire_owned().await?;
        let permit = QUEUE.clone().acquire_owned().await?;
        Ok::<_, tokio::sync::AcquireError>((mine, permit))
    })
    .await
    .map_err(|_| {
        BUSY.fetch_add(1, Ordering::Relaxed);
        ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "activity__import_busy")
    })?
    .map_err(|_| ApiError::internal())?;
    let result = tokio::task::spawn_blocking(move || {
        let _permits = (permit, mine, slot);
        with_budget(limit, f)
    })
    .await
    .map_err(|_| ApiError::internal())?;
    result.map_err(|TooHeavy| {
        TOO_HEAVY.fetch_add(1, Ordering::Relaxed);
        ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "activity__import_too_heavy")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_budget_stops_a_long_loop_and_drops_its_result() {
        let r = with_budget(Duration::from_millis(30), || {
            let mut n = 0u64;
            while !over_budget() {
                n += 1;
            }
            n
        });
        assert_eq!(r, Err(TooHeavy));
        assert!(!over_budget(), "the budget is reset after the run");
        assert_eq!(with_budget(Duration::from_secs(5), || 7), Ok(7));
        let nested = with_budget(Duration::from_secs(5), || {
            assert_eq!(with_budget(Duration::from_millis(1), || while !over_budget() {}), Err(TooHeavy));
            assert!(!over_budget(), "only the inner run is over");
            1
        });
        assert_eq!(nested, Ok(1));
    }

    #[test]
    fn giving_up_fails_the_run_only_inside_a_budget() {
        give_up();
        assert!(!over_budget(), "no effect outside a budget");
        assert_eq!(with_budget(Duration::from_secs(5), give_up), Err(TooHeavy));
    }

    /// Beaucoup de personnes à la fois : jamais plus de calculs que de places.
    #[tokio::test]
    async fn heavy_runs_never_exceed_the_slots() {
        let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let max = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let tasks: Vec<_> = (0..(slots() as u64 * 3))
            .map(|i| {
                let (active, max) = (active.clone(), max.clone());
                tokio::spawn(run(8_000_000 + i, Duration::from_secs(5), move || {
                    let now = active.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                    max.fetch_max(now, std::sync::atomic::Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(20));
                    active.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                }))
            })
            .collect();
        for t in tasks {
            t.await.unwrap().unwrap();
        }
        assert!(max.load(std::sync::atomic::Ordering::SeqCst) <= slots());
    }

    /// Imports en parallèle pour plusieurs personnes, mais un seul à la fois pour une même personne.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn imports_run_in_parallel_but_one_at_a_time_per_person() {
        let long = || std::thread::sleep(Duration::from_millis(300));
        let t = Instant::now();
        let (a, b) = tokio::join!(run(9_000_001, READ_BUDGET, long), run(9_000_002, READ_BUDGET, long));
        assert!(a.is_ok() && b.is_ok());
        assert!(t.elapsed() < Duration::from_millis(550), "two people at once: {:?}", t.elapsed());
        let t = Instant::now();
        let (a, b) = tokio::join!(run(9_000_003, READ_BUDGET, long), run(9_000_003, READ_BUDGET, long));
        assert!(a.is_ok() && b.is_ok());
        assert!(t.elapsed() >= Duration::from_millis(590), "one after the other: {:?}", t.elapsed());
        assert!(!PER_USER.lock().unwrap().contains_key(&9_000_003), "the table is emptied");
    }
}
