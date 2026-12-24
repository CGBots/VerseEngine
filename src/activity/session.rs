//! Sessions de l'activité : jeton opaque aléatoire (256 bits, CSPRNG) remis au client ;
//! seule son empreinte SHA-256 est conservée, en mémoire et en base (`database::activity_sessions`) :
//! un redémarrage du bot ne déconnecte personne.

use std::collections::HashMap;
use std::sync::RwLock;
use std::time::{Duration, Instant};

use mongodb::bson::oid::ObjectId;
use rand::Rng;
use sha2::{Digest, Sha256};

use crate::activity::permissions::AccessLevel;

pub const MAX_SESSIONS: usize = 50_000;

#[derive(Debug, Clone)]
pub struct Session {
    pub user_id: u64,
    pub username: String,
    pub guild_id: u64,
    /// `None` : serveur relié à aucun univers (I2). Seul l'import ou la génération de carte est
    /// alors possible, pour un administrateur du serveur.
    pub universe_id: Option<ObjectId>,
    pub instance_id: String,
    /// Langue du client Discord du joueur (D12), normalisée : `fr` ou `en-US`.
    pub locale: &'static str,
    /// Niveau calculé à l'authentification ; les routes admin le revérifient.
    pub access: AccessLevel,
    /// Rôles changés chez Discord à cet instant : droits à relire avant la prochaine requête.
    pub recheck: Option<Instant>,
    pub expires_at: Instant,
}

#[derive(Debug)]
pub struct SessionStore {
    ttl: Duration,
    sessions: RwLock<HashMap<[u8; 32], Session>>,
}

fn digest(token: &str) -> [u8; 32] { Sha256::digest(token.as_bytes()).into() }

fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    bytes.iter().flat_map(|b| [HEX[(b >> 4) as usize] as char, HEX[(b & 0xf) as usize] as char]).collect()
}

/// Empreinte d'un jeton, telle que gardée en base.
pub fn token_digest(token: &str) -> String { to_hex(&digest(token)) }

