//! Ce que le bot compte au passage : commandes, requêtes de l'activité, derniers passages des
//! joueurs. Quelques entiers en mémoire, remis à zéro au démarrage (Prometheus le gère).

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::text::Page;

static ENABLED: AtomicBool = AtomicBool::new(false);

pub(super) fn enable() {
    ENABLED.store(true, Relaxed);
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

// --- Joueurs et serveurs actifs ------------------------------------------------------------------

/// Fenêtres d'activité, de la plus courte à la plus longue.
pub const WINDOWS: [(&str, Duration); 3] = [("5m", Duration::from_secs(300)), ("1h", Duration::from_secs(3600)), ("24h", Duration::from_secs(86_400))];

/// Dernier passage de chacun, oublié après la plus longue fenêtre.
#[derive(Default)]
pub struct Seen {
    last: HashMap<u64, Instant>,
    /// Prochain ménage : la table ne grossit pas, même si personne ne lit les sondes.
    sweep: Option<Instant>,
}

impl Seen {
    fn mark(&mut self, id: u64, now: Instant) {
        if self.sweep.is_none_or(|at| at <= now) {
            self.last.retain(|_, at| now.duration_since(*at) < WINDOWS[2].1);
            self.sweep = Some(now + Duration::from_secs(600));
        }
        self.last.insert(id, now);
    }

    fn within(&self, window: Duration, now: Instant) -> impl Iterator<Item = u64> {
        self.last.iter().filter(move |(_, at)| now.saturating_duration_since(**at) < window).map(|(id, _)| *id)
    }
}

static PLAYERS: LazyLock<Mutex<Seen>> = LazyLock::new(Default::default);
static GUILDS: LazyLock<Mutex<Seen>> = LazyLock::new(Default::default);

/// Un joueur vient d'agir (commande, bouton, requête de l'activité).
pub fn seen(user_id: u64, guild_id: Option<u64>) {
    if !ENABLED.load(Relaxed) {
        return;
    }
    let now = Instant::now();
    lock(&PLAYERS).mark(user_id, now);
    if let Some(g) = guild_id {
        lock(&GUILDS).mark(g, now);
    }
}

pub(super) fn active_players() -> [usize; 3] {
    let (seen, now) = (lock(&PLAYERS), Instant::now());
    WINDOWS.map(|(_, w)| seen.within(w, now).count())
}

pub(super) fn active_guilds() -> [Vec<u64>; 3] {
    let (seen, now) = (lock(&GUILDS), Instant::now());
    WINDOWS.map(|(_, w)| seen.within(w, now).collect())
}

// --- Commandes et boutons ------------------------------------------------------------------------

/// Par commande : réussies, refusées (règle du jeu, droits), en erreur.
static COMMANDS: LazyLock<Mutex<BTreeMap<String, [u64; 3]>>> = LazyLock::new(Default::default);
const RESULTS: [&str; 3] = ["ok", "refused", "error"];

/// Toutes les commandes du bot, à zéro dès le démarrage : voir [`MAIN_ACTIONS`].
pub fn known_commands<U, E>(commands: &[poise::Command<U, E>]) {
    for c in commands {
        if c.subcommands.is_empty() {
            lock(&COMMANDS).entry(c.qualified_name.clone()).or_default();
        }
        known_commands(&c.subcommands);
    }
}

fn command(name: &str, result: usize) {
    lock(&COMMANDS).entry(name.to_string()).or_default()[result] += 1;
}

pub fn command_done(name: &str) {
    command(name, 0);
}

/// Un refus porte la clé de son message ; tout autre texte est une panne.
pub fn command_failed(name: &str, error: Option<&str>) {
    command(name, if error.is_none_or(crate::activity::http::is_fluent_key) { 1 } else { 2 });
}

pub fn command_panicked(name: &str) {
    command(name, 2);
}

static COMPONENTS: AtomicU64 = AtomicU64::new(0);

/// Bouton, menu ou fenêtre d'un message du bot.
pub fn component(user_id: u64, guild_id: Option<u64>) {
    COMPONENTS.fetch_add(1, Relaxed);
    seen(user_id, guild_id);
}

// --- Actions de jeu ------------------------------------------------------------------------------

/// Présentes dès le démarrage, à zéro : Prometheus ne voit pas la première hausse d'une série qui
/// vient d'apparaître.
const MAIN_ACTIONS: [&str; 10] = ["craft.done", "craft.start", "farm.done", "farm.start", "shop.buy", "shop.sell", "theft.done", "trade.done", "travel.arrive", "travel.start"];

static ACTIONS: LazyLock<Mutex<BTreeMap<String, u64>>> = LazyLock::new(|| Mutex::new(MAIN_ACTIONS.iter().map(|k| (k.to_string(), 0)).collect()));

/// Une entrée vient d'être écrite au journal. Les sortes sont fixées par le code du bot.
pub fn action(kind: &str) {
    let mut actions = lock(&ACTIONS);
    match actions.get_mut(kind) {
        Some(n) => *n += 1,
        None => {
            actions.insert(kind.to_string(), 1);
        }
    }
}

// --- Requêtes de l'activité ----------------------------------------------------------------------

/// Bornes des durées, en secondes.
const BOUNDS: [f64; 10] = [0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 10.0];

struct Durations {
    counts: [AtomicU64; 11],
    micros: AtomicU64,
}

impl Durations {
    const fn new() -> Self {
        Self { counts: [const { AtomicU64::new(0) }; 11], micros: AtomicU64::new(0) }
    }

    fn add(&self, took: Duration) {
        let secs = took.as_secs_f64();
        self.counts[BOUNDS.iter().position(|b| secs <= *b).unwrap_or(BOUNDS.len())].fetch_add(1, Relaxed);
        self.micros.fetch_add(took.as_micros() as u64, Relaxed);
    }

    fn write(&self, page: &mut Page, name: &str, help: &str) {
        page.histogram(name, help, &BOUNDS, &self.counts.each_ref().map(|n| n.load(Relaxed)), self.micros.load(Relaxed) as f64 / 1e6);
    }
}

static REQUESTS: Durations = Durations::new();
/// 1xx à 5xx.
static STATUSES: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

pub fn request(status: u16, took: Duration) {
    if let Some(n) = STATUSES.get((status as usize / 100).wrapping_sub(1)) {
        n.fetch_add(1, Relaxed);
    }
    // Connexion temps réel : elle s'ouvre seulement, sa durée ne dit rien.
    if status >= 200 {
        REQUESTS.add(took);
    }
}

// --- Connexions à la base ------------------------------------------------------------------------

static POOL_WAITS: Durations = Durations::new();
static POOL_IN_USE: AtomicI64 = AtomicI64::new(0);
static POOL_FAILURES: AtomicU64 = AtomicU64::new(0);
static POOL_MAX: AtomicU64 = AtomicU64::new(0);

/// Suit les connexions prises et rendues par le pilote. Les commandes elles-mêmes ne sont pas suivies :
/// le pilote décoderait chaque réponse une deuxième fois.
pub fn watch_pool(options: &mut mongodb::options::ClientOptions) {
    use mongodb::event::{cmap::CmapEvent, EventHandler};
    POOL_MAX.store(u64::from(options.max_pool_size.unwrap_or(10)), Relaxed);
    options.cmap_event_handler = Some(EventHandler::callback(|event| match event {
        CmapEvent::ConnectionCheckedOut(e) => {
            POOL_IN_USE.fetch_add(1, Relaxed);
            POOL_WAITS.add(e.duration);
        }
        CmapEvent::ConnectionCheckedIn(_) => {
            POOL_IN_USE.fetch_sub(1, Relaxed);
        }
        CmapEvent::ConnectionCheckoutFailed(_) => {
            POOL_FAILURES.fetch_add(1, Relaxed);
        }
        _ => {}
    }));
}

pub(super) fn write(page: &mut Page) {
    let commands = lock(&COMMANDS).clone();
    let labels: Vec<_> = commands.iter().flat_map(|(name, n)| RESULTS.iter().zip(n).map(move |(r, n)| ([("command", name.as_str()), ("result", *r)], *n))).collect();
    let values: Vec<(super::text::Labels, f64)> = labels.iter().map(|(l, n)| (l.as_slice(), *n as f64)).collect();
    page.counters("ve_commands_total", "Commandes Discord : ok, refused (règle du jeu ou droits), error (panne).", &values);
    let actions = lock(&ACTIONS).clone();
    let labels: Vec<_> = actions.iter().map(|(kind, n)| ([("kind", kind.as_str())], *n as f64)).collect();
    let values: Vec<(super::text::Labels, f64)> = labels.iter().map(|(l, n)| (l.as_slice(), *n)).collect();
    page.counters("ve_actions_total", "Entrées écrites au journal du jeu, par sorte (farm : fouilles).", &values);
    page.counter("ve_components_total", "Boutons, menus et fenêtres Discord utilisés.", COMPONENTS.load(Relaxed) as f64);
    let statuses: Vec<_> = ["1xx", "2xx", "3xx", "4xx", "5xx"].iter().zip(&STATUSES).map(|(s, n)| ([("status", *s)], n.load(Relaxed) as f64)).collect();
    let values: Vec<(super::text::Labels, f64)> = statuses.iter().map(|(l, n)| (l.as_slice(), *n)).collect();
    page.counters("ve_http_requests_total", "Requêtes de l'activité par famille de réponse.", &values);
    REQUESTS.write(page, "ve_http_request_duration_seconds", "Durée des requêtes de l'activité.");
    page.gauge("ve_database_connections_in_use", "Connexions à MongoDB occupées (le suivi temps réel de l'activité en garde quelques-unes).", POOL_IN_USE.load(Relaxed).max(0) as f64);
    page.gauge("ve_database_connections_max", "Connexions à MongoDB permises (MONGODB_MAX_POOL).", POOL_MAX.load(Relaxed) as f64);
    POOL_WAITS.write(page, "ve_database_connection_wait_seconds", "Attente d'une connexion libre vers MongoDB.");
    page.counter("ve_database_connection_failures_total", "Connexions à MongoDB non obtenues.", POOL_FAILURES.load(Relaxed) as f64);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_person_counts_once_and_is_forgotten_after_a_day() {
        let (mut s, t0) = (Seen::default(), Instant::now());
        let after = |secs| t0 + Duration::from_secs(secs);
        s.mark(1, t0);
        s.mark(2, t0);
        s.mark(1, after(3000));
        let count = |s: &Seen, now| WINDOWS.map(|(_, w)| s.within(w, now).count());
        assert_eq!(count(&s, after(3010)), [1, 2, 2]);
        assert_eq!(count(&s, after(5000)), [0, 1, 2]);
        s.mark(3, after(90_000));
        assert_eq!(s.last.len(), 1, "old ones are swept");
    }

    #[test]
    fn a_refusal_is_not_an_outage() {
        command_done("test_metrics");
        command_failed("test_metrics", Some("travel__already_moving"));
        command_failed("test_metrics", None);
        command_failed("test_metrics", Some("Kind: Server selection timeout"));
        command_panicked("test_metrics");
        assert_eq!(lock(&COMMANDS)["test_metrics"], [1, 2, 2]);
    }
}