fn from_hex(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 || !s.is_ascii() {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

impl Session {
    /// Univers de la session, ou 404 `activity__server_not_linked` si le serveur n'est relié à
    /// aucun univers (seul l'import est alors possible).
    pub fn universe(&self) -> Result<ObjectId, crate::activity::error::ApiError> {
        self.universe_id.ok_or_else(|| crate::activity::error::ApiError::not_found("activity__server_not_linked"))
    }
}

impl SessionStore {
    pub fn new(ttl: Duration) -> Self { Self { ttl, sessions: RwLock::new(HashMap::new()) } }

    pub fn ttl(&self) -> Duration { self.ttl }

    /// Sessions encore valides.
    pub fn count(&self) -> usize {
        let now = Instant::now();
        self.sessions.read().unwrap_or_else(|p| p.into_inner()).values().filter(|s| s.expires_at > now).count()
    }

    /// Crée une session et renvoie le jeton en clair (à transmettre une seule fois au client).
    pub fn create(&self, mut session: Session) -> String {
        let mut raw = [0u8; 32];
        rand::rng().fill_bytes(&mut raw);
        let token = to_hex(&raw);
        let now = Instant::now();
        session.expires_at = now + self.ttl;
        let mut map = self.sessions.write().unwrap_or_else(|p| p.into_inner());
        if map.len() >= MAX_SESSIONS {
            map.retain(|_, s| s.expires_at > now);
        }
        // Une seule session active par (utilisateur, instance) : l'ancienne est révoquée.
        map.retain(|_, s| !(s.user_id == session.user_id && s.instance_id == session.instance_id));
        map.insert(digest(&token), session);
        token
    }

    /// Le serveur `guild_id` vient d'être relié à `universe_id` (import) : ses sessions sans
    /// univers y accèdent désormais, sans nouvelle connexion.
    pub fn link_universe(&self, guild_id: u64, universe_id: ObjectId) {
        let mut map = self.sessions.write().unwrap_or_else(|p| p.into_inner());
        for s in map.values_mut().filter(|s| s.guild_id == guild_id && s.universe_id.is_none()) {
            s.universe_id = Some(universe_id);
        }
    }

    /// Le serveur `guild_id` a quitté son univers : ses sessions n'y ont plus accès.
    pub fn unlink_guild(&self, guild_id: u64) {
        let mut map = self.sessions.write().unwrap_or_else(|p| p.into_inner());
        for s in map.values_mut().filter(|s| s.guild_id == guild_id) {
            s.universe_id = None;
        }
    }

    /// L'univers `universe_id` est supprimé : plus aucune session n'y a accès.
    pub fn unlink_universe(&self, universe_id: ObjectId) {
        let mut map = self.sessions.write().unwrap_or_else(|p| p.into_inner());
        for s in map.values_mut().filter(|s| s.universe_id == Some(universe_id)) {
            s.universe_id = None;
        }
    }

    pub fn get(&self, token: &str) -> Option<Session> { self.get_at(token, Instant::now()) }

    pub fn get_at(&self, token: &str, now: Instant) -> Option<Session> {
        if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let key = digest(token);
        let session = self.sessions.read().unwrap_or_else(|p| p.into_inner()).get(&key).cloned()?;
        if session.expires_at <= now {
            self.sessions.write().unwrap_or_else(|p| p.into_inner()).remove(&key);
            return None;
        }
        Some(session)
    }

    /// Ce joueur a-t-il encore une session ouverte dans cet univers ?
    pub fn is_open(&self, user_id: u64, universe_id: ObjectId) -> bool {
        let now = Instant::now();
        self.sessions.read().unwrap_or_else(|p| p.into_inner()).values().any(|s| s.user_id == user_id && s.universe_id == Some(universe_id) && s.expires_at > now)
    }

    /// Droits revérifiés : la session repart pour une durée entière.
    pub fn extend(&self, token: &str, access: AccessLevel) -> Option<Session> {
        let mut map = self.sessions.write().unwrap_or_else(|p| p.into_inner());
        let s = map.get_mut(&digest(token))?;
        s.access = access;
        s.expires_at = Instant::now() + self.ttl;
        Some(s.clone())
    }

    /// Droits revérifiés (rôles changés chez Discord) : la session les prend sans être prolongée.
    pub fn set_access(&self, token: &str, access: AccessLevel) -> Option<Session> {
        let mut map = self.sessions.write().unwrap_or_else(|p| p.into_inner());
        let s = map.get_mut(&digest(token))?;
        s.access = access;
        Some(s.clone())
    }

    /// Rôles changés sur le serveur (`user_id` : un seul membre) : ces sessions relisent leurs droits à
    /// leur prochaine requête, même sans connexion temps réel ouverte (audit n°8, F11).
    pub fn recheck(&self, guild_id: u64, user_id: Option<u64>) {
        let now = Instant::now();
        let mut map = self.sessions.write().unwrap_or_else(|p| p.into_inner());
        for s in map.values_mut().filter(|s| s.guild_id == guild_id && user_id.is_none_or(|u| u == s.user_id)) {
            s.recheck = Some(now);
        }
    }

    /// Droits relus après `asked` ; un changement plus récent reste à relire.
    pub fn rechecked(&self, token: &str, asked: Instant) {
        let mut map = self.sessions.write().unwrap_or_else(|p| p.into_inner());
        if let Some(s) = map.get_mut(&digest(token)).filter(|s| s.recheck.is_some_and(|at| at <= asked)) {
            s.recheck = None;
        }
    }

    /// Session gardée en base, remise en mémoire au démarrage pour le temps qui lui restait.
    pub fn restore(&self, digest_hex: &str, mut session: Session, remaining: Duration) {
        let Some(key) = from_hex(digest_hex) else { return };
        session.expires_at = Instant::now() + remaining.min(self.ttl);
        self.sessions.write().unwrap_or_else(|p| p.into_inner()).insert(key, session);
    }

    /// Le bot n'est plus sur le serveur `guild_id` : ses sessions sont closes.
    pub fn close_guild(&self, guild_id: u64) {
        self.sessions.write().unwrap_or_else(|p| p.into_inner()).retain(|_, s| s.guild_id != guild_id);
    }

    /// Session close (le joueur n'est plus membre du serveur).
    pub fn revoke(&self, token: &str) {
        self.sessions.write().unwrap_or_else(|p| p.into_inner()).remove(&digest(token));
    }
}

/// Sessions de l'API démarrée, pour les changements qui viennent des commandes du bot.
static ACTIVE: std::sync::OnceLock<std::sync::Arc<SessionStore>> = std::sync::OnceLock::new();

pub fn activate(store: std::sync::Arc<SessionStore>) {
    let _ = ACTIVE.set(store);
}

/// Serveur retiré de son univers (commande ou activité). Sans activité démarrée, ne fait rien.
pub fn detach_guild(guild_id: u64) {
    if let Some(store) = ACTIVE.get() {
        store.unlink_guild(guild_id);
    }
}

/// Rôles changés chez Discord. Sans activité démarrée, ne fait rien.
pub fn recheck(guild_id: u64, user_id: Option<u64>) {
    if let Some(store) = ACTIVE.get() {
        store.recheck(guild_id, user_id);
    }
}

/// Le bot n'est plus sur ce serveur. Sans activité démarrée, ne fait rien.
pub fn close_guild(guild_id: u64) {
    if let Some(store) = ACTIVE.get() {
        store.close_guild(guild_id);
    }
}

/// Univers supprimé (commande ou activité). Sans activité démarrée, ne fait rien.
pub fn detach_universe(universe_id: ObjectId) {
    if let Some(store) = ACTIVE.get() {
        store.unlink_universe(universe_id);
    }
}

#[cfg(test)]
pub(crate) fn test_session(user_id: u64) -> Session {
    Session {
        user_id,
        username: "test".into(),
        guild_id: 1,
        universe_id: Some(ObjectId::new()),
        instance_id: "i-1".into(),
        locale: "fr",
        access: AccessLevel::Player,
        recheck: None,
        expires_at: Instant::now(),
    }
}

#[cfg(test)]
mod link_tests {
    use super::*;

    /// Audit n°11, N1 : le bot est retiré d'un serveur, ses sessions sont closes aussitôt.
    #[test]
    fn a_server_without_the_bot_has_no_session_left() {
        let store = SessionStore::new(Duration::from_secs(60));
        let gone = store.create(Session { guild_id: 5, ..test_session(1) });
        let other = store.create(Session { guild_id: 6, instance_id: "i-2".into(), ..test_session(1) });
        store.close_guild(5);
        assert!(store.get(&gone).is_none());
        assert!(store.get(&other).is_some());
    }

    #[test]
    fn linking_a_guild_updates_its_sessions_without_universe_only() {
        let store = SessionStore::new(Duration::from_secs(60));
        let a = store.create(Session { universe_id: None, guild_id: 5, ..test_session(1) });
        let other_guild = store.create(Session { universe_id: None, guild_id: 6, ..test_session(2) });
        let u = ObjectId::new();
        store.link_universe(5, u);
        assert_eq!(store.get(&a).unwrap().universe_id, Some(u));
        assert_eq!(store.get(&other_guild).unwrap().universe_id, None);
    }

    #[test]
    fn a_removed_server_or_deleted_universe_detaches_its_sessions_only() {
        let store = SessionStore::new(Duration::from_secs(60));
        let (u, v) = (ObjectId::new(), ObjectId::new());
        let a = store.create(Session { universe_id: Some(u), guild_id: 5, ..test_session(1) });
        let b = store.create(Session { universe_id: Some(u), guild_id: 6, ..test_session(2) });
        let c = store.create(Session { universe_id: Some(v), guild_id: 7, ..test_session(3) });
        store.unlink_guild(5);
        assert_eq!(store.get(&a).unwrap().universe_id, None);
        assert_eq!(store.get(&b).unwrap().universe_id, Some(u));
        store.unlink_universe(u);
        assert_eq!(store.get(&b).unwrap().universe_id, None);
        assert_eq!(store.get(&c).unwrap().universe_id, Some(v));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_and_get() {
        let store = SessionStore::new(Duration::from_secs(60));
        let token = store.create(test_session(42));
        assert_eq!(token.len(), 64);
        assert_eq!(store.get(&token).unwrap().user_id, 42);
        assert!(store.get("deadbeef").is_none());
        assert!(store.get(&"0".repeat(64)).is_none());
    }

    #[test]
    fn tokens_are_unique_and_not_stored_in_clear() {
        let store = SessionStore::new(Duration::from_secs(60));
        let a = store.create(test_session(1));
        let b = store.create(Session { instance_id: "i-2".into(), ..test_session(1) });
        assert_ne!(a, b);
        let map = store.sessions.read().unwrap();
        assert!(map.keys().all(|k| to_hex(k) != a && to_hex(k) != b));
    }

    #[test]
    fn expiry_and_revocation() {
        let store = SessionStore::new(Duration::from_secs(60));
        let token = store.create(test_session(1));
        assert!(store.get_at(&token, Instant::now() + Duration::from_secs(61)).is_none());
        let token = store.create(test_session(2));
        store.revoke(&token);
        assert!(store.get(&token).is_none());
    }

    #[test]
    fn a_session_survives_a_restart_and_can_be_extended() {
        let token = SessionStore::new(Duration::from_secs(60)).create(test_session(9));
        let store = SessionStore::new(Duration::from_secs(60));
        store.restore(&token_digest(&token), test_session(9), Duration::from_secs(10));
        assert_eq!(store.get(&token).unwrap().user_id, 9);
        assert!(store.get_at(&token, Instant::now() + Duration::from_secs(11)).is_none());
        store.restore(&token_digest(&token), test_session(9), Duration::from_secs(10));
        assert_eq!(store.extend(&token, AccessLevel::Moderator).unwrap().access, AccessLevel::Moderator);
        assert!(store.get_at(&token, Instant::now() + Duration::from_secs(50)).is_some());
        store.restore("xyz", test_session(1), Duration::from_secs(10));
        assert!(store.extend(&"0".repeat(64), AccessLevel::Admin).is_none());
    }

    #[test]
    fn new_session_replaces_old_for_same_instance() {
        let store = SessionStore::new(Duration::from_secs(60));
        let old = store.create(test_session(7));
        let new = store.create(test_session(7));
        assert!(store.get(&old).is_none());
        assert!(store.get(&new).is_some());
    }
}

#[cfg(test)]
mod audit8_tests {
    use super::*;

    /// Audit n°8, F11 : un changement de rôle marque les sessions du joueur sur ce serveur ; un
    /// changement plus récent que la relecture reste à relire.
    #[test]
    fn a_role_change_marks_the_sessions_to_recheck() {
        let store = SessionStore::new(Duration::from_secs(60));
        let token = |user, guild| store.create(Session { guild_id: guild, instance_id: guild.to_string(), ..test_session(user) });
        let (a, b, c) = (token(1, 5), token(2, 5), token(1, 6));
        let marked = |t: &str| store.get(t).unwrap().recheck;
        store.recheck(5, Some(1));
        assert!(marked(&a).is_some() && marked(&b).is_none() && marked(&c).is_none());
        let asked = marked(&a).unwrap();
        std::thread::sleep(Duration::from_millis(2));
        store.recheck(5, None);
        assert!(marked(&b).is_some());
        store.rechecked(&a, asked);
        assert!(marked(&a).is_some(), "changed again meanwhile");
        store.rechecked(&a, Instant::now());
        assert!(marked(&a).is_none());
    }
}
